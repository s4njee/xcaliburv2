"""Stands in for the tray of a desktop. See test-tray.sh."""

import json
import os
import shutil
import socket
import subprocess
import time

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

ITEM = "org.kde.StatusNotifierItem"
MENU = "com.canonical.dbusmenu"
PROPERTIES = "org.freedesktop.DBus.Properties"

dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
context = GLib.MainContext.default()
items = []


class Watcher(dbus.service.Object):
    @dbus.service.method("org.kde.StatusNotifierWatcher", in_signature="s", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, service, sender=None):
        items.append(sender if service.startswith("/") else service)

    @dbus.service.method(PROPERTIES, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return {"IsStatusNotifierHostRegistered": True, "ProtocolVersion": 0}[name]

    @dbus.service.method(PROPERTIES, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface):
        return {"IsStatusNotifierHostRegistered": True, "ProtocolVersion": 0}


def until(what, done, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        while context.iteration(False):
            pass
        found = done()
        if found:
            print("ok:", what)
            return found
        time.sleep(0.05)
    raise SystemExit(f"it took too long: {what}")


class Daemon:
    def __init__(self):
        self.process = subprocess.Popen(
            ["/x/xxbackupd", "--config", "/t/config", "--state", "/t/state", "--socket", "/t/s"]
        )
        until("the service listens", self.connect)

    def connect(self):
        try:
            self.socket = socket.socket(socket.AF_UNIX)
            self.socket.connect("/t/s")
        except OSError:
            return False
        self.file = self.socket.makefile("rw")
        self.call("hello", {"version": 1, "client": "test"})
        return True

    def call(self, name, arguments=None):
        message = {"id": 1, "call": name}
        if arguments is not None:
            message["with"] = arguments
        self.file.write(json.dumps(message) + "\n")
        self.file.flush()
        while True:
            answer = json.loads(self.file.readline())
            if answer.get("line") == "reply":
                assert "error" not in answer, answer
                return answer.get("result")

    def stop(self):
        self.process.terminate()
        self.process.wait()


os.makedirs("/t/files")
os.makedirs("/t/bin")
open("/t/files/a", "w").write("something")
# In the place of the app, beside the tray program.
shutil.copy("/x/xxbackup-tray", "/t/bin")
with open("/t/bin/xxbackup-desktop", "w") as app:
    app.write('#!/bin/sh\necho "opened $*" > /t/opened\n')
os.chmod("/t/bin/xxbackup-desktop", 0o755)
os.environ["XXB_DAEMON_SOCKET"] = "/t/s"
os.environ["XDG_RUNTIME_DIR"] = "/t"

# The program starts before the tray and before the service, as after a login.
tray = subprocess.Popen(["/t/bin/xxbackup-tray", "--user"])
time.sleep(1)
name = dbus.service.BusName("org.kde.StatusNotifierWatcher", bus)
watcher = Watcher(name, "/StatusNotifierWatcher")
until("the icon registers when the tray comes", lambda: items)
assert subprocess.run(["/t/bin/xxbackup-tray"], timeout=10).returncode == 0
assert len(items) == 1, "a second program shows no icon"


def item(what):
    it = bus.get_object(items[-1], "/StatusNotifierItem")
    return it.Get(ITEM, what, dbus_interface=PROPERTIES)


def menu():
    """The labels of the menu, with those that can be clicked by their number."""
    it = bus.get_object(items[-1], str(item("Menu")))
    _, layout = it.GetLayout(0, -1, dbus.Array([], signature="s"), dbus_interface=MENU)
    found = {}

    def walk(node):
        number, properties, children = node
        if "label" in properties:
            found[str(properties["label"])] = int(number)
        for child in children:
            walk(child)

    walk(layout)
    return found


def click(label):
    it = bus.get_object(items[-1], str(item("Menu")))
    it.Event(menu()[label], "clicked", dbus.Int32(0), dbus.UInt32(0), dbus_interface=MENU)


def says(text, status):
    def look():
        return text in str(item("ToolTip")[3]) and str(item("Status")) == status

    return until(f"it says: {text}", look)


says("not running", "NeedsAttention")
warning = bytes(item("IconPixmap")[0][2])
daemon = Daemon()
says("Nothing is backed up yet", "NeedsAttention")
assert "Back up now" not in menu()

daemon.call("create_repository", {"repository": {"name": "disk", "url": "/t/disk"}})
plan = {"name": "my_files", "sources": ["/t/files"], "destination": [{"repository": "disk"}]}
daemon.call("put_plan", plan)
# Nobody tells of a new plan, so it can take a minute.
until("the menu has the plan", lambda: "Back up now" in menu(), 70)
click("Back up now")
says("All backups are good", "Active")
good = bytes(item("IconPixmap")[0][2])
assert len(good) == 22 * 22 * 4 and good != warning

# A plan whose files are gone fails.
shutil.rmtree("/t/files")
click("Back up now")
says("The backup of my_files to disk failed", "NeedsAttention")

click("Open xxbackup")
until("the app opens", lambda: os.path.exists("/t/opened"))
assert open("/t/opened").read() == "opened --user\n"

daemon.stop()
says("not running", "NeedsAttention")
try:
    click("Hide this icon")
except dbus.exceptions.DBusException as error:
    # The program can be gone before it answers.
    assert "NoReply" in error.get_dbus_name(), error
until("the program ends", lambda: tray.poll() is not None)
assert tray.returncode == 0
