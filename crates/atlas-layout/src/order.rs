use super::Vertex;

/// The order of each layer, grouped by region, and its crossing count.
pub(super) fn order(
    vx: &[Vertex],
    up: &[Vec<(usize, f64)>],
    down: &[Vec<(usize, f64)>],
    layers: usize,
    clusters: usize,
    sweeps: usize,
) -> (Vec<Vec<usize>>, usize) {
    let (mut rows, mut corder) = initial_rows(vx, down, layers, clusters);
    let mut pos = vec![0; vx.len()];
    set_positions(&rows, &mut pos);
    let mut best = (crossings(&rows, &pos, down), rows.clone());

    for sweep in 0..sweeps {
        if sweep % 2 == 0 {
            sweep_rows(vx, &mut rows, &mut pos, &corder, up, 1..layers);
        } else {
            sweep_rows(
                vx,
                &mut rows,
                &mut pos,
                &corder,
                down,
                (0..layers.saturating_sub(1)).rev(),
            );
        }
        corder = region_order(vx, &rows, clusters);
        for row in &mut rows {
            row.sort_by_key(|&v| (corder[vx[v].cluster], pos[v]));
        }
        set_positions(&rows, &mut pos);
        let c = crossings(&rows, &pos, down);
        if c < best.0 {
            best = (c, rows.clone());
        }
    }
    (best.1, best.0)
}

fn initial_rows(
    vx: &[Vertex],
    down: &[Vec<(usize, f64)>],
    layers: usize,
    clusters: usize,
) -> (Vec<Vec<usize>>, Vec<usize>) {
    let nv = vx.len();
    // first order: depth first from the top, the way the nodes were given
    let mut key = vec![usize::MAX; nv];
    let mut next = 0;
    let mut starts: Vec<usize> = (0..nv).collect();
    starts.sort_by_key(|&v| (vx[v].rank, v));
    for s in starts {
        if key[s] != usize::MAX {
            continue;
        }
        let mut stack = vec![s];
        while let Some(u) = stack.pop() {
            if key[u] != usize::MAX {
                continue;
            }
            key[u] = next;
            next += 1;
            for &(l, _) in down[u].iter().rev() {
                if key[l] == usize::MAX {
                    stack.push(l);
                }
            }
        }
    }
    let mut first = vec![usize::MAX; clusters];
    for v in 0..nv {
        first[vx[v].cluster] = first[vx[v].cluster].min(key[v]);
    }
    let corder = rank_by(&(0..clusters).map(|c| first[c] as f64).collect::<Vec<_>>());
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); layers];
    for v in 0..nv {
        rows[vx[v].rank].push(v);
    }
    for row in &mut rows {
        row.sort_by_key(|&v| (corder[vx[v].cluster], key[v]));
    }
    (rows, corder)
}

fn set_positions(rows: &[Vec<usize>], pos: &mut [usize]) {
    for row in rows {
        for (i, &v) in row.iter().enumerate() {
            pos[v] = i;
        }
    }
}

fn sweep_rows(
    vx: &[Vertex],
    rows: &mut [Vec<usize>],
    pos: &mut [usize],
    corder: &[usize],
    neighbours: &[Vec<(usize, f64)>],
    ranks: impl Iterator<Item = usize>,
) {
    let mut bary = vec![0.0f64; vx.len()];
    for r in ranks {
        for &v in &rows[r] {
            let adj = &neighbours[v];
            bary[v] = if adj.is_empty() {
                pos[v] as f64
            } else {
                let (s, w) = adj.iter().fold((0.0, 0.0), |(s, w), &(u, ew)| {
                    (s + pos[u] as f64 * ew, w + ew)
                });
                s / w
            };
        }
        let row = &mut rows[r];
        row.sort_by(|&a, &b| {
            corder[vx[a].cluster]
                .cmp(&corder[vx[b].cluster])
                .then(bary[a].total_cmp(&bary[b]))
                .then(pos[a].cmp(&pos[b]))
        });
        for (i, &v) in row.iter().enumerate() {
            pos[v] = i;
        }
    }
}

fn region_order(vx: &[Vertex], rows: &[Vec<usize>], clusters: usize) -> Vec<usize> {
    // regions in the order of where their points now sit on average
    let mut sum = vec![0.0f64; clusters];
    let mut cnt = vec![0.0f64; clusters];
    for row in rows {
        let len = row.len().max(2) as f64 - 1.0;
        for (i, &v) in row.iter().enumerate() {
            sum[vx[v].cluster] += i as f64 / len;
            cnt[vx[v].cluster] += 1.0;
        }
    }
    let avg: Vec<f64> = (0..clusters)
        .map(|c| {
            if cnt[c] > 0.0 {
                sum[c] / cnt[c]
            } else {
                f64::MAX
            }
        })
        .collect();
    rank_by(&avg)
}

/// For each item, its place when the items are sorted by \`v\` (ties by index).
fn rank_by(v: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]).then(a.cmp(&b)));
    let mut out = vec![0; v.len()];
    for (i, &c) in idx.iter().enumerate() {
        out[c] = i;
    }
    out
}

/// Segment crossings between adjacent layers (counted with a Fenwick tree).
fn crossings(rows: &[Vec<usize>], pos: &[usize], down: &[Vec<(usize, f64)>]) -> usize {
    let mut total = 0;
    for r in 0..rows.len().saturating_sub(1) {
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for &u in &rows[r] {
            for &(l, _) in &down[u] {
                pairs.push((pos[u], pos[l]));
            }
        }
        pairs.sort_unstable();
        let m = rows[r + 1].len();
        let mut tree = vec![0usize; m + 1];
        for (seen, &(_, b)) in pairs.iter().enumerate() {
            // segments already counted that end right of b cross this one
            let mut i = b + 1;
            let mut le = 0;
            while i > 0 {
                le += tree[i];
                i &= i - 1;
            }
            total += seen - le;
            let mut i = b + 1;
            while i <= m {
                tree[i] += 1;
                i += i.isolate_lowest_one();
            }
        }
    }
    total
}
