//! Hierarchical geometry for the Architecture Overview.
//!
//! **Experimental (ADR-0025, proposed; slice R-5).** Nothing here changes
//! [`super::layout`], [`super::layout_stable`], the scene or any payload. The
//! flat map keeps its own coordinates; the overview has these. Both address
//! the same [`NodeId`]s (13.1 §5.3).
//!
//! # What this computes
//!
//! One circular **region** per group of a [`Grouping`], and one point per
//! **symbol** (graph node), such that:
//!
//! - every child region lies inside its parent (I2);
//! - sibling regions are disjoint (I3);
//! - every symbol lies inside its owning group's region
//!   ([`Grouping::leaf`]), outside every child region of that group (I2). A
//!   group may own symbols and have child groups at once; "leaf" is the
//!   grouping's name for the owning group, not a claim that it has no
//!   children;
//! - everything is finite and inside `[-extent, extent]` (I4);
//! - the same input gives bit-identical output, whatever order its groups,
//!   nodes or edges were inserted in (I1, I5). "The same input" is compared
//!   by content: group keys and node semantic keys, never `NodeId`s, which
//!   differ between two constructions of one graph. Input that content
//!   cannot order (two nodes in one group with equal complete keys) is
//!   refused rather than ordered by insertion;
//! - nothing depends on a cut (I6): there is no cut parameter. A region is
//!   where its group is drawn whether the group is displayed, expanded, or
//!   inside a collapsed ancestor, so expanding or collapsing moves nothing.
//!
//! Groups are **containers, not graph nodes.** A region is never an edge
//! endpoint and has no `NodeId`. A group's directly-held context (13.1 §14.2)
//! is metadata and gets no point of its own.
//!
//! # Coordinate convention
//!
//! Plane coordinates in **layout units**, `x` to the right and `y` upward.
//! The repository's region is centred on the origin, so `extent` is its
//! radius and every coordinate lies in `[-extent, extent]`. One unit is
//! [`OverviewParams::spacing`], the nominal distance between neighbouring
//! symbols; nothing is rescaled to a fixed frame, so a symbol's spacing is
//! the same in every repository and the camera, not the layout, decides the
//! zoom. A client copies the values verbatim (13.1 §5.2 I1).
//!
//! # Algorithm
//!
//! Bottom-up, in reverse group index order (children have larger indices
//! than their parents, which [`Grouping`] guarantees), so no recursion and no
//! stack depth proportional to the tree:
//!
//! 1. **Own symbols.** The nodes a group owns are sorted by their complete
//!    **semantic key**: the canonical [`identity_of`] (kind token, name and
//!    file, injectively encoded; the identity the analysis graph deduplicates
//!    on), then the line, then the column. Neither `NodeId` nor the flat
//!    layout's formatted string takes part, so insertion order cannot reorder
//!    them and no separator can make two keys collide. Two nodes in one group
//!    with equal complete keys are refused
//!    ([`OverviewLayoutError::DuplicateSymbol`]); `node_for`, the only
//!    constructor analyses use, never produces them. They are then placed on
//!    a Vogel (sunflower) spiral: point `k` at radius `VOGEL · spacing · √k`,
//!    angle `2π · frac(k · (2 − φ))`. O(n), evenly spread, no relaxation.
//! 2. **Items.** The group's child regions plus, when it owns symbols, the
//!    spiral's disc, ordered by radius descending, then the disc before
//!    groups, then group key ascending. Every tie is broken by content, never
//!    by index or `NodeId`.
//! 3. **Packing.** Items are placed by the front-chain circle packing of Wang
//!    et al. (2006), as in d3's `packSiblings`, with each radius inflated by
//!    half of [`OverviewParams::gap`]. Each new circle is placed tangent to a
//!    pair on the front chain, the chain is walked both ways to find any
//!    chain circle it intersects (a hit cuts the chain and the placement is
//!    retried, at most once per chain circle ever removed), and the whole
//!    chain is then scanned for the pair nearest the centroid.
//! 4. **Enclosure.** The centre is the best of 48 Bădoiu–Clarkson steps from
//!    the bounding-box centre: no randomised Welzl, no failure branch. The
//!    radius is then measured exactly: `max(|item| + r_item) + padding`, at
//!    least `min_radius`.
//! 5. **Placement.** Top-down, a child's centre is its parent's plus its
//!    packed offset; a symbol's is its group's plus the disc offset plus its
//!    spiral point.
//!
//! # Cost
//!
//! - **Symbols:** O(S log S) key comparisons to sort S symbols, O(S) to place.
//! - **Packing:** O(c × L) per group of c items, where L is the front-chain
//!   length: each placement walks and scans the chain, and retries are
//!   bounded by chain removals. L is often about √c for siblings of similar
//!   size, but it reaches c when many small siblings ring one much larger
//!   one (L ≈ min(c, about 2.5 × the large radius ÷ the small radius)), so
//!   **the worst case is O(c²) for that group.** There is no all-pairs work
//!   across groups.
//! - **Enclosure:** 97 × c distance evaluations per group (one `farthest`
//!   pass before the steps and two per step), plus one bounding-box pass.
//!
//! Benchmarks measure typical and adversarial sibling sets separately (the
//! `overview_layout` bench); a benchmark figure is an observation, not a
//! bound.
//!
//! # Numerical policy
//!
//! Construction reserves margins far above rounding error: siblings end at
//! least `0.75 · gap` apart, children at least `padding` inside their parent,
//! a group's own symbols at least `0.5 · spacing + padding` inside it and at
//! least `0.5 · spacing + 0.75 · gap` outside each of its child regions (the
//! disc's half-spacing rim plus the sibling clearance between the disc and
//! the child). The invariants are therefore checked with **zero tolerance** on
//! the emitted `f64` values (`≤`, tangency allowed). Rounding is a few ulps
//! of `extent` per level; with the defaults that is below 1e-9 units even at
//! 50,000 nodes. Lengths outside [`MIN_LENGTH`, `MAX_LENGTH`] are refused so
//! the margins cannot fall below rounding, and the result is checked to be
//! finite before it is returned.
//!
//! Square roots are IEEE-exact; the spiral's `sin` and `cos` come from the
//! platform's maths library, so, like the flat layout, the bit-identical
//! guarantee is per binary.

use std::cmp::Ordering;
use std::f64::consts::TAU;
use std::fmt;

use cartograph_core::identity::{NodeIdentity, identity_of};
use cartograph_core::{Node, NodeId};
use serde::Serialize;

use crate::ArchitectureGraph;
use crate::aggregate::Grouping;

/// The smallest length a parameter may take, in layout units.
pub const MIN_LENGTH: f64 = 1e-6;
/// The largest length a parameter may take, in layout units.
pub const MAX_LENGTH: f64 = 1e6;

/// Spiral scale relative to `spacing`: about `spacing` between neighbours.
const VOGEL: f64 = 0.6;
/// `2 − φ`: successive spiral points turn by the golden angle.
const GOLDEN_FRACTION: f64 = 0.381_966_011_250_105_1;
/// Bădoiu–Clarkson steps when centring an enclosure.
const ENCLOSE_STEPS: usize = 48;

/// Tunable lengths, in layout units. Every field takes part in determinism.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct OverviewParams {
    /// The nominal distance between neighbouring symbols: the unit of the
    /// layout.
    pub spacing: f64,
    /// The least clearance between sibling regions. Siblings end at least
    /// `0.75 · gap` apart.
    pub gap: f64,
    /// The least clearance between a parent's boundary and anything inside.
    pub padding: f64,
    /// The radius of a group that holds nothing: a hollow project, an empty
    /// folder.
    pub min_radius: f64,
}

impl Default for OverviewParams {
    fn default() -> Self {
        Self {
            spacing: 1.0,
            gap: 0.5,
            padding: 0.5,
            min_radius: 1.0,
        }
    }
}

impl OverviewParams {
    fn validate(&self) -> Result<(), OverviewLayoutError> {
        for (name, value) in [
            ("spacing", self.spacing),
            ("gap", self.gap),
            ("padding", self.padding),
            ("min_radius", self.min_radius),
        ] {
            if !value.is_finite() || !(MIN_LENGTH..=MAX_LENGTH).contains(&value) {
                return Err(OverviewLayoutError::InvalidParameter(name));
            }
        }
        Ok(())
    }
}

/// A group's circular region.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Region {
    /// Centre, horizontal.
    pub x: f64,
    /// Centre, vertical.
    pub y: f64,
    /// Radius; always at least `min_radius`.
    pub r: f64,
}

/// A symbol's position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SymbolPoint {
    /// The graph node.
    pub id: NodeId,
    /// The group that owns it ([`Grouping::leaf`]). That group may also
    /// have child groups; the symbol lies outside all of them.
    pub group: usize,
    /// Horizontal position.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
}

/// The overview geometry of one analysis.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OverviewLayout {
    /// One region per group, by group index.
    pub regions: Vec<Region>,
    /// One point per node of the grouping, sorted by `NodeId`.
    pub symbols: Vec<SymbolPoint>,
    /// The repository's radius: every coordinate lies in `[-extent, extent]`.
    pub extent: f64,
    /// The parameters it was computed with.
    pub params: OverviewParams,
}

impl OverviewLayout {
    /// A group's region.
    #[must_use]
    pub fn region(&self, group: usize) -> Option<Region> {
        self.regions.get(group).copied()
    }

    /// A symbol's position.
    #[must_use]
    pub fn symbol(&self, id: NodeId) -> Option<SymbolPoint> {
        self.symbols
            .binary_search_by_key(&id, |s| s.id)
            .ok()
            .map(|i| self.symbols[i])
    }
}

/// Why no layout was produced. Nothing is laid out in part.
///
/// Checked in this order, and each names one deterministic culprit however
/// many there are: the smallest duplicated key, the smallest unknown or
/// unplaced `NodeId`, the smallest duplicated symbol by (group key, semantic
/// key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewLayoutError {
    /// A parameter is not finite or lies outside [`MIN_LENGTH`, `MAX_LENGTH`].
    InvalidParameter(&'static str),
    /// There must be exactly one key per group.
    KeyCount {
        /// Groups in the grouping.
        groups: usize,
        /// Keys given.
        keys: usize,
    },
    /// Two groups share a key, so their order would be arbitrary.
    DuplicateKey(String),
    /// The grouping holds a node the graph does not.
    UnknownNode(NodeId),
    /// The graph holds a node the grouping does not place.
    UnplacedNode(NodeId),
    /// Two nodes owned by one group have equal complete semantic keys
    /// (identity, line and column), so nothing but insertion order could
    /// order them. A graph built by `node_for` never has them.
    DuplicateSymbol {
        /// The owning group's key.
        group: String,
        /// The canonical [`NodeIdentity`] encoding (kind, name, file).
        identity: String,
        /// The line, when located.
        line: Option<u32>,
        /// The column, when known.
        column: Option<u32>,
    },
    /// A computed value was not finite. A defect, never expected.
    NonFinite,
}

impl fmt::Display for OverviewLayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParameter(name) => write!(
                f,
                "{name} must be finite and between {MIN_LENGTH} and {MAX_LENGTH}"
            ),
            Self::KeyCount { groups, keys } => {
                write!(f, "{keys} keys were given for {groups} groups")
            }
            Self::DuplicateKey(key) => write!(f, "the group key {key} is used twice"),
            Self::UnknownNode(id) => write!(f, "node {id} is not in the graph"),
            Self::UnplacedNode(id) => write!(f, "node {id} has no group"),
            Self::DuplicateSymbol {
                group,
                identity,
                line,
                column,
            } => write!(
                f,
                "group {group} owns two nodes {identity} at line {line:?}, column {column:?};                  nothing but insertion order could order them"
            ),
            Self::NonFinite => f.write_str("the layout produced a non-finite value"),
        }
    }
}

impl std::error::Error for OverviewLayoutError {}

#[derive(Debug, Clone, Copy)]
struct Circle {
    x: f64,
    y: f64,
    r: f64,
}

/// What an item of a group's packing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    /// The group's own symbols, as one disc.
    Disc,
    /// A child group.
    Child(usize),
}

/// Lays out the whole hierarchy once.
///
/// `keys[g]` names group `g` (the overview's group id) and breaks ties
/// between siblings of equal size. The graph is read only for each symbol's
/// semantic key (canonical identity, line, column), which orders symbols
/// independently of their `NodeId`.
///
/// # Errors
///
/// See [`OverviewLayoutError`]. A grouping and graph from one analysis always
/// match, and its nodes' semantic keys are distinct; anything else is refused
/// rather than drawn partly or ordered by insertion.
#[allow(
    clippy::many_single_char_names,
    reason = "the geometry's own notation: centres, radii, offsets"
)]
pub fn overview(
    graph: &ArchitectureGraph,
    grouping: &Grouping,
    keys: &[String],
    params: &OverviewParams,
) -> Result<OverviewLayout, OverviewLayoutError> {
    params.validate()?;
    let groups = grouping.group_count();
    let owned = owned_symbols(graph, grouping, keys)?;
    let placed: usize = owned.iter().map(Vec::len).sum();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); groups];
    for g in 1..groups {
        if let Some(p) = grouping.parent(g) {
            children[p].push(g);
        }
    }

    // Bottom-up: each group's radius, its children's offsets from its
    // centre, and its own disc's offset.
    let mut radius = vec![0.0_f64; groups];
    let mut offset = vec![(0.0_f64, 0.0_f64); groups];
    let mut disc_offset = vec![(0.0_f64, 0.0_f64); groups];
    for g in (0..groups).rev() {
        let disc = disc_radius(owned[g].len(), params);
        let mut items: Vec<(Item, f64)> = children[g]
            .iter()
            .map(|&c| (Item::Child(c), radius[c]))
            .collect();
        if let Some(r) = disc {
            items.push((Item::Disc, r));
        }
        items.sort_by(|a, b| item_order(a, b, keys));

        let (centres, enclosing) = pack(&items.iter().map(|&(_, r)| r).collect::<Vec<_>>(), params);
        radius[g] = (enclosing + params.padding).max(params.min_radius);
        for (&(item, _), &(x, y)) in items.iter().zip(&centres) {
            match item {
                Item::Disc => disc_offset[g] = (x, y),
                Item::Child(c) => offset[c] = (x, y),
            }
        }
    }

    // Top-down: absolute centres.
    let mut regions = vec![
        Region {
            x: 0.0,
            y: 0.0,
            r: 0.0
        };
        groups
    ];
    for g in 0..groups {
        let (x, y) = match grouping.parent(g) {
            Some(p) => (regions[p].x + offset[g].0, regions[p].y + offset[g].1),
            None => (0.0, 0.0),
        };
        regions[g] = Region { x, y, r: radius[g] };
    }

    let mut symbols = Vec::with_capacity(placed);
    for (g, list) in owned.iter().enumerate() {
        let cx = regions[g].x + disc_offset[g].0;
        let cy = regions[g].y + disc_offset[g].1;
        for (k, id) in list.iter().enumerate() {
            let (px, py) = spiral(k, params);
            symbols.push(SymbolPoint {
                id: *id,
                group: g,
                x: cx + px,
                y: cy + py,
            });
        }
    }
    symbols.sort_unstable_by_key(|s| s.id);

    let extent = regions.first().map_or(params.min_radius, |r| r.r);
    let finite = extent.is_finite()
        && regions
            .iter()
            .all(|r| r.x.is_finite() && r.y.is_finite() && r.r.is_finite())
        && symbols.iter().all(|s| s.x.is_finite() && s.y.is_finite());
    if !finite {
        return Err(OverviewLayoutError::NonFinite);
    }
    Ok(OverviewLayout {
        regions,
        symbols,
        extent,
        params: *params,
    })
}

/// A symbol's complete semantic key: the canonical identity (kind, name,
/// file), then the line and column. Every field of a node but its handle.
type SymbolKey = (NodeIdentity, Option<u32>, Option<u32>);

fn symbol_key(node: &Node) -> SymbolKey {
    let location = node.location();
    (
        identity_of(node),
        location.map(cartograph_core::SourceLocation::line),
        location.and_then(cartograph_core::SourceLocation::column),
    )
}

/// Checks the keys and the grouping against the graph, and returns each
/// group's own symbols sorted by semantic key.
fn owned_symbols(
    graph: &ArchitectureGraph,
    grouping: &Grouping,
    keys: &[String],
) -> Result<Vec<Vec<NodeId>>, OverviewLayoutError> {
    let groups = grouping.group_count();
    if keys.len() != groups {
        return Err(OverviewLayoutError::KeyCount {
            groups,
            keys: keys.len(),
        });
    }
    // The smallest duplicated key, whatever order the groups came in.
    let mut sorted: Vec<&str> = keys.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    if let Some(pair) = sorted.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(OverviewLayoutError::DuplicateKey(pair[0].to_owned()));
    }

    // `Grouping::nodes` iterates a hash map: nothing below depends on its
    // order, and each error names the smallest culprit.
    let mut owned: Vec<Vec<(SymbolKey, NodeId)>> = vec![Vec::new(); groups];
    let mut unknown: Option<NodeId> = None;
    let mut placed = 0;
    for (id, leaf, _) in grouping.nodes() {
        match graph.node(id) {
            Some(node) => owned[leaf].push((symbol_key(node), id)),
            None => unknown = Some(unknown.map_or(id, |u| u.min(id))),
        }
        placed += 1;
    }
    if let Some(id) = unknown {
        return Err(OverviewLayoutError::UnknownNode(id));
    }
    if placed != graph.node_count() {
        // Every placed node is a graph node and none is placed twice, so a
        // count mismatch means graph nodes without a group: report the first.
        if let Some(missing) = graph
            .nodes()
            .map(cartograph_core::Node::id)
            .filter(|&id| grouping.leaf(id).is_none())
            .min()
        {
            return Err(OverviewLayoutError::UnplacedNode(missing));
        }
    }

    // Order by key alone; equal keys in one group are refused, so `NodeId`
    // never decides an order.
    let mut duplicate: Option<(&str, &SymbolKey)> = None;
    for (g, list) in owned.iter_mut().enumerate() {
        list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if let Some(pair) = list.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            let candidate = (keys[g].as_str(), &pair[0].0);
            if duplicate.is_none_or(|best| candidate < best) {
                duplicate = Some(candidate);
            }
        }
    }
    if let Some((group, (identity, line, column))) = duplicate {
        return Err(OverviewLayoutError::DuplicateSymbol {
            group: group.to_owned(),
            identity: identity.as_str().to_owned(),
            line: *line,
            column: *column,
        });
    }
    Ok(owned
        .into_iter()
        .map(|list| list.into_iter().map(|(_, id)| id).collect())
        .collect())
}

/// Radius descending, then the disc before groups, then key ascending.
fn item_order(a: &(Item, f64), b: &(Item, f64), keys: &[String]) -> Ordering {
    b.1.total_cmp(&a.1).then_with(|| match (a.0, b.0) {
        (Item::Disc, Item::Disc) => Ordering::Equal,
        (Item::Disc, Item::Child(_)) => Ordering::Less,
        (Item::Child(_), Item::Disc) => Ordering::Greater,
        (Item::Child(x), Item::Child(y)) => keys[x].cmp(&keys[y]),
    })
}

/// The radius of the disc holding `n` spiral points, or `None` for none.
fn disc_radius(n: usize, params: &OverviewParams) -> Option<f64> {
    (n > 0).then(|| VOGEL * params.spacing * usize_to_f64(n - 1).sqrt() + 0.5 * params.spacing)
}

/// Spiral point `k`, relative to the disc's centre.
fn spiral(k: usize, params: &OverviewParams) -> (f64, f64) {
    let k = usize_to_f64(k);
    let r = VOGEL * params.spacing * k.sqrt();
    let angle = TAU * (k * GOLDEN_FRACTION).fract();
    (r * angle.cos(), r * angle.sin())
}

/// Exact for every count this layout can hold (below 2^53).
#[allow(clippy::cast_precision_loss)]
const fn usize_to_f64(n: usize) -> f64 {
    n as f64
}

/// Packs circles of the given radii; returns their centres, relative to the
/// enclosing centre, and the distance from that centre to the farthest
/// boundary.
fn pack(radii: &[f64], params: &OverviewParams) -> (Vec<(f64, f64)>, f64) {
    if radii.is_empty() {
        return (Vec::new(), 0.0);
    }
    let half_gap = 0.5 * params.gap;
    let mut circles: Vec<Circle> = radii
        .iter()
        .map(|&r| Circle {
            x: 0.0,
            y: 0.0,
            r: r + half_gap,
        })
        .collect();
    pack_siblings(&mut circles, 0.25 * params.gap);
    // Centre on the real radii.
    for (c, &r) in circles.iter_mut().zip(radii) {
        c.r = r;
    }
    let (cx, cy) = enclose(&circles);
    let mut reach = 0.0_f64;
    let centres = circles
        .iter()
        .map(|c| {
            let (x, y) = (c.x - cx, c.y - cy);
            reach = reach.max((x * x + y * y).sqrt() + c.r);
            (x, y)
        })
        .collect();
    (centres, reach)
}

/// Places `c` tangent to `a` and `b` (d3's `place`).
#[allow(
    clippy::many_single_char_names,
    reason = "the geometry's own notation: centres, radii, offsets"
)]
fn place(b: Circle, a: Circle, c: &mut Circle) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let d2 = dx * dx + dy * dy;
    if d2 > 0.0 {
        let a2 = (a.r + c.r) * (a.r + c.r);
        let b2 = (b.r + c.r) * (b.r + c.r);
        if a2 > b2 {
            let x = (d2 + b2 - a2) / (2.0 * d2);
            let y = (b2 / d2 - x * x).max(0.0).sqrt();
            c.x = b.x - x * dx - y * dy;
            c.y = b.y - x * dy + y * dx;
        } else {
            let x = (d2 + a2 - b2) / (2.0 * d2);
            let y = (a2 / d2 - x * x).max(0.0).sqrt();
            c.x = a.x + x * dx - y * dy;
            c.y = a.y + x * dy + y * dx;
        }
    } else {
        c.x = a.x + c.r;
        c.y = a.y;
    }
}

fn intersects(a: &Circle, b: &Circle, tolerance: f64) -> bool {
    let dr = a.r + b.r - tolerance;
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    dr > 0.0 && dr * dr > dx * dx + dy * dy
}

/// The squared distance from the origin to the weighted midpoint of a chain
/// pair: the pair nearest the centroid is where the next circle goes.
fn score(a: &Circle, b: &Circle) -> f64 {
    let ab = a.r + b.r;
    let dx = (a.x * b.r + b.x * a.r) / ab;
    let dy = (a.y * b.r + b.y * a.r) / ab;
    dx * dx + dy * dy
}

/// Front-chain packing (Wang et al. 2006; d3 `packSiblings`), in the given
/// order. Circles overlap by at most `tolerance`, which is below the gap
/// their radii were inflated by.
#[allow(
    clippy::many_single_char_names,
    reason = "the geometry's own notation: centres, radii, offsets"
)]
fn pack_siblings(c: &mut [Circle], tolerance: f64) {
    let n = c.len();
    if n == 0 {
        return;
    }
    c[0].x = 0.0;
    c[0].y = 0.0;
    if n == 1 {
        return;
    }
    c[0].x = -c[1].r;
    c[1].x = c[0].r;
    c[1].y = 0.0;
    if n == 2 {
        return;
    }
    let (a0, b0) = (c[0], c[1]);
    place(b0, a0, &mut c[2]);

    // The front chain as a circular doubly linked list over indices.
    let mut next = vec![0_usize; n];
    let mut prev = vec![0_usize; n];
    next[0] = 1;
    prev[1] = 0;
    next[1] = 2;
    prev[2] = 1;
    next[2] = 0;
    prev[0] = 2;
    let (mut a, mut b) = (0_usize, 1_usize);

    let mut i = 3;
    'pack: while i < n {
        let (ca, cb) = (c[a], c[b]);
        place(ca, cb, &mut c[i]);

        // The nearest intersecting circle on the chain, searching both ways.
        let mut j = next[b];
        let mut k = prev[a];
        let mut sj = c[b].r;
        let mut sk = c[a].r;
        loop {
            if sj <= sk {
                if intersects(&c[j], &c[i], tolerance) {
                    b = j;
                    next[a] = b;
                    prev[b] = a;
                    continue 'pack;
                }
                sj += c[j].r;
                j = next[j];
            } else {
                if intersects(&c[k], &c[i], tolerance) {
                    a = k;
                    next[a] = b;
                    prev[b] = a;
                    continue 'pack;
                }
                sk += c[k].r;
                k = prev[k];
            }
            if j == next[k] {
                break;
            }
        }

        // Insert i between a and b.
        prev[i] = a;
        next[i] = b;
        next[a] = i;
        prev[b] = i;
        b = i;

        // The chain pair closest to the centroid.
        let mut best = score(&c[a], &c[next[a]]);
        let mut cur = i;
        loop {
            cur = next[cur];
            if cur == b {
                break;
            }
            let s = score(&c[cur], &c[next[cur]]);
            if s < best {
                a = cur;
                best = s;
            }
        }
        b = next[a];
        i += 1;
    }
}

/// The farthest any circle reaches from `(x, y)`, and which circle (the
/// first in order on ties).
fn farthest(circles: &[Circle], x: f64, y: f64) -> (usize, f64) {
    let mut best = (0, f64::NEG_INFINITY);
    for (i, c) in circles.iter().enumerate() {
        let (dx, dy) = (c.x - x, c.y - y);
        let reach = (dx * dx + dy * dy).sqrt() + c.r;
        if reach > best.1 {
            best = (i, reach);
        }
    }
    best
}

/// A centre for the smallest enclosing circle, approximately: the best of
/// [`ENCLOSE_STEPS`] Bădoiu–Clarkson steps from the bounding-box centre.
/// Deterministic and failure-free; the radius is measured afterwards, so an
/// approximate centre only costs a little space, never containment.
#[allow(
    clippy::many_single_char_names,
    reason = "the geometry's own notation: centres, radii, offsets"
)]
fn enclose(circles: &[Circle]) -> (f64, f64) {
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for c in circles {
        min_x = min_x.min(c.x - c.r);
        min_y = min_y.min(c.y - c.r);
        max_x = max_x.max(c.x + c.r);
        max_y = max_y.max(c.y + c.r);
    }
    let (mut x, mut y) = (0.5 * (min_x + max_x), 0.5 * (min_y + max_y));
    let mut best = (x, y, farthest(circles, x, y).1);
    if circles.len() == 1 {
        return (circles[0].x, circles[0].y);
    }
    for step in 1..=ENCLOSE_STEPS {
        let (i, _) = farthest(circles, x, y);
        let c = circles[i];
        let (dx, dy) = (c.x - x, c.y - y);
        let d = (dx * dx + dy * dy).sqrt();
        let (qx, qy) = if d > 0.0 {
            (c.x + dx / d * c.r, c.y + dy / d * c.r)
        } else {
            (c.x + c.r, c.y)
        };
        let t = usize_to_f64(step + 1);
        x += (qx - x) / t;
        y += (qy - y) / t;
        let reach = farthest(circles, x, y).1;
        if reach < best.2 {
            best = (x, y, reach);
        }
    }
    (best.0, best.1)
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "exact geometry is the point of these tests"
)]
mod tests {
    use super::*;

    #[test]
    fn packed_siblings_never_overlap_and_tangency_is_allowed() {
        // Exactly tangent circles are separated (≤ is inclusive).
        let a = Circle {
            x: 0.0,
            y: 0.0,
            r: 1.0,
        };
        let b = Circle {
            x: 2.0,
            y: 0.0,
            r: 1.0,
        };
        assert!(!intersects(&a, &b, 0.0));
        // One ulp closer, and they intersect.
        let closer = Circle {
            x: 2.0_f64.next_down(),
            ..b
        };
        assert!(intersects(&a, &closer, 0.0));
    }

    #[test]
    fn a_single_circle_is_its_own_enclosure() {
        let (centres, reach) = pack(&[3.0], &OverviewParams::default());
        assert_eq!(centres, vec![(0.0, 0.0)]);
        assert_eq!(reach, 3.0);
    }

    #[test]
    fn invalid_parameters_are_refused() {
        let ok = OverviewParams::default();
        for bad in [
            OverviewParams { spacing: 0.0, ..ok },
            OverviewParams { gap: -1.0, ..ok },
            OverviewParams {
                padding: f64::NAN,
                ..ok
            },
            OverviewParams {
                min_radius: f64::INFINITY,
                ..ok
            },
            OverviewParams {
                gap: MIN_LENGTH.next_down(),
                ..ok
            },
            OverviewParams {
                spacing: MAX_LENGTH.next_up(),
                ..ok
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        for edge in [
            OverviewParams {
                gap: MIN_LENGTH,
                ..ok
            },
            OverviewParams {
                spacing: MAX_LENGTH,
                ..ok
            },
        ] {
            assert!(edge.validate().is_ok(), "{edge:?}");
        }
    }
}
