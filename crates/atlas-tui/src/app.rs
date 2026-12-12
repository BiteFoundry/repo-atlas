//! The app's state and what each key does. Nothing here touches the terminal.

mod jobs;
mod keys;
mod navigation;
mod normal;
mod selection;
mod start;
mod state;

pub use jobs::{Helpers, Job, Ready, Request, compute, compute_until};
pub use state::{Action, App, Cur, Focus, Link, MAX_ROWS, Middle, Mode, Scroll, TreeRow};

/// One line of a code comparison: `' '`, `'-'` or `'+'`, the text, and its line in the old and
/// the new body.
pub type Op<'s> = (char, &'s str, Option<usize>, Option<usize>);

/// Line diff of two code bodies for display, as the web viewer's `lineDiff` (longest common
/// subsequence; at a tie the old line goes first).
pub fn line_diff<'s>(a: &'s str, b: &'s str) -> Vec<Op<'s>> {
    let (x, y): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
    let (n, m) = (x.len(), y.len());
    let mut l = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if x[i] == y[j] {
                l[i + 1][j + 1] + 1
            } else {
                l[i + 1][j].max(l[i][j + 1])
            };
        }
    }
    let (mut out, mut i, mut j) = (Vec::new(), 0, 0);
    while i < n && j < m {
        if x[i] == y[j] {
            out.push((' ', x[i], Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if l[i + 1][j] >= l[i][j + 1] {
            out.push(('-', x[i], Some(i), None));
            i += 1;
        } else {
            out.push(('+', y[j], None, Some(j)));
            j += 1;
        }
    }
    out.extend(
        x[i..]
            .iter()
            .enumerate()
            .map(|(k, s)| ('-', *s, Some(i + k), None)),
    );
    out.extend(
        y[j..]
            .iter()
            .enumerate()
            .map(|(k, s)| ('+', *s, None, Some(j + k))),
    );
    out
}
