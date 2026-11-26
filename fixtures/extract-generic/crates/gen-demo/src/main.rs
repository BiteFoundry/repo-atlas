//! Fixed case for the generic narrowing and the `?` to From rule.
mod shapes;

use shapes::{Circle, Holder, Shape, Square, Unused};

#[derive(Debug)]
pub struct ParseError;

#[derive(Debug)]
pub enum AppError {
    Parse(ParseError),
}

impl From<ParseError> for AppError {
    fn from(e: ParseError) -> Self {
        AppError::Parse(e)
    }
}

/// generic: `S` is Square here and Circle through `twice`
fn total<S: Shape>(s: &S) -> u32 {
    s.area()
}

/// `impl Trait` argument handed on to `total`
fn twice(s: &impl Shape) -> u32 {
    total(s) * 2
}

/// a trait object: every implementation
fn dynamic(s: &dyn Shape) -> u32 {
    s.area()
}

fn parse(text: &str) -> Result<u32, ParseError> {
    text.trim().parse().map_err(|_| ParseError)
}

/// `?` turns ParseError into AppError with the From impl above
fn load(text: &str) -> Result<u32, AppError> {
    let n = parse(text)?;
    Ok(n + 1)
}

/// `?` inside a closure returns from the closure: no conversion to AppError here
fn load_later(text: &str) -> Result<u32, AppError> {
    let read = || -> Result<u32, ParseError> {
        let n = parse(text)?;
        Ok(n)
    };
    Ok(read().unwrap_or(0))
}

fn main() {
    let a = total(&Square(2));
    let b = twice(&Circle(3));
    let c = dynamic(&Unused);
    let holder = Holder { item: Square(1) };
    let d = holder.run();
    let e = load("4").unwrap_or(0) + load_later("5").unwrap_or(0);
    println!("{}", a + b + c + d + e);
}
