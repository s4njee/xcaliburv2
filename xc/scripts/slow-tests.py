#!/usr/bin/env python3
"""List the tests that took longest, as a Markdown table, from nextest's JUnit report.

    xc/scripts/slow-tests.py target/nextest/default/junit.xml [SECONDS]

Tests of more than 5 seconds, or SECONDS, are in the table, the slowest first. The times that
xc-core's tests/interaction_budgets.rs measured follow in a second one, the nearest to its limit first.
"""
import re
import sys
import xml.etree.ElementTree as ElementTree


def main() -> int:
    if len(sys.argv) not in (2, 3):
        print(__doc__, file=sys.stderr)
        return 2
    limit = float(sys.argv[2]) if len(sys.argv) == 3 else 5.0
    root = ElementTree.parse(sys.argv[1]).getroot()
    tests = [
        (float(case.get("time", 0)), suite.get("name", ""), case.get("name", ""))
        for suite in root.iter("testsuite")
        for case in suite.iter("testcase")
    ]
    if not tests:
        print("slow-tests.py: the report has no tests", file=sys.stderr)
        return 1
    slow = sorted((test for test in tests if test[0] > limit), reverse=True)
    print(f"### Slow tests\n\n{len(slow)} of {len(tests)} tests took more than {limit:g} s.")
    if slow:
        print("\n| Seconds | Test |\n|---:|---|")
        for seconds, suite, name in slow:
            print(f"| {seconds:.1f} | `{suite} {name}` |")
    waits = [
        (float(took) / float(limit), what, took, limit)
        for output in root.iter("system-out")
        for what, took, limit in re.findall(
            r"^(.+): ([\d.]+) ms of ([\d.]+)$", output.text or "", re.MULTILINE
        )
    ]
    if waits:
        print("\n### Waits while browsing\n\n| Of the limit | ms | Limit | Step |\n|---:|---:|---:|---|")
        for share, what, took, limit in sorted(waits, reverse=True):
            print(f"| {share:.0%} | {took} | {limit} | {what} |")
    return 0


sys.exit(main())
