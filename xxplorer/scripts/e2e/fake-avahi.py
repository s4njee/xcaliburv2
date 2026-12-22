#!/usr/bin/env python3
"""A stand-in for Avahi's D-Bus API on a private bus, for the network browser's checks (N13).

Serves org.freedesktop.Avahi on the bus in DBUS_SESSION_BUS_ADDRESS (the app is pointed at it
with DBUS_SYSTEM_BUS_ADDRESS): ServiceBrowserPrepare/New, the browsers' Start and their
ItemNew/ItemRemove signals, and ResolveService. What it announces is a JSON file:

    [{"name": "NASBOX", "type": "_smb._tcp", "host": "nasbox.local", "address": "127.0.0.1",
      "port": 445, "txt": ["path=/srv"], "flags": 0, "delay": 0, "remove_when": "/path"}]

"delay" holds a resolve's answer back that many seconds (a slow host); "remove_when" sends
ItemRemove once that file exists; flags 8 marks this machine's own services.

    fake-avahi.py SERVICES.json
"""

import json
import os
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """
<node>
  <interface name="org.freedesktop.Avahi.Server">
    <method name="GetVersionString"><arg type="s" direction="out"/></method>
    <method name="ServiceBrowserNew">
      <arg type="i"/><arg type="i"/><arg type="s"/><arg type="s"/><arg type="u"/>
      <arg type="o" direction="out"/>
    </method>
    <method name="ResolveService">
      <arg type="i"/><arg type="i"/><arg type="s"/><arg type="s"/><arg type="s"/>
      <arg type="i"/><arg type="u"/>
      <arg type="i" direction="out"/><arg type="i" direction="out"/>
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
      <arg type="i" direction="out"/><arg type="s" direction="out"/>
      <arg type="q" direction="out"/><arg type="aay" direction="out"/>
      <arg type="u" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.Avahi.Server2">
    <method name="ServiceBrowserPrepare">
      <arg type="i"/><arg type="i"/><arg type="s"/><arg type="s"/><arg type="u"/>
      <arg type="o" direction="out"/>
    </method>
  </interface>
</node>
"""

BROWSER_XML = """
<node>
  <interface name="org.freedesktop.Avahi.ServiceBrowser">
    <method name="Start"/>
    <method name="Free"/>
    <signal name="ItemNew">
      <arg type="i"/><arg type="i"/><arg type="s"/><arg type="s"/><arg type="s"/><arg type="u"/>
    </signal>
    <signal name="ItemRemove">
      <arg type="i"/><arg type="i"/><arg type="s"/><arg type="s"/><arg type="s"/><arg type="u"/>
    </signal>
    <signal name="AllForNow"/>
  </interface>
</node>
"""

BROWSER = "org.freedesktop.Avahi.ServiceBrowser"
services = json.load(open(sys.argv[1]))
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
browser_info = Gio.DBusNodeInfo.new_for_xml(BROWSER_XML).interfaces[0]
browsers = {}  # path -> (kind, client)
removed = set()


def item(service, signal, path, client):
    bus.emit_signal(
        client,
        path,
        BROWSER,
        signal,
        GLib.Variant(
            "(iisssu)",
            (2, 0, service["name"], service["type"], "local", service.get("flags", 0)),
        ),
    )


def start(path):
    kind, client = browsers[path]
    for service in services:
        if service["type"] == kind and service["name"] not in removed:
            item(service, "ItemNew", path, client)
    bus.emit_signal(client, path, BROWSER, "AllForNow", None)


def watch_removals():
    for service in services:
        when = service.get("remove_when")
        if when and service["name"] not in removed and os.path.exists(when):
            removed.add(service["name"])
            for path, (kind, client) in browsers.items():
                if kind == service["type"]:
                    item(service, "ItemRemove", path, client)
    return True


def on_browser_call(conn, sender, path, iface, method, params, invocation):
    if method == "Start":
        invocation.return_value(None)
        GLib.idle_add(lambda: start(path) and False)
    else:
        invocation.return_value(None)


def new_browser(kind, sender, prepared):
    path = f"/Client1/ServiceBrowser{len(browsers) + 1}"
    browsers[path] = (kind, sender)
    bus.register_object(path, browser_info, on_browser_call, None, None)
    if not prepared:
        GLib.idle_add(lambda: start(path) and False)
    return path


def on_call(conn, sender, path, iface, method, params, invocation):
    args = params.unpack()
    if method == "GetVersionString":
        invocation.return_value(GLib.Variant("(s)", ("avahi 0.8 (stand-in)",)))
    elif method in ("ServiceBrowserPrepare", "ServiceBrowserNew"):
        kind = args[2]
        path = new_browser(kind, sender, method == "ServiceBrowserPrepare")
        invocation.return_value(GLib.Variant("(o)", (path,)))
    elif method == "ResolveService":
        interface, protocol, name, kind, domain = args[:5]
        found = [s for s in services if s["name"] == name and s["type"] == kind]
        if not found:
            invocation.return_dbus_error("org.freedesktop.Avahi.TimeoutError", "Timeout reached")
            return
        s = found[0]
        reply = GLib.Variant(
            "(iissssisqaayu)",
            (
                interface,
                protocol,
                name,
                kind,
                domain,
                s.get("host", name.lower() + ".local"),
                0,
                s.get("address", "127.0.0.1"),
                s.get("port", 0),
                [t.encode() for t in s.get("txt", [])],
                0,
            ),
        )
        delay = s.get("delay", 0)
        if delay:
            GLib.timeout_add_seconds(delay, lambda: invocation.return_value(reply) and False)
        else:
            invocation.return_value(reply)


node = Gio.DBusNodeInfo.new_for_xml(XML)
for interface in node.interfaces:
    bus.register_object("/", interface, on_call, None, None)
Gio.bus_own_name_on_connection(bus, "org.freedesktop.Avahi", Gio.BusNameOwnerFlags.NONE, None, None)
GLib.timeout_add(200, watch_removals)
GLib.MainLoop().run()
