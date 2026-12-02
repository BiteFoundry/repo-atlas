#!/usr/bin/env python3
"""Runtime call-pair tracer for Python scripts using sys.setprofile.
Usage: python scripts/py-trace.py <repo_root> <entry.py> [args...]
Prints JSON array of sorted unique [caller, callee] pairs (workspace files + C extensions) to stdout.
"""
import json
import os
import runpy
import sys


def main() -> None:
    if len(sys.argv) < 3:
        sys.stderr.write("Usage: python scripts/py-trace.py <repo_root> <entry.py> [args...]\n")
        sys.exit(2)

    root = os.path.realpath(sys.argv[1])
    entry = os.path.realpath(sys.argv[2])
    sys.argv = [entry, *sys.argv[3:]]
    sys.path.insert(0, root)

    pairs: set[tuple[str, str]] = set()
    self_file = os.path.realpath(__file__)

    def frame_name(frame) -> str | None:
        if frame is None:
            return None
        raw = frame.f_code.co_filename
        if raw.startswith("<"):
            return None
        fn = os.path.realpath(raw)
        if fn == self_file or not fn.startswith(root + os.sep):
            return None
        rel = os.path.relpath(fn, root).replace("\\", "/")
        qual = getattr(frame.f_code, "co_qualname", frame.f_code.co_name)
        return f"{rel}::{qual}"

    def profiler(frame, event, arg):
        if event == "call":
            callee = frame_name(frame)
            if callee is None:
                return
            caller = frame_name(frame.f_back) or "<top>"
            pairs.add((caller, callee))
        elif event == "c_call":
            caller = frame_name(frame)
            if caller is None:
                return
            mod = getattr(arg, "__module__", None) or ""
            name = getattr(arg, "__qualname__", None) or getattr(arg, "__name__", "")
            if mod and mod != "builtins":
                pairs.add((caller, f"c:{mod}.{name}"))

    sys.setprofile(profiler)
    try:
        runpy.run_path(entry, run_name="__main__")
    finally:
        sys.setprofile(None)

    sys.stdout.write(json.dumps(sorted(pairs), ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
