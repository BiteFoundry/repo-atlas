//! Property: the separators between tokens (whitespace runs, line comments, nested block comments)
//! never change the hash, as long as two tokens stay separated. Uses a fixed-seed generator so a
//! failure repeats.
use atlas_model::hash::body_hash;

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() % items.len() as u64) as usize]
    }
}

const TOKENS: &[&str] = &[
    "fn",
    "let",
    "pub",
    "x",
    "foo_bar",
    "42",
    "u8",
    "값",
    "(",
    ")",
    "{",
    "}",
    "->",
    "::",
    ";",
    ",",
    "&",
    "<",
    ">",
    "=",
    "'a",
    "'static",
    "\"a  b\"",
    "\"// not a comment\"",
    "r#\"x /* y */ \"z\"\"#",
    "b\"q  r\"",
    "'\"'",
    "'\\''",
];
const SEPARATORS: &[&str] = &[
    " ",
    "  ",
    "\n",
    "\r\n",
    "\t",
    "\n    ",
    "/* c */",
    " /* a /* nested */ b */ ",
    "// line\n",
    "/// doc\n",
    "\u{a0}",
];

#[test]
fn separators_do_not_change_the_hash() {
    let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
    for round in 0..2000 {
        let len = 1 + (rng.next() % 24) as usize;
        let tokens: Vec<&str> = (0..len).map(|_| *rng.pick(TOKENS)).collect();
        let plain = tokens.join(" ");
        let mut noisy = String::new();
        for (i, t) in tokens.iter().enumerate() {
            if i > 0 {
                for _ in 0..1 + rng.next() % 3 {
                    noisy.push_str(rng.pick(SEPARATORS));
                }
            }
            noisy.push_str(t);
        }
        assert_eq!(
            body_hash(&plain),
            body_hash(&noisy),
            "round {round}\nplain: {plain:?}\nnoisy: {noisy:?}"
        );
    }
}
