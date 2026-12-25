#!/usr/bin/env python3
"""Turns the results of run.sh into Markdown."""
import json
import sys

rows = [json.loads(line) for line in open(f"{sys.argv[1]}/all.jsonl")]
print("```text\n" + open(f"{sys.argv[1]}/versions.txt").read() + "```\n")
steps = {
    "first": "First backup",
    "again": "Nothing changed",
    "changed": "1% of the files changed",
    "restore": "Restore",
    "check": "Read and check all",
}
tools = ["xxbackup", "restic", "borg"]
for corpus in dict.fromkeys(row["corpus"] for row in rows):
    found = {(row["tool"], row["step"]): row for row in rows if row["corpus"] == corpus}
    size = next(iter(row for row in found.values() if row["step"] == "size"))
    print(f"### {corpus}: {size['files']:,} files, {size['bytes'] / 2**30:.2f} GiB\n")
    print("| | " + " | ".join(tools) + " |\n|---|" + "---:|" * len(tools))
    for step, title in steps.items():
        cells = []
        for tool in tools:
            row = found.get((tool, step))
            cells.append(f"{row['median']:.2f} s, {row['memory_kib'] / 1024:.0f} MiB" if row else "")
        print(f"| {title} | " + " | ".join(cells) + " |")
    stored = [f"{found[tool, 'size']['stored'] / 2**30:.2f} GiB" for tool in tools if (tool, "size") in found]
    print("| Repository | " + " | ".join(stored) + " |\n")
