//! Deflate at zlib's level 9, with the bytes zlib-rs makes.
//!
//! This is an altered version of the level 9 path of zlib-rs 0.6.8, not the original software; its
//! license is at the end of this file. Which matches it takes and how it cuts and codes the blocks
//! are the same; how it finds the matches is not:
//!
//! - Every position is linked to the one before it with the same hash as soon as its bytes are in
//!   the window, instead of when the search gets there. The chains of the bytes ahead, which the
//!   lazy search looks through for the most distant one, are then read off instead of hashed.
//! - The links and the window are indexed by 16-bit positions they have room for, so that a step
//!   along a chain is a load and two compares.
//! - What it finds does not depend on how the input is split: the search waits for a full window.

/// Matches reach back a little less than this.
const HALF: usize = 1 << 15;
/// The window: when the search nears its end, the second half moves to the first.
const WINDOW: usize = 2 * HALF;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
/// How many bytes the search wants ahead of it, until the input ends.
const MIN_AHEAD: usize = MAX_MATCH + MIN_MATCH + 1;
const MAX_DISTANCE: usize = HALF - MIN_AHEAD;
/// The longest match, read whole words at a time.
const SCAN: usize = MAX_MATCH + 8;
/// Around the window, so that reading a match from any position in it, or from as far before it as
/// a match is long, stays inside the array.
const PAD: usize = SCAN;

/// How many positions one search tries, and how many when the match to beat is good already.
const TRIES: i32 = 4096;
const GOOD_MATCH: usize = 32;
const GOOD_TRIES: i32 = TRIES / 4;

/// How many literals and matches a block has.
const BLOCK: usize = (1 << 14) - 1;

const LITERALS: usize = 256;
const END_OF_BLOCK: usize = LITERALS;
const LENGTHS: usize = LITERALS + 1 + 29;
const DISTANCES: usize = 30;

type Window = [u8; PAD + WINDOW + PAD];
/// A position in the window. The tables are in memory that is handed over as bytes.
type Place = [u8; 2];
type Links = [Place; WINDOW];
/// The window from an offset before it.
type Starts = [u8; WINDOW + SCAN];

pub(crate) struct Deflate<'m> {
    window: &'m mut Window,
    /// the position before each one with the same hash, 0 for none (position 0 is never a match)
    links: &'m mut Links,
    /// the last position with each hash
    heads: &'m mut [Place; HALF],
    /// literals (the byte) and matches (distance << 8 | length - 3)
    symbols: &'m mut [[u8; 4]; BLOCK],
    count: usize,
    /// how much of the window is filled, and how much of that is in `links`
    end: usize,
    linked: usize,
    /// where the search is
    at: usize,
    /// the match found at the position before `at`: a longer one at `at` replaces it
    found: Match,
    /// the byte before `at` is not in `symbols` yet
    pending: bool,
    /// Where the block being made begins: before the window (negative) when it is long.
    block_start: isize,
    out: BitWriter,
}

#[derive(Clone, Copy, Default)]
struct Match {
    start: u16,
    /// less than [`MIN_MATCH`] for none
    len: usize,
}

/// The next `M` groups of `N` bytes.
fn carve<'m, const N: usize, const M: usize>(memory: &mut &'m mut [u8]) -> &'m mut [[u8; N]; M] {
    let (first, rest) = std::mem::take(memory).split_at_mut(N * M);
    *memory = rest;
    let (groups, _) = first.as_chunks_mut();
    groups.try_into().expect("as many as asked for")
}

impl<'m> Deflate<'m> {
    /// How much memory it works in.
    pub(crate) const MEMORY: usize = size_of::<Window>()
        + size_of::<Links>()
        + size_of::<[Place; HALF]>()
        + size_of::<[[u8; 4]; BLOCK]>();

    /// `memory` is [`Self::MEMORY`] bytes, whatever is in them. `room` is for the output: with
    /// enough of it nothing is allocated from here on.
    pub(crate) fn new(mut memory: &'m mut [u8], room: usize) -> Self {
        let [window] = carve(&mut memory);
        let links = carve(&mut memory);
        let heads: &mut [Place; HALF] = carve(&mut memory);
        heads.fill([0; 2]);
        Self {
            window,
            links,
            heads,
            symbols: carve(&mut memory),
            count: 0,
            end: 0,
            linked: 0,
            at: 0,
            found: Match::default(),
            pending: false,
            block_start: 0,
            out: BitWriter {
                bytes: Vec::with_capacity(room),
                bits: 0,
                len: 0,
            },
        }
    }

    pub(crate) fn write(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.end == WINDOW {
                self.link();
                self.search(false);
                self.slide();
            }
            let (now, rest) = input.split_at(input.len().min(WINDOW - self.end));
            self.window[PAD + self.end..][..now.len()].copy_from_slice(now);
            self.end += now.len();
            input = rest;
        }
    }

    /// Ends the stream: all of it is in [`Self::out`] now, and what is written next begins another.
    pub(crate) fn finish(&mut self) {
        self.link();
        self.search(true);
        self.out.align();
        self.heads.fill([0; 2]);
        (self.end, self.linked, self.at, self.block_start) = (0, 0, 0, 0);
        self.found = Match::default();
    }

    /// The bytes made so far, for the caller to take.
    pub(crate) fn out(&mut self) -> &mut Vec<u8> {
        &mut self.out.bytes
    }

    /// Puts the positions that have their three bytes into `links`.
    fn link(&mut self) {
        let to = self.end.saturating_sub(MIN_MATCH - 1);
        if to <= self.linked {
            return;
        }
        let bytes = &self.window[PAD + self.linked..PAD + self.end];
        let mut hash = usize::from(bytes[0]) << 5 ^ usize::from(bytes[1]);
        let links = &mut self.links[self.linked..to];
        let mut at = self.linked as u16;
        for (link, byte) in links.iter_mut().zip(&bytes[MIN_MATCH - 1..]) {
            hash = (hash << 5 ^ usize::from(*byte)) % HALF;
            *link = std::mem::replace(&mut self.heads[hash], at.to_le_bytes());
            at = at.wrapping_add(1);
        }
        self.linked = to;
    }

    /// Moves the second half of the window to the first.
    fn slide(&mut self) {
        self.window.copy_within(PAD + HALF..PAD + WINDOW, PAD);
        let (old, new) = self.links.split_at_mut(HALF);
        let moved = |place| u16::from_le_bytes(place).saturating_sub(HALF as u16);
        for (old, new) in old.iter_mut().zip(new) {
            *old = moved(*new).to_le_bytes();
        }
        for head in self.heads.iter_mut() {
            *head = moved(*head).to_le_bytes();
        }
        if usize::from(self.found.start) < HALF {
            self.found = Match::default();
        } else {
            self.found.start -= HALF as u16;
        }
        self.end -= HALF;
        self.linked -= HALF;
        self.at -= HALF;
        self.block_start -= HALF as isize;
    }

    /// Finds the matches of the window, up to where they would need more input unless this is
    /// the `last` of it.
    fn search(&mut self, last: bool) {
        loop {
            let ahead = self.end - self.at;
            if ahead < MIN_AHEAD {
                if !last {
                    return;
                }
                if self.at >= HALF + MAX_DISTANCE {
                    self.slide();
                }
                if ahead == 0 {
                    break;
                }
            }
            let at = self.at;
            let head = if ahead > MIN_MATCH {
                before(self.links, at)
            } else {
                0
            };
            let last_found = self.found;
            self.found.len = MIN_MATCH - 1;
            if head != 0 && at - usize::from(head) <= MAX_DISTANCE && last_found.len < MAX_MATCH {
                self.found = longest(self.window, self.links, at, ahead, head, last_found);
            }

            if last_found.len >= MIN_MATCH && self.found.len <= last_found.len {
                let distance = at - 1 - usize::from(last_found.start);
                let symbol = distance << 8 | (last_found.len - MIN_MATCH);
                self.push(symbol as u32);
                self.found.len = 0;
                self.pending = false;
                self.at += last_found.len - 1;
                if self.count == BLOCK {
                    self.end_block(false);
                }
            } else {
                if self.pending {
                    self.push(u32::from(self.window[PAD + at - 1]));
                    if self.count == BLOCK {
                        self.end_block(false);
                    }
                }
                self.pending = true;
                self.at += 1;
            }
        }
        if std::mem::take(&mut self.pending) {
            self.push(u32::from(self.window[PAD + self.at - 1]));
        }
        self.end_block(true);
    }

    fn push(&mut self, symbol: u32) {
        self.symbols[self.count] = symbol.to_le_bytes();
        self.count += 1;
    }

    fn end_block(&mut self, last: bool) {
        let len = (self.at as isize - self.block_start) as usize;
        let stored = usize::try_from(self.block_start).ok();
        let stored = stored.map(|start| &self.window[PAD + start..][..len]);
        self.out.block(&self.symbols[..self.count], stored, last);
        self.count = 0;
        self.block_start = self.at as isize;
    }
}

/// The next position in a chain.
fn before(links: &Links, place: usize) -> u16 {
    u16::from_le_bytes(links[place])
}

fn load<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    *bytes[at..].first_chunk().expect("inside the window")
}

/// A match for the bytes at `at` longer than `found` (the match at the position before), or
/// `found` when there is none: of the longest ones it tries, the nearest. `head` begins the chain
/// of `at`.
fn longest(
    window: &Window,
    links: &Links,
    at: usize,
    ahead: usize,
    head: u16,
    mut found: Match,
) -> Match {
    found.len = found.len.max(MIN_MATCH - 1);
    if found.len >= ahead {
        return found;
    }
    // How many more positions to try after the next.
    let mut left = match found.len {
        0..GOOD_MATCH => TRIES - 1,
        _ => GOOD_TRIES - 1,
    };
    let scan: &[u8; SCAN] = window[PAD + at..].first_chunk().expect("inside the window");
    // A chain for the bytes `offset` after `at`: its positions, less the offset, are where a match
    // may start. Every match is in all the chains of its bytes, so the most distant is the
    // shortest way to it.
    let nearest = at.saturating_sub(MAX_DISTANCE);
    let (mut place, mut offset) = (head, 0);
    if found.len >= MIN_MATCH {
        for (i, link) in links[at + 1..at + found.len - 1].iter().enumerate() {
            let link = u16::from_le_bytes(*link);
            if link < place {
                (place, offset) = (link, i + 1);
            }
        }
        if usize::from(place) <= nearest + offset {
            return found;
        }
    }

    loop {
        // From here a position in the chain is where its match would start.
        let starts: &Starts = window[PAD - offset..]
            .first_chunk()
            .expect("the padding is longer than a match");
        let limit = nearest + offset;
        let better = match found.len {
            0..=2 => follow::<2>(links, starts, scan, limit, (place, left), found.len),
            3..=6 => follow::<4>(links, starts, scan, limit, (place, left), found.len),
            _ => follow::<8>(links, starts, scan, limit, (place, left), found.len),
        };
        let Some((to, len)) = better else {
            return found;
        };
        (place, left) = to;
        found.start = place - offset as u16;
        if len >= ahead {
            found.len = ahead;
            return found;
        }
        found.len = len;
        if len == MAX_MATCH {
            return found;
        }

        if len > MIN_MATCH && usize::from(found.start) + len < at {
            let Some(chain) = most_distant(links, found, nearest) else {
                return found;
            };
            (place, offset) = chain;
        } else {
            place = before(links, usize::from(place));
            left -= 1;
            if left < 0 || usize::from(place) <= limit {
                return found;
            }
        }
    }
}

/// The most distant chain again, once there is a match: of all its bytes, from its own positions.
/// `None` when one of them has no more positions in reach: then there is no longer match.
///
/// zlib also asks for the last position before the search that has the match's last bytes. It is
/// never more distant than these: the match has those bytes too.
#[inline(always)]
fn most_distant(links: &Links, found: Match, nearest: usize) -> Option<(u16, usize)> {
    let start = usize::from(found.start);
    let (mut place, mut offset) = (found.start, 0);
    for (i, link) in links[start..=start + found.len - MIN_MATCH]
        .iter()
        .enumerate()
    {
        let link = u16::from_le_bytes(*link);
        if link < place {
            if usize::from(link) <= nearest + i {
                return None;
            }
            (place, offset) = (link, i);
        }
    }
    Some((place, offset))
}

/// Follows a chain, from a position and for a number of links, to the first match longer than
/// `len`: where that is, with the links left, and how long. The last `N` bytes of such a match tell
/// most others apart from it.
#[inline(always)]
fn follow<const N: usize>(
    links: &Links,
    starts: &Starts,
    scan: &[u8; SCAN],
    limit: usize,
    (place, mut left): (u16, i32),
    len: usize,
) -> Option<((u16, i32), usize)> {
    let tail = len + 1 - N;
    let wanted: [u8; N] = load(scan, tail);
    let tails: &[u8; WINDOW + 8] = starts[tail..].first_chunk().expect("inside a match");
    let mut place = usize::from(place);
    loop {
        if load::<N>(tails, place) == wanted {
            let start = starts[place..].first_chunk();
            let same = common(start.expect("inside the window"), scan);
            if same > len {
                return Some(((place as u16, left), same));
            }
        }
        place = usize::from(before(links, place));
        // Wrapping, and a limit that is not a u16, only for what they compile to: this runs
        // several times for every byte.
        left = left.wrapping_sub(1);
        if left < 0 || place <= limit {
            return None;
        }
    }
}

/// How many bytes are the same, up to the longest match.
#[inline(always)]
fn common(a: &[u8; SCAN], b: &[u8; SCAN]) -> usize {
    let (a, _) = a.as_chunks::<8>();
    let (b, _) = b.as_chunks::<8>();
    for (i, (a, b)) in a.iter().zip(b).enumerate() {
        let differ = u64::from_le_bytes(*a) ^ u64::from_le_bytes(*b);
        if differ != 0 {
            return MAX_MATCH.min(8 * i + differ.trailing_zeros() as usize / 8);
        }
    }
    MAX_MATCH
}

/// What the length or distance codes stand for: a value of so many bits more than the code's base.
struct Extra<const N: usize> {
    bits: [u8; N],
    base: [u16; N],
}

impl<const N: usize> Extra<N> {
    /// The first two groups of codes have no extra bits, and each one after has one more.
    const fn new(group: usize) -> Self {
        let (mut bits, mut base) = ([0; N], [0; N]);
        let mut i = 1;
        while i < N {
            bits[i] = (i / group).saturating_sub(1) as u8;
            base[i] = base[i - 1] + (1 << bits[i - 1]);
            i += 1;
        }
        Self { bits, base }
    }
}

const DISTANCE_EXTRA: Extra<DISTANCES> = Extra::new(2);
const LENGTH_EXTRA: Extra<29> = {
    let mut extra = Extra::new(4);
    // the longest match has a code of its own
    extra.bits[28] = 0;
    extra.base[28] = (MAX_MATCH - MIN_MATCH) as u16;
    extra
};

/// The code of each match length less 3.
const LENGTH_CODE: [u8; 256] = {
    let mut codes = [0; 256];
    let mut i = 0;
    let mut code = 0;
    while i < 256 {
        if code < 28 && i == LENGTH_EXTRA.base[code + 1] as usize {
            code += 1;
        }
        codes[i] = code as u8;
        i += 1;
    }
    codes
};

/// The code of a distance less 1: its highest bit and the one after.
fn distance_code(distance: u32) -> usize {
    let bits = (distance | 1).ilog2();
    if bits == 0 {
        return distance as usize;
    }
    (2 * bits + (distance >> (bits - 1) & 1)) as usize
}

/// A Huffman code: the bits of each symbol, the first one lowest, and how many.
struct Code<const N: usize> {
    bits: [u16; N],
    lens: [u8; N],
    /// how many symbols there are up to the last one used
    used: usize,
}

/// The nodes of the largest tree.
const NODES: usize = 2 * LENGTHS + 1;

impl<const N: usize> Code<N> {
    /// The code zlib makes for symbols that come up this often. Several are as short, and which
    /// one it is depends on the order things are done in here.
    fn new(counts: &[u32; N], longest: u8) -> Self {
        // Each node's count, and its depth in the low byte: the heap goes by both.
        let mut weights = [0u32; NODES];
        let mut heap = Heap {
            nodes: [0; NODES],
            len: 0,
        };
        let mut used = 0;
        for (i, &count) in counts.iter().enumerate() {
            if count > 0 {
                weights[i] = count << 8;
                heap.len += 1;
                heap.nodes[heap.len] = i as u16;
                used = i + 1;
            }
        }
        // There are always two symbols.
        while heap.len < 2 {
            let i = if used < 3 { used } else { 0 };
            used = used.max(i + 1);
            weights[i] = 1 << 8;
            heap.len += 1;
            heap.nodes[heap.len] = i as u16;
        }
        for i in (1..=heap.len / 2).rev() {
            heap.sift(&weights, i);
        }

        // The two lightest nodes get a parent, until one is left. `order` has the heaviest last.
        let mut parents = [0u16; NODES];
        let mut order = [0u16; NODES];
        let mut ordered = 0;
        let mut node = N;
        loop {
            let a = heap.nodes[1];
            heap.nodes[1] = heap.nodes[heap.len];
            heap.len -= 1;
            heap.sift(&weights, 1);
            let b = heap.nodes[1];
            order[ordered] = a;
            order[ordered + 1] = b;
            ordered += 2;
            let (x, y) = (weights[usize::from(a)], weights[usize::from(b)]);
            weights[node] = ((x >> 8) + (y >> 8)) << 8 | ((x & 0xff).max(y & 0xff) + 1);
            parents[usize::from(a)] = node as u16;
            parents[usize::from(b)] = node as u16;
            heap.nodes[1] = node as u16;
            heap.sift(&weights, 1);
            if heap.len < 2 {
                break;
            }
            node += 1;
        }

        let lens = lengths(&order[..ordered], &parents, N, longest);
        let lens: [u8; N] = *lens.first_chunk().expect("a leaf is a node");
        Self {
            bits: code_bits(&lens),
            lens,
            used,
        }
    }
}

/// How many bits the symbols take, with the extra bits some have.
fn cost<const N: usize>(counts: &[u32; N], lens: &[u8; N], extra: impl Fn(usize) -> u8) -> usize {
    let symbols = counts.iter().zip(lens).enumerate();
    symbols
        .map(|(i, (&count, &len))| count as usize * usize::from(len + extra(i)))
        .sum()
}

struct Heap {
    /// from 1: the children of `i` are at `2 * i` and `2 * i + 1`
    nodes: [u16; NODES],
    len: usize,
}

impl Heap {
    fn sift(&mut self, weights: &[u32; NODES], mut at: usize) {
        let node = self.nodes[at];
        let weight = |node: u16| weights[usize::from(node)];
        while 2 * at <= self.len {
            let mut child = 2 * at;
            if child < self.len && weight(self.nodes[child + 1]) <= weight(self.nodes[child]) {
                child += 1;
            }
            if weight(node) <= weight(self.nodes[child]) {
                break;
            }
            self.nodes[at] = self.nodes[child];
            at = child;
        }
        self.nodes[at] = node;
    }
}

/// How long the code of each node is: its depth in the tree, `longest` at most. The nodes from
/// `leaves` on have others below them, and `order` has the lightest first.
fn lengths(order: &[u16], parents: &[u16; NODES], leaves: usize, longest: u8) -> [u8; NODES] {
    let mut lens = [0u8; NODES];
    let mut counts = [0u16; 16];
    let mut over = 0;
    for &node in order.iter().rev() {
        let node = usize::from(node);
        let mut len = lens[usize::from(parents[node])] + 1;
        if len > longest {
            len = longest;
            over += 1;
        }
        lens[node] = len;
        if node < leaves {
            counts[usize::from(len)] += 1;
        }
    }
    if over == 0 {
        return lens;
    }

    // Lengthen some of the shorter codes to make room for those cut.
    let longest = usize::from(longest);
    while over > 0 {
        let len = (1..longest).rev().find(|len| counts[*len] > 0);
        let len = len.expect("a code to lengthen");
        counts[len] -= 1;
        counts[len + 1] += 2;
        counts[longest] -= 1;
        over -= 2;
    }
    let mut lightest = order
        .iter()
        .map(|n| usize::from(*n))
        .filter(|n| *n < leaves);
    for len in (1..=longest).rev() {
        for node in lightest.by_ref().take(usize::from(counts[len])) {
            lens[node] = len as u8;
        }
    }
    lens
}

/// The codes of these lengths: the shorter first, and those as long in the order of the symbols.
fn code_bits<const N: usize>(lens: &[u8; N]) -> [u16; N] {
    let mut counts = [0u16; 16];
    for len in lens {
        counts[usize::from(*len)] += 1;
    }
    counts[0] = 0;
    let mut next = [0u16; 16];
    for len in 1..16 {
        next[len] = (next[len - 1] + counts[len - 1]) << 1;
    }
    lens.map(|len| {
        if len == 0 {
            return 0;
        }
        let code = next[usize::from(len)];
        next[usize::from(len)] += 1;
        code.reverse_bits() >> (16 - len)
    })
}

/// The code a block may use without having it written out. The last two lengths are never used.
const FIXED_LENGTHS: [u8; LENGTHS + 2] = {
    let mut lens = [8; LENGTHS + 2];
    let mut i = 144;
    while i < 280 {
        lens[i] = if i < 256 { 9 } else { 7 };
        i += 1;
    }
    lens
};
const FIXED_DISTANCES: [u8; DISTANCES] = [5; DISTANCES];

/// The codes of the code lengths themselves: a length up to 15, or how often one is repeated.
const REPEAT: usize = 16;
const ZEROS: usize = 17;
const MANY_ZEROS: usize = 18;
const RUN_CODES: usize = 19;
const RUN_EXTRA: [u8; RUN_CODES] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
/// The order their own lengths are written in.
const RUN_ORDER: [usize; RUN_CODES] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// The code lengths of a block as run codes, each with its extra bits.
struct Runs {
    codes: [(u8, u8); LENGTHS + DISTANCES],
    len: usize,
}

impl Runs {
    fn push(&mut self, code: usize, extra: usize) {
        self.codes[self.len] = (code as u8, extra as u8);
        self.len += 1;
    }

    /// The lengths of one code. Only a length that was just written can be repeated.
    fn add(&mut self, lens: &[u8]) {
        for run in lens.chunk_by(|a, b| a == b) {
            let len = usize::from(run[0]);
            let mut left = run.len();
            let mut written = len == 0;
            while left > 0 {
                if !written && left > 3 {
                    self.push(len, 0);
                    left -= 1;
                    written = true;
                }
                let n = left.min(if len == 0 { 138 } else { 6 });
                left -= n;
                match (len, n) {
                    _ if n < 3 || !written => (0..n).for_each(|_| self.push(len, 0)),
                    (0, 11..) => self.push(MANY_ZEROS, n - 11),
                    (0, _) => self.push(ZEROS, n - 3),
                    _ => self.push(REPEAT, n - 3),
                }
            }
        }
    }
}

struct BitWriter {
    bytes: Vec<u8>,
    /// the bits not in `bytes` yet, the first one lowest
    bits: u64,
    len: u32,
}

impl BitWriter {
    #[inline(always)]
    fn put(&mut self, bits: u64, len: u32) {
        let end = self.len + len;
        self.bits |= bits << self.len;
        if end < 64 {
            self.len = end;
        } else {
            self.bytes.extend_from_slice(&self.bits.to_le_bytes());
            // `len` is far less than 64, so there were bits before these
            self.bits = bits >> (64 - self.len);
            self.len = end - 64;
        }
    }

    /// Fills the last byte up with zeros.
    fn align(&mut self) {
        let bytes = self.len.div_ceil(8) as usize;
        self.bytes
            .extend_from_slice(&self.bits.to_le_bytes()[..bytes]);
        (self.bits, self.len) = (0, 0);
    }

    /// One block, in the shortest of the three forms. `stored` is the text of the symbols, if the
    /// window still has it.
    fn block(&mut self, symbols: &[[u8; 4]], stored: Option<&[u8]>, last: bool) {
        let last = u64::from(last);
        let mut lengths = [0u32; LENGTHS];
        let mut distances = [0u32; DISTANCES];
        lengths[END_OF_BLOCK] = 1;
        for symbol in symbols {
            let symbol = u32::from_le_bytes(*symbol);
            let distance = symbol >> 8;
            let byte = symbol as u8;
            if distance == 0 {
                lengths[usize::from(byte)] += 1;
            } else {
                lengths[LITERALS + 1 + usize::from(LENGTH_CODE[usize::from(byte)])] += 1;
                distances[distance_code(distance - 1)] += 1;
            }
        }
        let own_lengths = Code::new(&lengths, 15);
        let own_distances = Code::new(&distances, 15);
        let mut runs = Runs {
            codes: [(0, 0); LENGTHS + DISTANCES],
            len: 0,
        };
        runs.add(&own_lengths.lens[..own_lengths.used]);
        runs.add(&own_distances.lens[..own_distances.used]);
        let runs = &runs.codes[..runs.len];
        let mut run_counts = [0u32; RUN_CODES];
        for (code, _) in runs {
            run_counts[usize::from(*code)] += 1;
        }
        let run_code = Code::new(&run_counts, 7);
        let run_codes = RUN_ORDER.iter().rposition(|i| run_code.lens[*i] != 0);
        let run_codes = run_codes.map_or(4, |i| (i + 1).max(4));

        let length_extra = |i: usize| match i.checked_sub(LITERALS + 1) {
            Some(i) => LENGTH_EXTRA.bits[i],
            None => 0,
        };
        let distance_extra = |i: usize| DISTANCE_EXTRA.bits[i];
        let own = cost(&lengths, &own_lengths.lens, length_extra)
            + cost(&distances, &own_distances.lens, distance_extra)
            + cost(&run_counts, &run_code.lens, |i| RUN_EXTRA[i])
            + 3 * run_codes
            + 14;
        let fixed_lens = FIXED_LENGTHS.first_chunk().expect("two more");
        let fixed = cost(&lengths, fixed_lens, length_extra)
            + cost(&distances, &FIXED_DISTANCES, distance_extra);
        // In bytes, with the three bits every block begins with.
        let own = (own + 10) / 8;
        let fixed = (fixed + 10) / 8;

        if let Some(text) = stored
            && !symbols.is_empty()
            && text.len() + 4 <= own.min(fixed)
        {
            self.put(last, 3);
            self.align();
            let len = text.len() as u16;
            self.bytes.extend_from_slice(&len.to_le_bytes());
            self.bytes.extend_from_slice(&(!len).to_le_bytes());
            self.bytes.extend_from_slice(text);
        } else if symbols.is_empty() || fixed <= own {
            self.put(1 << 1 | last, 3);
            let bits = code_bits(&FIXED_LENGTHS);
            let bits = bits.first_chunk().expect("two more");
            let distances = code_bits(&FIXED_DISTANCES);
            self.symbols(symbols, (bits, fixed_lens), (&distances, &FIXED_DISTANCES));
        } else {
            self.put(2 << 1 | last, 3);
            self.put(own_lengths.used as u64 - 257, 5);
            self.put(own_distances.used as u64 - 1, 5);
            self.put(run_codes as u64 - 4, 4);
            for i in &RUN_ORDER[..run_codes] {
                self.put(u64::from(run_code.lens[*i]), 3);
            }
            for (code, extra) in runs {
                let code = usize::from(*code);
                self.put(
                    u64::from(run_code.bits[code]),
                    u32::from(run_code.lens[code]),
                );
                self.put(u64::from(*extra), u32::from(RUN_EXTRA[code]));
            }
            self.symbols(
                symbols,
                (&own_lengths.bits, &own_lengths.lens),
                (&own_distances.bits, &own_distances.lens),
            );
        }
    }

    /// The symbols in the codes given, each as bits and lengths, and the end of the block.
    fn symbols(
        &mut self,
        symbols: &[[u8; 4]],
        lengths: (&[u16; LENGTHS], &[u8; LENGTHS]),
        distances: (&[u16; DISTANCES], &[u8; DISTANCES]),
    ) {
        // A match length's code and extra bits together.
        let matches: [(u32, u8); 256] = std::array::from_fn(|i| {
            let code = usize::from(LENGTH_CODE[i]);
            let symbol = LITERALS + 1 + code;
            let len = lengths.1[symbol];
            let extra = i as u32 - u32::from(LENGTH_EXTRA.base[code]);
            let bits = u32::from(lengths.0[symbol]) | extra << len;
            (bits, len + LENGTH_EXTRA.bits[code])
        });
        for symbol in symbols {
            let symbol = u32::from_le_bytes(*symbol);
            let distance = symbol >> 8;
            let byte = usize::from(symbol as u8);
            if distance == 0 {
                self.put(u64::from(lengths.0[byte]), u32::from(lengths.1[byte]));
            } else {
                let (bits, len) = matches[byte];
                let distance = distance - 1;
                let code = distance_code(distance);
                let extra = distance - u32::from(DISTANCE_EXTRA.base[code]);
                let code_len = u32::from(distances.1[code]);
                let far = u64::from(distances.0[code]) | u64::from(extra) << code_len;
                let len = u32::from(len);
                self.put(
                    u64::from(bits) | far << len,
                    len + code_len + u32::from(DISTANCE_EXTRA.bits[code]),
                );
            }
        }
        self.put(
            u64::from(lengths.0[END_OF_BLOCK]),
            u32::from(lengths.1[END_OF_BLOCK]),
        );
    }
}

// The license of zlib-rs:
//
// (C) 2024 Trifecta Tech Foundation
//
// This software is provided 'as-is', without any express or implied warranty. In no event will the
// authors be held liable for any damages arising from the use of this software.
//
// Permission is granted to anyone to use this software for any purpose, including commercial
// applications, and to alter it and redistribute it freely, subject to the following restrictions:
//
// 1. The origin of this software must not be misrepresented; you must not claim that you wrote the
//    original software. If you use this software in a product, an acknowledgment in the product
//    documentation would be appreciated but is not required.
// 2. Altered source versions must be plainly marked as such, and must not be misrepresented as
//    being the original software.
// 3. This notice may not be removed or altered from any source distribution.
