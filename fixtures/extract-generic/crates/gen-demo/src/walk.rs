//! A trait from outside the workspace calls back into the workspace's implementation.
use std::fmt;

pub struct Countdown(pub u32);

impl Iterator for Countdown {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        if self.0 == 0 {
            return None;
        }
        self.0 -= 1;
        Some(self.0)
    }
}

pub struct Upper(pub String);

impl fmt::Write for Upper {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.push_str(&s.to_uppercase());
        Ok(())
    }
}

/// `Iterator::sum` calls `next` of the local's type
pub fn countdown_total(n: u32) -> u32 {
    let c = Countdown(n);
    c.sum()
}

/// a free function of `core::fmt` calls the `fmt::Write` implementation of its first argument
pub fn shout(text: &str) -> String {
    let mut out = Upper(String::new());
    let _ = fmt::write(&mut out, format_args!("{text}"));
    out.0
}

/// a value whose type is not written anywhere: no edge
pub fn unknown_total(n: u32) -> u32 {
    make(n).sum()
}

fn make(n: u32) -> Countdown {
    Countdown(n)
}
