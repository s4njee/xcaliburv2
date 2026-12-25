#!/usr/bin/env python3
"""The tables in docs/differences.md, from what the comparison tests know of and leave out: KNOWN
in difffuzz.py and in options_test.py (Q-13).

    differences.py            fail when the page is out of date
    differences.py --write    bring it up to date
"""

import pathlib
import sys

import difffuzz
import options_test

PAGE = pathlib.Path(__file__).resolve().parent.parent / "docs/differences.md"


def table(head, rows):
    lines = ["| %s | What differs |" % head, "|---|---|"]
    for name, why in rows:
        why = why[0].upper() + why[1:] if not why.startswith(("rsync", "xs")) else why
        lines.append("| %s | %s |" % (name.replace("|", "\\|"), why.replace("|", "\\|")))
    return "\n".join(lines)


def options():
    rows, last = [], ""
    for vector, why in options_test.KNOWN.items():
        last = last if why == "the same" else why
        rows.append(("`%s`" % " ".join(vector), last))
    return rows


def main():
    page = PAGE.read_text()
    new = page
    for mark, text in (("combinations", table("Combination", [entry[1:] for entry in difffuzz.KNOWN])), ("options", table("Option", options()))):
        start, end = "<!-- %s, from differences.py -->\n" % mark, "\n<!-- end of %s -->" % mark
        before, rest = new.split(start)
        new = before + start + text + end + rest.split(end)[1]
    if new == page:
        return 0
    if "--write" not in sys.argv[1:]:
        print("%s is out of date: run xs/tests/differences.py --write" % PAGE)
        return 1
    PAGE.write_text(new)
    return 0


if __name__ == "__main__":
    sys.exit(main())
