pub(super) fn normalized(name: &str) -> &str {
    name.trim_start_matches("::")
}
pub(super) fn qualified(ns: &str, name: &str) -> String {
    if name.starts_with("::") || ns.is_empty() {
        normalized(name).into()
    } else {
        format!("{ns}::{name}")
    }
}

pub(super) fn split_name(name: &str) -> (&str, &str) {
    name.rsplit_once("::").unwrap_or(("", name))
}

pub(super) fn name_pattern(pattern: &str, name: &str) -> bool {
    let mut pat = pattern.chars();
    let mut text = name.chars();
    match (pat.next(), text.next()) {
        (Some('*'), _) => {
            let rest = pat.as_str().trim_start_matches('*');
            name_pattern(rest, "")
                || name
                    .char_indices()
                    .any(|(i, _)| name_pattern(rest, &name[i..]))
        }
        (Some('?'), Some(_)) => name_pattern(pat.as_str(), text.as_str()),
        (Some('\\'), c @ Some(_)) => pat.next() == c && name_pattern(pat.as_str(), text.as_str()),
        (Some('['), Some(c)) => {
            let Some((set, rest)) = pat.as_str().split_once(']') else {
                return false;
            };
            in_range(set, c) && name_pattern(rest, text.as_str())
        }
        (Some(p), Some(c)) => p == c && name_pattern(pat.as_str(), text.as_str()),
        (None, None) => true,
        _ => false,
    }
}

fn in_range(set: &str, c: char) -> bool {
    let mut set = set.chars().peekable();
    while let Some(start) = set.next() {
        let end = if set.next_if_eq(&'-').is_some() {
            set.next().unwrap_or('-')
        } else {
            start
        };
        if start.min(end) <= c && c <= start.max(end) {
            return true;
        }
    }
    false
}

pub(super) fn builtin(name: &str) -> bool {
    const BUILTINS: &str = "append apply array binary break catch cd chan clock close concat continue coroutine dict encoding eof error eval exec exit expr fblocked fconfigure fcopy file fileevent flush for foreach format gets glob global if incr info interp join lappend lassign lindex linsert list llength lmap load lrange lrepeat lreplace lreverse lsearch lset lsort namespace open package pid proc puts pwd read regexp regsub rename return scan seek set socket source split string subst switch tailcall tell throw time trace try unload unset update uplevel upvar variable vwait while yield yieldto zlib after auto_load unknown oo::class itcl::class
    bell bind bindtags clipboard destroy event focus font grab grid image lower option pack place raise selection tk tkwait winfo wm";
    name.starts_with('.')
        || widget(name)
        || BUILTINS.split_ascii_whitespace().any(|word| word == name)
}

pub(super) fn widget(name: &str) -> bool {
    const WIDGETS: &str = "button canvas checkbutton combobox entry frame label labelframe listbox menu menubutton message notebook panedwindow progressbar radiobutton scale scrollbar separator sizegrip spinbox text toplevel treeview";
    WIDGETS
        .split_ascii_whitespace()
        .any(|word| word == name.strip_prefix("ttk::").unwrap_or(name))
}
