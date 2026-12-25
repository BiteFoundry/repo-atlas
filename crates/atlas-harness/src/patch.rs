//! Unified patches on byte lines. Preserve both line endings and source encodings.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

pub type Tree = BTreeMap<String, Vec<u8>>;
type Line<'a> = &'a [u8];
const NO_NL: &[u8] = b"\\ No newline at end of file\n";

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchStats {
    pub added: usize,
    pub deleted: usize,
    pub files: usize,
}

fn lines(bytes: &[u8]) -> Vec<Line<'_>> {
    bytes.split_inclusive(|&b| b == b'\n').collect()
}

// Myers frontier at distance d, indexed by the number of deletions i.
// Diagonal k = 2*i - d. Replay the same predecessor choice when backtracking.
fn deletion(prev: &[usize], i: usize) -> bool {
    i > 0 && (i == prev.len() || prev[i - 1] >= prev[i])
}

fn myers<'a>(a: &[Line<'a>], b: &[Line<'a>]) -> Vec<(u8, Line<'a>)> {
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let (mut x, mut y) = (a.len(), b.len());
    let mut i = 'search: loop {
        let prev = trace.last().map_or(&[][..], Vec::as_slice);
        let d = prev.len();
        let mut row = Vec::with_capacity(d + 1);
        for i in 0..=d {
            let mut u = if deletion(prev, i) {
                prev[i - 1] + 1
            } else if d == 0 {
                0
            } else {
                prev[i]
            };
            let mut v = u + d - 2 * i;
            while u < x && v < y && a[u] == b[v] {
                u += 1;
                v += 1;
            }
            if (u, v) == (x, y) {
                break 'search i;
            }
            row.push(u);
        }
        trace.push(row);
    };
    let mut edits = Vec::new();
    for row in trace.iter().rev() {
        let del = deletion(row, i);
        i -= usize::from(del);
        while x > row[i] + usize::from(del) {
            x -= 1;
            y -= 1;
            edits.push((b' ', a[x]));
        }
        if del {
            x -= 1;
            edits.push((b'-', a[x]));
        } else {
            y -= 1;
            edits.push((b'+', b[y]));
        }
    }
    edits.extend(a[..x].iter().rev().map(|line| (b' ', *line)));
    edits.reverse();
    edits
}

fn valid_path(rel: &str) -> bool {
    !rel.split('/').any(|p| matches!(p, "" | "." | "..")) && !rel.contains('\0')
}

fn label(side: char, rel: &str, exists: bool) -> String {
    if !exists {
        return "/dev/null".into();
    }
    let path = format!("{side}/{rel}");
    if path.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\')) {
        serde_json::to_string(&path).unwrap()
    } else {
        path
    }
}

pub fn diff_file(rel: &str, old: &[u8], new: &[u8]) -> Result<(Vec<u8>, PatchStats)> {
    let mut patch = Vec::new();
    let mut stats = PatchStats::default();
    emit(&mut patch, &mut stats, rel, Some(old), Some(new))?;
    Ok((patch, stats))
}

pub fn diff_trees(old: &Tree, new: &Tree) -> Result<(Vec<u8>, PatchStats)> {
    let mut patch = Vec::new();
    let mut stats = PatchStats::default();
    for rel in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        emit(
            &mut patch,
            &mut stats,
            rel,
            old.get(rel).map(Vec::as_slice),
            new.get(rel).map(Vec::as_slice),
        )?;
    }
    Ok((patch, stats))
}

fn emit(
    out: &mut Vec<u8>,
    stats: &mut PatchStats,
    rel: &str,
    old: Option<Line<'_>>,
    new: Option<Line<'_>>,
) -> Result<()> {
    if old == new {
        return Ok(());
    }
    ensure!(valid_path(rel), "invalid relative path {rel:?}");
    writeln!(
        out,
        "--- {}\n+++ {}",
        label('a', rel, old.is_some()),
        label('b', rel, new.is_some())
    )?;
    stats.files += 1;
    let edits = myers(
        &lines(old.unwrap_or_default()),
        &lines(new.unwrap_or_default()),
    );
    let mut hunks: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, (op, _)) in edits.iter().enumerate() {
        match op {
            b'+' => stats.added += 1,
            b'-' => stats.deleted += 1,
            _ => continue,
        }
        let range = i.saturating_sub(3)..(i + 4).min(edits.len());
        if let Some(last) = hunks.last_mut().filter(|r| r.end >= range.start) {
            last.end = range.end;
        } else {
            hunks.push(range);
        }
    }
    let (mut x, mut y, mut end) = (0, 0, 0);
    for range in hunks {
        x += range.start - end;
        y += range.start - end;
        end = range.end;
        let chunk = &edits[range];
        let count = |skip| chunk.iter().filter(|(op, _)| *op != skip).count();
        let (n, m) = (count(b'+'), count(b'-'));
        writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            x + usize::from(n > 0),
            n,
            y + usize::from(m > 0),
            m
        )?;
        for &(op, line) in chunk {
            out.push(op);
            out.extend(line);
            if !line.ends_with(b"\n") {
                out.push(b'\n');
                out.extend(NO_NL);
            }
        }
        x += n;
        y += m;
    }
    Ok(())
}

fn header(raw: Line<'_>, tag: &[u8], prefix: &str) -> Result<Option<String>> {
    let name =
        std::str::from_utf8(raw.strip_prefix(tag).context("missing file header")?)?.trim_end();
    if name == "/dev/null" {
        return Ok(None);
    }
    let path: String = if name.starts_with('"') {
        serde_json::from_str(name)?
    } else {
        name.into()
    };
    let rel = path
        .strip_prefix(prefix)
        .filter(|s| valid_path(s))
        .context("invalid patch path")?;
    Ok(Some(rel.into()))
}

fn span(raw: &str) -> Result<(usize, usize)> {
    let (start, count) = raw.split_once(',').unwrap_or((raw, "1"));
    let count = count.parse()?;
    let offset = start
        .parse::<usize>()?
        .checked_sub(usize::from(count != 0))
        .context("bad line number")?;
    Ok((offset, count))
}

pub fn apply_patch(base: &Tree, patch: &[u8]) -> Result<Tree> {
    let mut result = base.clone();
    let mut input = lines(patch).into_iter().peekable();
    while let Some(first) = input.next() {
        let old = header(first, b"--- ", "a/")?;
        let new = header(input.next().context("missing +++")?, b"+++ ", "b/")?;
        let rel = old.as_ref().or(new.as_ref()).context("no patch path")?;
        ensure!(
            old.is_none() || new.is_none() || old == new,
            "unexpected rename {rel}"
        );
        let source = result.remove(rel);
        ensure!(
            source.is_some() == old.is_some(),
            "{rel}:1: file presence conflict"
        );
        let src = lines(source.as_deref().unwrap_or_default());
        let mut dst = Vec::new();
        let (mut x, mut y) = (0, 0);
        let mut changed = false;
        while let Some(head) = input.next_if(|s| s.starts_with(b"@@ ")) {
            let (a, b) = std::str::from_utf8(head)?
                .strip_prefix("@@ -")
                .and_then(|s| s.split_once(" @@"))
                .and_then(|(s, _)| s.split_once(" +"))
                .context("bad hunk header")?;
            let ((start, mut n), (target, mut m)) = (span(a)?, span(b)?);
            ensure!(
                x <= start && start <= src.len() && y + (start - x) == target,
                "{rel}:{}: offset conflict",
                start.saturating_add(1)
            );
            for line in &src[x..start] {
                dst.extend_from_slice(line);
            }
            x = start;
            y = target;
            while n != 0 || m != 0 {
                let (&op, mut line) = input
                    .next()
                    .and_then(|s| s.split_first())
                    .context("truncated hunk")?;
                ensure!(
                    matches!(op, b' ' | b'+' | b'-') && line.ends_with(b"\n"),
                    "invalid hunk line"
                );
                if input.next_if_eq(&NO_NL).is_some() {
                    line = &line[..line.len() - 1];
                }
                if op != b'+' {
                    ensure!(
                        n > 0 && src.get(x) == Some(&line),
                        "{rel}:{}: context conflict",
                        x + 1
                    );
                    x += 1;
                    n -= 1;
                }
                if op != b'-' {
                    ensure!(m > 0, "invalid new line count");
                    dst.extend_from_slice(line);
                    y += 1;
                    m -= 1;
                }
                changed |= op != b' ';
            }
        }
        for line in &src[x..] {
            dst.extend_from_slice(line);
        }
        ensure!(changed || old != new, "{rel}: empty patch");
        if new.is_some() {
            result.insert(rel.clone(), dst);
        } else {
            ensure!(dst.is_empty(), "{rel}:{}: incomplete deletion", x + 1);
        }
    }
    Ok(result)
}

/// `apply_patch` on a folder, of which it reads only the files that the patch names. Returns the
/// files that the patch changed or made: one that it deleted is not among them.
#[allow(dead_code)] // Wave 2 applies a patch to a slot with it.
pub fn apply_patch_to_dir(src_dir: &Path, unified_diff: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut base = Tree::new();
    for line in lines(unified_diff) {
        // A line of a hunk may look like a header. Then it names a file that stays as it is.
        let named = (header(line, b"--- ", "a/").ok().flatten())
            .or_else(|| header(line, b"+++ ", "b/").ok().flatten());
        if let Some(rel) = named {
            let path = src_dir.join(&rel);
            if !base.contains_key(&rel) && path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                base.insert(rel, std::fs::read(path)?);
            }
        }
    }
    let mut patched = apply_patch(&base, unified_diff)?;
    patched.retain(|rel, bytes| base.get(rel) != Some(bytes));
    Ok(patched.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_patched_as_a_tree_is_but_only_the_named_files_are_read() -> Result<()> {
        use std::fs;
        let dir = crate::fixture::temp("patch-dir");
        let old = Tree::from([
            ("a b.cc".into(), b"1\r\n2\r\n3\r\n".to_vec()),
            ("gone".into(), b"bye\n".to_vec()),
            ("sub/c.cc".into(), b"abc\n".to_vec()),
            ("untouched.bin".into(), b"\0\xff".to_vec()),
        ]);
        fs::create_dir(dir.join("sub"))?;
        for (rel, bytes) in &old {
            fs::write(dir.join(rel), bytes)?;
        }
        let mut new = old.clone();
        new.insert("a b.cc".into(), b"1\r\n2\r\n4\r\n".to_vec());
        new.insert("sub/c.cc".into(), b"abc".to_vec());
        new.insert("sub/made".into(), b"new\n".to_vec());
        new.remove("gone");
        let (patch, _) = diff_trees(&old, &new)?;
        assert_eq!(apply_patch(&old, &patch)?, new);

        // No other program can open the file now, or nobody but root can read it.
        let untouched = dir.join("untouched.bin");
        #[cfg(windows)]
        let lock = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&untouched)?
        };
        #[cfg(windows)]
        assert!(fs::read(&untouched).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&untouched, fs::Permissions::from_mode(0o000))?;
        }
        let changed = apply_patch_to_dir(&dir, &patch)?;
        let want: Vec<_> = new
            .into_iter()
            .filter(|(k, v)| old.get(k) != Some(v))
            .collect();
        assert_eq!(changed, want);
        assert_eq!(changed.len(), 3);
        // A file that is not there is a conflict, as it is for a tree without it.
        fs::remove_file(dir.join("sub/c.cc"))?;
        let e = apply_patch_to_dir(&dir, &patch).unwrap_err();
        assert!(e.to_string().contains("sub/c.cc:1: file presence conflict"));
        #[cfg(windows)]
        drop(lock);
        fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn multi_hunk_round_trip() -> Result<()> {
        let old = Tree::from([
            (
                "a b.cc".into(),
                b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n10".to_vec(),
            ),
            ("dir/@#%\" \t.cc".into(), b"abc\n".to_vec()),
        ]);
        let new = Tree::from([
            (
                "a b.cc".into(),
                b"0\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n11".to_vec(),
            ),
            ("dir/@#%\" \t.cc".into(), b"abc".to_vec()),
        ]);
        let (patch, stats) = diff_trees(&old, &new)?;
        let text = std::str::from_utf8(&patch)?;
        assert_eq!(text.matches("@@ -").count(), 3);
        assert_eq!(text.matches("\\ No newline at end of file").count(), 3);
        assert!(text.starts_with("--- \"a/a b.cc\"\n+++ \"b/a b.cc\"\n"));
        assert!(text.contains("-1\r\n+0\r\n"));
        assert_eq!(
            stats,
            PatchStats {
                added: 3,
                deleted: 3,
                files: 2
            }
        );
        assert_eq!(apply_patch(&old, &patch)?, new);
        Ok(())
    }

    #[test]
    fn exact_positions_and_bytes() -> Result<()> {
        let (patch, _) = diff_file("a b.cc", b"ctx\nbefore\n", b"ctx\nafter")?;
        assert_eq!(patch,b"--- \"a/a b.cc\"\n+++ \"b/a b.cc\"\n@@ -1,2 +1,2 @@\n ctx\n-before\n+after\n\\ No newline at end of file\n");
        for (base, line) in [
            ("ctx\r\nbefore\n", 1),
            ("ctx\nother\n", 2),
            ("x\nctx\nbefore\n", 1),
        ] {
            let tree = Tree::from([("a b.cc".into(), base.as_bytes().to_vec())]);
            let err = apply_patch(&tree, &patch).unwrap_err();
            assert!(err.to_string().contains(&format!("a b.cc:{line}")));
        }
        let tree = Tree::from([("a b.cc".into(), b"ctx\nbefore\n".to_vec())]);
        assert!(apply_patch(&tree, &patch[..patch.len() - NO_NL.len() - 1]).is_err());
        assert_eq!(diff_trees(&tree, &tree)?, (vec![], PatchStats::default()));
        assert_eq!(apply_patch(&tree, b"")?, tree);
        Ok(())
    }

    #[test]
    fn added_deleted_and_non_utf8() -> Result<()> {
        let a = Tree::from([
            ("deleted".into(), b"gone".to_vec()),
            ("zero".into(), vec![]),
        ]);
        let b = Tree::from([("added".into(), b"\xff\n".to_vec())]);
        for (old, new) in [(&a, &b), (&b, &a)] {
            let (patch, _) = diff_trees(old, new)?;
            assert_eq!(apply_patch(old, &patch)?, *new);
        }
        Ok(())
    }

    #[test]
    fn repeated_lines_take_a_shortest_edit_path() -> Result<()> {
        let cases: Vec<Vec<u8>> = (1u32..64)
            .map(|n| {
                (0..n.ilog2())
                    .flat_map(|i| [b'a' + ((n >> i) & 1) as u8, b'\n'])
                    .collect()
            })
            .collect();
        for a in &cases {
            for b in &cases {
                let (diff, stats) = diff_file("x", a, b)?;
                let mut lcs = [0usize; 6];
                for x in lines(a) {
                    let prev = lcs;
                    for (j, y) in lines(b).iter().enumerate() {
                        lcs[j + 1] = if x == *y {
                            prev[j] + 1
                        } else {
                            prev[j + 1].max(lcs[j])
                        };
                    }
                }
                assert_eq!(
                    stats.added + stats.deleted,
                    (a.len() + b.len()) / 2 - 2 * lcs[b.len() / 2]
                );
                let old = Tree::from([("x".into(), a.clone())]);
                assert_eq!(apply_patch(&old, &diff)?["x"], *b);
            }
        }
        Ok(())
    }
}
