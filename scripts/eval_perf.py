"""F1: how fast and how large one atlas is behind `repo-atlas mcp`.

  python -B scripts/eval_perf.py --exe target/release/repo-atlas --atlas atlas-data.json \
      [--report build-report.json] [--iters 20] [--out perf.json] \
      [--gate-io] [--gate-startup-io] [--gate-latency]

Measures the atlas file (bytes, base functions and edges, the share of `refs`, noCode), the C/C++
build report when given (phase timings, ms per translation unit, peak RSS), the server's cold
start (spawn until initialize and tools/list have answered) and its resident memory, and the
latency of every tool the server lists, so a 9-tool and a 10-tool binary both work. A tool's
first call is coldMs; p50Ms/p95Ms/maxMs are over the calls after it. A tool that answers with an
error still has its times, and "error" holds the first message.

mcp.validateMs is one `repo-atlas validate` of the same atlas. On Linux, /proc/<pid>/io also gives
the bytes the server read besides the requests (null elsewhere, and the two io gates then pass):
mcp.startupReadBytes until tools/list has answered, with an empty XDG_CACHE_HOME, and per tool
readBytesTotal and readBytesPerCall over the calls after the first.

  --gate-io          no tool reads anything after its first call (with --report, atlas_coverage
                     reads that file on every call and is not checked)
  --gate-startup-io  startupReadBytes is at most 2.5 times the atlas; for the JSON `build` writes,
                     other layouts take more passes
  --gate-latency     p95Ms of search, trace, symbol and refs is at most 10, and startupMs at most
                     1.5 times validateMs

The JSON report goes to --out and the one-line summary to stdout; without --out the JSON is stdout
and the summary stderr. Exit code 1 when a gate fails, 2 when the atlas does not validate or the
server cannot start or stops answering.
"""

import sys

sys.dont_write_bytecode = True  # importing eval_accuracy must not leave scripts/__pycache__

import argparse
import json
import math
import os
import subprocess
import tempfile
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


def process_rchar(proc):
    """Bytes a child process has read so far, from files and pipes alike; None off Linux."""
    if not sys.platform.startswith("linux"):
        return None
    try:
        io = Path(f"/proc/{proc.pid}/io").read_text()
        return next(int(line.split()[1]) for line in io.splitlines() if line.startswith("rchar:"))
    except (OSError, ValueError):
        return None


def percentile(values, p):
    """Nearest-rank percentile; None of nothing."""
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(p / 100 * len(ordered)) - 1)]


def time_tool(mcp, name, arguments, iters):
    """coldMs of the first call, then p50/p95/max and the bytes read over iters more."""
    times, error = [], None
    for i in range(iters + 1):
        start = time.perf_counter()
        result = mcp.request("tools/call", {"name": name, "arguments": arguments})
        times.append((time.perf_counter() - start) * 1000)
        if result.get("isError") and error is None:
            error = result["content"][0]["text"][:200]
        if i == 0:  # what a tool reads or builds once is done
            rchar0, sent0 = process_rchar(mcp.proc), mcp.sent_bytes
    rchar1, sent1 = process_rchar(mcp.proc), mcp.sent_bytes
    extra = None if rchar0 is None or rchar1 is None else (rchar1 - rchar0) - (sent1 - sent0)
    out = {"calls": iters, "coldMs": round(times[0], 3)}
    for key, value in (("p50Ms", percentile(times[1:], 50)), ("p95Ms", percentile(times[1:], 95)),
                       ("maxMs", max(times[1:], default=None))):
        out[key] = None if value is None else round(value, 3)
    out["readBytesTotal"] = extra
    out["readBytesPerCall"] = None if extra is None or iters <= 0 else round(extra / iters, 3)
    if error:
        out["error"] = error
    return out


def pick_target(atlas):
    """The first function of the last snapshot with a caller or a callee (else the first one)."""
    functions, edges = last_snapshot(atlas)
    linked = {e["to"] for e in edges} | {e["from"] for e in edges}
    fid = next((f for f in functions if f in linked), next(iter(functions)))
    return fid, functions[fid]["name"]


def validate_ms(exe, atlas_path):
    """How long one `repo-atlas validate` of the atlas takes."""
    start = time.perf_counter()
    done = subprocess.run([str(Path(exe)), "validate", str(atlas_path)], stdout=subprocess.DEVNULL,
                          stderr=subprocess.PIPE, text=True, encoding="utf-8")
    if done.returncode != 0:
        raise McpError(f"validate exited with code {done.returncode}: {done.stderr[-500:].strip()}")
    return round((time.perf_counter() - start) * 1000, 3)


def gate_failures(args, report):
    """One line for each thing the --gate-* flags given do not allow."""
    mcp, latency, size = report["mcp"], report["latency"], report["atlas"]["bytes"]
    failures = []
    if args.gate_io:
        failures += [f"--gate-io: {tool} read {t['readBytesTotal']} bytes over {t['calls']} repeated calls"
                     for tool, t in latency.items()
                     if (t["readBytesTotal"] or 0) > 0 and not (args.report and tool == "atlas_coverage")]
    if args.gate_startup_io and (mcp["startupReadBytes"] or 0) > 2.5 * size:
        failures.append(f"--gate-startup-io: startup read {mcp['startupReadBytes']} bytes, "
                        f"{mcp['startupReadBytes'] / size:.2f} times the atlas (limit 2.5)")
    if args.gate_latency:
        failures += [f"--gate-latency: {tool} p95 {latency[tool]['p95Ms']} ms (limit 10)"
                     for tool in LOOKUP_TOOLS if tool in latency and (latency[tool]["p95Ms"] or 0) > 10.0]
        if mcp["startupMs"] > 1.5 * mcp["validateMs"]:
            failures.append(f"--gate-latency: startup {mcp['startupMs']} ms, over 1.5 times "
                            f"validate ({mcp['validateMs']} ms)")
    return failures


def run(args, cache):
    """The report. The server's cache folder is `cache`, an empty one, so it finds no old .abin."""
    atlas_path = Path(args.atlas)
    stats, atlas = atlas_stats(atlas_path)
    report = {"atlas": stats, "build": build_stats(Path(args.report)) if args.report else None}
    fid, name = pick_target(atlas)
    symbols = (atlas.get("refs") or {}).get("symbols") or []
    ref = symbols[0]["symbol"] if symbols else name
    command = [args.exe, "mcp", str(atlas_path)] + (["--report", args.report] if args.report else [])

    validate = validate_ms(args.exe, atlas_path)
    start = time.perf_counter()
    mcp = Mcp(command, client="eval_perf", env={**os.environ, "XDG_CACHE_HOME": cache})
    try:
        tools = [t["name"] for t in mcp.request("tools/list", {})["tools"]]
        startup = (time.perf_counter() - start) * 1000
        rchar = process_rchar(mcp.proc)
        startup_read = None if rchar is None else rchar - mcp.sent_bytes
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
    if sys.platform.startswith("linux"):
        if args.gate_startup_io and startup_read is None:
            raise McpError("cannot read /proc/<pid>/io for --gate-startup-io")
        if args.gate_io and any(t["readBytesTotal"] is None for t in latency.values()):
            raise McpError("cannot read /proc/<pid>/io for --gate-io")
    report["mcp"] = {
        "startupMs": round(startup, 3), "validateMs": validate, "startupReadBytes": startup_read,
        "tools": tools, "toolCount": len(tools),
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
    ap.add_argument("--gate-io", action="store_true", help="fail when a repeated call reads a file")
    ap.add_argument("--gate-startup-io", action="store_true",
                    help="fail when startup reads over 2.5 times the atlas (JSON written by build)")
    ap.add_argument("--gate-latency", action="store_true",
                    help="fail when a lookup p95 is over 10 ms or startup over 1.5 times validate")
    args = ap.parse_args()
    try:
        with tempfile.TemporaryDirectory() as cache:
            report = run(args, cache)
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
    failures = gate_failures(args, report)
    for failure in failures:
        print(f"eval_perf: {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
