"""E3: A/B benchmark: does an agent answer call-graph questions better with `repo-atlas mcp` than
with grep alone?

  generate  Writes benchmark questions with their ground truth, taken from the last snapshot of an
            atlas (the same atlas and --count always give the same file), in five categories:
              callers         every function with an edge into X, inferred ones included
              direct_callers  the functions with an edge into X that is not conf "inferred"
              impact          the functions that reach X through callers, up to 3 calls away
              tests           the tests whose entry functions reach X through calls
              hotspots        the N (at most 5) functions under a folder with the most distinct
                              callers, for an N that no tie crosses
  run       Asks every question twice through --runner-cmd, in mode "grep" (the agent has the
            repository) and in mode "mcp" (it may also start `repo-atlas mcp <atlas>`), scores each
            answer against the ground truth (recall, precision, F1) and compares the two modes,
            overall and per category, with latency and cost: JSON on stdout (and --out) and a
            Markdown table (--markdown).

Runner protocol: external agent harnesses (mcpbench, abtest or a script of your own) plug in as the
runner command. It is run through the shell once per question and mode, and gets one JSON object
on stdin:

  {"id": "callers-1", "category": "callers", "question": "...", "mode": "grep" | "mcp",
   "target": {"id", "name", "file", "line"} or {"scope": "src/db/"},
   "repo": "<dir>", "atlas": "<file>", "mcp_command": ["<repo-atlas>", "mcp", "<file>"]}

(mcp_command only in mode mcp). It prints one JSON object on stdout:

  {"answer": ["<function id or name, or test name>", ...], "cost_usd": 0.01, "tokens": 1200}

cost_usd and tokens are optional. An answer item counts once, for the first truth item it names by
id or by name. A runner that fails, times out or prints no such object scores 0 for that question
and is counted in errors.

--runner-cmd mock answers without an LLM, to check the pipeline: in mode grep it looks for
call-like uses of a name in the function bodies the atlas holds (what grep finds inside the
repository's functions), in mode mcp it asks `repo-atlas mcp` (--bin) the tool made for each
category.

  python scripts/eval_ab.py generate --atlas atlas-data.json --out questions.json --count 20
  python scripts/eval_ab.py run --questions questions.json --atlas atlas-data.json --repo . \
      --runner-cmd "python my_agent.py" --out report.json --markdown report.md
"""

import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True  # importing eval_accuracy leaves no __pycache__ next to it
sys.path.insert(0, str(Path(__file__).resolve().parent))
from eval_accuracy import Mcp, McpError, last_snapshot, spread  # noqa: E402

CATEGORIES = ["callers", "direct_callers", "impact", "tests", "hotspots"]
MODES = ["grep", "mcp"]
DEPTH = 3
TOP = 5
SCOPE = (" Exclude functions defined in files compiled exclusively by test targets (e.g. *_test.cc); "
         "include non-test target functions only.")
CALL = re.compile(r"(?<![\w~])(~?[A-Za-z_]\w*)\s*\(")  # a call-like use of a name: `name(`


def load(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def step_ctx(rules, incoming):
    """The call contexts an edge with these ctx rules enters on its callee when its caller is in
    context incoming (None: the unconstrained base state), as atlas-model's visit_edge_contexts
    does it. An empty list: the edge is closed in that context."""
    if rules is None:
        return [None]
    has_specific = any(r.get("from") is not None for r in rules)
    matched = [r.get("to") for r in rules
               if r.get("from") == incoming or (incoming is not None and not has_specific)]
    return matched or ([None] if incoming is None else [])


def reach(starts, step, depth=None):
    """starts and the functions step (one function's neighbors) leads to from them, within depth
    steps, or any number without depth."""
    seen, frontier, steps = set(starts), list(starts), 0
    while frontier and (depth is None or steps < depth):
        steps += 1
        nxt = []
        for f in frontier:
            for n in step(f):
                if n not in seen:
                    seen.add(n)
                    nxt.append(n)
        frontier = nxt
    return seen


class Graph:
    """The last snapshot of an atlas: functions, who calls whom, and the tests."""

    def __init__(self, atlas):
        self.functions, edges = last_snapshot(atlas)
        self.tests = atlas.get("tests") or []
        self.callers = {}  # id -> {caller id: whether one of its edges into id is direct}
        self.out = {}  # id -> [(callee id, the edge's ctx rules)]
        self.entered = {}  # (entry id, ctx) -> the functions a test entering there reaches
        for e in edges:
            self.out.setdefault(e["from"], []).append((e["to"], e.get("ctx")))
            if e["from"] != e["to"]:
                by = self.callers.setdefault(e["to"], {})
                by[e["from"]] = by.get(e["from"], False) or e.get("conf") is None

    def callers_of(self, fid):
        return list(self.callers.get(fid, {}))

    def tests_reaching(self, reach):
        names = (t["name"] for t in self.tests if any(e in reach for e in t.get("entry") or []))
        return list(dict.fromkeys(names))

    def reached_by(self, t):
        """The functions test t reaches through calls, from each entry in each of its entryCtx
        contexts (the base state without one), over (function, context) states."""
        ctxs = {c["entry"]: c["ctx"] for c in t.get("entryCtx") or []}
        for start in [(e, c) for e in t.get("entry") or [] for c in ctxs.get(e) or [None]]:
            if start not in self.entered:
                seen, todo = {start}, [start]
                while todo:
                    f, ctx = todo.pop()
                    for to, rules in self.out.get(f, ()):
                        for state in ((to, c) for c in step_ctx(rules, ctx)):
                            if state not in seen:
                                seen.add(state)
                                todo.append(state)
                self.entered[start] = {f for f, _ in seen}
            yield self.entered[start]

    def tests_for(self, fid):
        names = (t["name"] for t in self.tests if any(fid in r for r in self.reached_by(t)))
        return list(dict.fromkeys(names))

    def tested_functions(self):
        return set().union(*(r for t in self.tests for r in self.reached_by(t)))

    def under(self, prefix):
        return [i for i, f in self.functions.items() if f["file"].startswith(prefix)]


def most(ids, count_of, n):
    """The n ids with the largest count_of, earlier ones first on ties."""
    return sorted(ids, key=lambda i: -count_of(i))[:n]


def generate(args):
    g = Graph(load(args.atlas))
    ids = list(g.functions)
    want = {c: args.count // len(CATEGORIES) + (i < args.count % len(CATEGORIES)) for i, c in enumerate(CATEGORIES)}
    questions = []

    def add(category, target, question, truth):
        n = sum(q["category"] == category for q in questions) + 1
        questions.append({"id": f"{category}-{n}", "category": category, "question": question,
                          "target": target, "truth": truth})

    def pick(first, then, k):
        """k ids spread over first, and over the rest of then when first has fewer."""
        chosen = spread(first, k)
        taken = set(chosen)
        return chosen + spread([i for i in then if i not in taken], k - len(chosen))

    def functions(fids):
        return [{"id": i, "name": g.functions[i]["name"]} for i in fids]

    def target(fid):
        f = g.functions[fid]
        return {"id": fid, "name": f["name"], "file": f["file"], "line": f["line"]}

    def where(fid):
        f = g.functions[fid]
        return f"`{f['name']}` ({f['file']}:{f['line']})"

    n_callers = {i: len(g.callers.get(i, {})) for i in ids}
    called = [i for i in ids if n_callers[i]]
    for fid in pick([i for i in called if n_callers[i] >= 2], called, want["callers"]):
        add("callers", target(fid),
            f"Which functions call {where(fid)}? List every caller, including calls through virtual or "
            "dynamic dispatch, function pointers and callbacks." + SCOPE,
            functions(sorted(g.callers[fid])))

    n_direct = {i: sum(g.callers[i].values()) for i in called}
    with_direct = [i for i in called if n_direct[i]]
    mixed = [i for i in with_direct if n_direct[i] < n_callers[i]]
    for fid in pick(mixed, with_direct, want["direct_callers"]):
        add("direct_callers", target(fid),
            f"Which functions call {where(fid)} directly, by a call written in their own code, not through "
            "virtual or dynamic dispatch, function pointers or callbacks?" + SCOPE,
            functions(sorted(c for c, d in g.callers[fid].items() if d)))

    def deeper(i):
        """Whether a caller of i has a caller that is neither i nor one of i's callers."""
        mine = g.callers[i]
        return any(d != i and d not in mine for c in mine for d in g.callers.get(c, {}))

    for fid in pick([i for i in called if deeper(i)], called, want["impact"]):
        add("impact", target(fid),
            f"If the body of {where(fid)} changes, which functions can be affected through the call graph: "
            f"its callers, their callers and so on, up to {DEPTH} calls away?" + SCOPE,
            functions(sorted(reach([fid], g.callers_of, DEPTH) - {fid})))

    entries = [e for t in g.tests for e in t.get("entry") or [] if e in g.functions]
    tested = g.tested_functions()
    reached = [i for i in ids if i in tested]
    for fid in pick([i for i in reached if i not in set(entries)], reached, want["tests"]):
        add("tests", target(fid),
            f"Which tests exercise {where(fid)}, that is, whose test functions reach it through calls?",
            [{"name": t} for t in g.tests_for(fid)])

    # every folder's functions, ranked by distinct callers; a folder makes a question when some
    # n <= TOP leaves out fewer-called functions only, so that the n most called are clear
    by_scope = {}
    for i, f in g.functions.items():
        path = f["file"]
        for scope in [""] + [path[:j + 1] for j, ch in enumerate(path) if ch == "/"]:
            by_scope.setdefault(scope, []).append(i)
    clear = []
    for scope in sorted(by_scope):
        ranked = most(by_scope[scope], lambda i: n_callers[i], len(by_scope[scope]))
        cut = [n for n in range(min(TOP, len(ranked) - 1), 0, -1)
               if n_callers[ranked[n - 1]] > n_callers[ranked[n]]]
        if cut:
            clear.append((scope, ranked[:cut[0]]))
    for scope, best in spread(clear, want["hotspots"]):
        n = len(best)
        what = "Which function" if n == 1 else f"Which {n} functions"
        place = f"in files under `{scope}`" if scope else "in the repository"
        add("hotspots", {"scope": scope, "top": n},
            f"{what} {place} {'is' if n == 1 else 'are'} called by the most distinct functions, counting "
            "calls through virtual or dynamic dispatch, function pointers and callbacks? Count only callers "
            "outside files compiled exclusively by test targets (e.g. *_test.cc).",
            functions(best))

    counts = {c: sum(q["category"] == c for q in questions) for c in CATEGORIES}
    doc = {"schema": "repo-atlas-ab/1", "atlas": str(args.atlas), "counts": counts, "questions": questions}
    args.out.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return {"out": str(args.out), "questions": len(questions), "counts": counts}


def score(answer, truth):
    """Recall, precision and F1 of the answer items against the truth items."""
    answer = list(dict.fromkeys(str(a).strip() for a in answer if str(a).strip()))
    left, hits = list(truth), 0
    for a in answer:
        for i, t in enumerate(left):
            name = t.get("name") or ""
            if a in (t.get("id"), name) or (name and name.startswith(a + " (")):
                del left[i]
                hits += 1
                break
    recall = hits / len(truth) if truth else 1.0
    precision = hits / len(answer) if answer else float(not truth)
    f1 = 2 * recall * precision / (recall + precision) if recall + precision else 0.0
    return recall, precision, f1


def ask(command, request, timeout):
    """The runner command's answer to one request."""
    proc = subprocess.run(command, shell=True, input=json.dumps(request), capture_output=True,
                          text=True, encoding="utf-8", timeout=timeout)
    if proc.returncode != 0:
        raise RuntimeError(f"runner exited with {proc.returncode}: {proc.stderr.strip()[-300:]}")
    reply = json.loads(proc.stdout)
    if not isinstance(reply, dict) or not isinstance(reply.get("answer"), list):
        raise ValueError('runner printed no {"answer": [...]} object')
    return reply


class Mock:
    """The built-in runner: grep over the function bodies the atlas holds, or the MCP tool made for
    each category."""

    def __init__(self, graph, command):
        self.g, self.command, self.mcp, self.uses = graph, command, None, None

    def close(self):
        if self.mcp:
            self.mcp.close()

    def grep_callers(self, fid):
        """The other functions whose body has a call-like use of fid's short name."""
        if self.uses is None:  # name -> the functions using it, from one pass over the bodies
            self.uses = {}
            for i, f in self.g.functions.items():
                for name in dict.fromkeys(CALL.findall(f.get("code") or "")):
                    self.uses.setdefault(name, []).append(i)
        short = re.split(r"::|\.", self.g.functions[fid]["name"].split("(")[0])[-1].split("<")[0]
        return [i for i in self.uses.get(short, []) if i != fid]

    def tool(self, name, args):
        if self.mcp is None:
            self.mcp = Mcp(self.command, client="eval_ab")
        return self.mcp.tool(name, args)

    def paged(self, name, args, *path):
        """Every item of the list at path in a paged answer."""
        items, offset = [], 0
        while True:
            page = self.tool(name, {**args, "offset": offset, "limit": 500})
            for key in path[:-1]:
                page = page[key]
            items += page[path[-1]]
            if not page.get("hasMore"):
                return items
            offset = page["nextOffset"]

    def answer(self, q, mode):
        category, target = q["category"], q["target"]
        fid = target.get("id")
        if mode == "grep":
            if category in ("callers", "direct_callers"):
                answer = self.grep_callers(fid)
            elif category == "impact":
                answer = sorted(reach([fid], self.grep_callers, DEPTH) - {fid})
            elif category == "tests":
                answer = self.g.tests_reaching(reach([fid], self.grep_callers))
            else:
                answer = most(self.g.under(target["scope"]), lambda i: len(self.grep_callers(i)), target["top"])
        elif category in ("callers", "direct_callers"):
            edges = self.paged("atlas_trace", {"target": fid, "direct_only": category == "direct_callers"},
                               "inbound", "edges")
            answer = list(dict.fromkeys(e["from"] for e in edges if e["from"] != fid))
        elif category == "impact":
            base = {"target": fid, "change": "body", "depth": DEPTH}
            answer = [c["id"] for s in ("direct", "transitive")
                      for c in self.paged("atlas_impact", {**base, "section": s}, s)]
        elif category == "tests":
            answer = [t["name"] for t in self.paged("atlas_tests_for", {"target": fid}, "tests")]
        else:
            args = {"sort_by": "fan_in", "limit": target["top"]}
            if target["scope"]:
                args["scope_prefix"] = target["scope"]
            answer = [r["id"] for r in self.tool("atlas_hotspots", args)["hotspots"]]
        return {"answer": answer}


def summary(rows):
    n = len(rows)

    def mean(key):
        return round(sum(r[key] for r in rows) / n, 4) if n else None

    return {"questions": n, "recall": mean("recall"), "precision": mean("precision"), "f1": mean("f1"),
            "avg_latency_s": mean("latency_s"), "cost_usd": round(sum(r["cost_usd"] for r in rows), 6),
            "tokens": sum(r["tokens"] for r in rows), "errors": sum(1 for r in rows if "error" in r)}


def run(args):
    questions = load(args.questions)["questions"]
    atlas, repo = args.atlas.resolve(), args.repo.resolve()
    binary = args.bin.resolve() if args.bin.parent != Path(".") else args.bin
    mcp_command = [str(binary), "mcp", str(atlas)]
    mock = Mock(Graph(load(atlas)), mcp_command) if args.runner_cmd == "mock" else None
    rows = []
    try:
        for q in questions:
            for mode in MODES:
                request = {"id": q["id"], "category": q["category"], "question": q["question"], "mode": mode,
                           "target": q["target"], "repo": str(repo), "atlas": str(atlas)}
                if mode == "mcp":
                    request["mcp_command"] = mcp_command
                row = {"id": q["id"], "category": q["category"], "mode": mode}
                start = time.perf_counter()
                try:
                    reply = mock.answer(q, mode) if mock else ask(args.runner_cmd, request, args.timeout)
                    cost, tokens = float(reply.get("cost_usd") or 0), int(reply.get("tokens") or 0)
                except (OSError, ValueError, TypeError, KeyError, RuntimeError, McpError,
                        subprocess.TimeoutExpired) as e:
                    reply, cost, tokens = {"answer": []}, 0.0, 0
                    row["error"] = f"{type(e).__name__}: {e}"
                row["latency_s"] = round(time.perf_counter() - start, 3)
                recall, precision, f1 = score(reply["answer"], q["truth"])
                row.update(recall=round(recall, 4), precision=round(precision, 4), f1=round(f1, 4),
                           answered=len(reply["answer"]), truth=len(q["truth"]), cost_usd=cost, tokens=tokens)
                rows.append(row)
    finally:
        if mock:
            mock.close()

    modes = {m: summary([r for r in rows if r["mode"] == m]) for m in MODES}
    report = {
        "schema": "repo-atlas-ab-report/1",
        "questions": str(args.questions),
        "atlas": str(atlas),
        "runner": args.runner_cmd,
        "modes": modes,
        "mcp_minus_grep": {k: round(modes["mcp"][k] - modes["grep"][k], 4)
                           for k in ("recall", "precision", "f1") if modes["mcp"][k] is not None},
        "categories": {c: {m: summary([r for r in rows if r["mode"] == m and r["category"] == c]) for m in MODES}
                       for c in CATEGORIES if any(r["category"] == c for r in rows)},
        "results": rows,
    }
    return report


def markdown(report):
    def num(v, digits=3):
        return "-" if v is None else f"{v:.{digits}f}"

    lines = ["| mode | questions | recall | precision | F1 | avg latency (s) | cost (USD) | tokens | errors |",
             "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for mode, s in report["modes"].items():
        lines.append(f"| {mode} | {s['questions']} | {num(s['recall'])} | {num(s['precision'])} | {num(s['f1'])} "
                     f"| {num(s['avg_latency_s'], 2)} | {num(s['cost_usd'], 4)} | {s['tokens']} | {s['errors']} |")
    lines += ["", "| category | questions | grep recall | mcp recall | grep F1 | mcp F1 |",
              "|---|---:|---:|---:|---:|---:|"]
    for category, s in report["categories"].items():
        g, m = s["grep"], s["mcp"]
        lines.append(f"| {category} | {g['questions']} | {num(g['recall'])} | {num(m['recall'])} "
                     f"| {num(g['f1'])} | {num(m['f1'])} |")
    return "\n".join(lines) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="command", required=True)
    g = sub.add_parser("generate", help="write questions and their ground truth from an atlas")
    g.add_argument("--atlas", type=Path, required=True, help="atlas-data.json")
    g.add_argument("--out", type=Path, required=True, help="questions file to write")
    g.add_argument("--count", type=int, default=20, help="questions over the five categories (default 20)")
    r = sub.add_parser("run", help="ask every question in modes grep and mcp and compare them")
    r.add_argument("--questions", type=Path, required=True, help="file written by generate")
    r.add_argument("--atlas", type=Path, required=True, help="the atlas the questions came from")
    r.add_argument("--repo", type=Path, required=True, help="repository the agent may read")
    r.add_argument("--runner-cmd", required=True, help='agent command (JSON on stdin and stdout), or "mock"')
    r.add_argument("--bin", type=Path, default=Path("repo-atlas"), help="repo-atlas for mode mcp (default: on PATH)")
    r.add_argument("--timeout", type=float, default=600, help="seconds per runner call (default 600)")
    r.add_argument("--out", type=Path, help="also write the JSON report here")
    r.add_argument("--markdown", type=Path, help="write a Markdown summary here")
    args = p.parse_args()
    try:
        result = generate(args) if args.command == "generate" else run(args)
    except (OSError, ValueError, KeyError) as e:
        print(f"eval_ab: {type(e).__name__}: {e}", file=sys.stderr)
        return 2
    text = json.dumps(result, indent=2, ensure_ascii=False)
    print(text)
    if args.command == "run":
        if args.out:
            args.out.write_text(text + "\n", encoding="utf-8")
        if args.markdown:
            args.markdown.write_text(markdown(result), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
