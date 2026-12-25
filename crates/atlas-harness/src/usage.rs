//! What an agent's NDJSON output tells of the tokens and the money it used, and the total of a run.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One agent call's usage, or the sum of a run's. budget.json and report.json hold the fields that
/// say something.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_turns: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub agent_calls: u64,
}

impl AgentUsage {
    fn add_tokens(&mut self, other: &AgentUsage) {
        for (sum, n) in [
            (&mut self.input_tokens, other.input_tokens),
            (&mut self.output_tokens, other.output_tokens),
            (&mut self.cache_read_tokens, other.cache_read_tokens),
            (&mut self.cache_write_tokens, other.cache_write_tokens),
        ] {
            *sum = sum.saturating_add(n);
        }
    }

    /// Counts one more agent call, and what it used. A call that told no cost leaves the cost.
    pub fn add(&mut self, attempt: &AgentUsage) {
        self.agent_calls += 1;
        self.add_tokens(attempt);
        if let Some(cost) = attempt.cost_usd.filter(|c| c.is_finite()) {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + cost);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cost_usd.is_none() && self.total_tokens() == 0 && self.agent_calls == 0
    }

    pub fn total_tokens(&self) -> u64 {
        [
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
        .iter()
        .fold(self.input_tokens, |sum, n| sum.saturating_add(*n))
    }

    /// Whether the cost has reached `cap`. No cap, or no cost told, never has.
    pub fn cost_exceeded(&self, cap: Option<f64>) -> bool {
        cap.is_some_and(|c| self.cost_usd.unwrap_or(0.0) >= c)
    }

    /// Whether the tokens of all four kinds have reached `cap`. No cap never has.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn tokens_exceeded(&self, cap: Option<u64>) -> bool {
        cap.is_some_and(|c| self.total_tokens() >= c)
    }

    /// `agentUsage` of report.json, none of a run whose agents told nothing.
    pub fn to_report_json(&self, wins: usize) -> Option<Value> {
        if self.is_empty() {
            return None;
        }
        let mut v = json!(self);
        if let (Some(cost), true) = (self.cost_usd, wins > 0) {
            v["costPerWinUsd"] = json!(cost / wins as f64);
        }
        Some(v)
    }

    /// The total in budget.json, or in `agentUsage` of report.json.
    pub fn from_budget_json(v: &Value) -> Self {
        let n = |key: &str| v[key].as_u64().unwrap_or(0);
        Self {
            cost_usd: v["costUsd"].as_f64(),
            input_tokens: n("inputTokens"),
            output_tokens: n("outputTokens"),
            cache_read_tokens: n("cacheReadTokens"),
            cache_write_tokens: n("cacheWriteTokens"),
            num_turns: None,
            agent_calls: n("agentCalls"),
        }
    }

    /// Adds the fields that say something to `obj`, which stays as it is when none does.
    pub fn write_into(&self, obj: &mut Map<String, Value>) {
        if !self.is_empty()
            && let Value::Object(fields) = json!(self)
        {
            obj.extend(fields);
        }
    }
}

/// The counts of a provider's `usage`, whose cache fields are named `read` and `write`.
fn tokens(usage: &Value, read: &str, write: &str) -> AgentUsage {
    let n = |key: &str| usage[key].as_u64().unwrap_or(0);
    AgentUsage {
        input_tokens: n("input_tokens"),
        output_tokens: n("output_tokens"),
        cache_read_tokens: n(read),
        cache_write_tokens: n(write),
        ..AgentUsage::default()
    }
}

/// The usage that an agent's stdout tells: the `result` line of Claude's stream-json, or the sum
/// of Codex's `turn.completed` lines. A Claude run that was killed before its `result` has the
/// tokens of its `assistant` messages and no cost. None when no line tells of usage.
pub fn parse_usage(stdout: &[u8]) -> Option<AgentUsage> {
    const CLAUDE: (&str, &str) = ("cache_read_input_tokens", "cache_creation_input_tokens");
    let text = String::from_utf8_lossy(stdout);
    let lines = text.lines().map(str::trim).filter(|l| l.starts_with('{'));
    let mut result = None;
    // a message has a line for each of its blocks, the last with the most output
    let mut messages = BTreeMap::new();
    let mut turns = Vec::new();
    for v in lines.filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        match v["type"].as_str() {
            Some("result") => {
                result = Some(AgentUsage {
                    cost_usd: v["total_cost_usd"].as_f64(),
                    num_turns: v["num_turns"].as_u64(),
                    ..tokens(&v["usage"], CLAUDE.0, CLAUDE.1)
                });
            }
            Some("assistant") => {
                let message = &v["message"];
                let id = message["id"].as_str().unwrap_or_default().to_owned();
                messages.insert(id, tokens(&message["usage"], CLAUDE.0, CLAUDE.1));
            }
            Some("turn.completed") => {
                // Codex's `input_tokens` includes `cached_input_tokens`; store the uncached part in
                // `input_tokens` so `total_tokens()` matches Claude without double counting.
                let mut turn = tokens(
                    &v["usage"],
                    "cached_input_tokens",
                    "cache_write_input_tokens",
                );
                turn.input_tokens = turn.input_tokens.saturating_sub(turn.cache_read_tokens);
                turns.push(turn);
            }
            _ => {}
        }
    }
    result.or_else(|| {
        let parts: Vec<AgentUsage> = messages.into_values().chain(turns).collect();
        let mut sum = AgentUsage {
            num_turns: Some(parts.len() as u64),
            ..AgentUsage::default()
        };
        parts.iter().for_each(|part| sum.add_tokens(part));
        (!parts.is_empty()).then_some(sum)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(cost: Option<f64>, tokens: [u64; 4], turns: Option<u64>) -> AgentUsage {
        AgentUsage {
            cost_usd: cost,
            input_tokens: tokens[0],
            output_tokens: tokens[1],
            cache_read_tokens: tokens[2],
            cache_write_tokens: tokens[3],
            num_turns: turns,
            agent_calls: 0,
        }
    }

    const CLAUDE: &str = r#"{"type":"system","subtype":"init","session_id":"s","model":"m"}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"text","text":"a"}],"usage":{"input_tokens":4,"output_tokens":1,"cache_read_input_tokens":100,"cache_creation_input_tokens":20}}}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"tool_use","id":"t","name":"Edit","input":{}}],"usage":{"input_tokens":4,"output_tokens":30,"cache_read_input_tokens":100,"cache_creation_input_tokens":20}}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"{ not json"}]}}
{"type":"assistant","message":{"id":"msg_2","role":"assistant","content":[{"type":"text","text":"b"}],"usage":{"input_tokens":6,"output_tokens":12,"cache_read_input_tokens":120,"cache_creation_input_tokens":0}}}
"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":9000,"num_turns":3,"result":"done","total_cost_usd":0.0421,"usage":{"input_tokens":10,"output_tokens":45,"cache_read_input_tokens":220,"cache_creation_input_tokens":21,"server_tool_use":{"web_search_requests":0}}}
"#;

    #[test]
    fn a_finished_claude_run_tells_its_result() {
        let out = format!("{CLAUDE}{RESULT}");
        let want = usage(Some(0.0421), [10, 45, 220, 21], Some(3));
        assert_eq!(parse_usage(out.as_bytes()), Some(want.clone()));
        // whatever comes after it
        let late = format!("{RESULT}{CLAUDE}");
        assert_eq!(parse_usage(late.as_bytes()), Some(want));
    }

    #[test]
    fn a_killed_claude_run_tells_the_tokens_of_its_messages() {
        // the last line was cut when the run timed out
        let out = format!("{CLAUDE}{}", &RESULT[..RESULT.len() / 2]);
        let want = usage(None, [10, 42, 220, 20], Some(2));
        assert_eq!(parse_usage(out.as_bytes()), Some(want));
    }

    #[test]
    fn codex_turns_are_summed_and_have_no_cost() {
        let turn = |input: u64, cached: u64, output: u64| {
            let usage = json!({"input_tokens": input, "cached_input_tokens": cached,
                "output_tokens": output, "reasoning_output_tokens": 7});
            format!("{}\n", json!({"type": "turn.completed", "usage": usage}))
        };
        let start =
            "{\"type\":\"thread.started\",\"thread_id\":\"t\"}\n{\"type\":\"turn.started\"}\n";
        let one = format!("{start}{}", turn(900, 800, 40));
        let want = usage(None, [100, 40, 800, 0], Some(1));
        assert_eq!(parse_usage(one.as_bytes()), Some(want.clone()));
        assert_eq!(want.total_tokens(), 940);
        let written =
            "  {\"type\":\"turn.completed\",\"usage\":{\"cache_write_input_tokens\":5}}\r\n";
        let two = format!("{one}{}{written}", turn(100, 50, 2));
        let want = usage(None, [150, 42, 850, 5], Some(3));
        assert_eq!(parse_usage(two.as_bytes()), Some(want));
    }

    #[test]
    fn output_that_is_no_usage_tells_none() {
        for out in [
            "",
            "I changed the loop.\nDone.\n",
            "{\"type\":\"result\"\n{broken\n[1, 2]\n",
            "{\"type\":\"system\"}\n{\"usage\":{\"input_tokens\":9}}\n",
        ] {
            assert_eq!(parse_usage(out.as_bytes()), None, "{out}");
        }
        // a line that is no JSON, or no UTF-8, does not hide the others
        let mut out = b"warning: \xff\n{\"type\":\"turn.completed\",\"usa\n".to_vec();
        out.extend(b"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":3}}\n");
        let want = usage(None, [3, 0, 0, 0], Some(1));
        assert_eq!(parse_usage(&out), Some(want));
    }

    #[test]
    fn a_run_sums_its_calls_up_to_the_cap() {
        let mut sum = AgentUsage::default();
        assert!(sum.is_empty() && sum.to_report_json(3).is_none());
        assert!(!sum.cost_exceeded(None) && !sum.cost_exceeded(Some(0.5)));
        sum.add(&usage(Some(0.25), [10, 2, 30, 4], Some(5)));
        // Codex tells no cost, and a cost that is no number is not one
        sum.add(&usage(None, [1, 1, 1, 1], Some(1)));
        sum.add(&usage(Some(f64::NAN), [0; 4], None));
        sum.add(&usage(Some(0.5), [u64::MAX, 0, 0, 0], None));
        let want = AgentUsage {
            agent_calls: 4,
            ..usage(Some(0.75), [u64::MAX, 3, 31, 5], None)
        };
        assert_eq!(sum, want);
        assert_eq!(sum.total_tokens(), u64::MAX);
        assert!(sum.cost_exceeded(Some(0.75)) && !sum.cost_exceeded(Some(0.76)));
        assert!(!sum.cost_exceeded(None));
        // calls alone are not nothing
        let mut calls = AgentUsage::default();
        calls.add(&AgentUsage::default());
        assert!(!calls.is_empty() && !calls.cost_exceeded(Some(0.01)));
        assert_eq!(calls.to_report_json(1), Some(json!({"agentCalls": 1})));
    }

    #[test]
    fn the_tokens_of_a_run_reach_the_cap_at_its_total() {
        let sum = usage(None, [10, 2, 30, 4], None);
        assert_eq!(sum.total_tokens(), 46);
        assert!(!sum.tokens_exceeded(None));
        assert!(!sum.tokens_exceeded(Some(47)));
        assert!(sum.tokens_exceeded(Some(46)));
        assert!(sum.tokens_exceeded(Some(45)));
        // a run that used nothing has not reached a cap, and one past u64 has reached any
        assert!(!AgentUsage::default().tokens_exceeded(Some(1)));
        let full = usage(None, [u64::MAX, 1, 0, 0], None);
        assert!(full.tokens_exceeded(Some(u64::MAX)));
    }

    #[test]
    fn the_total_goes_to_the_report_and_to_the_budget_and_back() {
        let sum = AgentUsage {
            agent_calls: 2,
            ..usage(Some(0.5), [10, 2, 30, 0], None)
        };
        let fields = json!({"costUsd": 0.5, "inputTokens": 10, "outputTokens": 2,
            "cacheReadTokens": 30, "agentCalls": 2});
        assert_eq!(sum.to_report_json(0), Some(fields.clone()));
        let mut per_win = fields.clone();
        per_win["costPerWinUsd"] = json!(0.25);
        assert_eq!(sum.to_report_json(2), Some(per_win.clone()));
        assert_eq!(AgentUsage::from_budget_json(&per_win), sum);
        let tokens_only = usage(None, [0, 0, 0, 8], None);
        let report = tokens_only.to_report_json(4);
        assert_eq!(report, Some(json!({"cacheWriteTokens": 8})));

        let budget = json!({"elapsedSeconds": 7, "round": 2});
        let mut written = budget.clone();
        AgentUsage::default().write_into(written.as_object_mut().unwrap());
        assert_eq!(written.to_string(), budget.to_string());
        sum.write_into(written.as_object_mut().unwrap());
        assert_eq!(written["round"], 2);
        assert_eq!(written.as_object().unwrap().len(), 7);
        assert_eq!(AgentUsage::from_budget_json(&written), sum);
        // a file of before, or one that is not ours
        for old in [
            budget,
            Value::Null,
            json!({"costUsd": "1", "inputTokens": -1}),
        ] {
            assert!(AgentUsage::from_budget_json(&old).is_empty());
        }
    }
}
