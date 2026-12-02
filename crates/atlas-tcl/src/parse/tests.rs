use super::{Call, parse};

fn literals<'a>(call: &'a Call<'_>) -> Vec<Option<&'a str>> {
    call.words.iter().map(|word| word.literal()).collect()
}

#[test]
fn commands_words_and_comment_positions() {
    let calls = parse(" # first\n  one #arg ; # next\n\ttwo three\\ four\r\nα β; end");
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0].comment, Some("first"));
    assert_eq!(literals(&calls[0]), [Some("one"), Some("#arg")]);
    assert_eq!((calls[0].code.at.line, calls[0].code.at.col), (2, 3));
    assert_eq!(calls[1].comment, Some("next"));
    assert_eq!(literals(&calls[1]), [Some("two"), Some("three four")]);
    assert_eq!((calls[1].code.at.line, calls[1].code.at.col), (3, 2));
    assert_eq!(calls[2].words[1].text.at.col, 4);
}

#[test]
fn brace_quote_escape_and_continuation_rules() {
    let calls = parse("x {a {b} \\} $name [skip] \\\n\t indented} \"a \\[b] \\n\" \\\r\n  last");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        literals(&calls[0]),
        [
            Some("x"),
            Some("a {b} \\} $name [skip]  indented"),
            Some("a [b] \n"),
            Some("last"),
        ]
    );
    assert!(calls[0].words[1].subs.is_empty());
    assert_eq!(calls[0].words[3].text.at.line, 3);
    let comments = parse("# ignore \\\n second\nactive");
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].code.at.line, 3);
}

#[test]
fn substitutions_are_recursive_and_preserve_words() {
    let calls = parse(
        "cmd \"x [outer [inner]; next] $var\" ${literal name} $arr([index]) $name $suffix/foo",
    );
    let words = &calls[0].words;
    assert_eq!(words.len(), 6);
    assert!(words[1].literal().is_none());
    assert_eq!(words[1].subs.len(), 2);
    assert_eq!(literals(&words[1].subs[0]), [Some("outer"), None]);
    assert_eq!(
        literals(&words[1].subs[0].words[1].subs[0]),
        [Some("inner")]
    );
    assert_eq!(words[2].var, Some("literal name"));
    assert_eq!(literals(&words[3].subs[0]), [Some("index")]);
    assert_eq!(words[4].var, Some("name"));
    assert_eq!(words[5].var, None);
}

#[test]
fn expansion_parses_a_list_without_substitutions() {
    let calls = parse("{*}{cmd {$var ;} {[literal]}} {*}$args; x {*}");
    assert_eq!(
        literals(&calls[0]),
        [Some("cmd"), Some("$var ;"), Some("[literal]"), None]
    );
    assert_eq!(calls[0].words[3].var, Some("args"));
    assert_eq!(literals(&calls[1]), [Some("x"), Some("*")]);
}
