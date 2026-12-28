#!/usr/bin/env python3
"""Check reference-machine evidence against the targets in plan.md §1."""

import argparse
import itertools
import json
import math
from pathlib import Path
import sys

DESKTOPS = ("kde-wayland", "darwin", "win32")
PROFILES = {"4k60": [3840, 2160, 60], "1440p120": [2560, 1440, 120]}


def measurement(value):
    if type(value) not in (float, int) or not math.isfinite(value):
        raise ValueError("expected a finite numeric measurement")
    return value


def failures(report, profile):
    pairs = report["pairs"]
    if not pairs or any(
        trial["stream"] != PROFILES[profile] for pair in pairs for trial in pair.values()
    ):
        yield "missing paired observations at the requested stream size and rate"
    comparisons = report["median_xxv_minus_xv"]
    if measurement(comparisons["receive_to_present_submit_p50_ms"]) > 0:
        yield "added p50 latency"
    if measurement(comparisons["receive_to_present_submit_p95_ms"]) > 0.5:
        yield "more than 0.5 ms added at p95"
    if measurement(comparisons["connect_to_first_frame_ms"]) > 50:
        yield "more than 50 ms added before the first frame"
    for counter, description in (
        ("mailbox_overwrites", "extra viewer mailbox overwrites"),
        ("transport_frames_lost", "extra transport frame losses"),
    ):
        if any(measurement(pair["xxv"][counter]) > measurement(pair["xv"][counter]) for pair in pairs):
            yield description
    launcher = report["launcher"]
    if not 0 < measurement(launcher["startup_to_50_machine_list_ms"]) <= 300:
        yield "the 50-machine list took more than 300 ms"
    rss = launcher.get("idle_launcher_rss_mb")
    if rss is None or not 0 < measurement(rss) <= 150:
        yield "idle memory is missing or exceeds 150 MB"
    manual = report["manual_checks"]
    cpu = manual.get("idle_between_status_updates_cpu_percent")
    if cpu is None or measurement(cpu) != 0:
        yield "zero background CPU between status updates was not measured"
    hz = manual.get("display_hz")
    for name in ("scroll", "resize"):
        sample = manual.get(f"{name}_p95_ms")
        if hz is None or measurement(hz) <= 0 or sample is None or not 0 < measurement(sample) <= 1000 / min(hz, 144):
            yield f"{name} did not measure at the display refresh rate"
    for name in ("keyboard_and_screen_reader", "wcag_aa", "scaling_sharp"):
        if manual.get(name) is not True:
            yield f"{name.replace('_', ' ')} still needs a passing audit"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path, nargs="+")
    args = parser.parse_args()
    required = set(itertools.product(DESKTOPS, PROFILES))
    found = set()
    errors = False
    for path in args.reports:
        try:
            report = json.loads(path.read_text())
            desktop = report["desktop"]
            profile = report["profile"]
            key = (desktop, profile)
            if report.get("fixture") != "real paired host" or key not in required:
                raise ValueError("expected a real KDE Wayland, macOS, or Windows reference report")
            if key in found:
                raise ValueError("duplicate reference desktop and profile")
            found.add(key)
            for issue in failures(report, profile):
                print(f"{desktop} {profile}: {issue}", file=sys.stderr)
                errors = True
        except (OSError, ValueError, KeyError, TypeError) as error:
            print(f"{path.name}: {error}", file=sys.stderr)
            errors = True
    for desktop, profile in sorted(required - found):
        print(f"Missing report for {desktop} {profile}", file=sys.stderr)
    return int(errors or found != required)


if __name__ == "__main__":
    raise SystemExit(main())
