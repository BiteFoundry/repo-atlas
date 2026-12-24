//! Synchronous JSON-RPC 2.0 / MCP (2024-11-05 & 2025-03-26 with batch) line handler.

use super::{ProtocolVersion, SessionState, ToolCallResult};
use serde_json::{Value, json};

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

type RpcError = (i64, String);

/// How to read the answers, sent once in the `initialize` result.
const INSTRUCTIONS: &str = "Repo Atlas answers from a static call graph of one snapshot (snapshot, scope.crates in every answer). Read every answer as a lower bound: a listed edge or path was found in the indexed build configuration; a missing one is not proof of absence. Edges with conf: \"inferred\" (virtual or dynamic dispatch, function pointers, channels) are candidates the analysis could not rule out, and via: \"mono\" edges were recovered from the compiler's instantiated code rather than read in the source. atlas_trace with direct_only: true leaves inferred edges out of the neighbors and of the command path; reachableWithInferred then says whether a path exists only with them. atlas_trace with targets lists the neighbors of several functions at once, one row per neighbor with viaTargets (mode: \"batch_neighbors\"); direction keeps inbound or outbound only, file_prefix keeps neighbors in files under that path, and compact: true leaves out project, lang, scope, crate, ctx, candidates and call site col and loopDepth, never cond, completeness or counts. atlas_path gives a shortest call path between two functions with the branch conditions on it (conditionKind: \"static_syntax\": the guards' source text, not evaluated, so a path whose conditions cannot all hold is still listed). outbound.completeness \"exact_within_scope\" means every call in the function resolved to an indexed function or to one outside the repository (externalCalls, counted apart), for this build configuration and index scope only (other #if branches, targets and code outside scope.crates are not covered); \"lower_bound\" means unresolved, indirect or unindexed calls remain (unresolvedCalls, indirectCalls, unindexedCalls); \"unknown\" means the data lacks one of those counts. inbound has no completeness: callers are always a lower bound, because a caller outside the index, in another configuration or behind an unresolved call is not seen. found: false with reason \"not_in_index\" means this snapshot has no such function, not that the source has none. On a dyn edge, candidates is how many dynamic-dispatch targets share that call site: 1 is the only possible target, a large number is a wide guess. via: \"macro:<name>\" is a direct call written in the expansion of macro <name>; via: \"callback:<name>\" is a callable passed as an argument to the unindexed external function <name>, which may call it (conf: \"inferred\"). A function with partial: true was seen only in translation units that had compile errors, so calls in it may be missing: its completeness is \"lower_bound\" whatever its counts say. snapshot.overlay is there when the server runs with --delta, a personal workspace patch over the base atlas: applied: true means the answers include the workspace's changes (functionsChanged, functionsRemoved, edgeSourcesChanged); applied: false with a reason means the patch was made for another base, and the answers are the base alone. atlas_impact answers what one change touches: change is rename, signature, body, delete or move; counts and risk (score, level and the factors that add up to it) come with every answer, and section (summary, direct, transitive, commands, surfaces, tests) picks the one list paged by offset/limit, so follow nextOffset or ask another section rather than raising limit. Its completeness is \"lower_bound\" whenever a caller was reached over an inferred edge. atlas_tests_for lists the tests that reach a function, each with source static, coverage, static+coverage or file_map (the coverage sidecar maps the test to the function's file: a shared-file association without evidence that the test ran the function; counts.fileMap, when there are any, has how many of counts.total are such, and they do not lower the no_tests risk of atlas_impact); with hasCoverageSidecar: false only static reachability was used, so a test that reaches the function at run time alone is missing. In both, a pure virtual or declared-only method has no function of its own: the answer is for all its overriders (target.declarationOnly: true, target.expandedTo) and is a lower bound. With --coverage, both also use a coverage sidecar (repo-atlas-coverage/1, from repo-atlas ingest-coverage) and say hasCoverageSidecar: true. atlas_hotspots ranks functions to refactor first by a weighted score of static complexity, fan-in and fan-out, computed from the snapshot, and, with --metrics (a repo-atlas-metrics/1 sidecar from ingest-profile and ingest-history), profile CPU share and change history (hasProfile, hasHistory); every row lists the factors behind its score. History is file-level (historyGranularity: \"file\"): every function of a file shares that file's churn, authors and OWNERS, so it tells which files change often, not which function did. Both sidecars are read again on the next call after their file changes; a missing file means no sidecar, and one that cannot be read or parsed makes the calls that use it tool errors (isError) until it is fixed. atlas_refs lists the functions that reference a non-call C/C++ repository symbol (type, field, global, enumerator or macro), with read, write or may_write access on fields and globals (may_write: its address is passed on as a non-const pointer or reference, a write that may happen; counts.mayWrites); hasRefs: false means the atlas has no reference index (not C/C++, or built before it existed), and like callers the rows are a lower bound. A function's semHash is a hash of its code after preprocessing and depHash one of what it calls and references; when both atlases have them (hasSemHash: true), atlas_graph_diff adds semChanged (the code's meaning changed), depChanged (what it calls or references changed) and cosmeticOnly (the text changed, the meaning and dependencies did not). atlas_smells lists structural smells found by fixed rules (god_function, hub, module_cycle, duplicate, unreached, global_state, nested_loop, loop_hot_op, redundant_call), each with a severity, a score, the reason and the metrics behind it; counts has every kind's total, and a row is a place worth a look, not a verdict. When the server runs with --data NAME=PATH given more than once, it holds several named snapshots: every tool takes snapshot: \"<name>\" to pick one, the first --data is the default, and snapshot.name in every answer says which one answered. atlas_graph_diff then compares two of them without reading files (baseSnapshot, headSnapshot). --report, --delta, --coverage, --metrics and --repo belong to the default snapshot only. With --repo <checkout>, every function in the answers of atlas_search, atlas_trace, atlas_path, atlas_symbol and atlas_refs has freshness: \"unchanged\" or \"modified\" when its file still has or no longer has the bytes the atlas was built from, \"unknown\" when the atlas has no hash for it or the file is missing or outside the checkout; in a modified file, lines and calls may be out of date. Each snapshot's file is read again when it changes; one that cannot be read makes only the calls for that snapshot tool errors (isError) until it is fixed.";

/// Whether the line is a `tools/call` request, alone or inside a batch.
pub(crate) fn line_has_tool_call(raw: &str) -> bool {
    let is_call = |v: &Value| v.get("method").and_then(Value::as_str) == Some("tools/call");
    match serde_json::from_str::<Value>(raw.trim()) {
        Ok(Value::Array(items)) => items.iter().any(is_call),
        Ok(message) => is_call(&message),
        Err(_) => false,
    }
}

/// Handles one stdin line; `Some` is a single-line JSON response, `None` means write nothing.
pub(crate) fn handle_line<F>(
    raw: &str,
    state: &mut SessionState,
    call_tool: &mut F,
) -> Option<String>
where
    F: FnMut(&str, Value) -> ToolCallResult,
{
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let response = match serde_json::from_str::<Value>(raw) {
        Err(e) => Some(error(
            Value::Null,
            PARSE_ERROR,
            &format!("Parse error: {e}"),
        )),
        Ok(Value::Array(items)) if !items.is_empty() => {
            let responses: Vec<Value> = items
                .into_iter()
                .filter_map(|item| handle_message(item, state, call_tool))
                .collect();
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        Ok(message) => handle_message(message, state, call_tool),
    };
    response.map(|v| v.to_string())
}

fn handle_message<F>(message: Value, state: &mut SessionState, call_tool: &mut F) -> Option<Value>
where
    F: FnMut(&str, Value) -> ToolCallResult,
{
    let Value::Object(mut message) = message else {
        let msg = "Invalid Request: expected a JSON-RPC object or a non-empty batch";
        return Some(error(Value::Null, INVALID_REQUEST, msg));
    };
    let id = match message.remove("id") {
        None => None,
        Some(id @ (Value::String(_) | Value::Number(_) | Value::Null)) => Some(id),
        Some(_) => {
            let msg = "Invalid Request: id must be a string, number or null";
            return Some(error(Value::Null, INVALID_REQUEST, msg));
        }
    };
    let params = message.remove("params").unwrap_or(Value::Null);
    let jsonrpc = message.get("jsonrpc").and_then(Value::as_str);
    let Some(method) = message
        .get("method")
        .and_then(Value::as_str)
        .filter(|_| jsonrpc == Some("2.0"))
    else {
        let msg = "Invalid Request: expected \"jsonrpc\": \"2.0\" and a string \"method\"";
        return Some(error(id.unwrap_or(Value::Null), INVALID_REQUEST, msg));
    };
    let Some(id) = id else {
        if method == "notifications/initialized" {
            state.initialized = true;
        }
        return None;
    };
    let outcome = match method {
        "initialize" => {
            state.version = match params.get("protocolVersion").and_then(Value::as_str) {
                Some("2024-11-05") => ProtocolVersion::V2024_11_05,
                _ => ProtocolVersion::V2025_03_26,
            };
            Ok(json!({
                "protocolVersion": state.version.as_str(),
                "serverInfo": {"name": "repo-atlas", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"tools": {}},
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": super::tools::definitions(state.version)})),
        "tools/call" => tools_call(params, call_tool),
        other => Err((METHOD_NOT_FOUND, format!("Method not found: {other}"))),
    };
    Some(match outcome {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, msg)) => error(id, code, &msg),
    })
}

fn tools_call<F>(params: Value, call_tool: &mut F) -> Result<Value, RpcError>
where
    F: FnMut(&str, Value) -> ToolCallResult,
{
    let invalid = |msg: &str| (INVALID_PARAMS, format!("Invalid params: {msg}"));
    let Value::Object(mut params) = params else {
        return Err(invalid("tools/call params must be an object"));
    };
    let Some(Value::String(name)) = params.remove("name") else {
        return Err(invalid("tools/call params.name must be a string"));
    };
    let arguments = match params.remove("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(args @ Value::Object(_)) => args,
        Some(_) => return Err(invalid("tools/call params.arguments must be an object")),
    };
    match call_tool(&name, arguments) {
        ToolCallResult::Ok(value) => {
            Ok(json!({"content": [{"type": "text", "text": value.to_string()}]}))
        }
        ToolCallResult::ToolError(msg) => {
            Ok(json!({"content": [{"type": "text", "text": msg}], "isError": true}))
        }
        ToolCallResult::InvalidParams(msg) => Err((INVALID_PARAMS, msg)),
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn fake_tool(name: &str, args: Value) -> ToolCallResult {
        match name {
            "echo" => ToolCallResult::Ok(json!({"args": args, "note": "line1\nline2"})),
            "missing_fn" => ToolCallResult::ToolError("no function named Nope".into()),
            other => ToolCallResult::InvalidParams(format!("unknown tool: {other}")),
        }
    }

    /// Sends one line and parses the response, asserting it is a single compact line.
    fn send(state: &mut SessionState, line: &str) -> Option<Value> {
        let out = handle_line(line, state, &mut fake_tool)?;
        assert!(
            !out.contains('\n') && !out.contains('\r'),
            "multi-line response: {out}"
        );
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(out, value.to_string(), "response is not compact");
        Some(value)
    }

    fn rpc_error(id: Value, code: i64) -> (Value, Value) {
        (id, json!(code))
    }

    fn error_of(response: &Value) -> (Value, Value) {
        assert_eq!(response["jsonrpc"], "2.0");
        assert!(response.get("result").is_none(), "{response}");
        (response["id"].clone(), response["error"]["code"].clone())
    }

    fn call(state: &mut SessionState, id: Value, params: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params});
        send(state, &line.to_string()).unwrap()
    }

    #[test]
    fn initialize_echoes_known_versions_and_falls_back_to_2025_03_26() {
        let cases = [
            (
                json!({"protocolVersion": "2024-11-05"}),
                ProtocolVersion::V2024_11_05,
            ),
            (
                json!({"protocolVersion": "2025-03-26"}),
                ProtocolVersion::V2025_03_26,
            ),
            (
                json!({"protocolVersion": "2099-01-01"}),
                ProtocolVersion::V2025_03_26,
            ),
            (json!({}), ProtocolVersion::V2025_03_26),
        ];
        for (params, version) in cases {
            let mut state = SessionState {
                version: ProtocolVersion::V2024_11_05,
                initialized: false,
            };
            let line =
                json!({"jsonrpc": "2.0", "id": "init-1", "method": "initialize", "params": params});
            let resp = send(&mut state, &line.to_string()).unwrap();
            assert_eq!(state.version, version);
            assert_eq!(
                resp,
                json!({"jsonrpc": "2.0", "id": "init-1", "result": {
                    "protocolVersion": version.as_str(),
                    "serverInfo": {"name": "repo-atlas", "version": env!("CARGO_PKG_VERSION")},
                    "capabilities": {"tools": {}},
                    "instructions": INSTRUCTIONS,
                }})
            );
            for word in [
                "lower bound",
                "inferred",
                "mono",
                "direct_only",
                "exact_within_scope",
                "inbound",
                "atlas_hotspots",
                "atlas_refs",
                "hasSemHash",
                "historyGranularity",
                "--coverage",
                "--metrics",
                "atlas_path",
                "unindexedCalls",
                "may_write",
                "freshness",
                "--repo",
                "file_map",
                "counts.fileMap",
            ] {
                assert!(INSTRUCTIONS.contains(word), "{word}");
            }
        }
        let mut state = SessionState::default();
        let resp = send(
            &mut state,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
        )
        .unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2025-03-26");
    }

    #[test]
    fn notifications_never_answer_and_initialized_sets_state() {
        let mut state = SessionState::default();
        let line = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert_eq!(send(&mut state, line), None);
        assert!(state.initialized);
        let mut called = false;
        let mut tool = |_: &str, _: Value| {
            called = true;
            ToolCallResult::Ok(Value::Null)
        };
        for line in [
            r#"{"jsonrpc":"2.0","method":"ping"}"#,
            r#"{"jsonrpc":"2.0","method":"no/such/method"}"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"echo"}}"#,
        ] {
            assert_eq!(handle_line(line, &mut state, &mut tool), None, "{line}");
        }
        assert!(!called, "a notification must not run a tool");
    }

    #[test]
    fn ping_preserves_string_int_and_null_ids() {
        let mut state = SessionState::default();
        for id in [json!("abc-1"), json!(7), json!(-3), json!(null)] {
            let line = json!({"jsonrpc": "2.0", "id": id, "method": "ping"}).to_string();
            let resp = send(&mut state, &line).unwrap();
            assert_eq!(resp, json!({"jsonrpc": "2.0", "id": id, "result": {}}));
        }
        let resp = send(&mut state, r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#).unwrap();
        assert!(resp["id"].is_u64(), "integer id must stay a number");
    }

    #[test]
    fn tools_list_returns_definitions_for_negotiated_version() {
        let mut state = SessionState::default();
        send(
            &mut state,
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        let resp = send(
            &mut state,
            r#"{"jsonrpc":"2.0","id":"l","method":"tools/list"}"#,
        )
        .unwrap();
        let tools = super::super::tools::definitions(ProtocolVersion::V2024_11_05);
        assert_eq!(
            resp,
            json!({"jsonrpc": "2.0", "id": "l", "result": {"tools": tools}})
        );
    }

    #[test]
    fn tools_call_ok_wraps_compact_json_text() {
        let mut state = SessionState::default();
        let resp = call(
            &mut state,
            json!(5),
            json!({"name": "echo", "arguments": {"q": "a\nb"}}),
        );
        let expected_text = json!({"args": {"q": "a\nb"}, "note": "line1\nline2"}).to_string();
        assert_eq!(
            resp,
            json!({"jsonrpc": "2.0", "id": 5, "result": {"content": [{"type": "text", "text": expected_text}]}})
        );
        assert!(resp["result"].get("isError").is_none());
        assert!(resp["result"].get("structuredContent").is_none());
        for params in [
            json!({"name": "echo"}),
            json!({"name": "echo", "arguments": null}),
        ] {
            let resp = call(&mut state, json!("x"), params);
            let text: Value =
                serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(text["args"], json!({}));
        }
    }

    #[test]
    fn tools_call_tool_error_is_result_with_is_error() {
        let mut state = SessionState::default();
        let resp = call(
            &mut state,
            json!("e"),
            json!({"name": "missing_fn", "arguments": {}}),
        );
        assert_eq!(
            resp,
            json!({"jsonrpc": "2.0", "id": "e", "result": {
                "content": [{"type": "text", "text": "no function named Nope"}],
                "isError": true,
            }})
        );
    }

    #[test]
    fn tools_call_invalid_params_is_32602() {
        let mut state = SessionState::default();
        let resp = call(&mut state, json!(9), json!({"name": "nope"}));
        assert_eq!(
            resp,
            json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -32602, "message": "unknown tool: nope"}})
        );
        for params in [
            json!(null),
            json!([1]),
            json!({}),
            json!({"name": 3}),
            json!({"name": "echo", "arguments": []}),
            json!({"name": "echo", "arguments": "x"}),
        ] {
            let resp = call(&mut state, json!(9), params.clone());
            assert_eq!(error_of(&resp), rpc_error(json!(9), -32602), "{params}");
        }
    }

    #[test]
    fn accepts_lf_crlf_and_escaped_newlines_and_skips_blank_lines() {
        let mut state = SessionState::default();
        for ending in ["\n", "\r\n", ""] {
            let line = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}{ending}"#);
            assert_eq!(send(&mut state, &line).unwrap()["result"], json!({}));
        }
        for blank in ["", "\n", "\r\n", "  \t \r\n"] {
            assert_eq!(handle_line(blank, &mut state, &mut fake_tool), None);
        }
        let line = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"echo\",\"arguments\":{\"q\":\"x\\ny\"}}}\r\n";
        let resp = send(&mut state, line).unwrap();
        let text: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["args"]["q"], "x\ny");
    }

    #[test]
    fn parse_error_is_32700_with_null_id_and_session_continues() {
        let mut state = SessionState::default();
        let resp = send(&mut state, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\n").unwrap();
        assert_eq!(error_of(&resp), rpc_error(json!(null), -32700));
        assert!(resp["error"]["message"].is_string());
        let resp = send(&mut state, r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#).unwrap();
        assert_eq!(resp, json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
    }

    #[test]
    fn invalid_requests_are_32600() {
        let mut state = SessionState::default();
        let cases = [
            ("[]", json!(null)),
            ("42", json!(null)),
            (r#""ping""#, json!(null)),
            ("null", json!(null)),
            (r#"{"id":5,"method":"ping"}"#, json!(5)),
            (r#"{"jsonrpc":"1.0","id":"s","method":"ping"}"#, json!("s")),
            (r#"{"jsonrpc":"2.0","id":6,"method":7}"#, json!(6)),
            (r#"{"jsonrpc":"2.0","id":6}"#, json!(6)),
            (r#"{"jsonrpc":"2.0","method":7}"#, json!(null)),
            (
                r#"{"jsonrpc":"2.0","id":{"a":1},"method":"ping"}"#,
                json!(null),
            ),
            (r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#, json!(null)),
            (
                r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
                json!(null),
            ),
        ];
        for (line, id) in cases {
            let resp = send(&mut state, line).unwrap();
            assert_eq!(error_of(&resp), rpc_error(id, -32600), "{line}");
        }
    }

    #[test]
    fn unknown_method_is_32601_with_same_id() {
        let mut state = SessionState::default();
        let resp = send(
            &mut state,
            r#"{"jsonrpc":"2.0","id":"u","method":"resources/list"}"#,
        )
        .unwrap();
        assert_eq!(error_of(&resp), rpc_error(json!("u"), -32601));
    }

    #[test]
    fn batch_answers_requests_only_in_order() {
        let mut state = SessionState::default();
        let line = r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{"name":"missing_fn"}},{"jsonrpc":"2.0","id":2,"method":"nope"},7]"#;
        let resp = send(&mut state, line).unwrap();
        assert!(state.initialized);
        let items = resp.as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        assert_eq!(items[1]["id"], "c");
        assert_eq!(items[1]["result"]["isError"], true);
        assert_eq!(error_of(&items[2]), rpc_error(json!(2), -32601));
        assert_eq!(error_of(&items[3]), rpc_error(json!(null), -32600));
    }

    #[test]
    fn batch_of_only_notifications_writes_nothing() {
        let mut state = SessionState::default();
        let line = r#"[{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","method":"x"}]"#;
        assert_eq!(send(&mut state, line), None);
        assert!(state.initialized);
    }

    #[test]
    fn line_has_tool_call_detects_single_and_batch() {
        let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo"}}"#;
        assert!(line_has_tool_call(call));
        assert!(line_has_tool_call(&format!("  {call}\r\n")));
        assert!(line_has_tool_call(&format!(
            r#"[{{"jsonrpc":"2.0","id":0,"method":"ping"}},{call}]"#
        )));
        assert!(!line_has_tool_call(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#
        ));
        assert!(!line_has_tool_call(
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},1]"#
        ));
        assert!(!line_has_tool_call(r#"{"method":"tools/call""#));
        assert!(!line_has_tool_call(""));
        assert!(!line_has_tool_call("[]"));
    }
}
