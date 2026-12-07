#!/usr/bin/env python3
"""E1: how well `repo-atlas diff-data` finds the call edges a change touched.

A change is a base source tree plus an overlay folder holding the changed files at their
repository-relative paths. The script builds one snapshot of the base tree and one with the
overlay (both share the parse cache), compares them with `diff-data --format json`, and scores the
reported edges against the lines the change touched:

  precision  of the reported edges.added / edges.removed that carry call sites, the share with a
             site on a changed line (added: head lines, removed: base lines). A reported edge
             away from every changed line is a suspect.
  recall     of the edges that have a site on a changed line and whose (from, to, kind) the other
             snapshot lacks (by function id, computed here from the two files), the share
             diff-data reported.

Edges without `sites` cannot be placed on a line: they are left out of both denominators and
counted on their own.

  python scripts/eval_cl.py --base-dir repo --overlay-dir cl-files \
      --compile-commands repo/build/compile_commands.json --repo-atlas-bin target/release/repo-atlas
"""

import argparse
import difflib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def changed_lines(base_dir: Path, overlay_dir: Path):
    """Per repository-relative file: the base lines and the head lines the overlay changes."""
    base, head = {}, {}
    for f in sorted(p for p in overlay_dir.rglob("*") if p.is_file()):
        rel = f.relative_to(overlay_dir).as_posix()
        new = f.read_text(encoding="utf-8", errors="replace").splitlines()
        old_file = base_dir / rel
        old = old_file.read_text(encoding="utf-8", errors="replace").splitlines() if old_file.is_file() else []
        b, h = base.setdefault(rel, set()), head.setdefault(rel, set())
        for line in difflib.unified_diff(old, new, n=0, lineterm=""):
            m = HUNK.match(line)
            if m:
                b.update(range(int(m[1]), int(m[1]) + int(m[2] or 1)))
                h.update(range(int(m[3]), int(m[3]) + int(m[4] or 1)))
    return base, head


def build(args, out: Path, snapshot: str, overlay: Path | None):
    cmd = [args.repo_atlas_bin, "build", str(args.base_dir), "--lang", "cpp", "--out", str(out),
           "--snapshot-id", snapshot]
    if args.compile_commands:
        cmd += ["--compile-commands", str(args.compile_commands)]
    if args.cache_dir:
        cmd += ["--cache-dir", str(args.cache_dir)]
    if overlay:
        cmd += ["--overlay", str(overlay)]
    subprocess.run(cmd, check=True, stdout=sys.stderr)
    return json.loads(out.read_text(encoding="utf-8"))


def key(e):
    return (e["from"], e["to"], e["kind"])


def on_changed(e, files, changed):
    """Whether edge `e` has a call site on a changed line of its caller's file."""
    lines = changed.get(files.get(e["from"], ""), ())
    return any(s["line"] in lines for s in e["sites"])


def score(reported, own, other, changed):
    """One side: `reported` by diff-data, `own` the atlas the edges are in, `other` the atlas compared."""
    files = {f["id"]: f["file"] for f in own["base"]["functions"]}
    sited = [e for e in reported if e.get("sites")]
    hits = [e for e in sited if on_changed(e, files, changed)]
    other_keys = {key(e) for e in other["base"]["edges"]}
    truth = {key(e) for e in own["base"]["edges"]
             if e.get("sites") and key(e) not in other_keys and on_changed(e, files, changed)}
    found = truth & {key(e) for e in reported}
    return {
        "reported": len(reported),
        "reportedWithoutSites": len(reported) - len(sited),
        "onChangedLines": len(hits),
        "precision": len(hits) / len(sited) if sited else None,
        "expected": len(truth),
        "found": len(found),
        "recall": len(found) / len(truth) if truth else None,
        "offChangedLines": [key(e) for e in sited if e not in hits][:20],
        "missed": sorted(truth - found)[:20],
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--base-dir", type=Path, required=True, help="the source tree before the change")
    ap.add_argument("--overlay-dir", type=Path, required=True, help="the changed files, at their paths in the tree")
    ap.add_argument("--compile-commands", type=Path, help="compile_commands.json of the base tree")
    ap.add_argument("--repo-atlas-bin", default="repo-atlas")
    ap.add_argument("--cache-dir", type=Path, help="parse cache both builds share")
    args = ap.parse_args()
    if Path(args.repo_atlas_bin).is_file():  # a relative path does not start on Windows
        args.repo_atlas_bin = str(Path(args.repo_atlas_bin).resolve())

    with tempfile.TemporaryDirectory(prefix="eval-cl-") as tmp:
        base_file, head_file = Path(tmp) / "base.json", Path(tmp) / "head.json"
        base = build(args, base_file, "base", None)
        head = build(args, head_file, "overlay", args.overlay_dir)
        diff = subprocess.run(
            [args.repo_atlas_bin, "diff-data", str(base_file), str(head_file), "--format", "json"],
            check=True, capture_output=True, encoding="utf-8",
        )
    edges = json.loads(diff.stdout)["edges"]
    base_lines, head_lines = changed_lines(args.base_dir, args.overlay_dir)
    out = {
        "changedFiles": len(head_lines),
        "changedLines": {"base": sum(map(len, base_lines.values())), "head": sum(map(len, head_lines.values()))},
        "added": score(edges["added"], head, base, head_lines),
        "removed": score(edges["removed"], base, head, base_lines),
    }
    json.dump(out, sys.stdout, indent=2, ensure_ascii=False)
    print()


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as e:
        sys.exit(f"{e.cmd[0]} {e.cmd[1]}: exit {e.returncode}\n{e.stderr or ''}")
