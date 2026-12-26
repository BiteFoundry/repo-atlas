"""E2: how accurately `repo-atlas mcp` answers about one atlas, checked against the atlas data.

The script starts `<bin> mcp <atlas>` and talks JSON-RPC to it over stdio. It samples functions of
the atlas (two destructors, two operators and the three most-called functions when there are any,
then functions spread evenly over the rest, all in data order) and compares each answer with what
the atlas file says about its last snapshot (the base with every commit's delta applied, which is
what the server answers from):

  search_top1_rate         atlas_search by the function's name puts the function first
  search_top6_rate         ... among its hits (at most 6)
  trace_caller_match_rate  atlas_trace inbound direct + inferred is the number of edges into it
  trace_callee_match_rate  atlas_trace outbound direct + inferred is the number of edges out of it
  direct_only_match_rate   atlas_trace direct_only: true shows exactly the edges without
                           conf "inferred", both ways
  impact_direct_recall     atlas_impact counts.direct is at least the number of other functions
                           with an edge into it

Every rate is over all sampled functions; misses lists each miss with what the server said.
p50_ms and p95_ms are over every tools/call. The summary is printed as JSON (and written to --out).
Exit code 1 when a --min-* threshold is not met (--min-trace-match holds for the three trace rates),
2 when the server cannot answer.

  python scripts/eval_accuracy.py --atlas atlas-data.json --bin target/release/repo-atlas \
      --sample 50 --min-search-top1 0.8 --min-trace-match 1 --min-impact-recall 1
"""

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

GATES = {
    "min_search_top1": ["search_top1_rate"],
    "min_trace_match": ["trace_caller_match_rate", "trace_callee_match_rate", "direct_only_match_rate"],
    "min_impact_recall": ["impact_direct_recall"],
}


class McpError(Exception):
    pass


class Mcp:
    """`repo-atlas mcp` over stdio: one JSON-RPC message per line each way."""

    def __init__(self, command, client="eval_accuracy", env=None):
        # str(Path): Windows does not start a relative path written with "/"
        command = [str(Path(command[0])), *command[1:]]
        try:
            self.proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                         text=True, encoding="utf-8", env=env)
        except OSError as e:
            raise McpError(f"cannot start {command[0]}: {e}") from e
        self.proc.stdin.reconfigure(newline="\n")  # no "\r\n" on Windows: sent_bytes is what the server reads
        self.sent_bytes = 0
        self.next_id = 0
        self.latencies = []  # (tool, ms) for every tools/call
        self.request("initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                    "clientInfo": {"name": client, "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, message):
        line = json.dumps(message) + "\n"
        self.sent_bytes += len(line.encode("utf-8"))
        self.proc.stdin.write(line)
        self.proc.stdin.flush()

    def request(self, method, params):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        line = self.proc.stdout.readline()
        if not line:
            raise McpError(f"repo-atlas mcp exited with code {self.proc.wait()}")
        response = json.loads(line)
        if "error" in response:
            raise McpError(f"{method}: {response['error']['message']}")
        return response["result"]

    def tool(self, name, arguments):
        """The JSON a tools/call answers with. A tool error raises McpError."""
        start = time.perf_counter()
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        self.latencies.append((name, (time.perf_counter() - start) * 1000))
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise McpError(f"{name}: {text}")
        return json.loads(text)

    def close(self):
        self.proc.stdin.close()
        self.proc.wait()


def last_snapshot(atlas):
    """The functions (id -> record, in data order) and the edges of the atlas's last snapshot: the
    base with every commit's delta applied in order, as atlas-model's history.rs does it."""
    functions = {f["id"]: f for f in atlas["base"]["functions"]}
    edges = {}
    for e in atlas["base"]["edges"]:
        edges.setdefault(e["from"], []).append(e)

    def drop_edges_into(ids):
        for source, out in edges.items():
            edges[source] = [e for e in out if e["to"] not in ids]

    gone = set()
    for commit in atlas.get("commits") or []:
        delta = commit.get("delta") or {}
        fx = delta.get("functions") or {}
        put = (fx.get("added") or []) + (fx.get("modified") or [])
        back = gone & {f["id"] for f in put}
        if back:
            drop_edges_into(back)
            gone -= back
        for f in put:
            functions[f["id"]] = f
        for fid in fx.get("removed") or []:
            functions.pop(fid, None)
            edges.pop(fid, None)
            gone.add(fid)
        ex = delta.get("edges") or {}
        for r in ex.get("removed") or []:
            edges[r["from"]] = [e for e in edges.get(r["from"], []) if e["to"] != r["to"]]
        for e in ex.get("added") or []:
            edges.setdefault(e["from"], []).append(e)
    drop_edges_into(gone)
    return functions, [e for out in edges.values() for e in out]


def spread(items, k):
    """k of items spread evenly over them, in order; all of them when there are no more than k."""
    if len(items) <= k:
        return list(items)
    return [items[i * len(items) // k] for i in range(k)]


def sample(functions, inbound, n):
    """Up to n function ids: destructors, operators and the most-called functions first."""
    picked = []
    special = [
        ([f for f in functions if "~" in functions[f]["name"]], 2),
        ([f for f in functions if "operator" in functions[f]["name"]], 2),
        (sorted((f for f in functions if inbound.get(f)), key=lambda f: -len(inbound[f])), 3),
    ]
    for ids, k in special:
        picked += [f for f in ids if f not in picked][:max(0, min(k, n - len(picked)))]
    taken = set(picked)
    return picked + spread([f for f in functions if f not in taken], n - len(picked))


def is_direct(edge):
    return edge.get("conf") is None


def measure(mcp, f, inbound, outbound):
    """metric -> (held, what the server said, what the atlas says) for one function."""
    fid = f["id"]
    ins, outs = inbound.get(fid, []), outbound.get(fid, [])
    out = {}
    hits = [h["id"] for h in mcp.tool("atlas_search", {"query": f["name"]})["hits"]]
    out["search_top1_rate"] = (hits[:1] == [fid], hits[:1], [fid])
    out["search_top6_rate"] = (fid in hits, hits, fid)
    t = mcp.tool("atlas_trace", {"target": fid, "limit": 0})
    got = [t["inbound"]["direct"] + t["inbound"]["inferred"], t["outbound"]["direct"] + t["outbound"]["inferred"]]
    out["trace_caller_match_rate"] = (got[0] == len(ins), got[0], len(ins))
    out["trace_callee_match_rate"] = (got[1] == len(outs), got[1], len(outs))
    d = mcp.tool("atlas_trace", {"target": fid, "direct_only": True, "limit": 0})
    got = [d["inbound"]["total"], d["outbound"]["total"]]
    want = [sum(map(is_direct, ins)), sum(map(is_direct, outs))]
    out["direct_only_match_rate"] = (got == want, got, want)
    i = mcp.tool("atlas_impact", {"target": fid, "change": "body", "depth": 1, "limit": 0})
    callers = len({e["from"] for e in ins} - {fid})
    out["impact_direct_recall"] = (i["counts"]["direct"] >= callers, i["counts"]["direct"], callers)
    return out


def percentile(values, q):
    if not values:
        return None
    ordered = sorted(values)
    return round(ordered[min(len(ordered) - 1, int(q * len(ordered)))], 2)


def evaluate(args):
    atlas = json.loads(Path(args.atlas).read_text(encoding="utf-8"))
    functions, edges = last_snapshot(atlas)
    inbound, outbound = {}, {}
    for e in edges:
        inbound.setdefault(e["to"], []).append(e)
        outbound.setdefault(e["from"], []).append(e)
    ids = sample(functions, inbound, args.sample)
    if not ids:
        raise McpError(f"{args.atlas}: no functions to sample")

    mcp = Mcp([args.bin, "mcp", str(args.atlas)])
    held, misses = {}, []
    try:
        for fid in ids:
            for metric, (ok, got, want) in measure(mcp, functions[fid], inbound, outbound).items():
                held[metric] = held.get(metric, 0) + ok
                if not ok:
                    misses.append({"id": fid, "metric": metric, "got": got, "want": want})
    finally:
        mcp.close()

    rates = {m: round(n / len(ids), 4) for m, n in held.items()}
    gates = []
    for flag, metrics in GATES.items():
        minimum = getattr(args, flag)
        if minimum is not None:
            gates += [{"metric": m, "min": minimum, "value": rates[m], "ok": rates[m] >= minimum} for m in metrics]
    ms = [t for _, t in mcp.latencies]
    by_tool = {}
    for name, t in mcp.latencies:
        by_tool.setdefault(name, []).append(t)
    return {
        "atlas": str(args.atlas),
        "functions": len(functions),
        "edges": len(edges),
        "sampled": len(ids),
        "rates": rates,
        "latency": {
            "calls": len(ms), "p50_ms": percentile(ms, 0.5), "p95_ms": percentile(ms, 0.95),
            "by_tool": {n: {"calls": len(v), "p50_ms": percentile(v, 0.5), "p95_ms": percentile(v, 0.95)}
                        for n, v in by_tool.items()},
        },
        "gates": gates,
        "ok": all(g["ok"] for g in gates),
        "misses": misses,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--atlas", type=Path, required=True, help="atlas-data.json to evaluate")
    p.add_argument("--bin", default="repo-atlas", help="repo-atlas executable (default: on PATH)")
    p.add_argument("--sample", type=int, default=25, help="functions to check (default 25)")
    p.add_argument("--out", type=Path, help="also write the summary here")
    p.add_argument("--min-search-top1", type=float, help="fail below this search_top1_rate")
    p.add_argument("--min-trace-match", type=float, help="fail below this for any trace rate")
    p.add_argument("--min-impact-recall", type=float, help="fail below this impact_direct_recall")
    args = p.parse_args()
    try:
        summary = evaluate(args)
    except (McpError, OSError, KeyError, ValueError) as e:
        print(f"eval_accuracy: {type(e).__name__}: {e}", file=sys.stderr)
        return 2
    text = json.dumps(summary, indent=2, ensure_ascii=False)
    print(text)
    if args.out:
        args.out.write_text(text + "\n", encoding="utf-8")
    return 0 if summary["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
