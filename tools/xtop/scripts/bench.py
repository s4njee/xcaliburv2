#!/usr/bin/env python3
"""What xtop costs, beside btop if it is installed, and how fast it answers a key.

  bench.py XTOP                      a minute of each monitor, side by side
  bench.py XTOP --keys MANY          also key to redraw, with the many_processes example
  bench.py XTOP --minutes 30         a soak: does its memory keep growing?

Each program runs in a terminal of its own of 120 x 40, sampling every second. CPU is the time
the system charged it, as a share of one core. Build with --release first.
"""
import argparse, fcntl, os, pty, select, shutil, signal, statistics, struct, subprocess, sys
import tempfile, termios, threading, time


class Screen:
    def __init__(self, command, env=None):
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        env = {**os.environ, "TERM": "xterm-256color", "COLORTERM": "truecolor", **(env or {})}
        self.child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, env=env,
                                      start_new_session=True)
        os.close(slave)

    def read(self, seconds):
        """Whether anything was drawn within that time."""
        if not select.select([self.master], [], [], seconds)[0]:
            return False
        try:
            return bool(os.read(self.master, 1 << 20))
        except OSError:
            return False

    def settle(self, quiet=0.15, most=5):
        end = time.monotonic() + most
        while time.monotonic() < end and self.read(quiet):
            pass

    def usage(self):
        """Seconds of CPU and MiB of memory so far."""
        said = subprocess.run(["ps", "-o", "time=,rss=", "-p", str(self.child.pid)],
                              capture_output=True, text=True).stdout.split()
        if len(said) != 2:
            sys.exit("a program ended early")
        if os.path.exists("/proc/self/stat"):  # ps on Linux knows only whole seconds
            with open(f"/proc/{self.child.pid}/stat") as stat:
                fields = stat.read().rsplit(")", 1)[1].split()
            seconds = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
        else:
            seconds = 0.0
            for part in said[0].replace("-", ":").split(":"):
                seconds = seconds * 60 + float(part)
        return seconds, int(said[1]) / 1024

    def close(self):
        self.child.send_signal(signal.SIGTERM)
        try:
            self.child.wait(5)
        except subprocess.TimeoutExpired:
            self.child.kill()
        os.close(self.master)


def watch(name, command, env, minutes, results):
    screen = Screen(command, env)
    end = time.monotonic() + 8  # starting up is not what is measured
    while time.monotonic() < end:
        screen.read(0.2)
    began, (cpu, first) = time.monotonic(), screen.usage()
    memory, next_look = [first], began + 5
    while time.monotonic() - began < minutes * 60:
        screen.read(0.2)
        if time.monotonic() >= next_look:
            memory.append(screen.usage()[1])
            next_look += 5
    used = screen.usage()[0] - cpu
    took = time.monotonic() - began
    screen.close()
    third = max(1, len(memory) // 3)
    results[name] = (used / took * 100, max(memory), statistics.mean(memory[:third]),
                     statistics.mean(memory[-third:]))


def keys(command):
    screen = Screen(command)
    screen.settle(1)
    for what, typed in (("move", ["j"] * 40), ("page", ["\x1b[6~"] * 20),
                        ("sort", ["m", "d", "c", "r"] * 6), ("tree", ["v"] * 10),
                        ("filter", ["/"] + list("cargo") + ["\x7f"] * 5 + ["\r"])):
        times = []
        for key in typed:
            began = time.monotonic()
            os.write(screen.master, key.encode())
            if screen.read(3):
                times.append((time.monotonic() - began) * 1000)
            screen.settle(0.05)
        times.sort()
        print(f"  {what:<8} p50 {times[len(times) // 2]:6.1f} ms   "
              f"p95 {times[int(len(times) * 0.95)]:6.1f} ms   ({len(times)} keys)")
    screen.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("xtop")
    parser.add_argument("--keys", metavar="MANY", help="the many_processes example")
    parser.add_argument("--minutes", type=float, default=0.75)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as home:
        # Neither finds the settings of whoever runs this.
        os.makedirs(f"{home}/btop")
        with open(f"{home}/btop/btop.conf", "w") as conf:
            conf.write("update_ms = 1000\n")
        env = {"XDG_CONFIG_HOME": home}
        programs = {"xtop": [args.xtop, "--interval", "1"]}
        if btop := shutil.which("btop"):
            programs["btop"] = [btop]
        count = len(subprocess.run(["ps", "-axo", "pid="], capture_output=True).stdout.split())
        load = os.getloadavg()[0]
        print(f"{os.uname().sysname} {os.uname().machine}, {os.cpu_count()} CPUs at load "
              f"{load:.0f}, {count} processes, {args.minutes:g} min")
        results, threads = {}, []
        for name, command in programs.items():
            job = threading.Thread(target=watch, args=(name, command, env, args.minutes, results))
            job.start()
            threads.append(job)
        for job in threads:
            job.join()
        for name, (cpu, peak, first, last) in results.items():
            print(f"  {name:<8} {cpu:5.2f}% of a core   {peak:5.0f} MiB at most   "
                  f"{first:.1f} MiB at first, {last:.1f} MiB at last")
    if args.keys:
        print("Key to redraw:")
        keys([args.keys])


if __name__ == "__main__":
    main()
