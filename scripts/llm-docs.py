#!/usr/bin/env python3
"""Check docs/llm, the pages for language models, and write what is made from them (backlog-LLM.md).

  llm-docs.py                 check the pages; needs nothing built
  llm-docs.py --write         write llms.txt, docs/llm/all.md and docs/llm/SKILL.md, then check
  llm-docs.py --run BIN_DIR   also run every example with the tools in BIN_DIR. A page about a tool that isn't
                              there is left out, unless it is named: --run BIN_DIR xc

Examples are the ```console blocks. A line that starts with "$ " is a command, and the lines after it are
its whole output, stdout and stderr together. A line that starts with "> " continues the command. "..."
stands for any text in a line, or, alone on a line, for any lines. A command must exit with 0, or with N
when it ends in "# exits N". Each page has an empty folder and home of its own, with FIXTURE's files, no
terminal and no input, and an ssh that always fails.
Commands in ```sh blocks need other machines or a person: only their options are checked.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PAGES = ROOT / "docs/llm"
COMBINED = PAGES / "all.md"
LLMS_TXT = ROOT / "llms.txt"
# With this file, the folder docs/llm is a skill (agentskills.io): the pages are its references.
SKILL = PAGES / "SKILL.md"
GENERATED = {COMBINED.name, SKILL.name}
SKILL_DESCRIPTION = (
    "How to use the xcalibur command-line tools: xs (copy, sync, mirror, back up and download, like rsync), "
    "xc and xct (tar, ZIP and 7z archives), xq (queue commands and run them in the background), xt (run at a "
    "time, repeat, watch files), xon (one command on several machines), xd and xdis (batches of files, images "
    "and video over several machines), xsum (hashes, manifests, compare trees), xdu (disk usage), xsend and "
    "xrecv, xsh, xv, xtop, xnet (traffic, link speed), xxbackup, xxplorer. Use it when the user names one of these tools or xcalibur, when "
    "a script calls one, or when they are installed (`command -v xs xc xq xon`) and the task is to sync or back "
    "up folders, make or unpack an archive, queue or schedule a long job, or run something on other machines. "
    "Not for writing code that only mentions such a task, nor where the user asks for another tool by name."
)
INDEX_WORDS, PAGE_WORDS = 1000, 1200

# The order of the combined file; other pages follow by name.
ORDER = ["index", "which-tool", "safety", "results", "no-terminal", "recipes", "coming-from", "hosts"]

# Tools that a page may name, beside those with a page in man/, and where their options are written down.
OPTION_SOURCES = {
    # The man pages of `xdis run` leave out its two kinds of run, comics-avif and command.
    "xdis": ["man/xdis.1", "man/xdis-run.1", "man/xdis-clean.1", "man/xdis-av1.1", "tools/xdis/README.md"],
    "xs": ["man/xs.1", "xs/docs/features.md", "xs/docs/commands.md"],
    "xsh": ["tools/xsh/README.md"],
    # The man pages of `xdis2 job` and `xdis2 fleet` leave out the options of their own subcommands.
    "xdis2": ["tools/xdis2/docs/reference/commands.md"],
    "xxdu": ["xxplorer/docs/man/xxdu.1"],
    "xximg": ["xxplorer/docs/man/xximg.1"],
    "xv": ["tools/xv/README.md"],
    "xcalibur": ["docs/portable.md"],
}
# xct and xd pass on the options of tar and fd, which their man pages do not list in full.
UNCHECKED = {"xct", "xd"}
# Programs in man/ that are not a tool of their own to choose.
NOT_LISTED = {"xrecv"}
DESKTOP = ["xxplorer", "xxtract", "xview"]

FIXTURE = {
    "project/README.md": "# Demo\nA small project.\n",
    "project/src/main.rs": "fn main() {}\n",
    "project/src/lib.rs": "pub fn one() -> u8 { 1 }\n",
}

# This machine, and one that the examples' ssh can't reach.
HOSTS = """[[host]]
name = "laptop"
groups = ["lan"]

[[host]]
name = "alpha"
ssh = "alpha"
groups = ["lan"]
"""

problems = []


def problem(where, text):
    problems.append(f"{where}: {text}")


def tool_names():
    names = {p.name[:-2].split("-")[0] for p in (ROOT / "man").glob("*.1")}
    return names | set(OPTION_SOURCES) | set(DESKTOP)


def words(text):
    return len(re.findall(r"\S*\w\S*", text))


# ---- options -----------------------------------------------------------------------------------

def options_in(paths):
    text = "".join((ROOT / p).read_text() for p in paths).replace("\\-", "-")
    text = re.sub(r"\\f[BIRP]", " ", text)
    # Every tool has --help, and every tool with a page has --help-llm.
    return {"--help", "--help-llm"} | set(re.findall(r"(?<![\w-])--[a-z0-9][\w-]*", text)), set(re.findall(r"(?<![\w-])-(\w)(?!\w)", text))


def sources(tool, sub):
    own = f"man/{tool}-{sub}.1"
    if tool in OPTION_SOURCES:
        return OPTION_SOURCES[tool] + ([own] if sub and (ROOT / own).exists() else [])
    if sub and (ROOT / own).exists():
        return [own, f"man/{tool}.1"]
    # `xq COMMAND` is `xq add COMMAND`.
    return [f"man/{tool}.1"] + (["man/xq-add.1"] if tool == "xq" else [])


ALIASES = {"xc": {"c": "create", "x": "extract", "l": "list", "ls": "list", "i": "info", "t": "test"}}


def check_command(where, command, tools):
    """Every option of a command that starts with one of the suite's tools must exist."""
    for part in re.split(r"\|\||&&|[|;]", command.split(" #")[0]):
        tokens = part.split()
        while tokens and ("=" in tokens[0] and not tokens[0].startswith("-") or tokens[0] == "$"):
            tokens.pop(0)
        if not tokens or tokens[0] not in tools or tokens[0] in UNCHECKED or tokens[0] in DESKTOP:
            continue
        tool, rest = tokens[0], tokens[1:]
        sub = rest[0] if rest and not rest[0].startswith("-") else ""
        sub = ALIASES.get(tool, {}).get(sub, sub)
        long, short = options_in(sources(tool, sub))
        known_sub = (ROOT / f"man/{tool}-{sub}.1").exists()
        for i, token in enumerate(rest):
            if token == "--" or (tool == "xq" and not token.startswith("-") and not (i == 0 and known_sub)):
                break  # What follows is another program's.
            token = token.strip("`'\",.)")
            if token.startswith("--"):
                name = token.split("=")[0].split("[")[0]
                if name not in long and not (name.startswith("--no-") and "--" + name[5:] in long):
                    problem(where, f"{tool} {sub} has no option {name}".replace("  ", " "))
            elif re.fullmatch(r"-[A-Za-z]\w*(=.*)?", token) and token[1] not in short:
                problem(where, f"{tool} {sub} has no option {token[:2]}".replace("  ", " "))


# ---- pages -------------------------------------------------------------------------------------

def blocks(text):
    """(language, first line number, lines) of each fenced block."""
    out, current = [], None
    for number, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("```"):
            if current is None:
                # A block inside a list is indented.
                indent = len(line) - len(line.lstrip())
                current = (line.strip()[3:], number + 1, [])
            else:
                out.append(current)
                current = None
        elif current is not None:
            current[2].append(line[indent:] if not line[:indent].strip() else line)
    return out


def without_blocks(text):
    return re.sub(r"^ *```.*?^ *```$", "", text, flags=re.M | re.S)


def check_page(path, tools):
    text, name = path.read_text(), path.relative_to(ROOT)
    limit = INDEX_WORDS if path.stem == "index" else PAGE_WORDS
    if words(text) > limit:
        problem(name, f"{words(text)} words, over the limit of {limit}")
    if not text.startswith("# "):
        problem(name, "does not start with a title")
    for target in re.findall(r"\]\(([^)#\s]+)(?:#[^)]*)?\)", without_blocks(text)):
        if "://" not in target and not (path.parent / target).exists():
            problem(name, f"broken link {target}")
    for language, first, lines in blocks(text):
        if language not in ("console", "sh", "json", "toml", "text"):
            problem(f"{name}:{first}", f"block of unknown kind {language!r}")
        for offset, line in enumerate(lines):
            if language == "sh" or (language == "console" and line.startswith("$ ")):
                check_command(f"{name}:{first + offset}", line, tools)
    for number, line in enumerate(text.splitlines(), 1):
        for span in re.findall(r"`([^`]+)`", line):
            check_command(f"{name}:{number}", span, tools)


def check_index(tools):
    text = (PAGES / "index.md").read_text()
    for tool in sorted(tools - NOT_LISTED):
        if f"`{tool}`" not in text:
            problem("docs/llm/index.md", f"does not list {tool}")
    for page in PAGES.glob("*.md"):
        if page.name not in {"index.md", *GENERATED} and f"]({page.name})" not in text:
            problem("docs/llm/index.md", f"does not link to {page.name}")


NUMBER_WORDS = {"zero": "0", "one": "1", "two": "2"}


def check_exit_codes():
    """The codes in results.md's table are those in each man page's EXIT STATUS."""
    for line in (PAGES / "results.md").read_text().splitlines():
        row = re.match(r"\| `(\w+)` \| (.*) \|$", line)
        if not row or not (ROOT / f"man/{row[1]}.1").exists():
            continue
        man = (ROOT / f"man/{row[1]}.1").read_text().replace("\\-", "-")
        section = re.search(r'^\.SH "?EXIT STATUS"?$(.*?)(?=^\.SH|\Z)', man, re.M | re.S)
        if not section:
            continue
        body = re.sub(r"\\f[BIRP]|\\\(aq", " ", section[1])
        body = re.sub(r"\b(zero|one|two)\b", lambda m: NUMBER_WORDS[m[0].lower()], body, flags=re.I) \
            if row[1] == "xct" else body
        wanted = set(re.findall(r"(?<![\w.])\d+(?![\w])", body)) - {"0"}
        shown = set(re.findall(r"\*\*(\d+)\*\*", row[2])) - {"0"}
        for code in sorted(wanted - shown, key=int):
            problem("docs/llm/results.md", f"{row[1]}: exit code {code} of the man page is missing")
        for code in sorted(shown - wanted, key=int):
            problem("docs/llm/results.md", f"{row[1]}: exit code {code} is not in the man page")


# ---- generated files ---------------------------------------------------------------------------

def page_order():
    names = sorted(p.stem for p in PAGES.glob("*.md") if p.name not in GENERATED)
    return [n for n in ORDER if n in names] + [n for n in names if n not in ORDER]


def generated():
    note = "<!-- Written by scripts/llm-docs.py from the pages in docs/llm. Edit those. -->\n\n"
    index = (PAGES / "index.md").read_text()
    combined = [note]
    for name in page_order():
        text = (PAGES / f"{name}.md").read_text()
        # Links between the pages become links inside the file.
        for other in page_order():
            title = (PAGES / f"{other}.md").read_text().splitlines()[0][2:]
            anchor = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
            text = re.sub(rf"\]\({re.escape(other)}\.md(?:#[^)]*)?\)", f"](#{anchor})", text)
        combined.append(text.rstrip() + "\n\n")
    llms = re.sub(r"\]\((?!https?://|#)([^)]+)\)",
                  lambda m: "](" + os.path.relpath(PAGES / m[1], ROOT) + ")", index)
    llms = llms.rstrip() + "\n\nEverything in one file: [docs/llm/all.md](docs/llm/all.md)\n"
    skill = (f"---\nname: xcalibur\ndescription: {json.dumps(SKILL_DESCRIPTION)}\n---\n\n" + note + index.rstrip() +
             "\n\nLinks that lead out of this folder are to files of the repository: "
             "<https://github.com/s4njee/xcaliburv2>.\n")
    return {COMBINED: "".join(combined).rstrip() + "\n", LLMS_TXT: llms, SKILL: skill}


# ---- examples ----------------------------------------------------------------------------------

def matches(expected, actual):
    pattern = []
    for line in expected:
        if line.strip() == "...":
            pattern.append(r"(?:.*\n)*")
        else:
            pattern.append(".*".join(re.escape(piece) for piece in line.split("...")) + r"\n")
    return re.fullmatch("".join(pattern), actual) is not None


def run_page(path, bin_dir):
    commands = []
    for language, first, lines in blocks(path.read_text()):
        if language != "console":
            continue
        for offset, line in enumerate(lines):
            if line.startswith("$ "):
                commands.append((first + offset, line[2:], []))
            elif line.startswith("> ") and commands and not commands[-1][2]:
                number, command, output = commands.pop()
                commands.append((number, f"{command}\n{line[2:]}", output))
            elif commands:
                commands[-1][2].append(line)
    if not commands:
        return 0
    base = Path(tempfile.mkdtemp(prefix="xl", dir=os.environ.get("TMPDIR")))
    try:
        work, home, shims = base / "w", base / "h", base / "b"
        for folder in (work, home, shims, base / "r"):
            folder.mkdir()
        (base / "r").chmod(0o700)
        (base / "hosts.toml").write_text(HOSTS)
        (shims / "ssh").write_text("#!/bin/sh\necho 'ssh: examples have no network' >&2\nexit 255\n")
        (shims / "ssh").chmod(0o755)
        for name, text in FIXTURE.items():
            (work / name).parent.mkdir(parents=True, exist_ok=True)
            (work / name).write_text(text)
        env = {
            "PATH": f"{shims}:{bin_dir}:/usr/bin:/bin", "HOME": str(home), "TMPDIR": str(base), "TZ": "UTC",
            "LANG": "en_US.UTF-8" if sys.platform == "darwin" else "C.UTF-8", "USER": "me",
            "XDG_RUNTIME_DIR": str(base / "r"), "XCAL_HOSTS": str(base / "hosts.toml"),
            "XCAL_XQ_DIR": str(base / "q"),
        }
        for line, command, expected in commands:
            where = f"{path.relative_to(ROOT)}:{line}"
            wanted = re.search(r"# exits (\d+)", command)
            wanted = int(wanted[1]) if wanted else 0
            try:
                done = subprocess.run(["/bin/bash", "-c", command], cwd=work, env=env, stdin=subprocess.DEVNULL,
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
            except subprocess.TimeoutExpired:
                problem(where, f"`{command}` did not end within 60 seconds")
                continue
            output = done.stdout.decode(errors="replace")
            # macOS's temporary folder is a link; a tool may print either name.
            output = output.replace(str(work.resolve()), "/work").replace(str(work), "/work")
            if output and not output.endswith("\n"):
                output += "\n"
            if done.returncode != wanted:
                problem(where, f"`{command}` exited with {done.returncode}, not {wanted}\n{output}")
            elif not matches(expected, output):
                shown = "\n".join(expected)
                problem(where, f"`{command}` printed\n{output}not\n{shown}")
        if (base / "q").exists() and (bin_dir / "xq").exists():
            for last in (["kill", "--all"], ["shutdown"]):
                subprocess.run([bin_dir / "xq", *last], env=env, stdin=subprocess.DEVNULL, capture_output=True,
                               timeout=60)
    finally:
        shutil.rmtree(base, ignore_errors=True)
    return len(commands)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--write", action="store_true", help="write the generated files")
    parser.add_argument("--run", metavar="BIN_DIR", type=Path, help="run the examples with these tools")
    parser.add_argument("pages", nargs="*", help="only run these pages' examples, such as xc")
    args = parser.parse_args()
    tools = tool_names()
    for path, text in generated().items():
        if args.write:
            path.write_text(text)
        elif not path.exists() or path.read_text() != text:
            problem(path.relative_to(ROOT), "is out of date: run scripts/llm-docs.py --write")
    pages = [PAGES / f"{name}.md" for name in page_order()]
    for page in pages:
        check_page(page, tools)
    check_index(tools)
    if len(SKILL_DESCRIPTION) > 1024:
        problem("docs/llm/SKILL.md", f"the description has {len(SKILL_DESCRIPTION)} characters, over the limit of 1024")
    check_exit_codes()
    ran = 0
    if args.run:
        # The pages share nothing, so they run side by side.
        chosen = [page for page in pages if page.stem in args.pages] if args.pages else pages
        if unknown := set(args.pages) - {page.stem for page in pages}:
            parser.error(f"no such page: {', '.join(sorted(unknown))}")
        absent = [page for page in chosen if page.stem in tools and not (args.run / page.stem).exists()]
        if absent and not args.pages:
            print("not run, because the tool isn't there: " + ", ".join(page.stem for page in absent))
            chosen = [page for page in chosen if page not in absent]
        with ThreadPoolExecutor(4) as pool:
            ran = sum(pool.map(lambda page: run_page(page, args.run.resolve()), chosen))
    for text in problems:
        print(text, file=sys.stderr)
    print(f"{len(pages)} pages, {ran} examples run, {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
