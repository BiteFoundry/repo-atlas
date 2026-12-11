"""Unit tests of eval_ab.py: python -B scripts/eval_ab.test.py"""

import json
import sys
import tempfile
import unittest
from argparse import Namespace
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import eval_ab  # noqa: E402
from eval_ab import Graph, Mock, score, step_ctx  # noqa: E402


def fn(fid, file="src/a.cc", code=""):
    return {"id": fid, "name": fid, "file": file, "line": 1, "code": code}


def edge(a, b, ctx=None):
    e = {"from": a, "to": b, "kind": "call"}
    if ctx is not None:
        e["ctx"] = ctx
    return e


def atlas():
    """Two binaries share entry and dispatch; the edge dispatch -> bench_impl is open only in context
    cpp:bench, dispatch -> lib_impl in any. (entry, cpp:unit) is in no rule: an unmaterialized state."""
    functions = [
        fn("entry", code="dispatch();"), fn("dispatch", code="lib_impl(); bench_impl();"),
        fn("lib_impl", code="leaf();"), fn("bench_impl", code="leaf2();"), fn("leaf"), fn("leaf2"),
    ]
    edges = [
        edge("entry", "dispatch", [{"from": "cpp:bench", "to": "cpp:bench"}, {"from": "cpp:unit", "to": "cpp:unit"}]),
        edge("dispatch", "lib_impl"),
        edge("dispatch", "bench_impl", [{"from": "cpp:bench", "to": "cpp:bench"}]),
        edge("lib_impl", "leaf"),
        edge("bench_impl", "leaf2"),
    ]
    tests = [
        {"name": "bench_test", "entry": ["entry"], "entryCtx": [{"entry": "entry", "ctx": ["cpp:bench"]}]},
        {"name": "unit_test", "entry": ["entry"], "entryCtx": [{"entry": "entry", "ctx": ["cpp:unit"]}]},
        {"name": "plain_test", "entry": ["entry"]},
        # cpp:other is on no edge at all: blocked on the guarded edge out of entry
        {"name": "blocked_test", "entry": ["entry"], "entryCtx": [{"entry": "entry", "ctx": ["cpp:other"]}]},
        {"name": "unit_only_test", "entry": ["dispatch"], "entryCtx": [{"entry": "dispatch", "ctx": ["cpp:unit"]}]},
    ]
    return {"base": {"functions": functions, "edges": edges}, "tests": tests}


class StepCtx(unittest.TestCase):
    def test_no_rules_enters_the_base_state(self):
        self.assertEqual(step_ctx(None, None), [None])
        self.assertEqual(step_ctx(None, "a"), [None])

    def test_specific_rules_match_their_own_context_only(self):
        rules = [{"from": "a", "to": "b"}, {"from": "c", "to": "d"}]
        self.assertEqual(step_ctx(rules, "a"), ["b"])
        self.assertEqual(step_ctx(rules, "x"), [])
        self.assertEqual(step_ctx(rules, None), [None])  # the base state passes when no rule matches it

    def test_base_rule_matches_the_base_state(self):
        rules = [{"to": "b"}, {"from": "a", "to": "c"}]
        self.assertEqual(step_ctx(rules, None), ["b"])
        self.assertEqual(step_ctx(rules, "a"), ["c"])
        self.assertEqual(step_ctx(rules, "x"), [])  # a specific rule exists: the base rule is not a wildcard

    def test_rules_without_a_specific_from_match_any_context(self):
        self.assertEqual(step_ctx([{"to": "b"}, {}], "x"), ["b", None])
        self.assertEqual(step_ctx([], "x"), [])
        self.assertEqual(step_ctx([], None), [None])


class TestsFor(unittest.TestCase):
    def setUp(self):
        self.g = Graph(atlas())

    def test_entry_ctx_separates_tests_that_share_an_entry(self):
        self.assertEqual(self.g.tests_for("leaf2"), ["bench_test", "plain_test"])
        self.assertEqual(self.g.tests_for("bench_impl"), ["bench_test", "plain_test"])

    def test_unmaterialized_entry_context_takes_one_step(self):
        # (dispatch, cpp:unit) and (entry, cpp:other) are states no rule names
        self.assertEqual(self.g.tests_for("leaf"), ["bench_test", "unit_test", "plain_test", "unit_only_test"])
        self.assertEqual(self.g.tests_for("entry"), ["bench_test", "unit_test", "plain_test", "blocked_test"])
        self.assertEqual(self.g.tests_for("dispatch"), ["bench_test", "unit_test", "plain_test", "unit_only_test"])

    def test_tested_functions(self):
        self.assertEqual(self.g.tested_functions(), {"entry", "dispatch", "lib_impl", "bench_impl", "leaf", "leaf2"})
        a = atlas()
        a["tests"] = a["tests"][1:2]
        self.assertEqual(Graph(a).tested_functions(), {"entry", "dispatch", "lib_impl", "leaf"})

    def test_plain_atlas_matches_tests_reaching(self):
        a = atlas()
        for e in a["base"]["edges"]:
            e.pop("ctx", None)
        for t in a["tests"]:
            t.pop("entryCtx", None)
        g = Graph(a)
        for fid in g.functions:
            self.assertEqual(g.tests_for(fid), g.tests_reaching(eval_ab.reach([fid], g.callers_of)), fid)


class Generate(unittest.TestCase):
    def setUp(self):
        with tempfile.TemporaryDirectory() as d:
            src, out = Path(d, "atlas.json"), Path(d, "questions.json")
            src.write_text(json.dumps(atlas()), encoding="utf-8")
            eval_ab.generate(Namespace(atlas=src, out=out, count=25))
            self.questions = json.loads(out.read_text(encoding="utf-8"))["questions"]

    def test_tests_truth_follows_contexts(self):
        truth = {q["target"]["id"]: [t["name"] for t in q["truth"]] for q in self.questions if q["category"] == "tests"}
        self.assertEqual(truth["leaf2"], ["bench_test", "plain_test"])
        self.assertEqual(truth["leaf"], ["bench_test", "unit_test", "plain_test", "unit_only_test"])

    def test_questions_state_the_non_test_scope(self):
        callers = (" Exclude functions defined in files compiled exclusively by test targets (e.g. *_test.cc); "
                   "include non-test target functions only.")
        hotspots = " Count only callers outside files compiled exclusively by test targets (e.g. *_test.cc)."
        ends = {"callers": callers, "direct_callers": callers, "impact": callers, "hotspots": hotspots}
        seen = set()
        for q in self.questions:
            if q["category"] in ends:
                self.assertTrue(q["question"].endswith(ends[q["category"]]), q["question"])
                seen.add(q["category"])
            else:
                self.assertNotIn("test targets", q["question"])
        self.assertEqual(seen, set(ends))


class Score(unittest.TestCase):
    def test_id_and_name_still_match(self):
        truth = [{"id": "a::f", "name": "f"}, {"id": "a::g", "name": "g"}]
        self.assertEqual(score(["a::f", "g"], truth), (1.0, 1.0, 1.0))
        self.assertEqual(score(["h"], truth)[0], 0.0)

    def test_bare_name_matches_a_target_suffixed_name(self):
        truth = [{"id": "db_bench::RandomString", "name": "RandomString (db_bench)"}]
        self.assertEqual(score(["RandomString"], truth), (1.0, 1.0, 1.0))
        self.assertEqual(score(["RandomString (db_bench)"], truth), (1.0, 1.0, 1.0))
        self.assertEqual(score(["Random"], truth)[0], 0.0)  # a prefix of the name is not the name
        self.assertEqual(score(["x"], [{"name": "x(int)"}])[0], 0.0)  # only " (" starts a target suffix

    def test_several_mains(self):
        truth = [{"id": "db_bench::main", "name": "main (db_bench)"}, {"id": "c_test::main", "name": "main (c_test)"},
                 {"id": "leveldb::Open", "name": "Open"}]
        self.assertEqual(score(["main (db_bench)", "main (c_test)", "Open"], truth), (1.0, 1.0, 1.0))
        recall, precision, _ = score(["main", "Open"], truth)  # an answer item counts once
        self.assertEqual((round(recall, 4), precision), (0.6667, 1.0))

    def test_tests_truth_has_no_id(self):
        self.assertEqual(score(["T.a"], [{"name": "T.a"}]), (1.0, 1.0, 1.0))


class GrepMock(unittest.TestCase):
    def test_grep_mode_ignores_contexts(self):
        g = Graph(atlas())
        mock = Mock(g, ["repo-atlas", "mcp", "atlas.json"])
        everyone = ["bench_test", "unit_test", "plain_test", "blocked_test", "unit_only_test"]
        ask = lambda category, target: mock.answer({"category": category, "target": target}, "grep")["answer"]  # noqa: E731
        self.assertEqual(ask("tests", {"id": "leaf2"}), everyone)
        self.assertEqual(ask("callers", {"id": "dispatch"}), ["entry"])
        self.assertEqual(ask("impact", {"id": "leaf"}), ["dispatch", "entry", "lib_impl"])
        self.assertEqual(ask("hotspots", {"scope": "src/", "top": 1}), ["dispatch"])
        self.assertIsNone(mock.mcp)  # no repo-atlas process was started


if __name__ == "__main__":
    unittest.main()
