//! A mesh's solid quads sorted by the side they face, so that the renderer
//! can leave out the quads turned away from the eye before the GPU shades
//! their vertices.
//!
//! A quad in the plane `x = p` whose corners go counter-clockwise seen from
//! +X faces +X. From an eye at `x < p` it is seen from behind, and at
//! `x = p` edge on; the solid pipeline culls back faces, so it draws nothing
//! from there. A bucket of such quads draws nothing at all while the eye is
//! at or below the lowest of their planes, and likewise for the other five
//! axis directions. The seventh bucket holds every other quad (sloped,
//! rotated, degenerate, or whose two triangles wind opposite ways): it is
//! drawn from everywhere.
//!
//! The buckets lie one after another in the mesh, in an order chosen so that
//! the buckets an eye can see are usually one or two runs of quads: one draw
//! each. Coplanar quads facing one way keep their model order, so an overlay
//! on its base still draws in that order. Solid cutout quads are otherwise
//! ordered from the outside toward the section interior to reduce overdraw.
//!
//! The opaque quads (`OPAQUE_LAYER`) and the cutout ones of each bucket are
//! apart, so that each of Metal's two solid passes draws only its own quads
//! (`Part`). Where the renderer draws them in two passes (`group_parts`), all
//! the opaque buckets come first, then all the cutout ones, so each part is
//! one or two runs; elsewhere each bucket holds its opaque quads, then its
//! cutout ones, so one pass over all of them draws the runs it drew before.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::fast_hash::FxHashMap;

use super::{OPAQUE_LAYER, TerrainVertex};

/// The buckets in mesh order: +X, +Z, other, +Y, -Z, -X, -Y. Seen from
/// above (+Y, the commonest case), each pair of horizontal sides with a
/// common corner is then one run, or two.
const BUCKETS: [Bucket; 7] = [
    Bucket::Side(0, true),
    Bucket::Side(2, true),
    Bucket::Other,
    Bucket::Side(1, true),
    Bucket::Side(2, false),
    Bucket::Side(0, false),
    Bucket::Side(1, false),
];
const OTHER: usize = 2;
/// The axis a bucket's quads lie across; `None` for the other bucket.
pub(super) fn axis(bucket: usize) -> Option<usize> {
    match BUCKETS[bucket] {
        Bucket::Side(axis, _) => Some(axis),
        Bucket::Other => None,
    }
}
/// How far, in blocks, the eye must be behind a bucket's planes before the
/// bucket is left out. The renderer computes both the eye and the section
/// origins in `f32`, with errors far below this.
const MARGIN: f32 = 1.0 / 16.0;

#[derive(Clone, Copy)]
enum Bucket {
    /// Quads in a plane across `axis` facing its positive (`true`) or
    /// negative direction.
    Side(usize, bool),
    Other,
}

/// Whether meshes sorted from now on put every bucket's opaque quads before
/// any cutout ones: set by the renderer when it draws them in two passes.
static GROUPED: AtomicBool = AtomicBool::new(cfg!(all(target_os = "android", not(test))));

/// The hidden quads `Sides::runs` draws rather than start another draw. On an RG DS
/// (Mali-G52) 32 gives 34.4 fps in a forest where 256 gives 32.2.
static COALESCE_GAP: AtomicU32 = AtomicU32::new(if cfg!(all(target_os = "android", not(test))) {
    32
} else {
    0
});
pub fn coalesce_gap() -> u32 {
    COALESCE_GAP.load(Ordering::Relaxed)
}
/// Changes it, for A/B checks.
pub fn set_coalesce_gap(quads: u32) {
    COALESCE_GAP.store(quads, Ordering::Relaxed);
}

/// Sorts later meshes for two solid passes (`true`) or one.
pub fn group_parts(on: bool) {
    GROUPED.store(on, Ordering::Relaxed);
}

/// The bucket and whether it holds cutout quads of the `n`th part of a
/// mesh, in mesh order.
fn slot(grouped: bool, n: usize) -> (usize, bool) {
    if grouped {
        (n % 7, n >= 7)
    } else {
        (n / 2, n % 2 == 1)
    }
}

/// Where each part of each bucket of a mesh's solid quads ends, and the
/// planes that tell whether a bucket can face the eye.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sides {
    /// The solid quads up to the end of each part of each bucket, in mesh
    /// order (`slot`).
    ends: [u32; 14],
    /// Whether all the opaque parts come first (`group_parts`).
    grouped: bool,
    /// Whether opaque and cutout quads are apart; else either part is every
    /// quad.
    split: bool,
    /// Per bucket facing a positive direction, its lowest plane; facing a
    /// negative one, its highest (unused for the other bucket).
    planes: [f32; 7],
    /// Where the plants facing each diagonal (`DIAGONALS`) end among the cutout quads of
    /// the other bucket, which hold them first; every other such quad follows.
    plant_ends: [u32; 4],
    /// The lowest plane of each: `x * dx + z * dz`.
    plant_planes: [f32; 4],
}

/// The ways the quads of a crossed model (grass, flowers, kelp) face, around the compass:
/// an eye sees the front of two, next to each other, so usually one run of quads. Half of
/// a plant's quads face away, and on the RG DS an open sea's kelp is most of its vertices.
const DIAGONALS: [[f32; 2]; 4] = [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]];

/// The diagonal a quad that is upright and at 45 degrees faces, and its plane.
pub(super) fn diagonal(quad: &[TerrainVertex; 4]) -> Option<(usize, f32)> {
    let p = quad.map(|v| glam::Vec3::from(v.pos));
    let first = (p[1] - p[0]).cross(p[2] - p[0]);
    let second = (p[2] - p[0]).cross(p[3] - p[0]);
    let size = first.length().max(second.length());
    if size < 1e-6 {
        return None;
    }
    DIAGONALS.iter().enumerate().find_map(|(i, d)| {
        let way = glam::Vec3::new(d[0], 0.0, d[1]) * std::f32::consts::FRAC_1_SQRT_2;
        // Both triangles face that way, or have no area.
        let faces = |n: glam::Vec3| n.length() < 1e-6 || n.dot(way) > n.length() * 0.9999;
        (faces(first) && faces(second)).then(|| {
            let at = |v: glam::Vec3| v.x * d[0] + v.z * d[1];
            (i, p.into_iter().map(at).fold(f32::INFINITY, f32::min))
        })
    })
}

impl Sides {
    /// Whether separating opaque/cutout draws preserves this mesh's ordering.
    pub fn can_partition(&self) -> bool {
        self.split
    }
    /// `quads` solid quads in one bucket drawn from everywhere: for meshes
    /// that were not sorted.
    pub fn unsorted(quads: u32) -> Self {
        let mut ends = [0; 14];
        ends[OTHER * 2..].fill(quads);
        Self {
            ends,
            grouped: false,
            split: false,
            planes: [0.0; 7],
            plant_ends: [0; 4],
            plant_planes: [0.0; 4],
        }
    }

    /// The number of solid quads the buckets hold.
    pub fn quads(&self) -> u32 {
        self.ends[13]
    }

    /// Calls `draw(first, count)` for each run of quads an eye at `eye`
    /// (relative to the mesh's origin) can see the front of, nearest the
    /// start first. Empty buckets do not break a run.
    pub fn visible(&self, eye: [f32; 3], draw: impl FnMut(u32, u32)) {
        self.visible_part_from(eye, eye[1], Part::All, true, draw);
    }

    /// `visible` for every eye from `eye` straight down to the height `low`: the camera and
    /// its water mirror's eye below the plane, which differ only in y. Only the quads of
    /// `part`, but every quad of a mesh whose parts are not split.
    pub fn visible_from(&self, eye: [f32; 3], low: f32, draw: impl FnMut(u32, u32)) {
        self.visible_part_from(eye, low, Part::All, true, draw);
    }
    /// Without `plants`, the cutout quads that lie in no axis plane (grass, flowers and
    /// other crossed models) are left out of a mesh whose parts are split.
    pub fn visible_part_from(
        &self,
        eye: [f32; 3],
        low: f32,
        part: Part,
        plants: bool,
        draw: impl FnMut(u32, u32),
    ) {
        let seen = |i: usize| match BUCKETS[i] {
            Bucket::Side(axis, true) => eye[axis] > self.planes[i] - MARGIN,
            Bucket::Side(1, false) => low < self.planes[i] + MARGIN,
            Bucket::Side(axis, false) => eye[axis] < self.planes[i] + MARGIN,
            Bucket::Other => true,
        };
        let front = |i: usize| {
            let [dx, dz] = DIAGONALS[i];
            eye[0] * dx + eye[2] * dz > self.plant_planes[i] - 2.0 * MARGIN
        };
        self.runs(seen, front, part, plants, draw);
    }

    /// The runs of `part`'s quads facing every way.
    pub fn every(&self, part: Part, draw: impl FnMut(u32, u32)) {
        self.runs(|_| true, |_| true, part, true, draw);
    }

    /// Calls `draw` for each run of `part`'s quads in the buckets `seen` keeps.
    fn runs(
        &self,
        seen: impl Fn(usize) -> bool,
        front: impl Fn(usize) -> bool,
        part: Part,
        plants: bool,
        mut draw: impl FnMut(u32, u32),
    ) {
        // On Android TBDR GPUs (e.g. Mali-G52), per-draw command & tiler descriptor
        // overhead far exceeds hardware backface culling of a small gap between two
        // visible face buckets in the same `Part` (`Opaque` or `Cutout`). Coalesce
        // adjacent visible runs within the same `Part` when the intervening back-facing
        // gap is small, while never bridging across `Opaque` <-> `Cutout` boundaries.
        let coalesce_gap = COALESCE_GAP.load(Ordering::Relaxed);
        let mut start = 0;
        let mut run: Option<(u32, u32)> = None;
        let plants_at = match (self.split, self.grouped) {
            (false, _) => usize::MAX,
            (true, true) => OTHER + 7,
            (true, false) => OTHER * 2 + 1,
        };
        // The bucket parts, that of the plants by the way they face.
        let parts = self.ends.iter().enumerate().flat_map(|(n, &end)| {
            let before = if n == 0 { 0 } else { self.ends[n - 1] };
            (0..5).filter_map(move |i| match (n == plants_at, i) {
                (_, 4) => Some((n, None, end)),
                (true, _) => Some((n, Some(i), before + self.plant_ends[i])),
                _ => None,
            })
        });
        for (n, way, end) in parts {
            if end == start {
                continue;
            }
            let (bucket, cutout) = slot(self.grouped, n);
            let wanted = match part {
                Part::All => true,
                _ if !self.split => true,
                Part::Opaque => !cutout,
                Part::Cutout => cutout,
            };
            let wanted = wanted && (plants || !self.split || !cutout || bucket != OTHER);
            if !wanted {
                if let Some((first, last_end)) = run.take() {
                    draw(first, last_end - first);
                }
            } else if seen(bucket) && way.is_none_or(&front) {
                match &mut run {
                    None => run = Some((start, end)),
                    Some((first, last_end)) => {
                        if start - *last_end <= coalesce_gap {
                            *last_end = end;
                        } else {
                            draw(*first, *last_end - *first);
                            *first = start;
                            *last_end = end;
                        }
                    }
                }
            }
            start = end;
        }
        if let Some((first, last_end)) = run {
            draw(first, last_end - first);
        }
    }
}

/// The quads `Sides::visible_from` draws: all of them, or those of one of
/// Metal's two solid passes (terrain.wgsl's `opaque_quad`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    All,
    Opaque,
    Cutout,
}

/// Direct lookup for `[axis][positive as usize]` into [`BUCKETS`].
/// Matches `BUCKETS`: `[+X, +Z, Other, +Y, -Z, -X, -Y]`.
const SIDE_BUCKET: [[usize; 2]; 3] = [
    [5, 0], // axis 0: -X => 5, +X => 0
    [6, 3], // axis 1: -Y => 6, +Y => 3
    [4, 1], // axis 2: -Z => 4, +Z => 1
];

#[derive(Default)]
struct SortScratch {
    buckets: Vec<u8>,
    sorted: Vec<[TerrainVertex; 4]>,
    cutouts: FxHashMap<(usize, u32), Vec<([f32; 4], u32)>>,
    /// Cutout quads an opaque one drawn later in their plane covers (`BEHIND`).
    covered: Vec<u32>,
    sloped_cutouts: Vec<[glam::Vec3; 4]>,
    plants: Vec<(u8, [TerrainVertex; 4])>,
}

thread_local! {
    static SORT_SCRATCH: RefCell<SortScratch> = RefCell::new(SortScratch::default());
}

/// The bucket of a quad: the axis plane it lies in and the side its
/// triangles (corners 0, 1, 2 and 0, 2, 3, as the renderer draws them) face.
#[inline]
pub(super) fn bucket(quad: &[TerrainVertex; 4]) -> usize {
    let p0 = quad[0].pos;
    let p1 = quad[1].pos;
    let p2 = quad[2].pos;
    let p3 = quad[3].pos;
    for axis in 0..3 {
        let c = p0[axis];
        if p1[axis] != c || p2[axis] != c || p3[axis] != c {
            continue;
        }
        // The normal's component along `axis`, twice each triangle's area.
        let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
        let first = (p1[u] - p0[u]) * (p2[w] - p0[w]) - (p1[w] - p0[w]) * (p2[u] - p0[u]);
        let second = (p2[u] - p0[u]) * (p3[w] - p0[w]) - (p2[w] - p0[w]) * (p3[u] - p0[u]);
        let positive = first >= 0.0 && second >= 0.0;
        let negative = first <= 0.0 && second <= 0.0;
        if positive == negative {
            // Opposite windings, or no area at all.
            return OTHER;
        }
        return SIDE_BUCKET[axis][usize::from(positive)];
    }
    OTHER
}

/// Reorders `solid`'s quads by bucket, opaque ones first in each. Solid
/// cutout quads are also ordered front to back within each axis-facing
/// bucket; stable sorting preserves the mesher's order for coplanar overlays.
pub fn sort(solid: &mut Vec<TerrainVertex>) -> Sides {
    let grouped = GROUPED.load(Ordering::Relaxed);
    SORT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let (has_opaque, has_cutout) = classify_quads(solid, &mut scratch.buckets);
        if !grouped || !partition_safe_classified(solid, &mut scratch, has_opaque, has_cutout) {
            return sort_legacy_classified(solid, &mut scratch, has_cutout);
        }
        put_behind(solid, &scratch);
        sort_parts_classified(solid, true, &mut scratch, has_cutout)
    })
}
/// How far, in blocks, a cutout quad goes behind the opaque one that covers it. Seagrass moved
/// aside by a quarter of a block lies right in the next block's face, which hid it by being
/// drawn later; one such plant would keep its whole section from drawing opaque quads first.
const BEHIND: f32 = 1.0 / 1024.0;
fn put_behind(solid: &mut [TerrainVertex], scratch: &SortScratch) {
    let quads = solid.as_chunks_mut::<4>().0;
    for i in scratch.covered.iter().map(|&i| i as usize) {
        if let Bucket::Side(axis, positive) = BUCKETS[usize::from(scratch.buckets[i])] {
            for v in &mut quads[i] {
                v.pos[axis] += if positive { -BEHIND } else { BEHIND };
            }
        }
    }
}

fn classify_quads(solid: &[TerrainVertex], buckets: &mut Vec<u8>) -> (bool, bool) {
    let (quads, rest) = solid.as_chunks::<4>();
    debug_assert!(rest.is_empty(), "solid vertices come in quads");
    buckets.clear();
    buckets.reserve(quads.len());
    let mut has_opaque = false;
    let mut has_cutout = false;
    for q in quads {
        buckets.push(bucket(q) as u8);
        if q[0].layer & OPAQUE_LAYER != 0 {
            has_opaque = true;
        } else {
            has_cutout = true;
        }
    }
    (has_opaque, has_cutout)
}

#[cfg(test)]
fn partition_safe(solid: &[TerrainVertex]) -> bool {
    SORT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let (has_opaque, has_cutout) = classify_quads(solid, &mut scratch.buckets);
        partition_safe_classified(solid, &mut scratch, has_opaque, has_cutout)
    })
}

// Coplanar overlays need model order. A later opaque quad must not be moved
// before an overlapping cutout, unless that one can go `BEHIND` it (`covered`). Nonplanar meshes and expensive proofs
// conservatively retain their original ordering and single shader.
fn partition_safe_classified(
    solid: &[TerrainVertex],
    scratch: &mut SortScratch,
    has_opaque: bool,
    has_cutout: bool,
) -> bool {
    // Before any return: `put_behind` reads it for this mesh.
    scratch.covered.clear();
    if !has_opaque || !has_cutout {
        return true;
    }
    let quads = solid.as_chunks::<4>().0;
    let opaque = |q: &[TerrainVertex; 4]| q[0].layer & OPAQUE_LAYER != 0;
    // Clear existing bucket Vecs while retaining their heap capacity across sections.
    for v in scratch.cutouts.values_mut() {
        v.clear();
    }
    scratch.sloped_cutouts.clear();
    let mut seen_axis_cutout = false;
    let mut comparisons = 0;
    for (i, (q, &b_u8)) in quads.iter().zip(&scratch.buckets).enumerate() {
        let b = usize::from(b_u8);
        let Bucket::Side(axis, _) = BUCKETS[b] else {
            let points = q.map(|v| glam::Vec3::from(v.pos));
            let normal = (points[1] - points[0]).cross(points[2] - points[0]);
            let tolerance = normal.length() * 1e-5;
            if tolerance <= 1e-12 || normal.dot(points[3] - points[0]).abs() > tolerance {
                if opaque(q) {
                    return false;
                }
                // A flowing fluid's surface, in most caves: two triangles, each of which an
                // opaque quad could cover only in its own plane, level or sloped.
                for t in [[0, 1, 2], [0, 2, 3]] {
                    let [a, b, d] = t.map(|i| points[i]);
                    if a.y == b.y && b.y == d.y {
                        let (low, high) = (a.min(b).min(d), a.max(b).max(d));
                        let level = if a.y == 0.0 { 0 } else { a.y.to_bits() };
                        for side in SIDE_BUCKET[1] {
                            let rects = scratch.cutouts.entry((side, level)).or_default();
                            rects.push(([low.z, low.x, high.z, high.x], u32::MAX));
                        }
                        seen_axis_cutout = true;
                    } else {
                        scratch.sloped_cutouts.push([a, b, d, d]);
                    }
                }
                continue;
            }
            if !opaque(q) {
                scratch.sloped_cutouts.push(points);
            } else if !scratch.sloped_cutouts.is_empty() {
                for previous in &scratch.sloped_cutouts {
                    comparisons += 1;
                    // A non-axis plane cannot overlap an axis plane over an area.
                    // Of two sloped quads, only coplanar overlapping bounds need
                    // the original order. Line intersections are resolved by depth.
                    if comparisons > 32768 {
                        return false;
                    }
                    if previous
                        .iter()
                        .all(|p| normal.dot(*p - points[0]).abs() <= tolerance)
                    {
                        let min_a = previous.iter().copied().reduce(glam::Vec3::min).unwrap();
                        let max_a = previous.iter().copied().reduce(glam::Vec3::max).unwrap();
                        let min_b = points.iter().copied().reduce(glam::Vec3::min).unwrap();
                        let max_b = points.iter().copied().reduce(glam::Vec3::max).unwrap();
                        if min_a.cmple(max_b).all() && min_b.cmple(max_a).all() {
                            return false;
                        }
                    }
                }
            }
            continue;
        };
        if !opaque(q) {
            let p = q[0].pos[axis];
            let key = (b, if p == 0.0 { 0 } else { p.to_bits() });
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            let rect = [
                q[0].pos[u]
                    .min(q[1].pos[u])
                    .min(q[2].pos[u])
                    .min(q[3].pos[u]),
                q[0].pos[v]
                    .min(q[1].pos[v])
                    .min(q[2].pos[v])
                    .min(q[3].pos[v]),
                q[0].pos[u]
                    .max(q[1].pos[u])
                    .max(q[2].pos[u])
                    .max(q[3].pos[u]),
                q[0].pos[v]
                    .max(q[1].pos[v])
                    .max(q[2].pos[v])
                    .max(q[3].pos[v]),
            ];
            scratch
                .cutouts
                .entry(key)
                .or_default()
                .push((rect, i as u32));
            seen_axis_cutout = true;
        } else if seen_axis_cutout {
            let p = q[0].pos[axis];
            let key = (b, if p == 0.0 { 0 } else { p.to_bits() });
            if let Some(previous) = scratch.cutouts.get(&key)
                && !previous.is_empty()
            {
                let u = (axis + 1) % 3;
                let v = (axis + 2) % 3;
                let rect = [
                    q[0].pos[u]
                        .min(q[1].pos[u])
                        .min(q[2].pos[u])
                        .min(q[3].pos[u]),
                    q[0].pos[v]
                        .min(q[1].pos[v])
                        .min(q[2].pos[v])
                        .min(q[3].pos[v]),
                    q[0].pos[u]
                        .max(q[1].pos[u])
                        .max(q[2].pos[u])
                        .max(q[3].pos[u]),
                    q[0].pos[v]
                        .max(q[1].pos[v])
                        .max(q[2].pos[v])
                        .max(q[3].pos[v]),
                ];
                let over = |a: &[f32; 4], b: &[f32; 4]| {
                    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
                };
                for (a, at) in previous {
                    comparisons += 1;
                    if comparisons > 32768 {
                        return false;
                    }
                    if !over(a, &rect) || scratch.covered.contains(at) {
                        continue;
                    }
                    // Behind the opaque quad, it must not get behind another cutout it lies on.
                    if *at == u32::MAX || previous.iter().any(|(b, n)| n != at && over(a, b)) {
                        return false;
                    }
                    scratch.covered.push(*at);
                }
            }
        }
    }
    true
}

#[cfg(test)]
fn sort_parts(solid: &mut Vec<TerrainVertex>, grouped: bool) -> Sides {
    SORT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let (_, has_cutout) = classify_quads(solid, &mut scratch.buckets);
        sort_parts_classified(solid, grouped, &mut scratch, has_cutout)
    })
}

/// `sort`, with all the opaque parts first when `grouped`.
fn sort_parts_classified(
    solid: &mut Vec<TerrainVertex>,
    grouped: bool,
    scratch: &mut SortScratch,
    has_cutout: bool,
) -> Sides {
    let (quads, rest) = solid.as_chunks::<4>();
    debug_assert!(rest.is_empty(), "solid vertices come in quads");
    let cutout = |q: &[TerrainVertex; 4]| q[0].layer & OPAQUE_LAYER == 0;
    // Each quad's part, by its place in mesh order (`slot`).
    let position = |b: usize, is_cutout: bool| match grouped {
        true => b + 7 * usize::from(is_cutout),
        false => b * 2 + usize::from(is_cutout),
    };
    let mut counts = [0u32; 7];
    let mut slot_counts = [0u32; 14];
    let mut planes = [0f32; 7];
    for (quad, &b_u8) in quads.iter().zip(&scratch.buckets) {
        let b = usize::from(b_u8);
        let part = position(b, cutout(quad));
        slot_counts[part] += 1;
        if let Bucket::Side(axis, positive) = BUCKETS[b] {
            let p = quad[0].pos[axis];
            planes[b] = match (counts[b], positive) {
                (0, _) => p,
                (_, true) => planes[b].min(p),
                (_, false) => planes[b].max(p),
            };
        }
        counts[b] += 1;
    }
    let (mut plant_ends, mut plant_planes) = ([0; 4], [0.0; 4]);
    let mut slot_ends = [0u32; 14];
    let mut total = 0;
    for (end, count) in slot_ends.iter_mut().zip(slot_counts) {
        total += count;
        *end = total;
    }
    if !quads.is_empty() && (has_cutout || counts.iter().filter(|&&c| c > 0).count() > 1) {
        let mut next: [u32; 14] = std::array::from_fn(|s| slot_ends[s] - slot_counts[s]);
        scratch.sorted.resize(quads.len(), quads[0]);
        for (quad, &b_u8) in quads.iter().zip(&scratch.buckets) {
            let part = position(usize::from(b_u8), cutout(quad));
            let at = &mut next[part];
            scratch.sorted[*at as usize] = *quad;
            *at += 1;
        }
        if has_cutout {
            let mut start = 0;
            for (s, &end) in slot_ends.iter().enumerate() {
                let end = end as usize;
                let (b, is_cutout) = slot(grouped, s);
                let slice = &mut scratch.sorted[start..end];
                if is_cutout
                    && slice.len() > 1
                    && let Bucket::Side(axis, positive) = BUCKETS[b]
                {
                    slice.sort_by(|a, b| {
                        let a = a[0].pos[axis];
                        let b = b[0].pos[axis];
                        if positive {
                            b.total_cmp(&a)
                        } else {
                            a.total_cmp(&b)
                        }
                    });
                }
                if is_cutout && b == OTHER {
                    (plant_ends, plant_planes) = sort_plants(slice, &mut scratch.plants);
                }
                start = end;
            }
        }
        // Copy back in-place so `solid` keeps its `MeshPool`-recycled heap capacity.
        solid
            .as_chunks_mut::<4>()
            .0
            .copy_from_slice(&scratch.sorted);
    }
    Sides {
        ends: slot_ends,
        grouped,
        split: true,
        planes,
        plant_ends,
        plant_planes,
    }
}

/// Puts the quads facing each diagonal together, in order, ahead of the rest.
fn sort_plants(
    quads: &mut [[TerrainVertex; 4]],
    kept: &mut Vec<(u8, [TerrainVertex; 4])>,
) -> ([u32; 4], [f32; 4]) {
    let (mut ends, mut planes) = ([0; 4], [f32::INFINITY; 4]);
    kept.clear();
    kept.extend(quads.iter().map(|quad| match diagonal(quad) {
        Some((i, plane)) => {
            ends[i] += 1;
            planes[i] = planes[i].min(plane);
            (i as u8, *quad)
        }
        None => (4, *quad),
    }));
    kept.sort_by_key(|(way, _)| *way);
    for (to, (_, quad)) in quads.iter_mut().zip(kept.iter()) {
        *to = *quad;
    }
    for i in 1..4 {
        ends[i] += ends[i - 1];
    }
    (ends, planes)
}

#[cfg(test)]
fn sort_legacy(solid: &mut Vec<TerrainVertex>) -> Sides {
    SORT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let (_, has_cutout) = classify_quads(solid, &mut scratch.buckets);
        sort_legacy_classified(solid, &mut scratch, has_cutout)
    })
}

fn sort_legacy_classified(
    solid: &mut Vec<TerrainVertex>,
    scratch: &mut SortScratch,
    has_cutout: bool,
) -> Sides {
    let (quads, rest) = solid.as_chunks::<4>();
    debug_assert!(rest.is_empty(), "solid vertices come in quads");
    let mut counts = [0u32; 7];
    let mut planes = [0f32; 7];
    for (quad, &b_u8) in quads.iter().zip(&scratch.buckets) {
        let b = usize::from(b_u8);
        if let Bucket::Side(axis, positive) = BUCKETS[b] {
            let p = quad[0].pos[axis];
            planes[b] = match (counts[b], positive) {
                (0, _) => p,
                (_, true) => planes[b].min(p),
                (_, false) => planes[b].max(p),
            };
        }
        counts[b] += 1;
    }
    let mut ends = [0u32; 7];
    let mut total = 0;
    for (end, count) in ends.iter_mut().zip(counts) {
        total += count;
        *end = total;
    }
    if !quads.is_empty() && (has_cutout || counts.iter().filter(|&&c| c > 0).count() > 1) {
        let mut next: [u32; 7] = std::array::from_fn(|b| ends[b] - counts[b]);
        scratch.sorted.resize(quads.len(), quads[0]);
        for (quad, &b_u8) in quads.iter().zip(&scratch.buckets) {
            let slot = &mut next[usize::from(b_u8)];
            scratch.sorted[*slot as usize] = *quad;
            *slot += 1;
        }
        if has_cutout {
            let mut start = 0;
            for (i, bucket) in BUCKETS.iter().enumerate() {
                let end = ends[i] as usize;
                let slice = &mut scratch.sorted[start..end];
                if slice.len() > 1
                    && let Bucket::Side(axis, positive) = *bucket
                {
                    slice.sort_by(|a, b| {
                        let a = a[0].pos[axis];
                        let b = b[0].pos[axis];
                        if positive {
                            b.total_cmp(&a)
                        } else {
                            a.total_cmp(&b)
                        }
                    });
                }
                start = end;
            }
        }
        // Copy back in-place so `solid` keeps its `MeshPool`-recycled heap capacity.
        solid
            .as_chunks_mut::<4>()
            .0
            .copy_from_slice(&scratch.sorted);
    }
    Sides {
        ends: std::array::from_fn(|i| ends[i / 2]),
        grouped: false,
        split: false,
        planes,
        plant_ends: [0; 4],
        plant_planes: [0.0; 4],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seagrass in the plane of the next block's face, which is drawn later, goes behind it.
    #[test]
    fn a_covered_cutout_goes_behind() {
        let side = |z: f32, layer| {
            let p = [
                [9.0, 13.0, z],
                [9.0, 12.0, z],
                [9.0, 12.0, z + 1.0],
                [9.0, 13.0, z + 1.0],
            ];
            p.map(|p| TerrainVertex::new(p, [0.0, 0.0], layer, 0xFFFF_FFFF, 0))
        };
        let (grass, stone) = (side(5.25, 3), side(5.0, 1 | OPAQUE_LAYER));
        let facing = |q: &[TerrainVertex; 4]| match BUCKETS[bucket(q)] {
            Bucket::Side(0, positive) => positive,
            _ => panic!("an x face"),
        };
        // One scratch for all, as a meshing worker has.
        let mut scratch = SortScratch::default();
        let mut sorted = |mut solid: Vec<TerrainVertex>| {
            let (opaque, cutout) = classify_quads(&solid, &mut scratch.buckets);
            assert!(partition_safe_classified(
                &solid,
                &mut scratch,
                opaque,
                cutout
            ));
            put_behind(&mut solid, &scratch);
            solid
        };
        let solid = sorted([grass, stone].concat());
        let at = |layer: u16| solid.iter().find(|v| v.layer == layer).unwrap().pos[0];
        assert_eq!(at(1 | OPAQUE_LAYER), 9.0);
        assert_eq!(
            at(3),
            if facing(&grass) {
                9.0 - BEHIND
            } else {
                9.0 + BEHIND
            }
        );
        // The next mesh has nothing covered, and may be shorter.
        assert_eq!(sorted(stone.to_vec())[0].pos[0], 9.0);
        assert!(sorted(Vec::new()).is_empty());
        // Drawn after it, the grass was seen: it stays.
        let solid = sorted([stone, grass].concat());
        assert!(solid.iter().all(|v| v.pos[0] == 9.0));
        // On another cutout, which it would get behind too.
        assert!(!partition_safe(&[side(5.5, 4), grass, stone].concat()));
    }

    /// Lava flowing through a cave does not keep the plants above it from their own pass,
    /// unless an opaque quad drawn later lies in the plane of one of its triangles.
    #[test]
    fn a_sloping_fluid_is_partitioned() {
        let quad = |p: [[f32; 3]; 4], layer| {
            p.map(|p| TerrainVertex::new(p, [0.0, 0.0], layer, 0xFFFF_FFFF, 0))
        };
        let level = 8.999;
        let lava = quad(
            [
                [2.0, level, 2.0],
                [2.0, level, 3.0],
                [3.0, level, 3.0],
                [3.0, 8.5, 2.0],
            ],
            3,
        );
        let top = |y: f32| {
            let p = [[2.0, y, 2.0], [2.0, y, 3.0], [3.0, y, 3.0], [3.0, y, 2.0]];
            quad(p, 1 | OPAQUE_LAYER)
        };
        assert!(partition_safe(&[lava, top(8.0)].concat()));
        assert!(!partition_safe(&[lava, top(level)].concat()));
        assert!(partition_safe(&[top(level), lava].concat()));
        let slope = [
            [3.0, 8.5, 2.0],
            [2.0, level, 2.0],
            [3.0, level, 3.0],
            [3.0, level, 3.0],
        ];
        assert!(!partition_safe(
            &[lava, quad(slope, 1 | OPAQUE_LAYER)].concat()
        ));
    }

    /// Plants seen from all around: every quad with its front to the eye is drawn, and
    /// from outside the section only those facing the two near diagonals are.
    #[test]
    fn plants_facing_away_are_left_out() {
        let mut solid = Vec::new();
        let vertex = |p: [f32; 3]| TerrainVertex::new(p, [0.0, 0.0], 3, 0xFFFF_FFFF, 0);
        for i in 0..400usize {
            let (x, z) = ((i * 7 % 16) as f32 + 0.1, (i * 11 % 16) as f32 - 0.2);
            let y = (i * 5 % 16) as f32;
            for (a, b) in [((0.15, 0.15), (0.85, 0.85)), ((0.15, 0.85), (0.85, 0.15))] {
                let q = [
                    [x + a.0, y + 1.0, z + a.1],
                    [x + a.0, y, z + a.1],
                    [x + b.0, y, z + b.1],
                    [x + b.0, y + 1.0, z + b.1],
                ];
                solid.extend(q.map(vertex));
                solid.extend([q[3], q[2], q[1], q[0]].map(vertex));
            }
        }
        // Something else in the bucket, seen from everywhere.
        solid.extend(
            [
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [0.0, 0.0, 1.0],
            ]
            .map(vertex),
        );
        for grouped in [true, false] {
            let mut solid = solid.clone();
            let sides = sort_parts(&mut solid, grouped);
            let quads = solid.as_chunks::<4>().0;
            assert_eq!(quads.len(), 1601);
            for i in 0..64 {
                let turn = i as f32 * 0.7;
                let reach = [3.0, 12.0, 60.0][i % 3];
                let eye = [8.0 + reach * turn.cos(), 9.0, 8.0 + reach * turn.sin()];
                let mut drawn = vec![false; quads.len()];
                sides.visible(eye, |first, n| {
                    drawn[first as usize..(first + n) as usize].fill(true);
                });
                for (q, &drawn) in quads.iter().zip(&drawn) {
                    let p = q.map(|v| glam::Vec3::from(v.pos));
                    let n = (p[1] - p[0]).cross(p[2] - p[0]);
                    assert!(
                        drawn || n.dot(glam::Vec3::from(eye) - p[0]) <= 0.0,
                        "{eye:?}"
                    );
                }
                let n = drawn.iter().filter(|&&d| d).count();
                assert!(
                    drawn.contains(&true) && (reach < 60.0 || n <= 1601 * 3 / 4 + 1),
                    "{n}"
                );
            }
        }
    }

    #[test]
    fn coplanar_overlay_order_requires_the_original_path_only_when_it_changes() {
        let face = |layer| {
            quad(
                [
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 0.0, 1.0],
                ],
                layer,
            )
        };
        let opaque_then_cutout = [face(OPAQUE_LAYER | 1), face(2)].concat();
        assert!(partition_safe(&opaque_then_cutout));
        let mut cutout_then_opaque = [face(2), face(OPAQUE_LAYER | 1)].concat();
        // The opaque one still wins, by depth (`a_covered_cutout_goes_behind`).
        assert!(partition_safe(&cutout_then_opaque));
        assert!(!partition_safe(
            &[face(3), face(2), face(OPAQUE_LAYER | 1)].concat()
        ));
        let sides = sort_legacy(&mut cutout_then_opaque);
        assert!(!sides.can_partition());
        assert_eq!(cutout_then_opaque[0].layer, 2);
        assert_eq!(cutout_then_opaque[4].layer, OPAQUE_LAYER | 1);

        let mut separate = face(OPAQUE_LAYER | 1);
        for vertex in &mut separate {
            vertex.pos[1] += 2.0;
        }
        assert!(partition_safe(&[face(2), separate].concat()));
        let diagonal = quad(
            [
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [1.0, 0.0, 1.0],
            ],
            3,
        );
        assert!(partition_safe(&[diagonal, face(OPAQUE_LAYER | 1)].concat()));
        let mut diagonal_opaque = diagonal;
        for vertex in &mut diagonal_opaque {
            vertex.layer = OPAQUE_LAYER | 4;
        }
        assert!(!partition_safe(&[diagonal, diagonal_opaque].concat()));
    }

    fn quad(corners: [[f32; 3]; 4], layer: u16) -> [TerrainVertex; 4] {
        corners.map(|p| TerrainVertex::new(p, [0.0; 2], layer, 0, 0))
    }

    /// A unit block's six faces at `origin`, wound counter-clockwise seen
    /// from outside, as block models are.
    fn cube(origin: [f32; 3], layer: u16) -> Vec<TerrainVertex> {
        let [x, y, z] = origin;
        let (a, b, c) = (x + 1.0, y + 1.0, z + 1.0);
        [
            [[a, y, z], [a, b, z], [a, b, c], [a, y, c]], // +X
            [[x, y, z], [x, y, c], [x, b, c], [x, b, z]], // -X
            [[x, b, z], [x, b, c], [a, b, c], [a, b, z]], // +Y
            [[x, y, z], [a, y, z], [a, y, c], [x, y, c]], // -Y
            [[x, y, c], [a, y, c], [a, b, c], [x, b, c]], // +Z
            [[x, y, z], [x, b, z], [a, b, z], [a, y, z]], // -Z
        ]
        .into_iter()
        .flat_map(|q| quad(q, layer))
        .collect()
    }

    /// Where each bucket ends, in a mesh sorted for one pass.
    fn bucket_ends(sides: &Sides) -> [u32; 7] {
        assert!(!sides.grouped);
        std::array::from_fn(|b| sides.ends[b * 2 + 1])
    }

    fn runs(sides: &Sides, eye: [f32; 3]) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        sides.visible(eye, |first, count| out.push((first, count)));
        out
    }

    /// The quads of `solid` whose triangles face `eye`, by their layer.
    fn front_facing(solid: &[TerrainVertex], eye: [f32; 3]) -> Vec<u16> {
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| {
                [[0, 1, 2], [0, 2, 3]].iter().any(|t| {
                    let (e1, e2) = (sub(q[t[1]].pos, q[t[0]].pos), sub(q[t[2]].pos, q[t[0]].pos));
                    let n = [
                        e1[1] * e2[2] - e1[2] * e2[1],
                        e1[2] * e2[0] - e1[0] * e2[2],
                        e1[0] * e2[1] - e1[1] * e2[0],
                    ];
                    let to_eye = sub(eye, q[t[0]].pos);
                    n[0] * to_eye[0] + n[1] * to_eye[1] + n[2] * to_eye[2] > 0.0
                })
            })
            .map(|q| q[0].layer)
            .collect()
    }

    #[test]
    fn cube_faces_go_to_their_buckets_in_order() {
        let mut solid = cube([3.0, 4.0, 5.0], 0);
        for (i, v) in solid.iter_mut().enumerate() {
            v.layer = (i / 4) as u16;
        }
        let sides = sort(&mut solid);
        assert_eq!(bucket_ends(&sides), [1, 2, 2, 3, 4, 5, 6]);
        let layers: Vec<u16> = solid.iter().step_by(4).map(|v| v.layer).collect();
        // +X, +Z, +Y, -Z, -X, -Y.
        assert_eq!(layers, [0, 4, 2, 5, 1, 3]);
        assert_eq!(sides.planes[0], 4.0); // +X at x = 4
        assert_eq!(sides.planes[5], 3.0); // -X at x = 3
        assert_eq!(sides.planes[3], 5.0); // +Y at y = 5
    }

    #[test]
    fn the_drawn_runs_hold_every_quad_that_faces_the_eye() {
        // Blocks across a section, with a sloped quad and a bowtie.
        let mut solid = Vec::new();
        let mut layer = 0;
        for origin in [
            [0.0, 0.0, 0.0],
            [7.0, 3.0, 12.0],
            [15.0, 15.0, 15.0],
            [2.0, 9.0, 4.0],
        ] {
            for q in cube(origin, 0).chunks(4) {
                solid.extend(q.iter().map(|v| TerrainVertex { layer, ..*v }));
                layer += 1;
            }
        }
        let slope = [
            [1.0, 1.0, 1.0],
            [2.0, 1.0, 1.0],
            [2.0, 2.0, 2.0],
            [1.0, 2.0, 2.0],
        ];
        let bowtie = [
            [5.0, 1.0, 1.0],
            [5.0, 2.0, 2.0],
            [5.0, 1.0, 2.0],
            [5.0, 2.0, 1.0],
        ];
        for corners in [slope, bowtie] {
            solid.extend(quad(corners, layer));
            layer += 1;
        }
        let sides = sort(&mut solid);
        assert_eq!(sides.quads(), u32::from(layer));
        let eyes = [-20.0f32, -0.5, 0.0, 3.5, 8.0, 15.99, 16.0, 30.0];
        for &x in &eyes {
            for &y in &eyes {
                for &z in &eyes {
                    let eye = [x, y, z];
                    let mut drawn = Vec::new();
                    for (first, count) in runs(&sides, eye) {
                        drawn.extend(
                            solid[first as usize * 4..(first + count) as usize * 4]
                                .iter()
                                .step_by(4)
                                .map(|v| v.layer),
                        );
                    }
                    for layer in front_facing(&solid, eye) {
                        assert!(drawn.contains(&layer), "{eye:?} misses quad {layer}");
                    }
                }
            }
        }
    }

    #[test]
    fn far_plants_are_left_out_and_nothing_else_is() {
        const GROUND: u16 = OPAQUE_LAYER | 1;
        const FENCE: u16 = 2;
        const GRASS: u16 = 3;
        let crossed = [
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 2.0, 1.0],
            [0.0, 2.0, 0.0],
        ];
        for grouped in [false, true] {
            let mut solid = cube([0.0; 3], GROUND);
            solid.extend(quad(crossed, GRASS));
            solid.extend(cube([4.0, 0.0, 4.0], FENCE));
            let sides = sort_parts(&mut solid, grouped);
            let drawn = |part, plants| {
                let mut layers = Vec::new();
                sides.visible_part_from([90.0, 20.0, 90.0], 20.0, part, plants, |first, count| {
                    let quads = first as usize * 4..(first + count) as usize * 4;
                    layers.extend(solid[quads].iter().step_by(4).map(|v| v.layer));
                });
                layers.sort_unstable();
                layers
            };
            // The eye sees three faces of each block.
            assert_eq!(drawn(Part::Cutout, true), [FENCE, FENCE, FENCE, GRASS]);
            assert_eq!(drawn(Part::Cutout, false), [FENCE; 3]);
            assert_eq!(drawn(Part::Opaque, false), [GROUND; 3]);
            let all = [FENCE, FENCE, FENCE, GROUND, GROUND, GROUND];
            assert_eq!(drawn(Part::All, false), all);
        }
    }

    #[test]
    fn runs_merge_across_hidden_and_empty_buckets() {
        let mut solid = cube([0.0; 3], 0);
        let sides = sort(&mut solid);
        // From above, +X and +Z: +X, +Z, (no other), +Y is one run.
        assert_eq!(runs(&sides, [8.0, 8.0, 8.0]), [(0, 3)]);
        // From below, -X and -Z: -Z, -X, -Y.
        assert_eq!(runs(&sides, [-8.0, -8.0, -8.0]), [(3, 3)]);
        // From above, -X and +Z: +Z, +Y, then -X.
        assert_eq!(runs(&sides, [-8.0, 8.0, 8.0]), [(1, 2), (4, 1)]);
        // Inside the block every face is seen from behind.
        assert!(runs(&sides, [0.5; 3]).is_empty());
        // Level with its top, the eye may see it: the margin keeps it.
        assert_eq!(runs(&sides, [0.5, 1.0, 0.5]), [(2, 1)]);
    }

    #[test]
    fn an_eye_and_its_mirror_below_see_the_faces_of_both() {
        let mut solid = cube([0.0; 3], 0);
        let sides = sort(&mut solid);
        let both = |eye: [f32; 3], low: f32| {
            let mut out = Vec::new();
            sides.visible_part_from(eye, low, Part::All, true, |first, count| {
                out.push((first, count))
            });
            out
        };
        // Above the block: +X, +Z and +Y; with the mirror's eye below it, -Y too.
        assert_eq!(runs(&sides, [8.0, 8.0, 8.0]), [(0, 3)]);
        assert_eq!(both([8.0, 8.0, 8.0], -8.0), [(0, 3), (5, 1)]);
        // A mirror above the block's bottom adds nothing.
        assert_eq!(both([8.0, 8.0, 8.0], 0.5), [(0, 3)]);
        // The sides depend on x and z alone.
        assert_eq!(both([-8.0, 8.0, -8.0], -8.0), [(2, 4)]);
    }

    /// Opaque and cutout quads of each bucket split: each pass's runs hold
    /// exactly its own quads facing the eye, and all of them together the
    /// same runs as one pass.
    #[test]
    fn each_part_draws_its_own_quads_facing_the_eye() {
        // Two blocks: one opaque, one cutout, then an opaque one again, so
        // every bucket holds both kinds out of order.
        let mut solid = Vec::new();
        let mut id = 0u16;
        for (origin, opaque) in [
            ([0.0, 0.0, 0.0], true),
            ([4.0, 2.0, 6.0], false),
            ([9.0, 5.0, 3.0], true),
        ] {
            for q in cube(origin, 0).chunks(4) {
                let layer = id | if opaque { OPAQUE_LAYER } else { 0 };
                solid.extend(q.iter().map(|v| TerrainVertex { layer, ..*v }));
                id += 1;
            }
        }
        let unsorted = solid;
        for grouped in [false, true] {
            let mut solid = unsorted.clone();
            let sides = sort_parts(&mut solid, grouped);
            let layers: Vec<u16> = solid
                .as_chunks::<4>()
                .0
                .iter()
                .map(|q| q[0].layer)
                .collect();
            for eye in [[20.0, 30.0, -10.0], [-5.0, 1.0, 4.0], [5.0, 3.0, 7.0]] {
                let quads = |part| {
                    let mut out = Vec::new();
                    sides.visible_part_from(eye, eye[1], part, true, |first, count| {
                        out.extend(
                            layers[first as usize..(first + count) as usize]
                                .iter()
                                .copied(),
                        )
                    });
                    out.sort_unstable();
                    out
                };
                let mut facing = front_facing(&solid, eye);
                facing.sort_unstable();
                let opaque = quads(Part::Opaque);
                let cutout = quads(Part::Cutout);
                assert!(opaque.iter().all(|l| l & OPAQUE_LAYER != 0), "{eye:?}");
                assert!(cutout.iter().all(|l| l & OPAQUE_LAYER == 0), "{eye:?}");
                for l in &facing {
                    let mine = if l & OPAQUE_LAYER != 0 {
                        &opaque
                    } else {
                        &cutout
                    };
                    assert!(
                        mine.contains(l),
                        "{eye:?}: quad {l} facing the eye left out"
                    );
                }
                let mut both = [opaque, cutout].concat();
                both.sort_unstable();
                assert_eq!(both, quads(Part::All), "{eye:?}");
            }
            // Every way: each part once, whole.
            let mut every = Vec::new();
            sides.every(Part::Opaque, |first, count| every.push((first, count)));
            sides.every(Part::Cutout, |first, count| every.push((first, count)));
            let total: u32 = every.iter().map(|r| r.1).sum();
            assert_eq!(total, sides.quads());

            // Two passes: from above a corner, each part is one or two runs.
            if grouped {
                let mut count = 0;
                sides.visible_part_from([20.0, 30.0, -10.0], 30.0, Part::Opaque, true, |_, _| {
                    count += 1
                });
                assert_eq!(count, 2);
            }
        }
    }

    /// A mesh that was not sorted has no parts: each pass draws all of it
    /// (the shader leaves out the other pass's quads).
    #[test]
    fn unsorted_meshes_draw_everything_in_each_part() {
        let sides = Sides::unsorted(9);
        for part in [Part::Opaque, Part::Cutout] {
            let mut out = Vec::new();
            sides.every(part, |first, count| out.push((first, count)));
            assert_eq!(out, [(0, 9)]);
        }
    }

    #[test]
    fn unsorted_meshes_draw_everything() {
        let sides = Sides::unsorted(9);
        assert_eq!(sides.quads(), 9);
        assert_eq!(runs(&sides, [-100.0; 3]), [(0, 9)]);
        assert!(runs(&Sides::unsorted(0), [0.0; 3]).is_empty());
    }

    #[test]
    fn one_bucket_keeps_the_mesh_as_it_is() {
        let mut solid: Vec<_> = (0..3)
            .flat_map(|i| {
                quad(
                    [
                        [1.0, 0.0, 0.0],
                        [1.0, 1.0, 0.0],
                        [1.0, 1.0, 1.0],
                        [1.0, 0.0, 1.0],
                    ],
                    i,
                )
            })
            .collect();
        let before = solid.clone();
        let sides = sort(&mut solid);
        assert_eq!(bucket_ends(&sides), [3; 7]);
        assert_eq!(
            solid.iter().map(|v| v.layer).collect::<Vec<_>>(),
            before.iter().map(|v| v.layer).collect::<Vec<_>>()
        );
    }

    #[test]
    fn front_to_back_sort_orders_positive_faces_and_keeps_ties_stable() {
        let mut solid: Vec<_> = [(1.0, 10), (3.0, 30), (3.0, 31)]
            .into_iter()
            .flat_map(|(x, layer)| {
                quad(
                    [[x, 0.0, 0.0], [x, 1.0, 0.0], [x, 1.0, 1.0], [x, 0.0, 1.0]],
                    layer,
                )
            })
            .collect();
        sort(&mut solid);
        let layers: Vec<u16> = solid
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| q[0].layer)
            .collect();
        assert_eq!(layers, [30, 31, 10]);
    }

    #[test]
    fn front_to_back_sort_orders_negative_faces_toward_the_eye() {
        let mut solid: Vec<_> = [(3.0, 30), (1.0, 10), (2.0, 20)]
            .into_iter()
            .flat_map(|(x, layer)| {
                quad(
                    [[x, 0.0, 0.0], [x, 0.0, 1.0], [x, 1.0, 1.0], [x, 1.0, 0.0]],
                    layer,
                )
            })
            .collect();
        sort(&mut solid);
        let layers: Vec<u16> = solid
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| q[0].layer)
            .collect();
        assert_eq!(layers, [10, 20, 30]);
    }

    #[test]
    fn sort_preserves_recycled_vec_buffer() {
        let mut solid = Vec::with_capacity(64);
        solid.extend(cube([3.0, 4.0, 5.0], OPAQUE_LAYER | 1));
        solid.extend(cube([1.0, 2.0, 3.0], 2));
        let ptr = solid.as_ptr();
        let cap = solid.capacity();
        let _ = sort_parts(&mut solid, true);
        assert_eq!(solid.as_ptr(), ptr);
        assert_eq!(solid.capacity(), cap);
        let _ = sort_legacy(&mut solid);
        assert_eq!(solid.as_ptr(), ptr);
        assert_eq!(solid.capacity(), cap);
    }
}
