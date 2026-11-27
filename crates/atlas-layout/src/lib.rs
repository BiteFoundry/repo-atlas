//! Layered layout for the call-graph map (the Sugiyama method), with crates as regions.
//!
//! The caller gives each node its size, its layer (`rank`, the steps from the command on the
//! map) and its region (`cluster`). Edges that skip layers go through dummy points, edges that
//! go up are laid out reversed and drawn back, and edges within one layer are drawn as arcs
//! under it. In every layer a region's nodes sit side by side, and regions keep one left-to-right
//! order in all layers, so a region is drawn as one band per layer (from its first layer to its
//! last, with a placeholder where it has no node) joined to the next band where they overlap.
//!
//! Steps: layers, then the order in each layer (barycenter sweeps, keeping the order with the
//! fewest crossings), then x (each layer row pulled toward its neighbours by weighted isotonic
//! regression), then y by layer. Same input, same output.

/// A node to place: its size, its layer and its region.
#[derive(Clone, Debug)]
pub struct Node {
    pub w: f64,
    pub h: f64,
    pub rank: u32,
    pub cluster: u32,
}

/// Spacing.
#[derive(Clone, Debug)]
pub struct Options {
    /// between two nodes of one layer
    pub node_sep: f64,
    /// between a dummy point and its neighbour in a layer
    pub edge_sep: f64,
    /// between two layers
    pub rank_sep: f64,
    /// between the nodes of two regions in a layer (the region bands' padding included)
    pub cluster_sep: f64,
    /// region band padding: left and right, above the region's first layer (its title), and
    /// otherwise above and below
    pub pad_x: f64,
    pub pad_title: f64,
    pub pad_y: f64,
    pub margin_x: f64,
    pub margin_y: f64,
    /// ordering sweeps (each one down or up)
    pub sweeps: usize,
    /// a layer wider than this goes on several lines (0: never)
    pub wrap_width: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            node_sep: 18.0,
            edge_sep: 10.0,
            rank_sep: 56.0,
            cluster_sep: 44.0,
            pad_x: 14.0,
            pad_title: 32.0,
            pad_y: 10.0,
            margin_x: 40.0,
            margin_y: 54.0,
            sweeps: 12,
            wrap_width: 2400.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A box by its top-left corner and size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A region's area: a band per layer and the joins between consecutive bands that overlap.
/// Bands that do not overlap start a new piece, and each piece has a title place (the top-left
/// corner of its first band).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Region {
    pub rects: Vec<Rect>,
    pub titles: Vec<Point>,
}

#[derive(Clone, Debug)]
pub struct Layout {
    /// node centers, in input order
    pub nodes: Vec<Point>,
    /// each region's area (empty for a region with no node)
    pub clusters: Vec<Region>,
    /// each edge's points, from its source to its target
    pub edges: Vec<Vec<Point>>,
    pub width: f64,
    pub height: f64,
    /// edge crossings between adjacent layers in the chosen order
    pub crossings: usize,
}

/// A point of the layered graph: a node, or a dummy on an edge that skips layers.
struct Vertex {
    rank: usize,
    cluster: usize,
    w: f64,
    h: f64,
    real: bool,
}

struct Chain {
    vs: Vec<usize>,
    /// the segment indices along the chain
    segs: Vec<usize>,
    reversed: bool,
}

enum Route {
    Chain(Chain),
    Flat,
    Loop,
}

/// The layered graph: a vertex per node plus dummies, the segments between adjacent layers as
/// (upper, lower, weight), and how each input edge is routed.
struct Layered {
    vx: Vec<Vertex>,
    segs: Vec<(usize, usize, f64)>,
    routes: Vec<Route>,
    layers: usize,
}

/// Where the vertices ended up: x by vertex, y and height by line, and the canvas size.
struct Placed {
    xs: Vec<f64>,
    ys: Vec<f64>,
    heights: Vec<f64>,
    line_of: Vec<usize>,
    width: f64,
    height: f64,
    crossings: usize,
}

pub fn layout(nodes: &[Node], edges: &[(u32, u32)], clusters: usize, opt: &Options) -> Layout {
    let n = nodes.len();
    if n == 0 {
        return Layout {
            nodes: Vec::new(),
            clusters: vec![Region::default(); clusters],
            edges: vec![Vec::new(); edges.len()],
            width: 2.0 * opt.margin_x,
            height: 2.0 * opt.margin_y,
            crossings: 0,
        };
    }
    let clusters = clusters.max(
        nodes
            .iter()
            .map(|v| v.cluster as usize + 1)
            .max()
            .unwrap_or(0),
    );

    let mut lay = route_edges(nodes, edges);
    add_placeholders(&mut lay.vx, clusters, opt);
    let (up, down) = adjacency(lay.vx.len(), &lay.segs);
    let placed = place(&lay, &up, &down, clusters, opt);
    let at = |i: usize| Point {
        x: placed.xs[i] + opt.margin_x,
        y: placed.ys[placed.line_of[i]],
    };
    let node_pts: Vec<Point> = (0..n).map(at).collect();
    let cluster_rects = region_rects(&lay.vx, &placed, clusters, opt);
    let ports = spread_ports(&lay, &placed.xs);
    let edge_pts = edge_points(&lay, edges, &node_pts, &placed, (&ports.0, &ports.1), opt);

    Layout {
        nodes: node_pts,
        clusters: cluster_rects,
        edges: edge_pts,
        width: placed.width,
        height: placed.height,
        crossings: placed.crossings,
    }
}

/// Gives each node a vertex on its layer (the given ranks with the empty ones taken out) and
/// each edge a route, with dummy vertices and segments for an edge that skips layers.
fn route_edges(nodes: &[Node], edges: &[(u32, u32)]) -> Layered {
    let mut used: Vec<u32> = nodes.iter().map(|v| v.rank).collect();
    used.sort_unstable();
    used.dedup();
    let rank_of = |r: u32| used.binary_search(&r).expect("rank in use");
    let layers = used.len();

    let mut vx: Vec<Vertex> = nodes
        .iter()
        .map(|v| Vertex {
            rank: rank_of(v.rank),
            cluster: v.cluster as usize,
            w: v.w,
            h: v.h,
            real: true,
        })
        .collect();
    // segments between adjacent layers: (upper, lower, weight)
    let mut segs: Vec<(usize, usize, f64)> = Vec::new();
    let mut routes: Vec<Route> = Vec::with_capacity(edges.len());
    for &(a, b) in edges {
        let (a, b) = (a as usize, b as usize);
        if a == b {
            routes.push(Route::Loop);
            continue;
        }
        let (ra, rb) = (vx[a].rank, vx[b].rank);
        if ra == rb {
            routes.push(Route::Flat);
            continue;
        }
        let (top, bottom, reversed) = if ra < rb { (a, b, false) } else { (b, a, true) };
        let (rt, rbt) = (vx[top].rank, vx[bottom].rank);
        let k = rbt - rt - 1;
        let mut vs = vec![top];
        for j in 0..k {
            let cluster = if j < k.div_ceil(2) {
                vx[top].cluster
            } else {
                vx[bottom].cluster
            };
            vx.push(Vertex {
                rank: rt + 1 + j,
                cluster,
                w: 0.0,
                h: 0.0,
                real: false,
            });
            vs.push(vx.len() - 1);
        }
        vs.push(bottom);
        let first_seg = segs.len();
        for p in vs.windows(2) {
            let w = match (vx[p[0]].real, vx[p[1]].real) {
                (true, true) => 1.0,
                (false, false) => 4.0,
                _ => 2.0,
            };
            segs.push((p[0], p[1], w));
        }
        let chain_segs = (first_seg..segs.len()).collect();
        routes.push(Route::Chain(Chain {
            vs,
            segs: chain_segs,
            reversed,
        }));
    }
    Layered {
        vx,
        segs,
        routes,
        layers,
    }
}

/// A placeholder wherever a region skips a layer between its first and its last, so that its
/// bands stay in the region order.
fn add_placeholders(vx: &mut Vec<Vertex>, clusters: usize, opt: &Options) {
    let mut lo = vec![usize::MAX; clusters];
    let mut hi = vec![0usize; clusters];
    let mut present = std::collections::HashSet::new();
    for v in vx.iter() {
        lo[v.cluster] = lo[v.cluster].min(v.rank);
        hi[v.cluster] = hi[v.cluster].max(v.rank);
        present.insert((v.cluster, v.rank));
    }
    for c in 0..clusters {
        if lo[c] == usize::MAX {
            continue;
        }
        for r in lo[c]..=hi[c] {
            if !present.contains(&(c, r)) {
                vx.push(Vertex {
                    rank: r,
                    cluster: c,
                    w: 2.0 * opt.edge_sep,
                    h: 0.0,
                    real: false,
                });
            }
        }
    }
}

/// The segments of each vertex going up and going down, as (neighbor, weight).
type Adjacency = Vec<Vec<(usize, f64)>>;

/// The upper and lower neighbors of each of `nv` vertices.
fn adjacency(nv: usize, segs: &[(usize, usize, f64)]) -> (Adjacency, Adjacency) {
    let mut up: Adjacency = vec![Vec::new(); nv];
    let mut down: Adjacency = vec![Vec::new(); nv];
    for &(u, l, w) in segs {
        down[u].push((l, w));
        up[l].push((u, w));
    }
    (up, down)
}

/// Orders the layers, wraps the wide ones onto several lines, and places x by vertex and y by
/// line.
fn place(
    lay: &Layered,
    up: &Adjacency,
    down: &Adjacency,
    clusters: usize,
    opt: &Options,
) -> Placed {
    let (vx, nv) = (&lay.vx, lay.vx.len());
    let (rows, crossings) = order(vx, up, down, lay.layers, clusters, opt.sweeps);
    // a layer wider than wrap_width goes on several lines
    let lines = wrap(vx, &rows, opt);
    let mut line_of = vec![0usize; nv];
    for (k, line) in lines.iter().enumerate() {
        for &v in line {
            line_of[v] = k;
        }
    }
    let xs = place_x(vx, &lines, up, down, opt);

    // y by line
    let nl = lines.len();
    let mut heights = vec![0.0f64; nl];
    for (i, v) in vx.iter().enumerate() {
        if v.real {
            heights[line_of[i]] = heights[line_of[i]].max(v.h);
        }
    }
    let mut ys = vec![0.0; nl];
    let mut y = opt.margin_y;
    for r in 0..nl {
        ys[r] = y + heights[r] / 2.0;
        y += heights[r] + opt.rank_sep;
    }
    let height = y - opt.rank_sep + opt.margin_y;
    let mut width = 0.0f64;
    for (i, v) in vx.iter().enumerate() {
        width = width.max(xs[i] + v.w / 2.0);
    }
    let width = width + 2.0 * opt.margin_x;
    Placed {
        xs,
        ys,
        heights,
        line_of,
        width,
        height,
        crossings,
    }
}

/// Each region's area: a band per line, joined where consecutive bands overlap.
fn region_rects(vx: &[Vertex], placed: &Placed, clusters: usize, opt: &Options) -> Vec<Region> {
    let Placed {
        xs,
        ys,
        heights,
        line_of,
        ..
    } = placed;
    let mut extent: std::collections::HashMap<(usize, usize), (f64, f64)> =
        std::collections::HashMap::new();
    let mut real_at = std::collections::HashSet::new();
    let mut lo = vec![usize::MAX; clusters];
    let mut hi = vec![0usize; clusters];
    for (i, v) in vx.iter().enumerate() {
        let x = xs[i] + opt.margin_x;
        let k = line_of[i];
        let e = extent
            .entry((v.cluster, k))
            .or_insert((x - v.w / 2.0, x + v.w / 2.0));
        *e = (e.0.min(x - v.w / 2.0), e.1.max(x + v.w / 2.0));
        lo[v.cluster] = lo[v.cluster].min(k);
        hi[v.cluster] = hi[v.cluster].max(k);
        if v.real {
            real_at.insert((v.cluster, k));
        }
    }
    (0..clusters)
        .map(|c| {
            let mut region = Region::default();
            if lo[c] == usize::MAX {
                return region;
            }
            let span = |r: usize| {
                let (x0, x1) = extent[&(c, r)];
                (x0 - opt.pad_x, x1 + opt.pad_x)
            };
            // pieces: runs of lines whose bands overlap the next
            let mut pieces: Vec<(usize, usize)> = Vec::new();
            for r in lo[c]..=hi[c] {
                if !extent.contains_key(&(c, r)) {
                    continue;
                }
                let joined = r > lo[c] && extent.contains_key(&(c, r - 1)) && {
                    let ((a0, a1), (b0, b1)) = (span(r - 1), span(r));
                    a0.max(b0) < a1.min(b1)
                };
                match pieces.last_mut() {
                    Some(p) if joined => p.1 = r,
                    _ => pieces.push((r, r)),
                }
            }
            for (s, e) in pieces {
                if !(s..=e).any(|r| real_at.contains(&(c, r))) {
                    continue;
                }
                let mut prev: Option<(f64, f64, f64)> = None;
                for r in s..=e {
                    let (x0, x1) = span(r);
                    let top =
                        ys[r] - heights[r] / 2.0 - if r == s { opt.pad_title } else { opt.pad_y };
                    let bottom = ys[r] + heights[r] / 2.0 + opt.pad_y;
                    if let Some((p0, p1, pb)) = prev {
                        let (j0, j1) = (x0.max(p0), x1.min(p1));
                        region.rects.push(Rect {
                            x: j0,
                            y: pb,
                            w: j1 - j0,
                            h: top - pb,
                        });
                    } else {
                        region.titles.push(Point { x: x0, y: top });
                    }
                    region.rects.push(Rect {
                        x: x0,
                        y: top,
                        w: x1 - x0,
                        h: bottom - top,
                    });
                    prev = Some((x0, x1, bottom));
                }
            }
            region
        })
        .collect()
}

/// The ports: the edges leaving a node's bottom (or entering its top) spread along it, in the
/// order of the points they go to. Returns the offset of each segment at its upper end and at
/// its lower end.
fn spread_ports(lay: &Layered, xs: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let (vx, segs, nv) = (&lay.vx, &lay.segs, lay.vx.len());
    let pos_x = |i: usize| xs[i];
    let mut out_port = vec![0.0; segs.len()];
    let mut in_port = vec![0.0; segs.len()];
    {
        let mut by_upper: Vec<Vec<usize>> = vec![Vec::new(); nv];
        let mut by_lower: Vec<Vec<usize>> = vec![Vec::new(); nv];
        for (s, &(u, l, _)) in segs.iter().enumerate() {
            by_upper[u].push(s);
            by_lower[l].push(s);
        }
        let spread =
            |list: &mut Vec<usize>, w: f64, key: &dyn Fn(usize) -> f64, out: &mut Vec<f64>| {
                list.sort_by(|&a, &b| key(a).total_cmp(&key(b)).then(a.cmp(&b)));
                let k = list.len();
                if k < 2 {
                    return;
                }
                let step = ((w - 16.0).max(0.0) / (k - 1) as f64).min(10.0);
                for (i, &s) in list.iter().enumerate() {
                    out[s] = (i as f64 - (k - 1) as f64 / 2.0) * step;
                }
            };
        for v in 0..nv {
            if !vx[v].real {
                continue;
            }
            spread(
                &mut by_upper[v],
                vx[v].w,
                &|s| pos_x(segs[s].1),
                &mut out_port,
            );
            spread(
                &mut by_lower[v],
                vx[v].w,
                &|s| pos_x(segs[s].0),
                &mut in_port,
            );
        }
    }
    (out_port, in_port)
}

/// The points of each edge, from its source to its target.
fn edge_points(
    lay: &Layered,
    edges: &[(u32, u32)],
    node_pts: &[Point],
    placed: &Placed,
    (out_port, in_port): (&[f64], &[f64]),
    opt: &Options,
) -> Vec<Vec<Point>> {
    let (vx, routes) = (&lay.vx, &lay.routes);
    let at = |i: usize| Point {
        x: placed.xs[i] + opt.margin_x,
        y: placed.ys[placed.line_of[i]],
    };
    let half = opt.rank_sep / 2.0;
    routes
        .iter()
        .zip(edges)
        .map(|(r, &(a, b))| {
            let (a, b) = (a as usize, b as usize);
            match r {
                Route::Loop => {
                    let p = node_pts[a];
                    let x = p.x + vx[a].w / 2.0;
                    vec![
                        Point { x, y: p.y - 6.0 },
                        Point {
                            x: x + 18.0,
                            y: p.y - 6.0,
                        },
                        Point {
                            x: x + 18.0,
                            y: p.y + 6.0,
                        },
                        Point { x, y: p.y + 6.0 },
                    ]
                }
                Route::Flat => {
                    let (p, q) = (node_pts[a], node_pts[b]);
                    let (ya, yb) = (p.y + vx[a].h / 2.0, q.y + vx[b].h / 2.0);
                    let dip = ya.max(yb) + 18.0;
                    vec![
                        Point { x: p.x, y: ya },
                        Point { x: p.x, y: dip },
                        Point { x: q.x, y: dip },
                        Point { x: q.x, y: yb },
                    ]
                }
                Route::Chain(c) => {
                    let k = c.vs.len();
                    let (first, last) = (c.segs[0], c.segs[c.segs.len() - 1]);
                    let (t, bt) = (c.vs[0], c.vs[k - 1]);
                    let s = Point {
                        x: at(t).x + out_port[first],
                        y: at(t).y + vx[t].h / 2.0,
                    };
                    let e = Point {
                        x: at(bt).x + in_port[last],
                        y: at(bt).y - vx[bt].h / 2.0,
                    };
                    let mut pts = vec![
                        s,
                        Point {
                            x: s.x,
                            y: s.y + half,
                        },
                    ];
                    for &d in &c.vs[1..k - 1] {
                        pts.push(at(d));
                    }
                    pts.push(Point {
                        x: e.x,
                        y: e.y - half,
                    });
                    pts.push(e);
                    if c.reversed {
                        pts.reverse();
                    }
                    pts
                }
            }
        })
        .collect()
}

/// The order of each layer, grouped by region: \`(rows, region order, crossings)\`.
fn order(
    vx: &[Vertex],
    up: &[Vec<(usize, f64)>],
    down: &[Vec<(usize, f64)>],
    layers: usize,
    clusters: usize,
    sweeps: usize,
) -> (Vec<Vec<usize>>, usize) {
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
    let mut corder = rank_by(&(0..clusters).map(|c| first[c] as f64).collect::<Vec<_>>());
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); layers];
    for v in 0..nv {
        rows[vx[v].rank].push(v);
    }
    for row in &mut rows {
        row.sort_by_key(|&v| (corder[vx[v].cluster], key[v]));
    }
    let mut pos = vec![0usize; nv];
    let set_pos = |rows: &Vec<Vec<usize>>, pos: &mut Vec<usize>| {
        for row in rows {
            for (i, &v) in row.iter().enumerate() {
                pos[v] = i;
            }
        }
    };
    set_pos(&rows, &mut pos);
    let mut best = (crossings(&rows, &pos, down), rows.clone());

    for sweep in 0..sweeps {
        let going_down = sweep % 2 == 0;
        let ranks: Vec<usize> = if going_down {
            (1..layers).collect()
        } else {
            (0..layers.saturating_sub(1)).rev().collect()
        };
        let mut bary = vec![0.0f64; nv];
        for &r in &ranks {
            for &v in &rows[r] {
                let adj = if going_down { &up[v] } else { &down[v] };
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
        // regions in the order of where their points now sit on average
        let mut sum = vec![0.0f64; clusters];
        let mut cnt = vec![0.0f64; clusters];
        for row in &rows {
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
        corder = rank_by(&avg);
        for row in &mut rows {
            row.sort_by_key(|&v| (corder[vx[v].cluster], pos[v]));
        }
        set_pos(&rows, &mut pos);
        let c = crossings(&rows, &pos, down);
        if c < best.0 {
            best = (c, rows.clone());
        }
    }
    (best.1, best.0)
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

/// Space between the centers of two neighbours in a row.
fn gap(vx: &[Vertex], a: usize, b: usize, opt: &Options) -> f64 {
    (vx[a].w + vx[b].w) / 2.0
        + if vx[a].cluster != vx[b].cluster {
            opt.cluster_sep
        } else if vx[a].real && vx[b].real {
            opt.node_sep
        } else {
            opt.edge_sep
        }
}

/// The width a row needs.
fn packed(vx: &[Vertex], row: &[usize], opt: &Options) -> f64 {
    let Some(&first) = row.first() else {
        return 0.0;
    };
    let mut w = vx[first].w / 2.0;
    for k in 1..row.len() {
        w += gap(vx, row[k - 1], row[k], opt);
    }
    w + vx[row[row.len() - 1]].w / 2.0
}

/// Rows as lines: a row wider than `wrap_width` is cut, in its order, into lines of about equal
/// width.
fn wrap(vx: &[Vertex], rows: &[Vec<usize>], opt: &Options) -> Vec<Vec<usize>> {
    let mut lines = Vec::new();
    for row in rows {
        let width = packed(vx, row, opt);
        if opt.wrap_width <= 0.0 || width <= opt.wrap_width {
            lines.push(row.clone());
            continue;
        }
        let k = (width / opt.wrap_width).ceil();
        let target = width / k;
        let mut line: Vec<usize> = Vec::new();
        let mut used = 0.0;
        for &v in row {
            if let Some(&last) = line.last() {
                let step = gap(vx, last, v, opt);
                if used + step + vx[v].w / 2.0 > target {
                    lines.push(std::mem::take(&mut line));
                } else {
                    used += step;
                }
            }
            if line.is_empty() {
                used = vx[v].w / 2.0;
            }
            line.push(v);
        }
        lines.push(line);
    }
    lines
}

/// x of each vertex's center, from 0.
fn place_x(
    vx: &[Vertex],
    rows: &[Vec<usize>],
    up: &[Vec<(usize, f64)>],
    down: &[Vec<(usize, f64)>],
    opt: &Options,
) -> Vec<f64> {
    let layers = rows.len();
    let sep = |a: usize, b: usize| gap(vx, a, b, opt);
    let widest = rows.iter().map(|r| packed(vx, r, opt)).fold(0.0, f64::max);
    // start: each row centered
    let mut x = vec![0.0f64; vx.len()];
    for row in rows.iter().filter(|r| !r.is_empty()) {
        let mut at = (widest - packed(vx, row, opt)) / 2.0 + vx[row[0]].w / 2.0;
        x[row[0]] = at;
        for k in 1..row.len() {
            at += sep(row[k - 1], row[k]);
            x[row[k]] = at;
        }
    }
    // pull each row toward its neighbours, down then up
    for pass in 0..8 {
        let going_down = pass % 2 == 0;
        let ranks: Vec<usize> = if going_down {
            (1..layers).collect()
        } else {
            (0..layers.saturating_sub(1)).rev().collect()
        };
        for r in ranks {
            let row = &rows[r];
            if row.is_empty() {
                continue;
            }
            let mut target = Vec::with_capacity(row.len());
            let mut weight = Vec::with_capacity(row.len());
            for &v in row {
                // both sides count, the side just placed more
                let (near, far) = if going_down {
                    (&up[v], &down[v])
                } else {
                    (&down[v], &up[v])
                };
                let (mut s, mut w) = (0.0, 0.0);
                for &(u, ew) in near {
                    s += x[u] * ew;
                    w += ew;
                }
                for &(u, ew) in far {
                    s += x[u] * ew * 0.5;
                    w += ew * 0.5;
                }
                if w == 0.0 {
                    target.push(x[v]);
                    weight.push(0.25);
                } else {
                    target.push(s / w);
                    weight.push(w);
                }
            }
            let placed = fit_row(row, &target, &weight, 0.0, widest, &sep, vx);
            for (k, &v) in row.iter().enumerate() {
                x[v] = placed[k];
            }
        }
    }
    x
}

/// Positions as close as possible (weighted squares) to \`target\`, in order, with the
/// separations kept and the run inside \`[l, r]\`.
fn fit_row(
    items: &[usize],
    target: &[f64],
    weight: &[f64],
    l: f64,
    r: f64,
    sep: &dyn Fn(usize, usize) -> f64,
    vx: &[Vertex],
) -> Vec<f64> {
    let n = items.len();
    let mut off = vec![0.0; n];
    for k in 1..n {
        off[k] = off[k - 1] + sep(items[k - 1], items[k]);
    }
    // y = x - off must not decrease: pool adjacent violators
    let mut blocks: Vec<(f64, f64, usize)> = Vec::with_capacity(n); // (weighted mean, weight, count)
    for k in 0..n {
        let mut b = (target[k] - off[k], weight[k], 1);
        while let Some(&(m, w, c)) = blocks.last() {
            if m <= b.0 {
                break;
            }
            blocks.pop();
            let tw = w + b.1;
            b = ((m * w + b.0 * b.1) / tw, tw, c + b.2);
        }
        blocks.push(b);
    }
    let lo = l + vx[items[0]].w / 2.0;
    let hi = (r - vx[items[n - 1]].w / 2.0 - off[n - 1]).max(lo);
    let mut out = Vec::with_capacity(n);
    for (m, _, c) in blocks {
        let y = m.clamp(lo, hi);
        for _ in 0..c {
            let k = out.len();
            out.push(y + off[k]);
        }
    }
    out
}
