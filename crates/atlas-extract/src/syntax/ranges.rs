use super::*;

/// A point lookup over possibly overlapping half-open ranges, retaining input indices.
#[derive(Debug, Default)]
pub(crate) struct RangeIndex {
    starts: Vec<(Pos, usize)>,
    max_end: Vec<Pos>,
}

impl RangeIndex {
    pub(crate) fn new(ranges: impl IntoIterator<Item = Range>) -> Self {
        let mut ranges: Vec<_> = ranges.into_iter().enumerate().collect();
        ranges.sort_by_key(|(_, r)| r.start);
        let leaves = ranges.len().next_power_of_two();
        let mut max_end = vec![Pos { line: 0, col: 0 }; 2 * leaves];
        for (i, (_, r)) in ranges.iter().enumerate() {
            max_end[leaves + i] = r.end;
        }
        for i in (1..leaves).rev() {
            max_end[i] = max_end[2 * i].max(max_end[2 * i + 1]);
        }
        let starts = ranges.into_iter().map(|(i, r)| (r.start, i)).collect();
        Self { starts, max_end }
    }

    /// Visits the latest starts first and stops at the first accepted index.
    pub(crate) fn find(&self, at: Pos, mut accept: impl FnMut(usize) -> bool) -> Option<usize> {
        fn visit(
            index: &RangeIndex,
            at: Pos,
            limit: usize,
            node: usize,
            first: usize,
            width: usize,
            accept: &mut impl FnMut(usize) -> bool,
        ) -> Option<usize> {
            if first >= limit || index.max_end[node] <= at {
                return None;
            }
            if width == 1 {
                let i = index.starts[first].1;
                return accept(i).then_some(i);
            }
            let half = width / 2;
            visit(index, at, limit, 2 * node + 1, first + half, half, accept)
                .or_else(|| visit(index, at, limit, 2 * node, first, half, accept))
        }
        let limit = self.starts.partition_point(|&(start, _)| start <= at);
        let leaves = self.max_end.len() / 2;
        // most often it is the latest of them all: no need to come down the tree to it
        let last = limit.checked_sub(1)?;
        if self.max_end[leaves + last] > at {
            let i = self.starts[last].1;
            if accept(i) {
                return Some(i);
            }
        }
        visit(self, at, last, 1, 0, leaves, &mut accept)
    }

    pub(crate) fn matches(&self, at: Pos) -> Vec<usize> {
        let mut matches = Vec::new();
        self.find(at, |i| {
            matches.push(i);
            false
        });
        matches.sort_unstable();
        matches
    }
}

impl Walker<'_> {
    pub(super) fn pos(&self, lc: LineColumn) -> Pos {
        let line = lc.line.saturating_sub(1);
        let text = self.lines.get(line).copied().unwrap_or("");
        let col = match text.as_bytes().get(..lc.column) {
            Some(before) if before.is_ascii() => lc.column,
            _ => text
                .char_indices()
                .nth(lc.column)
                .map_or(text.len(), |(b, _)| b),
        };
        Pos {
            line: line as u32,
            col: col as u32,
        }
    }

    pub(super) fn range(&self, s: Span) -> Range {
        Range {
            start: self.pos(s.start()),
            end: self.pos(s.end()),
        }
    }

    pub(super) fn text(&self, s: Span) -> String {
        let r = self.range(s);
        let (a, b) = (r.start.line as usize, r.end.line as usize);
        if a >= self.lines.len() || b >= self.lines.len() {
            return String::new();
        }
        if a == b {
            let l = self.lines[a];
            return l
                .get(r.start.col as usize..r.end.col as usize)
                .unwrap_or("")
                .to_string();
        }
        let mut s = self.lines[a]
            .get(r.start.col as usize..)
            .unwrap_or("")
            .to_string();
        for l in &self.lines[a + 1..b] {
            s.push('\n');
            s.push_str(l);
        }
        s.push('\n');
        s.push_str(self.lines[b].get(..r.end.col as usize).unwrap_or(""));
        s
    }

    pub(super) fn strings_in(&mut self, ts: TokenStream) {
        for t in ts {
            match t {
                TokenTree::Group(g) => self.strings_in(g.stream()),
                TokenTree::Literal(l) => {
                    if let Ok(s) = syn::parse_str::<syn::LitStr>(&l.to_string()) {
                        let at = self.pos(l.span().start());
                        self.out.strings.push((at, s.value()));
                    }
                }
                _ => {}
            }
        }
    }
}

#[test]
fn ranges_are_found_latest_start_first() {
    let at = |col| Pos { line: 0, col };
    let range = |(start, end)| Range {
        start: at(start),
        end: at(end),
    };
    let ranges = [(0, 9), (1, 3), (1, 8), (4, 5), (6, 7)].map(range);
    let index = RangeIndex::new(ranges);
    for col in 0..10 {
        let mut seen = Vec::new();
        index.find(at(col), |i| {
            seen.push(i);
            false
        });
        let holds = |&i: &usize| ranges[i].contains(at(col));
        assert_eq!(seen, (0..5).rev().filter(holds).collect::<Vec<_>>());
        assert_eq!(index.find(at(col), |_| true), seen.first().copied());
    }
    assert_eq!(RangeIndex::default().find(at(0), |_| true), None);
}
