//! The JSON text of the data files. serde_json is the reference for both directions: the reader
//! leaves to it whatever it does not take, and the writer gives the same bytes.

pub(crate) mod read;
mod write;

pub use write::write;

/// How many bytes `text` starts with that stand in a string as they are: no quote, no backslash
/// and no control character.
#[inline]
fn plain_len(text: &[u8]) -> usize {
    match text.first_chunk() {
        Some(word) => special_in(word).unwrap_or_else(|| plain_len_after(text, 8)),
        None => text.iter().take_while(|&&b| !is_special(b)).count(),
    }
}

/// [`plain_len`] when the first `at` bytes, and those are 8 or more, are known to be plain.
fn plain_len_after(text: &[u8], mut at: usize) -> usize {
    // The compiler makes a few vector instructions of a block, where there are any.
    while cfg!(any(target_feature = "sse2", target_feature = "neon"))
        && let Some(block) = text[at..].first_chunk::<16>()
        && !block.iter().fold(false, |found, &b| found | is_special(b))
    {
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
