"""F1: how fast and how large one atlas is behind `repo-atlas mcp`.

  python -B scripts/eval_perf.py --exe target/release/repo-atlas --atlas atlas-data.json \
      [--report build-report.json] [--iters 20] [--out perf.json]

Measures the atlas file (bytes, base functions and edges, the share of `refs`, noCode), the C/C++
build report when given (phase timings, ms per translation unit, peak RSS), the server's cold
start (spawn until initialize and tools/list have answered) and its resident memory, and the
latency of every tool the server lists, so a 9-tool and a 10-tool binary both work. A tool's
first call is coldMs; p50Ms/p95Ms/maxMs are over the calls after it. A tool that answers with an
error still has its times, and "error" holds the first message.

The JSON report goes to --out and the one-line summary to stdout; without --out the JSON is stdout
and the summary stderr. Exit code 2 when the server cannot start or stops answering.
"""

import sys

sys.dont_write_bytecode = True  # importing eval_accuracy must not leave scripts/__pycache__

import argparse
import json
import math
import os
import time
from pathlib import Path

from eval_accuracy import Mcp, McpError, last_snapshot

LOOKUP_TOOLS = ("atlas_search", "atlas_trace", "atlas_symbol", "atlas_refs")
HEAVY_TOOLS = ("atlas_coverage", "atlas_impact", "atlas_tests_for", "atlas_hotspots",
               "atlas_smells", "atlas_graph_diff")


def atlas_stats(path):
    """(the report's "atlas" part, the parsed atlas)."""
    atlas = json.loads(path.read_text(encoding="utf-8"))
    size = path.stat().st_size
    refs = atlas.get("refs")
    refs_bytes = 0 if refs is None else len(
        json.dumps(refs, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
    return {
        "bytes": size,
        "functions": len(atlas["base"]["functions"]),
        "edges": len(atlas["base"]["edges"]),
        "commits": len(atlas.get("commits") or []),
        "refsBytes": refs_bytes,  # as compact JSON
        "refsRatio": round(refs_bytes / size, 4) if size else 0.0,
        "noCode": bool(atlas.get("noCode")),
    }, atlas


def build_stats(path):
    """The per-TU time and memory of a C/C++ `build --report` file; fields it lacks are None."""
    report = json.loads(path.read_text(encoding="utf-8"))
    timings = report.get("timings") or []
    units = report.get("translationUnits")
    parse = next((t["wallMs"] for t in timings if t.get("phase") == "parse"), None)
    return {
        "translationUnits": units,
        "timings": timings,
        "totalBuildMs": sum(t.get("wallMs", 0) for t in timings) if timings else None,
        "msPerTu": round(parse / units, 3) if parse is not None and units else None,
        "peakRssBytes": report.get("peakRssBytes"),
        "workerPeakRssBytes": report.get("workerPeakRssBytes"),
    }


def process_rss(proc):
    """(resident bytes now, peak resident bytes) of a child process; (None, None) where the
    platform does not tell."""
    try:
        if sys.platform.startswith("linux"):
            status = Path(f"/proc/{proc.pid}/status").read_text()
            kb = {k: int(v.split()[0]) * 1024 for k, v in
                  (line.split(":", 1) for line in status.splitlines()) if k in ("VmRSS", "VmHWM")}
            return kb.get("VmRSS"), kb.get("VmHWM")
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes

            class Counters(ctypes.Structure):  # PROCESS_MEMORY_COUNTERS
                _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD)] + [
                    (name, ctypes.c_size_t) for name in (
                        "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
                        "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
                        "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage")]

            counters = Counters()
            counters.cb = ctypes.sizeof(counters)
            args = (wintypes.HANDLE(int(proc._handle)), ctypes.byref(counters), counters.cb)
            for dll, name in (("psapi", "GetProcessMemoryInfo"), ("kernel32", "K32GetProcessMemoryInfo")):
                try:
                    if getattr(ctypes.WinDLL(dll), name)(*args):
                        return counters.WorkingSetSize, counters.PeakWorkingSetSize
                except (OSError, AttributeError):
                    continue
    except (OSError, ValueError, AttributeError, ImportError):
        pass
    return None, None


def percentile(values, p):
    """Nearest-rank percentile; None of nothing."""
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(p / 100 * len(ordered)) - 1)]


def time_tool(mcp, name, arguments, iters):
    """coldMs of the first call, then p50/p95/max over iters more."""
    times, error = [], None
    for _ in range(iters + 1):
        start = time.perf_counter()
        result = mcp.request("tools/call", {"name": name, "arguments": arguments})
        times.append((time.perf_counter() - start) * 1000)
        if result.get("isError") and error is None:
            error = result["content"][0]["text"][:200]
    out = {"calls": iters, "coldMs": round(times[0], 3)}
    for key, value in (("p50Ms", percentile(times[1:], 50)), ("p95Ms", percentile(times[1:], 95)),
                       ("maxMs", max(times[1:], default=None))):
        out[key] = None if value is None else round(value, 3)
    if error:
        out["error"] = error
    return out


def pick_target(atlas):
    """The first function of the last snapshot with a caller or a callee (else the first one)."""
    functions, edges = last_snapshot(atlas)
    linked = {e["to"] for e in edges} | {e["from"] for e in edges}
    fid = next((f for f in functions if f in linked), next(iter(functions)))
    return fid, functions[fid]["name"]


def run(args):
    atlas_path = Path(args.atlas)
    stats, atlas = atlas_stats(atlas_path)
    report = {"atlas": stats, "build": build_stats(Path(args.report)) if args.report else None}
    fid, name = pick_target(atlas)
    symbols = (atlas.get("refs") or {}).get("symbols") or []
    ref = symbols[0]["symbol"] if symbols else name
    command = [args.exe, "mcp", str(atlas_path)] + (["--report", args.report] if args.report else [])

    start = time.perf_counter()
    mcp = Mcp(command, client="eval_perf")
    try:
        tools = [t["name"] for t in mcp.request("tools/list", {})["tools"]]
        startup = (time.perf_counter() - start) * 1000
        rss, _ = process_rss(mcp.proc)
        calls = {
            "atlas_search": {"query": name},
            "atlas_trace": {"target": fid},
            "atlas_symbol": {"target": fid},
            "atlas_refs": {"target": ref},
            "atlas_coverage": {},
            "atlas_impact": {"target": fid, "change": "body"},
            "atlas_tests_for": {"target": fid},
            "atlas_hotspots": {},
            "atlas_smells": {},
            "atlas_graph_diff": {"basePath": str(atlas_path)},
        }
        latency = {}
        for group, iters in ((LOOKUP_TOOLS, args.iters), (HEAVY_TOOLS, min(5, args.iters))):
            for tool in group:
                if tool in tools:
                    latency[tool] = time_tool(mcp, tool, calls[tool], iters)
                    if tool in HEAVY_TOOLS:
                        del latency[tool]["maxMs"]
        end_rss, peak = process_rss(mcp.proc)
    finally:
        mcp.close()
    report["mcp"] = {
        "startupMs": round(startup, 3), "tools": tools, "toolCount": len(tools),
        "target": fid, "refTarget": ref if "atlas_refs" in tools else None,
        "rssBytes": rss, "rssAfterCallsBytes": end_rss, "peakRssBytes": peak,
    }
    report["latency"] = latency
    return report


def summary(report):
    def ms(value):
        return "n/a" if value is None else f"{value:.1f}ms"

    def mb(value):
        return "n/a" if value is None else f"{value / 1048576:.1f}MB"

    def lat(tool, key="p95Ms"):
        return ms((report["latency"].get(tool) or {}).get(key))

    build = report["build"] or {}
    per_tu = build.get("msPerTu")
    return (f"startup={ms(report['mcp']['startupMs'])} rss={mb(report['mcp']['rssBytes'])} "
            f"search_p95={lat('atlas_search')} trace_p95={lat('atlas_trace')} "
            f"symbol_p95={lat('atlas_symbol')} refs_p95={lat('atlas_refs')} "
            f"smells={lat('atlas_smells', 'p50Ms')} "
            f"ms_per_tu={'n/a' if per_tu is None else per_tu} peak_rss={mb(build.get('peakRssBytes'))}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--exe", required=True, help="repo-atlas binary")
    ap.add_argument("--atlas", required=True, help="atlas-data.json")
    ap.add_argument("--report", help="build --report JSON (per-TU time and RSS)")
    ap.add_argument("--iters", type=int, default=20, help="timed calls per lookup tool (default 20)")
    ap.add_argument("--out", help="write the JSON report here instead of stdout")
    args = ap.parse_args()
    try:
        report = run(args)
    except (McpError, OSError, ValueError, KeyError) as e:
        print(f"eval_perf: {e}", file=sys.stderr)
        return 2
    text = json.dumps(report, ensure_ascii=False, indent=2)
    if args.out:
        Path(args.out).write_text(text + "\n", encoding="utf-8")
        print(summary(report))
    else:
        print(summary(report), file=sys.stderr)
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
