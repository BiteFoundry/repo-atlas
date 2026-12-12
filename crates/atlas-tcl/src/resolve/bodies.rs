use super::*;

pub(super) fn literal_body<'a>(word: &Word<'a>) -> Option<Text<'a>> {
    word.literal().filter(|s| *s != "-").map(|_| word.text)
}

pub(super) fn eval_index(name: &str, w: &[Word<'_>]) -> usize {
    match name {
        "uplevel" if arg(w, 1).is_some_and(|s| s.starts_with('#') || s.parse::<u32>().is_ok()) => 2,
        "uplevel" | "eval" => 1,
        _ => 0,
    }
}

pub(super) fn bodies<'a>(name: &str, w: &[Word<'a>], subs: &mut Vec<Call<'a>>) -> Vec<Text<'a>> {
    let mut expression = |i| {
        if let Some(text) = w.get(i).and_then(literal_body) {
            subs.extend(text.expr_subs());
        }
    };
    let mut indexes = Vec::new();
    match name {
        "if" => {
            let mut i = 2;
            loop {
                expression(i - 1);
                i += usize::from(arg(w, i) == Some("then"));
                indexes.push(i);
                if arg(w, i + 1) != Some("elseif") {
                    indexes.push(i + 1 + usize::from(arg(w, i + 1) == Some("else")));
                    break;
                }
                i += 3;
            }
        }
        "catch" | "try" => indexes.push(1),
        "eval" | "uplevel" => indexes.push(eval_index(name, w)),
        "while" => {
            expression(1);
            indexes.push(2);
        }
        "for" => {
            expression(2);
            indexes.extend([1, 4, 3]);
        }
        "expr" => (1..w.len()).for_each(expression),
        "foreach" | "lmap" => indexes.push(w.len() - 1),
        "switch" => return switch_bodies(w),
        _ => {}
    }
    indexes
        .into_iter()
        .filter_map(|i| literal_body(w.get(i)?))
        .collect()
}

fn switch_bodies<'a>(w: &[Word<'a>]) -> Vec<Text<'a>> {
    let mut args = w[1..].iter();
    while let Some(word) = args.next() {
        match word.literal() {
            Some("-exact" | "-glob" | "-regexp" | "-nocase") => {}
            Some("-matchvar" | "-indexvar") => {
                args.next();
            }
            Some("--") => {
                args.next();
                break;
            }
            _ => break,
        }
    }
    let arms = args.as_slice();
    let list;
    let arms = if let [word] = arms {
        list = literal_body(word).map_or_else(Vec::new, Text::list);
        &list
    } else {
        arms
    };
    arms.iter()
        .skip(1)
        .step_by(2)
        .filter_map(literal_body)
        .collect()
}
