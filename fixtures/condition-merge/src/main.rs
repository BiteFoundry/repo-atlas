pub fn sink() -> u8 {
    1
}

pub fn single_cond(flag: bool) -> u8 {
    if flag {
        return sink();
    }
    0
}

pub fn repeated_same_cond(flag: bool) -> u8 {
    let mut sum = 0;
    if flag {
        sum += sink();
    }
    if flag {
        sum += sink();
    }
    sum
}

pub fn left_first(left: bool, right: bool) -> u8 {
    let mut sum = 0;
    if left {
        sum += sink();
    }
    if right {
        sum += sink();
    }
    sum
}

pub fn right_first(left: bool, right: bool) -> u8 {
    let mut sum = 0;
    if right {
        sum += sink();
    }
    if left {
        sum += sink();
    }
    sum
}

pub fn cond_then_uncond(flag: bool) -> u8 {
    let mut sum = 0;
    if flag {
        sum += sink();
    }
    sum + sink()
}

pub fn uncond_then_cond(flag: bool) -> u8 {
    let mut sum = sink();
    if flag {
        sum += sink();
    }
    sum
}

pub fn all_uncond() -> u8 {
    sink() + sink()
}

pub fn match_two_arms(words: &[&str]) -> u8 {
    match words {
        ["rust-analyzer"] => sink(),
        ["rustup", "run", _, "rust-analyzer"] => sink(),
        _ => 0,
    }
}

pub fn single_clipped(shared_long_condition_prefix_exceeding_sixty_characters_00_only: bool) -> u8 {
    if shared_long_condition_prefix_exceeding_sixty_characters_00_only {
        return sink();
    }
    0
}

pub fn different_clipped_left_first(
    shared_long_condition_prefix_exceeding_sixty_characters_00_left: bool,
    shared_long_condition_prefix_exceeding_sixty_characters_00_right: bool,
) -> u8 {
    let mut sum = 0;
    if shared_long_condition_prefix_exceeding_sixty_characters_00_left {
        sum += sink();
    }
    if shared_long_condition_prefix_exceeding_sixty_characters_00_right {
        sum += sink();
    }
    sum
}

pub fn different_clipped_right_first(
    shared_long_condition_prefix_exceeding_sixty_characters_00_left: bool,
    shared_long_condition_prefix_exceeding_sixty_characters_00_right: bool,
) -> u8 {
    let mut sum = 0;
    if shared_long_condition_prefix_exceeding_sixty_characters_00_right {
        sum += sink();
    }
    if shared_long_condition_prefix_exceeding_sixty_characters_00_left {
        sum += sink();
    }
    sum
}

pub fn clipped_if_else(
    shared_long_condition_prefix_exceeding_sixty_characters_00_both: bool,
) -> u8 {
    if shared_long_condition_prefix_exceeding_sixty_characters_00_both {
        sink()
    } else {
        sink()
    }
}

pub fn clipped_else(shared_long_condition_prefix_exceeding_sixty_characters_00_else: bool) -> u8 {
    if shared_long_condition_prefix_exceeding_sixty_characters_00_else {
        0
    } else {
        sink()
    }
}

pub fn same_clipped_twice(
    shared_long_condition_prefix_exceeding_sixty_characters_00_same: bool,
) -> u8 {
    let mut sum = 0;
    if shared_long_condition_prefix_exceeding_sixty_characters_00_same {
        sum += sink();
        sum += sink();
    }
    sum
}

pub fn different_long_scrutinee_matches(
    very_long_match_scrutinee_alpha: Option<u8>,
    very_long_match_scrutinee_beta: Option<u8>,
) -> u8 {
    let mut sum = 0;
    match very_long_match_scrutinee_alpha {
        Some(_) => sum += sink(),
        None => {}
    }
    match very_long_match_scrutinee_beta {
        Some(_) => sum += sink(),
        None => {}
    }
    sum
}

pub fn shared_outer(outer: bool, inner: bool, other: bool) {
    if outer {
        if inner {
            sink();
        }
        if other {
            sink();
        }
    }
}

pub fn nested_else(outer: bool, inner: bool) {
    if outer {
        if inner {
        } else {
            sink();
        }
    }
}

pub fn nested_match(outer: bool, val: Option<u8>) {
    if outer {
        match val {
            Some(n) if n > 0 => {
                sink();
            }
            _ => {}
        }
    }
}

pub fn call_spawn(direct: bool, thread: bool) {
    if direct {
        sink();
    }
    if thread {
        std::thread::spawn(sink).join().unwrap();
    }
}

pub fn spawn_call(direct: bool, thread: bool) {
    if thread {
        std::thread::spawn(sink).join().unwrap();
    }
    if direct {
        sink();
    }
}

trait Handler {
    fn handle(&self);
}
struct First;
struct Second;
impl Handler for First {
    fn handle(&self) {}
}
impl Handler for Second {
    fn handle(&self) {}
}
fn route<H: Handler>(h: H) {
    h.handle();
}
fn main() {
    route(First);
    std::thread::spawn(|| route(Second)).join().unwrap();
    shared_outer(true, true, false);
    nested_else(true, false);
    nested_match(true, Some(1));
    call_spawn(true, true);
    spawn_call(true, true);
    assert_eq!(single_cond(true), 1);
    assert_eq!(repeated_same_cond(true), 2);
    assert_eq!(left_first(false, true), 1);
    assert_eq!(right_first(false, true), 1);
    assert_eq!(cond_then_uncond(false), 1);
    assert_eq!(uncond_then_cond(false), 1);
    assert_eq!(all_uncond(), 2);
    assert_eq!(
        match_two_arms(&["rustup", "run", "1.99.1", "rust-analyzer"]),
        1
    );
    assert_eq!(single_clipped(true), 1);
    assert_eq!(different_clipped_left_first(false, true), 1);
    assert_eq!(different_clipped_right_first(false, true), 1);
    assert_eq!(clipped_if_else(false), 1);
    assert_eq!(clipped_else(false), 1);
    assert_eq!(same_clipped_twice(true), 2);
    assert_eq!(different_long_scrutinee_matches(None, Some(1)), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_paths_reach_sink_without_first_branch_only() {
        assert_eq!(single_cond(false), 0);
        assert_eq!(single_cond(true), 1);
        assert_eq!(repeated_same_cond(true), 2);
        assert_eq!(left_first(false, true), 1);
        assert_eq!(right_first(false, true), 1);
        assert_eq!(cond_then_uncond(false), 1);
        assert_eq!(uncond_then_cond(false), 1);
        assert_eq!(all_uncond(), 2);
        assert_eq!(match_two_arms(&["rust-analyzer"]), 1);
        assert_eq!(
            match_two_arms(&["rustup", "run", "1.99.1", "rust-analyzer"]),
            1
        );
        assert_eq!(single_clipped(true), 1);
        assert_eq!(different_clipped_left_first(false, true), 1);
        assert_eq!(different_clipped_right_first(false, true), 1);
        assert_eq!(clipped_if_else(false), 1);
        assert_eq!(clipped_if_else(true), 1);
        assert_eq!(same_clipped_twice(true), 2);
        assert_eq!(different_long_scrutinee_matches(None, Some(1)), 1);
        assert_eq!(different_long_scrutinee_matches(Some(1), None), 1);
    }
}
