//! The JSON text of the data files. serde_json is the reference for both directions: the reader
//! leaves to it whatever it does not take, and the writer gives the same bytes.

pub(crate) mod read;
mod write;

pub use write::write;

/// Whether the compiler makes a few vector instructions of [`bits`].
const VECTORS: bool = cfg!(any(target_feature = "sse2", target_feature = "neon"));

/// How many bytes `text` starts with that stand in a string as they are: no quote, no backslash
/// and no control character.
#[inline(always)]
fn plain_len(text: &[u8]) -> usize {
    if VECTORS && let Some(block) = text.first_chunk() {
        return match bits(block, is_special) {
            0 => plain_len_after(text, 16),
            special => special.trailing_zeros() as usize,
        };
    }
    match text.first_chunk() {
        Some(word) => special_in(word).unwrap_or_else(|| plain_len_after(text, 8)),
        None => text.iter().take_while(|&&b| !is_special(b)).count(),
    }
}

/// [`plain_len`] when the first `at` bytes, and those are 8 or more, are known to be plain.
fn plain_len_after(text: &[u8], mut at: usize) -> usize {
    while VECTORS && let Some(block) = text[at..].first_chunk() {
        let special = bits(block, is_special);
        if special != 0 {
            return at + special.trailing_zeros() as usize;
        }
        at += 16;
    }
    while let Some(word) = text[at..].first_chunk() {
        if let Some(n) = special_in(word) {
            return at + n;
        }
        at += 8;
    }
    // The last word again covers what is left, and before that it has nothing special.
    match text.last_chunk().and_then(special_in) {
        Some(n) if at < text.len() => text.len() - 8 + n,
        _ => text.len(),
    }
}

/// How far into `text`, which starts at a character or an escape of a string, there are only plain
/// bytes and the escapes `\n`, `\"` and `\t`, which are most of those in a body. It may be less
/// than that, and inside of a character, but not inside of an escape.
fn common_len(text: &[u8]) -> usize {
    let mut at = 0;
    // One bit for each byte after a backslash that is not itself escaped. When there are two
    // backslashes in a row, the walk ends at them.
    let mut escaped = 0;
    while VECTORS && let Some(block) = text[at..].first_chunk() {
        escaped |= bits(block, |b| b == b'\\') << 1;
        let common = bits(block, |b| (b == b'n') | (b == b'"') | (b == b't'));
        let ends = bits(block, |b| (b == b'"') | (b < b' '));
        let stop = ((escaped & !common) | (!escaped & ends)) & 0xffff;
        if stop != 0 {
            let n = stop.trailing_zeros();
            return at + n as usize - (escaped >> n & 1) as usize;
        }
        escaped >>= 16;
        at += 16;
    }
    at - escaped as usize
}

/// One bit for each byte of `block` that `is` takes, the first byte's lowest.
#[inline(always)]
fn bits(block: &[u8; 16], is: impl Fn(u8) -> bool) -> u32 {
    let bit = |(i, &b)| u32::from(is(b)) << i;
    block
        .iter()
        .enumerate()
        .map(bit)
        .fold(0, |all, bit| all | bit)
}

/// Whether `b` is a quote, a backslash or a control character.
#[inline]
fn is_special(b: u8) -> bool {
    (b ^ b'"').min(b ^ b'\\').min(b & 0xe0) == 0
}

/// Where the first quote, backslash or control character of 8 bytes is.
#[inline]
fn special_in(word: &[u8; 8]) -> Option<usize> {
    const ONES: u64 = u64::MAX / 0xff;
    let word = u64::from_le_bytes(*word);
    // The high bit of each byte below `n`. A borrow can set it for bytes after such a byte too,
    // so only the first one counts.
    let below = |word: u64, n: u64| word.wrapping_sub(ONES * n) & !word;
    let is = |byte: u8| below(word ^ (ONES * u64::from(byte)), 1);
    let found = (is(b'"') | is(b'\\') | below(word, 0x20)) & (ONES << 7);
    (found != 0).then(|| found.trailing_zeros() as usize / 8)
}

#[cfg(test)]
mod tests;
