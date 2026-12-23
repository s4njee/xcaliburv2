#!/usr/bin/env python3
"""Flag regressions greater than 10 percent in two matching xv bench reports."""

import argparse
import json
import math
import sys


def metrics(report):
    for name, direction in [
        ("fps", -1),
        ("frame_gaps_over_two_frames", 1),
        ("decode_errors", 1),
        ("encoded_bitrate_mbps", 1),
        ("loopback_cpu_pct_of_one_core", 1),
    ]:
        if report.get(name) is not None:
            yield name, report[name], direction

    groups = {
        "frame_time_ms": report["frame_time_ms"],
        **report["frame_stages_ms"],
    }
    for kind in ("relative_mouse", "controller", "key", "mouse_click"):
        if kind in report:
            probe = report[kind]["input_to_decoded_marker"]
            if probe["sent"]:
                yield kind + ".probe_success", probe["received"] / probe["sent"], -1
            groups[kind] = probe["latency_ms"]
    for name, percentiles in groups.items():
        if percentiles is not None:
            for percentile in ("p50", "p95", "p99"):
                yield f"{name}.{percentile}", percentiles[percentile], 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=argparse.FileType())
    parser.add_argument("after", type=argparse.FileType())
    args = parser.parse_args()

    try:
        before = json.load(args.before)
        after = json.load(args.after)
        for key in ("scenario", "path", "video", "seconds", "endpoint"):
            if before[key] != after[key]:
                raise ValueError(f"reports differ in {key}")
        before_values = {name: (value, direction) for name, value, direction in metrics(before)}
        after_values = {name: value for name, value, _ in metrics(after)}
        if before_values.keys() != after_values.keys():
            raise ValueError("reports have different available measurements")
        regressions = []
        for name, (baseline, direction) in before_values.items():
            current = after_values[name]
            if any(not math.isfinite(value) or value < 0 for value in (baseline, current)):
                raise ValueError(f"invalid measurement for {name}")
            change = (current - baseline) * direction
            threshold = baseline * 0.10
            if change > threshold and not math.isclose(change, threshold):
                regressions.append(f"{name}: {baseline:.3f} -> {current:.3f}")
    except (ValueError, TypeError, KeyError) as error:
        print(f"compare-bench: {error}", file=sys.stderr)
        return 2

    for regression in regressions:
        print(regression)
    if not regressions:
        print("No regressions over 10 percent.")
    return int(bool(regressions))


if __name__ == "__main__":
    sys.exit(main())
