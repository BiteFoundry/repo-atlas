use crate::{
    config::{Execution, TestFormat},
    sandbox::{self, Invocation, RunOutput},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestStatus {
    Pass,
    Fail,
    Timeout,
    Error,
    Skip,
    Disabled,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCase {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub classname: String,
    pub name: String,
    pub status: TestStatus,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub tests: Vec<TestCase>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestOutcome {
    Completed(TestReport),
    RunnerError(String),
}

pub type TestKey<'a> = (&'a str, &'a str, &'a str);

impl TestReport {
    fn index(&self) -> Result<BTreeMap<TestKey<'_>, TestStatus>> {
        ensure!(!self.tests.is_empty(), "empty test report");
        let mut index = BTreeMap::new();
        for t in &self.tests {
            ensure!(!t.name.trim().is_empty(), "empty test name");
            let key = (t.suite.as_str(), t.classname.as_str(), t.name.as_str());
            ensure!(
                index.insert(key, t.status).is_none(),
                "duplicate test {key:?}"
            );
        }
        Ok(index)
    }
}

pub fn parse(format: TestFormat, bytes: &[u8]) -> Result<TestReport> {
    let report = match format {
        TestFormat::ExitCode => bail!("exit-code does not provide named test results"),
        TestFormat::Json => serde_json::from_slice(bytes)?,
        TestFormat::Junit | TestFormat::Ctest => junit(format, std::str::from_utf8(bytes)?)?,
    };
    report.index()?;
    Ok(report)
}

fn decode(text: &str) -> Result<String> {
    let mut parts = text.split('&');
    let mut value = parts.next().unwrap().to_owned();
    for part in parts {
        let (entity, rest) = part.split_once(';').context("unterminated XML entity")?;
        value.push(match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            s if s.starts_with("#x") => char::from_u32(u32::from_str_radix(&s[2..], 16)?)
                .context("invalid XML character")?,
            s if s.starts_with('#') => {
                char::from_u32(s[1..].parse()?).context("invalid XML character")?
            }
            _ => bail!("unknown XML entity {entity}"),
        });
        value.push_str(rest);
    }
    Ok(value)
}

// Consume attributes up to the tag delimiter, allowing '>' inside a quoted value.
fn attributes<'a>(xml: &mut &'a str) -> Result<BTreeMap<&'a str, String>> {
    let mut attrs = BTreeMap::new();
    loop {
        *xml = xml.trim_start();
        if xml.starts_with(['/', '>']) {
            return Ok(attrs);
        }
        let (key, rest) = xml.split_once('=').context("missing XML attribute value")?;
        let key = key.trim_end();
        ensure!(
            !key.is_empty() && !key.contains(['<', '>']) && !key.contains(char::is_whitespace),
            "invalid XML attribute"
        );
        let rest = rest.trim_start();
        let quote = rest.chars().next().context("missing XML quote")?;
        ensure!(matches!(quote, '"' | '\''), "unquoted XML attribute");
        let (value, tail) = rest[1..]
            .split_once(quote)
            .context("unterminated XML attribute")?;
        ensure!(
            !value.contains('<') && attrs.insert(key, decode(value)?).is_none(),
            "invalid XML attribute {key}"
        );
        *xml = tail;
    }
}

fn failure(tag: &str, message: &str, kind: &str) -> TestStatus {
    let message = message.to_ascii_lowercase();
    if message.contains("timeout") || kind.eq_ignore_ascii_case("timeout") {
        TestStatus::Timeout
    } else if tag == "error"
        || [
            "segfault",
            "illegal",
            "bad_command",
            "other_fault",
            "numerical",
            "exception",
            "subprocess aborted",
            "completed (",
        ]
        .iter()
        .any(|s| message.trim_start().starts_with(s))
    {
        TestStatus::Error
    } else {
        TestStatus::Fail
    }
}

fn junit(format: TestFormat, xml: &str) -> Result<TestReport> {
    use TestStatus::*;
    let mut xml = xml.trim_start_matches('\u{feff}');
    let mut tests = Vec::new();
    let mut case: Option<TestCase> = None;
    let mut suites = Vec::new();
    let mut stack = Vec::new();
    let mut root = false;
    while !xml.is_empty() {
        if !xml.starts_with('<') || xml.starts_with("<![CDATA[") {
            let text = if let Some(rest) = xml.strip_prefix("<![CDATA[") {
                let (text, tail) = rest.split_once("]]>").context("unterminated CDATA")?;
                xml = tail;
                text.to_owned()
            } else {
                let (text, tail) = xml.split_at(xml.find('<').unwrap_or(xml.len()));
                xml = tail;
                decode(text)?
            };
            ensure!(
                !stack.is_empty() || text.trim().is_empty(),
                "text outside JUnit root"
            );
            if stack.last() == Some(&"system-out")
                && text.contains("***Timeout")
                && let Some(t) = &mut case
            {
                t.status = Timeout;
            }
            continue;
        }
        if xml.starts_with("<!--") || xml.starts_with("<?") {
            let end = if xml.starts_with("<!--") { "-->" } else { "?>" };
            xml = xml.split_once(end).context("unterminated XML markup")?.1;
            continue;
        }
        let closing = xml.starts_with("</");
        xml = &xml[if closing { 2 } else { 1 }..];
        let n = xml
            .find(|c: char| c.is_whitespace() || "/>".contains(c))
            .context("truncated XML")?;
        let tag = &xml[..n];
        ensure!(!tag.is_empty() && !tag.contains('<'), "invalid XML tag");
        xml = xml[n..].trim_start();
        if closing {
            ensure!(stack.pop() == Some(tag), "unmatched </{tag}>");
        } else {
            if stack.is_empty() {
                ensure!(
                    !root && matches!(tag, "testsuites" | "testsuite"),
                    "invalid JUnit root"
                );
                root = true;
            }
            let attrs = attributes(&mut xml)?;
            let get = |k: &str| attrs.get(k).map_or("", String::as_str);
            match tag {
                "testsuite" => suites.push(get("name").to_owned()),
                "testcase" => {
                    ensure!(case.is_none(), "nested testcase");
                    let suite = suites.last().cloned().unwrap_or_default();
                    let (classname, name, result) = (get("classname"), get("name"), get("result"));
                    // GoogleTest does not run a disabled test. Before 1.8.1 only the name says
                    // that it is one, in any part of a parameterized name.
                    let disabled = result == "suppressed"
                        || format == TestFormat::Junit
                            && [name, classname, suite.as_str()]
                                .iter()
                                .any(|s| s.split('/').any(|part| part.starts_with("DISABLED_")));
                    let status = match get("status") {
                        "notrun" if disabled => Disabled,
                        "notrun" => Error,
                        "error" => Error,
                        "timeout" => Timeout,
                        "disabled" => Disabled,
                        "fail" | "failed" => Fail,
                        "skipped" => Skip,
                        // GTEST_SKIP() in a GoogleTest that writes no <skipped/> for it.
                        "run" | "" if result == "skipped" => Skip,
                        _ => Pass,
                    };
                    case = Some(TestCase {
                        suite,
                        classname: classname.into(),
                        name: name.into(),
                        status,
                    });
                }
                "failure" | "error" | "skipped" => {
                    let t = case.as_mut().context("result outside testcase")?;
                    t.status = match (t.status, tag) {
                        (Pass, "skipped") => Skip,
                        (s, "skipped") => s,
                        (s, _) => match (s, failure(tag, get("message"), get("type"))) {
                            (Timeout, _) | (_, Timeout) => Timeout,
                            (Error, _) | (_, Error) => Error,
                            _ => Fail,
                        },
                    };
                }
                _ => {}
            }
            if !xml.starts_with('/') {
                stack.push(tag);
                xml = xml.strip_prefix('>').context("invalid start tag")?;
                continue;
            }
            xml = &xml[1..];
        }
        xml = xml.strip_prefix('>').context("invalid closing tag")?;
        match tag {
            "testcase" => tests.push(case.take().context("missing testcase")?),
            "testsuite" => {
                suites.pop();
            }
            _ => {}
        }
    }
    ensure!(stack.is_empty(), "truncated JUnit report");
    Ok(TestReport { tests })
}

pub fn evaluate_output(out: &RunOutput, format: TestFormat, report: &Path) -> Result<TestOutcome> {
    use TestOutcome::*;
    let silent = out.stdout.is_empty() && out.stderr.is_empty();
    let fail = |what: String| {
        Ok(RunnerError(format!(
            "{what} ({})",
            sandbox::format_output_tail(out)
        )))
    };
    let fail_if_output = |what: String| {
        if silent {
            Ok(RunnerError(what))
        } else {
            fail(what)
        }
    };
    if out.timed_out {
        return fail_if_output("test runner timed out".into());
    }
    if format == TestFormat::ExitCode {
        let Some(code) = out.exit_code else {
            return fail_if_output("unexpected test runner exit None".into());
        };
        return Ok(Completed(TestReport {
            tests: vec![TestCase {
                suite: String::new(),
                classname: String::new(),
                name: "exit-code".into(),
                status: if code == 0 {
                    TestStatus::Pass
                } else {
                    TestStatus::Fail
                },
            }],
        }));
    }
    if !report.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return fail(format!("missing or irregular report {}", report.display()));
    }
    let parsed = fs::read(report)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| parse(format, &bytes));
    let report = match parsed {
        Ok(report) => report,
        Err(err) => return fail(err.to_string()),
    };
    if out.exit_code.is_none()
        || (out.exit_code != Some(0)
            && !report.tests.iter().any(|t| {
                matches!(
                    t.status,
                    TestStatus::Fail | TestStatus::Timeout | TestStatus::Error
                )
            }))
    {
        return fail_if_output(format!("unexpected test runner exit {:?}", out.exit_code));
    }
    Ok(Completed(report))
}

pub fn run(
    execution: &Execution,
    ctx: &sandbox::ProtectedContext,
    invocation: &Invocation,
    report: &Path,
) -> Result<TestOutcome> {
    run_detailed(execution, ctx, invocation, report).map(|(_, outcome)| outcome)
}

/// `run` and the exit code of the runner. None when a signal or the timeout ended it.
pub fn run_detailed(
    execution: &Execution,
    ctx: &sandbox::ProtectedContext,
    invocation: &Invocation,
    report: &Path,
) -> Result<(Option<i32>, TestOutcome)> {
    run_detailed_with_output(execution, ctx, invocation, report)
        .map(|(code, outcome, _)| (code, outcome))
}

/// `run_detailed` plus the formatted stdout/stderr tail from the test runner process.
pub fn run_detailed_with_output(
    execution: &Execution,
    ctx: &sandbox::ProtectedContext,
    invocation: &Invocation,
    report: &Path,
) -> Result<(Option<i32>, TestOutcome, String)> {
    let format = execution
        .test_format
        .ok_or_else(|| anyhow::anyhow!("missing execution.test_format"))?;
    if format != TestFormat::ExitCode {
        crate::measure::clear_output(report).map_err(anyhow::Error::msg)?;
    }
    let out = sandbox::run_with_context(execution, ctx, invocation)?;
    let tail = sandbox::format_output_tail(&out);
    Ok((out.exit_code, evaluate_output(&out, format, report)?, tail))
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestDiff<'a> {
    pub new_failures: Vec<TestKey<'a>>,
    pub timeouts: Vec<TestKey<'a>>,
    pub errors: Vec<TestKey<'a>>,
    pub missing: Vec<TestKey<'a>>,
    pub regressions: Vec<TestKey<'a>>,
}

pub fn diff_reports<'a>(
    s0: &'a TestReport,
    parent: &'a TestReport,
    candidate: &'a TestReport,
) -> Result<TestDiff<'a>> {
    use TestStatus::*;
    let (s0, parent, candidate) = (s0.index()?, parent.index()?, candidate.index()?);
    let mut diff = TestDiff::default();
    for (&key, &status) in &candidate {
        let prior = [s0.get(&key), parent.get(&key)];
        match status {
            Timeout => diff.timeouts.push(key),
            Error => diff.errors.push(key),
            Fail if prior != [Some(&Fail); 2] => diff.new_failures.push(key),
            Skip | Disabled if prior.contains(&Some(&Pass)) => diff.regressions.push(key),
            _ => {}
        }
    }
    diff.missing = s0
        .keys()
        .chain(parent.keys())
        .filter(|k| !candidate.contains_key(*k))
        .copied()
        .collect();
    diff.missing.sort_unstable();
    diff.missing.dedup();
    Ok(diff)
}

pub fn compare(s0: &TestReport, parent: &TestReport, candidate: &TestReport) -> Result<()> {
    let d = diff_reports(s0, parent, candidate)?;
    ensure!(
        d.new_failures.is_empty()
            && d.timeouts.is_empty()
            && d.errors.is_empty()
            && d.missing.is_empty()
            && d.regressions.is_empty(),
        "test regression: {d:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;
    use TestStatus::*;

    fn json(input: &str) -> Result<TestReport> {
        parse(TestFormat::Json, input.as_bytes())
    }

    #[test]
    fn json_requires_unique_named_cases() {
        let input = r#"{"tests":[{"name":"a","status":"pass"},{"name":"a","suite":"s","classname":"c","status":"skip"}]}"#;
        let report = json(input).unwrap();
        assert_eq!(report.index().unwrap()[&("s", "c", "a")], Skip);
        assert!(parse(TestFormat::ExitCode, input.as_bytes()).is_err());
        for bad in [
            r#"{"tests":[]}"#,
            r#"{"tests":[{"name":" ","status":"pass"}]}"#,
            r#"{"tests":[{"name":"a","status":"ok"}]}"#,
            r#"{"tests":[{"name":"a","status":"pass"},{"name":"a","status":"fail"}]}"#,
        ] {
            assert!(json(bad).is_err());
        }
    }

    #[test]
    fn junit_entities_and_structure() {
        let xml = r#"<?xml version="1.0"?>
            <testsuites><!-- <testcase/> --><testsuite name="s&amp;t">
            <testcase classname='&lt;c&gt;' name="&quot;A&apos; > B"/>
            <testcase name="b"><failure message="expected 2 > 1"/></testcase>
            <testcase name="c"><error/></testcase>
            <testcase name="d"><skipped/></testcase></testsuite></testsuites>"#;
        let report = parse(TestFormat::Junit, xml.as_bytes()).unwrap();
        assert_eq!(report.index().unwrap()[&("s&t", "<c>", "\"A' > B")], Pass);
        assert_eq!(
            report.tests.iter().map(|t| t.status).collect::<Vec<_>>(),
            [Pass, Fail, Error, Skip]
        );
        for bad in [
            "<testsuite><testcase name='t'/>",
            "<testsuite><testcase name='t'/><testcase name='&#116;'/></testsuite>",
            "<testsuite><testcase name='t'></testsuite>",
            "<testsuite><testcase name='t'/></testsuite>garbage",
        ] {
            assert!(parse(TestFormat::Junit, bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn ctest_failure_messages_and_output() {
        for (attrs, body, status) in [
            ("status='notrun'", "<skipped/>", Error),
            ("status='disabled'", "<skipped/>", Disabled),
            ("", "<failure type='Timeout'/>", Timeout),
            ("", "<failure message='timeout after 1s'/>", Timeout),
            (
                "",
                "<failure message='Failed'/><system-out><![CDATA[***Timeout <failure/>]]></system-out>",
                Timeout,
            ),
            ("", "<failure message='Failed'/>", Fail),
            (
                "",
                "<failure message='expected illegal argument exception'/>",
                Fail,
            ),
        ] {
            let xml =
                format!("<testsuite><testcase name='t' {attrs}>{body}</testcase></testsuite>");
            assert_eq!(
                parse(TestFormat::Ctest, xml.as_bytes()).unwrap().tests[0].status,
                status
            );
        }
        for msg in [
            "SEGFAULT",
            "ILLEGAL",
            "BAD_COMMAND",
            "OTHER_FAULT",
            "NUMERICAL",
            "Exception",
            "Subprocess aborted",
            "Completed (1)",
        ] {
            let xml = format!(
                "<testsuite><testcase name='t'><failure message='{msg}'/></testcase></testsuite>"
            );
            assert_eq!(
                parse(TestFormat::Ctest, xml.as_bytes()).unwrap().tests[0].status,
                Error
            );
        }
    }

    /// The status of one case of a suite, as GoogleTest and CTest write them.
    fn case_status(format: TestFormat, names: [&str; 3], attrs: &str, body: &str) -> TestStatus {
        let [suite, classname, name] = names;
        let xml = format!(
            "<testsuites><testsuite name='{suite}'><testcase name='{name}' \
             classname='{classname}' {attrs}>{body}</testcase></testsuite></testsuites>"
        );
        parse(format, xml.as_bytes()).unwrap().tests[0].status
    }

    #[test]
    fn googletest_disabled_and_skipped_cases() {
        let (suppressed, notrun) = ("status='notrun' result='suppressed'", "status='notrun'");
        let (ran, skipped) = (
            "status='run' result='completed'",
            "status='run' result='skipped'",
        );
        let failure = "<failure message='expected'/>";
        for (names, attrs, body, want) in [
            // since 1.8.1 the result says it
            (["S", "S", "DISABLED_T"], suppressed, "", Disabled),
            (["S", "S", "T"], suppressed, "", Disabled),
            // before it only the name, of the test or of its suite, in any of its parts
            (["S", "S", "DISABLED_T"], notrun, "", Disabled),
            (["DISABLED_S", "", "T"], notrun, "", Disabled),
            (["", "DISABLED_S", "T"], notrun, "", Disabled),
            (
                ["P/DISABLED_S", "P/DISABLED_S", "T/0"],
                notrun,
                "",
                Disabled,
            ),
            (["P/S", "P/S", "DISABLED_T/0"], notrun, "", Disabled),
            (["S", "S", "T"], notrun, "", Error),
            (["S", "S", "NOT_DISABLED_T"], notrun, "", Error),
            // --gtest_also_run_disabled_tests
            (["S", "S", "DISABLED_T"], ran, "", Pass),
            (["S", "S", "DISABLED_T"], ran, failure, Fail),
            // GTEST_SKIP(), with and without the element
            (["S", "S", "T"], skipped, "", Skip),
            (["S", "S", "T"], "result='skipped'", "", Skip),
            (["S", "S", "T"], skipped, "<skipped message='later'/>", Skip),
            (["S", "S", "T"], skipped, failure, Fail),
            (["S", "S", "T"], skipped, "<error/>", Error),
        ] {
            let got = case_status(TestFormat::Junit, names, attrs, body);
            assert_eq!(got, want, "{names:?} {attrs} {body}");
        }
        // CTest names its tests as the user did: a test that it could not run is an error.
        let ctest = |names, attrs| case_status(TestFormat::Ctest, names, attrs, "");
        assert_eq!(ctest(["S", "S", "DISABLED_T"], notrun), Error);
        assert_eq!(ctest(["DISABLED_S", "DISABLED_S", "T"], notrun), Error);
        assert_eq!(ctest(["S", "S", "T"], suppressed), Disabled);
    }

    #[test]
    fn a_disabled_test_may_stay_disabled_but_no_passing_test_becomes_one() {
        let report = |second: &str| {
            let xml = format!(
                "<testsuites><testsuite name='S'>\
                 <testcase name='T' classname='S' status='run' result='completed'/>\
                 <testcase name='DISABLED_U' classname='S' {second}/>\
                 </testsuite></testsuites>"
            );
            parse(TestFormat::Junit, xml.as_bytes()).unwrap()
        };
        let off = report("status='notrun' result='suppressed'");
        let on = report("status='run' result='completed'");
        assert_eq!(off.tests[1].status, Disabled);
        compare(&off, &off, &off).unwrap();
        compare(&off, &off, &on).unwrap();
        let key = ("S", "S", "DISABLED_U");
        for (s0, parent) in [(&on, &on), (&on, &off), (&off, &on)] {
            let diff = diff_reports(s0, parent, &off).unwrap();
            assert_eq!(diff.regressions, [key]);
            assert!(compare(s0, parent, &off).is_err());
        }
    }

    #[test]
    fn actual_ctest_junit() {
        let dir = temp("ctest");
        fs::write(
            dir.join("CTestTestfile.cmake"),
            r#"
add_test(ok "cmake" "-E" "true")
add_test(bad "cmake" "-E" "false")
add_test(off "cmake" "-E" "true")
set_tests_properties(off PROPERTIES DISABLED TRUE)
add_test(slow "cmake" "-E" "sleep" "2")
set_tests_properties(slow PROPERTIES TIMEOUT 0.2)
"#,
        )
        .unwrap();
        let result = std::process::Command::new("ctest")
            .current_dir(&dir)
            .args(["--output-junit", "report.xml"])
            .output();
        if !matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            let output = result.unwrap();
            assert!(!output.status.success());
            let xml = fs::read_to_string(dir.join("report.xml")).unwrap();
            let report = parse(TestFormat::Ctest, xml.as_bytes()).unwrap();
            let statuses: BTreeMap<_, _> = report
                .tests
                .iter()
                .map(|t| (t.name.as_str(), t.status))
                .collect();
            assert_eq!(
                statuses,
                BTreeMap::from([
                    ("ok", Pass),
                    ("bad", Fail),
                    ("off", Disabled),
                    ("slow", Timeout)
                ]),
                "{xml}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runner_failure_is_distinct_from_a_failed_test() {
        let dir = temp("test-output");
        let path = dir.join("results");
        let eval = |timed_out| {
            evaluate_output(
                &RunOutput {
                    exit_code: Some(8),
                    timed_out,
                    stdout: vec![],
                    stderr: vec![],
                },
                TestFormat::Json,
                &path,
            )
            .unwrap()
        };
        use TestOutcome::*;
        assert!(matches!(eval(false), RunnerError(_)));
        for body in [
            "bad",
            r#"{"tests":[]}"#,
            r#"{"tests":[{"name":"t","status":"pass"}]}"#,
        ] {
            fs::write(&path, body).unwrap();
            assert!(matches!(eval(false), RunnerError(_)));
        }
        fs::write(&path, r#"{"tests":[{"name":"t","status":"fail"}]}"#).unwrap();
        assert!(matches!(eval(true),RunnerError(s) if s == "test runner timed out"));
        assert!(matches!(eval(false), Completed(_)));
        let target = dir.join("target");
        fs::rename(&path, &target).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &path).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_file(&target, &path) {
            assert_eq!(e.raw_os_error(), Some(1314), "{e}");
            fs::create_dir(&path).unwrap();
        }
        assert!(matches!(eval(false), RunnerError(_)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runner_errors_keep_the_output() {
        let dir = temp("test-tail");
        let path = dir.join("results");
        let eval = |timed_out| {
            let out = RunOutput {
                exit_code: Some(8),
                timed_out,
                stdout: b"on stdout".into(),
                stderr: b"on stderr".into(),
            };
            match evaluate_output(&out, TestFormat::Json, &path).unwrap() {
                TestOutcome::RunnerError(e) => e,
                TestOutcome::Completed(_) => panic!("expected a runner error"),
            }
        };
        let tail = "(exit=Some(8)\nstderr:\non stderr\nstdout:\non stdout)";
        let missing = format!("missing or irregular report {} {tail}", path.display());
        assert_eq!(eval(false), missing);
        assert_eq!(eval(true), format!("test runner timed out {tail}"));
        for (body, prefix) in [
            (r#"{"tests":[]}"#, "empty test report"),
            (
                r#"{"tests":[{"name":"t","status":"pass"}]}"#,
                "unexpected test runner exit Some(8)",
            ),
        ] {
            fs::write(&path, body).unwrap();
            assert_eq!(eval(false), format!("{prefix} {tail}"));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_exit_code_is_one_named_test() {
        let missing = Path::new("no-report");
        let eval = |exit_code, timed_out| {
            let out = RunOutput {
                exit_code,
                timed_out,
                stdout: vec![],
                stderr: vec![],
            };
            evaluate_output(&out, TestFormat::ExitCode, missing).unwrap()
        };
        let completed = |code| match eval(Some(code), false) {
            TestOutcome::Completed(report) => report,
            TestOutcome::RunnerError(e) => panic!("{e}"),
        };
        let (pass, fail) = (completed(0), completed(3));
        assert_eq!(pass.index().unwrap()[&("", "", "exit-code")], Pass);
        assert_eq!(fail.index().unwrap()[&("", "", "exit-code")], Fail);
        for (code, timed_out) in [(None, false), (None, true), (Some(0), true)] {
            assert!(matches!(eval(code, timed_out), TestOutcome::RunnerError(_)));
        }
        compare(&pass, &pass, &pass).unwrap();
        compare(&fail, &fail, &fail).unwrap();
        compare(&fail, &fail, &pass).unwrap();
        assert!(compare(&pass, &pass, &fail).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn run_detailed_returns_the_exit_code() {
        let dir = temp("test-detailed");
        let report = dir.join("results");
        let mut execution = Execution {
            sandbox: crate::config::Sandbox::Custom,
            sandbox_cmd: Some(crate::config::CmdSpec::Args(
                ["/bin/sh", "-c"].map(String::from).into(),
            )),
            command_timeout_seconds: 60,
            ..Default::default()
        };
        let ctx = sandbox::ProtectedContext {
            original: dir.join("original"),
            prepared_dir: None,
            runs_dir: dir.join("runs"),
            extra_private: None,
            memory_file: None,
        };
        let invocation = Invocation {
            cwd: dir.clone(),
            argv: vec!["exit 3".into()],
            env: Default::default(),
            stage: sandbox::Stage::Test,
            mounts: vec![],
            stdin: vec![],
        };
        for (format, kept) in [(TestFormat::ExitCode, true), (TestFormat::Json, false)] {
            execution.test_format = Some(format);
            fs::write(&report, r#"{"tests":[{"name":"t","status":"fail"}]}"#).unwrap();
            let (code, outcome) = run_detailed(&execution, &ctx, &invocation, &report).unwrap();
            assert_eq!(code, Some(3));
            assert_eq!(matches!(outcome, TestOutcome::Completed(_)), kept);
            // A named report from before the run is removed, one of exit-code is not looked at.
            assert_eq!(report.exists(), kept);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_exit_code_run_keeps_its_output() {
        let dir = temp("test-with-output");
        let shell: &[&str] = if cfg!(windows) {
            &["cmd.exe", "/D", "/C"]
        } else {
            &["/bin/sh", "-c"]
        };
        let execution = Execution {
            sandbox: crate::config::Sandbox::Custom,
            sandbox_cmd: Some(crate::config::CmdSpec::Args(
                shell.iter().map(|s| s.to_string()).collect(),
            )),
            command_timeout_seconds: 60,
            test_format: Some(TestFormat::ExitCode),
            ..Default::default()
        };
        let invocation = Invocation {
            cwd: dir.clone(),
            argv: vec!["echo out&& echo err 1>&2&& exit 3".into()],
            env: Default::default(),
            stage: sandbox::Stage::Test,
            mounts: vec![],
            stdin: vec![],
        };
        // exit-code names no report, so the output is all that says what failed.
        let (code, outcome, tail) = run_detailed_with_output(
            &execution,
            &sandbox::ProtectedContext::default(),
            &invocation,
            &dir.join("no-report"),
        )
        .unwrap();
        assert_eq!(code, Some(3));
        match outcome {
            TestOutcome::Completed(report) => assert_eq!(report.tests[0].status, Fail),
            TestOutcome::RunnerError(e) => panic!("{e}"),
        }
        assert_eq!(tail, "exit=Some(3)\nstderr:\nerr\nstdout:\nout");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn promotion_compares_both_ancestors_by_name() {
        let report = |a, b| TestReport {
            tests: [a, b]
                .into_iter()
                .enumerate()
                .map(|(i, status)| TestCase {
                    name: format!("T{}", i + 1),
                    suite: String::new(),
                    classname: String::new(),
                    status,
                })
                .collect(),
        };
        let base = report(Fail, Pass);
        let fixed = report(Pass, Pass);
        compare(&base, &base, &base).unwrap();
        compare(&base, &base, &fixed).unwrap();
        assert!(compare(&base, &fixed, &base).is_err());
        assert!(compare(&fixed, &base, &base).is_err());
        for bad in [
            report(Pass, Fail),
            report(Timeout, Pass),
            report(Error, Pass),
            report(Fail, Skip),
            report(Fail, Disabled),
        ] {
            assert!(compare(&base, &base, &bad).is_err());
        }
        let mut short = report(Fail, Pass);
        short.tests.pop();
        assert!(compare(&short, &base, &short).is_err());
        assert!(compare(&base, &short, &short).is_err());
        assert!(compare(&short, &short, &report(Fail, Fail)).is_err());
    }
}
