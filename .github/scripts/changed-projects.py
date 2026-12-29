#!/usr/bin/env python3
"""Pick the projects CI must check for a range of commits (xcalibur plan.md, MONO-4).

A project is checked when a file in its folder changed, or when it depends (through a
path dependency, directly or not) on a crate in a project that changed. A change to a
workspace-wide file checks everything. Prints a JSON list of matrix entries.

Usage: changed-projects.py BASE_SHA [HEAD_SHA]   (an empty or all-zero BASE checks everything)
CI_PROJECTS, a comma-separated list, overrides the range (a manual run of the workflow).
"""
import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# Per-project CI settings. `deny` makes clippy warnings fail the job, as each project's own CI
# did before the monorepo; projects that had no CI start with warnings allowed. `fmt` checks
# formatting; xdis was never rustfmt-clean, and reformatting it would conflict with its open
# branches (docs/migration.md), so it is checked once those land.
PROJECTS = {
    # The suite's shared crates (crates/common): x-config, x-hosts, x-term, x-time. Every tool that uses one is checked
    # when it changes, through the path dependencies below.
    "crates": {"run": None, "deny": True, "fmt": True, "apt": "base"},
    # The GUI kit (crates/gui): Blackbird. Its own job, for GPUI's system libraries.
    "crates/gui": {"run": None, "deny": True, "fmt": True, "apt": "gui"},
    # The multicall binary (CONTRACT-3, docs/portable.md): built with its feature, so every
    # tool's change checks that they still fit in one binary.
    "crates/xcalibur": {"run": "-p xcalibur --features multicall --bin xcalibur", "deny": True, "fmt": True,
                        "apt": "multicall", "features": "--features multicall"},
    "xc": {"run": "-p xc-cli --bin xc", "deny": True, "fmt": True, "apt": "archive"},
    "tools/xdis": {"run": "-p xdis --bin xdis", "deny": False, "fmt": False, "apt": "xs"},
    "tools/xdis2": {"run": "-p xdis-cli --bin xdis2", "deny": True, "fmt": True, "apt": "xs"},
    "tools/xdu": {"run": "-p xdu --bin xdu", "deny": True, "fmt": True, "apt": "multicall"},
    "tools/xnet": {"run": "-p xnet --bin xnet", "deny": True, "fmt": True, "apt": "base"},
    "tools/xon": {"run": "-p xon --bin xon", "deny": True, "fmt": True, "apt": "multicall"},
    "tools/xq": {"run": "-p xq --bin xq", "deny": True, "fmt": True, "apt": "base"},
    "xs": {"run": "-p xs --bin xs", "deny": False, "fmt": True, "apt": "xs"},
    "tools/xsend": {"run": "-p xsend --bin xsend", "deny": True, "fmt": True, "apt": "xs"},
    "tools/xsh": {"run": "-p xsh --bin xsh", "deny": True, "fmt": True, "apt": "xs"},
    "tools/xsum": {"run": "-p xsum --bin xsum", "deny": True, "fmt": True, "apt": "base"},
    "tools/xt": {"run": "-p xt --bin xt", "deny": True, "fmt": True, "apt": "base"},
    "tools/xtop": {"run": "-p xtop", "deny": True, "fmt": True, "apt": "base"},
    "tools/xv": {"run": "-p xv --bin xv", "deny": True, "fmt": True, "apt": "xv"},
    "apps/xxbackup": {"run": None, "deny": True, "fmt": True, "apt": "gui"},
    "apps/xview": {"run": None, "deny": True, "fmt": True, "apt": "gui"},
    "xxplorer": {"run": None, "deny": False, "fmt": True, "apt": "gui"},
    "apps/xxtract": {"run": None, "deny": True, "fmt": True, "apt": "gui"},
    "apps/xxv": {"run": "-p xxv --bin xxv", "deny": True, "fmt": True, "apt": "gui"},
}
# The generated man pages and completions (plan.md CONTRACT-2): each of these projects' tests
# checks its own against its command line, so a change there checks them all.
DOCS_FOLDERS = ("man/", "completions/")
DOCS_PROJECTS = ("xc", "xs", "tools/xdis", "tools/xdis2", "tools/xdu", "tools/xnet", "tools/xon", "tools/xq",
                 "tools/xsend", "tools/xsum", "tools/xt", "tools/xtop", "apps/xxbackup")
# The pages for language models and their checker. Their examples run with the multicall binary, which has
# every tool that they use.
LLM_PAGES = ("docs/llm/", "llms.txt", "scripts/llm-docs.py")
# These tools aren't in the combined program, so their own project runs the examples of their page.
OWN_LLM_PAGE = {"docs/llm/xxbackup.md": "apps/xxbackup", "docs/llm/xdis2.md": "tools/xdis2",
                "docs/llm/xnet.md": "tools/xnet", "docs/llm/xsh.md": "tools/xsh",
                "docs/llm/xv.md": "tools/xv", "docs/llm/xxplorer.md": "xxplorer"}
# The tools that xc's tests are compared with, in CI and in its development container.
XC_TOOLS = ("scripts/install-tool.sh", ".devcontainer/xc/")
# Files whose change can affect every project.
WORKSPACE_FILES = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/", ".github/")
# Crates kept out of CI's default build (heavy or throwaway), matching the workspace's default-members.
SKIP_CRATES = {"xs-helper", "xx-spikes", "xsv5"}


def project_for(path):
    """The project a file or workspace member belongs to: its top folder, a folder in apps/ or
    tools/, crates/gui or crates/xcalibur."""
    for own in ("crates/gui", "crates/xcalibur"):
        if path == own or path.startswith(own + "/"):
            return own
    parts = path.split("/")
    return "/".join(parts[:2]) if parts[0] in ("apps", "tools") else parts[0]


def members():
    ws = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
    out = {}
    for m in ws["members"]:
        t = tomllib.loads((ROOT / m / "Cargo.toml").read_text())
        out[m] = t
    return ws, out


def path_deps(manifest_dir, t, ws_deps):
    found = set()
    tables = [t.get(k, {}) for k in ("dependencies", "dev-dependencies", "build-dependencies")]
    for body in t.get("target", {}).values():
        tables += [body.get(k, {}) for k in ("dependencies", "dev-dependencies", "build-dependencies")]
    for table in tables:
        for key, v in table.items():
            if isinstance(v, dict) and v.get("workspace"):
                w = ws_deps.get(key, {})
                if isinstance(w, dict) and "path" in w:
                    found.add(os.path.normpath(w["path"]))
            elif isinstance(v, dict) and "path" in v:
                found.add(os.path.normpath(os.path.join(manifest_dir, v["path"])))
    return found


def main():
    chosen = {p.strip() for p in os.environ.get("CI_PROJECTS", "").split(",") if p.strip()}
    if chosen - set(PROJECTS):
        sys.exit(f"unknown projects: {', '.join(sorted(chosen - set(PROJECTS)))}")
    base = sys.argv[1] if len(sys.argv) > 1 else ""
    head = sys.argv[2] if len(sys.argv) > 2 else "HEAD"
    ws, mem = members()
    project_of = {m: project_for(m) for m in mem}
    everything = not chosen and (not base or set(base) == {"0"})
    changed = set()
    if not everything and not chosen:
        diff = subprocess.run(["git", "diff", "--name-only", base, head], cwd=ROOT,
                              capture_output=True, text=True)
        if diff.returncode != 0:
            everything = True
        else:
            for f in diff.stdout.split():
                if f.startswith(WORKSPACE_FILES):
                    everything = True
                if f.startswith(DOCS_FOLDERS):
                    changed.update(DOCS_PROJECTS)
                if f.startswith(XC_TOOLS):
                    changed.add("xc")
                if f.startswith(LLM_PAGES):
                    changed.add("crates/xcalibur")
                if f == "scripts/llm-docs.py":
                    changed.update(OWN_LLM_PAGE.values())
                elif f in OWN_LLM_PAGE:
                    changed.add(OWN_LLM_PAGE[f])
                top = project_for(f)
                if top in PROJECTS:
                    changed.add(top)
    if everything:
        changed = set(PROJECTS)
    # Close over path dependencies: a project that depends on a changed project is checked too.
    deps = {}
    for m, t in mem.items():
        deps.setdefault(project_of[m], set()).update(
            project_of[d] for d in path_deps(m, t, ws.get("dependencies", {})) if d in project_of)
    grew = True
    while grew:
        grew = False
        for p, ds in deps.items():
            if p in PROJECTS and p not in changed and ds & changed:
                changed.add(p)
                grew = True
    if chosen:
        changed = chosen
    matrix = []
    for p in sorted(changed):
        crates = sorted(t["package"]["name"] for m, t in mem.items()
                        if project_of[m] == p and t["package"]["name"] not in SKIP_CRATES)
        matrix.append({"project": p, "packages": " ".join(f"-p {c}" for c in crates), "features": "", **PROJECTS[p]})
    print(json.dumps(matrix))


if __name__ == "__main__":
    main()
