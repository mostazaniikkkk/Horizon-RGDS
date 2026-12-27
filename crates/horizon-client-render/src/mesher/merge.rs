//! Joins neighbouring block faces that look the same into one quad.
//!
//! The RG DS's one-core Mali-G52 runs out of geometry long before pixels: a quarter of the
//! pixels only draws a fifth faster, while an open sea, one or more faces per block, took it
//! below 30 fps standing still. Faces join only where the picture stays the same: whole
//! block faces in one plane, turned the same way, with the same sprite, the same way round,
//! and one colour and light over all of them. The sprite repeats once per block, as it does
//! on far terrain (`terrain.wgsl`'s `tile_uv`).
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{
    BELOW_NEXT, BELOW_PREVIOUS, BELOW_SHADED, OPAQUE_LAYER, TerrainVertex, UV_STEPS, sides,
};
use crate::fast_hash::FxHashMap;

static ON: AtomicBool = AtomicBool::new(cfg!(all(target_os = "android", not(test))));
/// Whether sections meshed from now on join their faces, for A/B checks.
pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}
/// The longest side of a joined face. Fog and light in a vertex are still right over eight
/// blocks, and eight by eight already leaves one quad of 64.
const MAX: usize = 8;
/// How far, in blocks, a joined solid face reaches past its edges: its long edges meet the
/// corners of smaller faces half way, where rounding could leave a pixel uncovered.
const REACH: f32 = 1.0 / 1024.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    bucket: u8,
    plane: u32,
    layer: u16,
    light: u16,
    color: u32,
    /// Where each corner is on the block (2 bits) and on the sprite (2 bits).
    corners: u16,
    /// How many faces lie under it in the same place: an overlay joins only overlays.
    depth: u8,
}
struct Group {
    key: Key,
    /// The quad drawing each cell, plus one; 0 for none.
    cells: [u32; 256],
}
#[derive(Default)]
struct Scratch {
    groups: Vec<Group>,
    of: FxHashMap<Key, usize>,
    /// How many block faces lie in each place: bucket, plane and cell.
    stacked: FxHashMap<(u8, u32, u8), u8>,
    /// What to put at each quad's place: itself, nothing, or a joined face.
    out: Vec<Place>,
}
#[derive(Clone, Copy)]
enum Place {
    Same,
    Gone,
    Joined([TerrainVertex; 4]),
}
thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

fn axes(bucket: usize) -> Option<(usize, usize, usize)> {
    let axis = sides::axis(bucket)?;
    Some((axis, (axis + 1) % 3, (axis + 2) % 3))
}
/// Where a quad that covers one block's face lies: bucket, plane and cell.
fn place(quad: &[TerrainVertex; 4]) -> Option<(u8, u32, u8)> {
    let bucket = sides::bucket(quad);
    let (axis, u, w) = axes(bucket)?;
    let span = |a: usize| {
        let at = |f: fn(f32, f32) -> f32| quad.iter().map(|v| v.pos[a]).reduce(f).unwrap_or(0.0);
        (at(f32::min), at(f32::max))
    };
    let on_grid = |(low, high): (f32, f32)| {
        low.fract() == 0.0 && high - low == 1.0 && (0.0..16.0).contains(&low)
    };
    let (su, sw) = (span(u), span(w));
    let plane = quad[0].pos[axis];
    (on_grid(su) && on_grid(sw)).then(|| {
        let plane = if plane == 0.0 { 0 } else { plane.to_bits() };
        (bucket as u8, plane, (sw.0 as u8) << 4 | su.0 as u8)
    })
}
/// The key of a face at `place`, if it has one colour and light and its whole sprite.
fn whole(quad: &[TerrainVertex; 4], (bucket, plane, _): (u8, u32, u8), depth: u8) -> Option<Key> {
    let first = &quad[0];
    let same = |v: &TerrainVertex| {
        v.layer == first.layer && v.light == first.light && v.color == first.color
    };
    if !quad[1..].iter().all(same) {
        return None;
    }
    let (_, u, w) = axes(usize::from(bucket))?;
    let low = |a: usize| quad.iter().map(|v| v.pos[a]).fold(f32::INFINITY, f32::min);
    let (lu, lw) = (low(u), low(w));
    let one = UV_STEPS as u16;
    let mut corners = 0;
    let mut seen = [0u8; 2];
    for (i, v) in quad.iter().enumerate() {
        let at = match (v.pos[u] - lu, v.pos[w] - lw) {
            (0.0, 0.0) => 0,
            (1.0, 0.0) => 1,
            (0.0, 1.0) => 2,
            (1.0, 1.0) => 3,
            _ => return None,
        };
        let uv = match v.uv {
            [0, 0] => 0,
            [s, 0] if s == one => 1,
            [0, t] if t == one => 2,
            [s, t] if s == one && t == one => 3,
            _ => return None,
        };
        seen[0] |= 1 << at;
        seen[1] |= 1 << uv;
        corners |= (at | uv << 2) << (i * 4);
    }
    // Every corner of the block's face, and of the sprite, once: opposite corners of one are
    // then opposite on the other, unless the quad crosses itself.
    let opposite = |a: usize, b: usize| {
        let (a, b) = (corners >> (a * 4) & 15, corners >> (b * 4) & 15);
        a ^ b == 15
    };
    if seen != [15, 15] || !opposite(0, 2) || !opposite(1, 3) {
        return None;
    }
    Some(Key {
        bucket,
        plane,
        layer: first.layer,
        light: first.light,
        color: first.color,
        corners: corners as u16,
        depth,
    })
}
/// Joins the faces of a mesh's quads, in place, keeping the order of those that overlap.
pub fn faces(quads: &mut Vec<TerrainVertex>) {
    SCRATCH.with(|scratch| join(quads, &mut scratch.borrow_mut()));
}
fn join(vertices: &mut Vec<TerrainVertex>, s: &mut Scratch) {
    let (quads, rest) = vertices.as_chunks::<4>();
    debug_assert!(rest.is_empty(), "terrain vertices come in quads");
    s.of.clear();
    s.stacked.clear();
    let mut used = 0;
    for (i, quad) in quads.iter().enumerate() {
        let Some(at) = place(quad) else {
            continue;
        };
        // Counted for every face, also one shaded across that stays as it is.
        let stacked = s.stacked.entry(at).or_default();
        let depth = *stacked;
        *stacked = stacked.saturating_add(1);
        let Some(key) = whole(quad, at, depth) else {
            continue;
        };
        let cell = at.2;
        let group = *s.of.entry(key).or_insert_with(|| {
            if used == s.groups.len() {
                s.groups.push(Group {
                    key,
                    cells: [0; 256],
                });
            } else {
                s.groups[used].key = key;
                s.groups[used].cells = [0; 256];
            }
            used += 1;
            used - 1
        });
        s.groups[group].cells[usize::from(cell)] = i as u32 + 1;
    }
    s.out.clear();
    s.out.resize(quads.len(), Place::Same);
    let mut joined = false;
    for group in &mut s.groups[..used] {
        // Two overlays on one face would need an order between joined faces.
        if group.key.depth > 1 {
            continue;
        }
        let cells = &mut group.cells;
        for w in 0..16 {
            for u in 0..16 {
                if cells[w * 16 + u] == 0 {
                    continue;
                }
                let mut wide = 1;
                while wide < MAX && u + wide < 16 && cells[w * 16 + u + wide] != 0 {
                    wide += 1;
                }
                let mut high = 1;
                while high < MAX
                    && w + high < 16
                    && cells[(w + high) * 16 + u..][..wide].iter().all(|&c| c != 0)
                {
                    high += 1;
                }
                if wide * high == 1 {
                    continue;
                }
                // A base goes where its first face was and an overlay where its last was, so
                // every overlay still follows all it lies on.
                let (mut first, mut last) = (u32::MAX, 0);
                for row in w..w + high {
                    for c in &mut cells[row * 16 + u..][..wide] {
                        let i = std::mem::take(c) - 1;
                        s.out[i as usize] = Place::Gone;
                        first = first.min(i);
                        last = last.max(i);
                    }
                }
                let at = if group.key.depth == 0 { first } else { last } as usize;
                s.out[at] = Place::Joined(stretch(quads[at], [u, w], [wide, high]));
                joined = true;
            }
        }
    }
    if !joined {
        return;
    }
    let mut kept = 0;
    for (i, place) in s.out.iter().enumerate() {
        let quad = match place {
            Place::Same => vertices.as_chunks::<4>().0[i],
            Place::Gone => continue,
            Place::Joined(quad) => *quad,
        };
        vertices[kept..kept + 4].copy_from_slice(&quad);
        kept += 4;
    }
    vertices.truncate(kept);
}
/// A stalk's quad from one block to the next: what must be the same all the way up. Its
/// corners' x and z, whether each is at the top, and their UVs.
#[derive(PartialEq, Eq, Hash)]
struct Stalk {
    color: u32,
    corners: [(u32, u32, bool, [u16; 2]); 4],
}
/// The tallest joined stalk where the light changes, which a taller one would bend: the
/// lightmap is not linear in the light level.
const GRADED: usize = 4;
/// The light a stalk's quad has all over, and its block, if it is one block high.
fn stalk(quad: &[TerrainVertex; 4]) -> Option<(Stalk, usize)> {
    let first = &quad[0];
    let one = UV_STEPS as u16;
    let same = |v: &TerrainVertex| {
        v.layer == first.layer
            && v.light == first.light
            && v.color == first.color
            && v.uv[0] <= one
            && (v.uv[1] == 0 || v.uv[1] == one)
    };
    if first.layer & OPAQUE_LAYER != 0 || !quad.iter().all(same) {
        return None;
    }
    let low = quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
    let whole = quad
        .iter()
        .all(|v| v.pos[1] == low || v.pos[1] == low + 1.0);
    let upright = quad.iter().filter(|v| v.pos[1] == low).count() == 2;
    if low.fract() != 0.0 || !(0.0..16.0).contains(&low) || !whole || !upright {
        return None;
    }
    // The sprite's v runs along the stalk, one way.
    let top_v = quad.iter().find(|v| v.pos[1] != low)?.uv[1];
    if quad.iter().any(|v| (v.uv[1] == top_v) != (v.pos[1] != low)) {
        return None;
    }
    if sides::diagonal(quad).is_none() {
        // Seagrass: upright inside its block. On a block's side, where one face may lie over
        // another, is `faces`' work.
        let (axis, ..) = axes(sides::bucket(quad))?;
        if axis == 1 || first.pos[axis].fract() == 0.0 {
            return None;
        }
    }
    let corners = quad.map(|v| {
        (
            v.pos[0].to_bits(),
            v.pos[2].to_bits(),
            v.pos[1] != low,
            v.uv,
        )
    });
    let key = Stalk {
        color: first.color,
        corners,
    };
    Some((key, low as usize))
}
/// Joins the blocks of kelp, tall seagrass and other plants standing on each other, in
/// place: most of an open sea's vertices are theirs. The top one's sprite may be another,
/// next to the others' in the array (`BELOW_NEXT`). Under water the light falls one level a block: there
/// a joined quad has each block's own light at its middle and runs evenly in between.
pub fn stalks(vertices: &mut Vec<TerrainVertex>) {
    let quads = vertices.as_chunks::<4>().0;
    let mut stacks: FxHashMap<Stalk, [u32; 16]> = FxHashMap::default();
    for (i, quad) in quads.iter().enumerate() {
        if let Some((key, y)) = stalk(quad) {
            stacks.entry(key).or_insert([0; 16])[y] = i as u32 + 1;
        }
    }
    let mut out: FxHashMap<u32, Option<[TerrainVertex; 4]>> = FxHashMap::default();
    // Sky and block light.
    let light = |i: u32| quads[i as usize - 1][0].light.to_le_bytes().map(i32::from);
    for stack in stacks.values() {
        let mut y = 0;
        while y < 16 {
            if stack[y] == 0 {
                y += 1;
                continue;
            }
            let sprite = |a: usize| quads[stack[a] as usize - 1][0].layer;
            // The top one's own sprite is the first along v.
            let v_down = quads[stack[y] as usize - 1]
                .iter()
                .any(|v| v.pos[1] != y as f32 && v.uv[1] == 0);
            let step = |a: usize| -> Option<[i32; 2]> {
                let (below, above) = (*stack.get(a)?, *stack.get(a + 1)?);
                if below == 0 || above == 0 {
                    return None;
                }
                // Another sprite ends the stalk, as its top if it is next to it.
                let tip = v_down && sprite(a).abs_diff(sprite(a + 1)) == 1;
                if sprite(a) != sprite(y) || (sprite(a + 1) != sprite(a) && !tip) {
                    return None;
                }
                let (below, above) = (light(below), light(above));
                Some([above[0] - below[0], above[1] - below[1]])
            };
            let slope = step(y).filter(|s| s.iter().all(|d| [-16, 0, 16].contains(d)));
            let most = if slope == Some([0, 0]) { MAX } else { GRADED };
            let mut high = 1;
            while high < most && slope.is_some() && step(y + high - 1) == slope {
                high += 1;
            }
            if let Some(slope) = slope.filter(|_| high > 1) {
                let mut quad = quads[stack[y] as usize - 1];
                let ends = [light(stack[y]), light(stack[y + high - 1])];
                let (low, top) = (sprite(y), sprite(y + high - 1));
                let layer = match i32::from(low) - i32::from(top) {
                    0 => top,
                    1 => top | BELOW_NEXT,
                    _ => top | BELOW_PREVIOUS,
                };
                for v in &mut quad {
                    let top = v.pos[1] != y as f32;
                    let half = if top { 1 } else { -1 };
                    let at = |k: usize| {
                        (ends[usize::from(top)][k] + half * slope[k] / 2).clamp(0, 240) as u8
                    };
                    v.light = u16::from_le_bytes([at(0), at(1)]);
                    v.layer = layer;
                    v.pos[1] = (y + if top { high } else { 0 }) as f32;
                    v.uv[1] *= high as u16;
                }
                for &i in &stack[y..y + high] {
                    out.insert(i - 1, None);
                }
                out.insert(stack[y] - 1, Some(quad));
            }
            y += high;
        }
    }
    if out.is_empty() {
        return;
    }
    replace(vertices, |i| out.get(&(i as u32)).copied());
}
/// How far a joined pair's light (of 16 a level) may be from its halves' where they met:
/// half a level.
const HALF_LEVEL: u8 = 8;
/// The colour of tall seagrass at its foot, of 255: `lighting`'s ambient occlusion over solid
/// ground, 0.6 (`stalk_shade` of terrain.wgsl).
const FOOT: u32 = 0x99;
/// Joins the two halves of tall seagrass, in place. It has ambient occlusion and smooth
/// light, a value at each corner, so `stalks` leaves it. The upper half has one colour and
/// the lower one darkens to its foot: the shader draws that over the lower block, and only
/// pairs that are so join.
pub fn halves(vertices: &mut Vec<TerrainVertex>) {
    let one = UV_STEPS as u16;
    let quads = vertices.as_chunks::<4>().0;
    // An upright quad one block high, its sprite's top at its top, inside its block.
    let half = |quad: &[TerrainVertex; 4]| -> Option<([(u32, u32, [u16; 2]); 4], u32)> {
        let first = &quad[0];
        if first.layer & (OPAQUE_LAYER | BELOW_NEXT | BELOW_PREVIOUS) != 0 {
            return None;
        }
        let low = quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
        let upright = quad.iter().all(|v| {
            v.uv[0] <= one
                && (v.pos[1], v.uv[1])
                    == if v.uv[1] == 0 {
                        (low + 1.0, 0)
                    } else {
                        (low, one)
                    }
        });
        if !upright || low.fract() != 0.0 || quad.iter().filter(|v| v.uv[1] == 0).count() != 2 {
            return None;
        }
        let (axis, ..) = axes(sides::bucket(quad))?;
        if axis == 1 || first.pos[axis].fract() == 0.0 {
            return None;
        }
        let at = quad.map(|v| (v.pos[0].to_bits(), v.pos[2].to_bits(), v.uv));
        Some((at, low as u32))
    };
    let mut tops = FxHashMap::default();
    for (i, quad) in quads.iter().enumerate() {
        if let Some(key) = half(quad) {
            tops.insert(key, i);
        }
    }
    if tops.is_empty() {
        return;
    }
    let mut joined: FxHashMap<usize, Option<[TerrainVertex; 4]>> = FxHashMap::default();
    for (i, quad) in quads.iter().enumerate() {
        let Some((at, y)) = half(quad) else {
            continue;
        };
        let Some(&above) = tops.get(&(at, y + 1)) else {
            continue;
        };
        if joined.contains_key(&i) || joined.contains_key(&above) {
            continue;
        }
        let top = &quads[above];
        if quad[0].layer + 1 != top[0].layer {
            continue;
        }
        let color = top[0].color;
        let foot = {
            let part = |shift: u32| (color >> shift & 255) * FOOT / 255;
            color & 0xFF00_0000 | part(16) << 16 | part(8) << 8 | part(0)
        };
        let shaded = top.iter().all(|v| v.color == color)
            && quad
                .iter()
                .all(|v| v.color == if v.uv[1] == 0 { color } else { foot });
        let light = |v: &TerrainVertex, n: usize| v.light.to_le_bytes()[n];
        // Halfway between its ends the pair has their mean: both halves' light there.
        let even = shaded
            && (0..4).filter(|&k| quad[k].uv[1] == 0).all(|k| {
                // The corner below this one: the same x and z.
                let below = (0..4).find(|&b| {
                    quad[b].uv[1] != 0
                        && quad[b].pos[0] == quad[k].pos[0]
                        && quad[b].pos[2] == quad[k].pos[2]
                });
                below.is_some_and(|b| {
                    (0..2).all(|n| {
                        let ends = [light(&quad[b], n), light(&top[k], n)].map(u16::from);
                        let mean = ((ends[0] + ends[1]) / 2) as u8;
                        let there = [light(&quad[k], n), light(&top[b], n)];
                        there.iter().all(|t| t.abs_diff(mean) <= HALF_LEVEL)
                    })
                })
            });
        if !even {
            continue;
        }
        let pair = std::array::from_fn(|k| {
            let mut v = if quad[k].uv[1] == 0 { top[k] } else { quad[k] };
            v.layer = top[0].layer | BELOW_SHADED;
            v.color = color;
            if v.uv[1] != 0 {
                v.uv[1] = one * 2;
            }
            v
        });
        joined.insert(i, Some(pair));
        joined.insert(above, None);
    }
    replace(vertices, |i| joined.get(&i).copied());
}
/// Puts in each quad's place what `new` gives for it: another, nothing, or itself (`None`).
fn replace(
    vertices: &mut Vec<TerrainVertex>,
    new: impl Fn(usize) -> Option<Option<[TerrainVertex; 4]>>,
) {
    let mut kept = 0;
    for i in 0..vertices.len() / 4 {
        let quad = match new(i) {
            None => vertices.as_chunks::<4>().0[i],
            Some(None) => continue,
            Some(Some(quad)) => quad,
        };
        vertices[kept..kept + 4].copy_from_slice(&quad);
        kept += 4;
    }
    vertices.truncate(kept);
}
/// `quad`, one block's face, over `size` cells from `from`.
fn stretch(mut quad: [TerrainVertex; 4], from: [usize; 2], size: [usize; 2]) -> [TerrainVertex; 4] {
    let (_, u, w) = axes(sides::bucket(&quad)).expect("a face in an axis plane");
    let low = [u, w].map(|a| quad.iter().map(|v| v.pos[a]).fold(f32::INFINITY, f32::min));
    // Whether the sprite's u runs along the plane's first axis.
    let corner = |s: u16, t: u16| {
        let v = quad
            .iter()
            .find(|v| (v.uv[0] != 0, v.uv[1] != 0) == (s != 0, t != 0));
        v.expect("every sprite corner").pos
    };
    let straight = corner(0, 0)[u] != corner(1, 0)[u];
    let tiles = if straight { size } else { [size[1], size[0]] };
    for v in &mut quad {
        for (i, a) in [u, w].into_iter().enumerate() {
            let far = v.pos[a] != low[i];
            v.pos[a] = (from[i] + if far { size[i] } else { 0 }) as f32;
        }
        for (uv, tiles) in v.uv.iter_mut().zip(tiles) {
            *uv *= tiles as u16;
        }
    }
    quad
}
/// Lets the joined faces of sorted solid quads reach a hair past their edges (`REACH`).
pub fn cover_seams(solid: &mut [TerrainVertex]) {
    if !on() {
        return;
    }
    let one = UV_STEPS as u16;
    for quad in solid.as_chunks_mut::<4>().0 {
        if quad.iter().all(|v| v.uv[0] <= one && v.uv[1] <= one) {
            continue;
        }
        let Some((_, u, w)) = axes(sides::bucket(quad)) else {
            continue;
        };
        for a in [u, w] {
            let low = quad.iter().map(|v| v.pos[a]).fold(f32::INFINITY, f32::min);
            for v in quad.iter_mut() {
                v.pos[a] += if v.pos[a] == low { -REACH } else { REACH };
            }
        }
    }
}
/// Whether every quad lies in one horizontal plane: a lake's or a sea's surface, seen from
/// above and below. Other translucent faces keep the order they are sorted in one by one.
pub fn one_surface(translucent: &[TerrainVertex]) -> bool {
    translucent
        .first()
        .is_some_and(|f| translucent.iter().all(|v| v.pos[1] == f.pos[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    const C: u32 = 0xFFFF_FFFF;
    /// A top face at `y`, its sprite turned by `turn` quarter turns.
    fn top(x: usize, y: f32, z: usize, layer: u16, color: u32, turn: usize) -> [TerrainVertex; 4] {
        let (x, z) = (x as f32, z as f32);
        let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
        let at = [[x, z], [x, z + 1.0], [x + 1.0, z + 1.0], [x + 1.0, z]];
        std::array::from_fn(|i| {
            TerrainVertex::new(
                [at[i][0], y, at[i][1]],
                uv[(i + turn) % 4],
                layer,
                color,
                240,
            )
        })
    }
    /// What each quad shows at a point of the plane `y`: the sprite's UV there, in draw order.
    fn seen(quads: &[TerrainVertex], y: f32, x: f32, z: f32) -> Vec<(u16, u32, [f32; 2])> {
        let mut out = Vec::new();
        for q in quads.as_chunks::<4>().0 {
            if q[0].pos[1] != y {
                continue;
            }
            // Corner 0 with its neighbours 1 and 3 spans the parallelogram.
            let e = |i: usize| [q[i].pos[0] - q[0].pos[0], q[i].pos[2] - q[0].pos[2]];
            let (a, b) = (e(1), e(3));
            let d = [x - q[0].pos[0], z - q[0].pos[2]];
            let det = a[0] * b[1] - a[1] * b[0];
            let s = (d[0] * b[1] - d[1] * b[0]) / det;
            let t = (a[0] * d[1] - a[1] * d[0]) / det;
            if !(0.0..1.0).contains(&s) || !(0.0..1.0).contains(&t) {
                continue;
            }
            let (o, p, r) = (q[0].uv(), q[1].uv(), q[3].uv());
            let uv = std::array::from_fn(|i| {
                let v = o[i] + s * (p[i] - o[i]) + t * (r[i] - o[i]);
                ((v - (v.ceil() - 1.0).max(0.0)) * 4096.0).round() / 4096.0
            });
            out.push((q[0].layer, q[0].color, uv));
        }
        out
    }
    fn check(before: Vec<TerrainVertex>, planes: &[f32]) -> usize {
        let mut after = before.clone();
        faces(&mut after);
        for &y in planes {
            for i in 0..16 * 4 {
                for k in 0..16 * 4 {
                    let (x, z) = ((i as f32 + 0.5) / 4.0, (k as f32 + 0.25) / 4.0);
                    assert_eq!(seen(&before, y, x, z), seen(&after, y, x, z), "{x} {y} {z}");
                }
            }
        }
        after.len() / 4
    }
    /// One side of a crossed plant's block at height `y`, turned as kelp is.
    fn plant(x: f32, y: usize, layer: u16, light: [u8; 2]) -> [TerrainVertex; 4] {
        let y = y as f32;
        let light = u16::from_le_bytes(light);
        [
            ([x, y + 1.0, 3.0], [0.0, 0.0]),
            ([x, y, 3.0], [0.0, 1.0]),
            ([x + 1.0, y, 4.0], [1.0, 1.0]),
            ([x + 1.0, y + 1.0, 4.0], [1.0, 0.0]),
        ]
        .map(|(p, uv)| TerrainVertex::new(p, uv, layer, C, light))
    }
    /// The sprite's v (within a block) and the light at height `y` of the quads there.
    fn along(quads: &[TerrainVertex], x: f32, y: f32) -> Vec<(u16, f32, [f32; 2])> {
        let quads = quads.as_chunks::<4>().0.iter();
        let there = quads.filter(|q| q[0].pos[0] == x && q[1].pos[1] < y && y < q[0].pos[1]);
        there
            .map(|q| {
                let t = (y - q[1].pos[1]) / (q[0].pos[1] - q[1].pos[1]);
                let mix = |a: f32, b: f32| a + (b - a) * t;
                let light = |i: usize| q[i].light.to_le_bytes().map(f32::from);
                let (low, top) = (light(1), light(0));
                let v = mix(q[1].uv()[1], q[0].uv()[1]);
                let v = ((v - (v.ceil() - 1.0)) * 1024.0).round() / 1024.0;
                // As stalk_layer of terrain.wgsl.
                let tile = mix(q[1].uv()[1], q[0].uv()[1]).ceil() as i32 - 1;
                let own = q[0].layer & (BELOW_NEXT - 1);
                let sprite = match q[0].layer & BELOW_SHADED {
                    BELOW_NEXT if tile > 0 => own + 1,
                    BELOW_PREVIOUS | BELOW_SHADED if tile > 0 => own - 1,
                    _ => own,
                };
                (sprite, v, [mix(low[0], top[0]), mix(low[1], top[1])])
            })
            .collect()
    }
    #[test]
    fn a_kelp_stalk_joins_and_keeps_its_sprite_and_light() {
        // Dark up to 5, then a level lighter each block, with another plant at the tip.
        let sky = |y: usize| (y.saturating_sub(5) * 16) as u8;
        let mut before: Vec<_> = (0..15)
            .flat_map(|y| plant(2.0, y, 4, [sky(y), 32]))
            .collect();
        before.extend(plant(2.0, 15, 5, [sky(15), 32]));
        // Its neighbour has a gap, and light that jumps: nothing may join over either.
        for (y, light) in [(0, 0), (1, 0), (3, 0), (4, 64), (5, 64)] {
            before.extend(plant(7.0, y, 4, [light, 0]));
        }
        let mut after = before.clone();
        stalks(&mut after);
        for x in [2.0, 7.0] {
            for y in 0..16 {
                let y = y as f32;
                // Exact at each block's middle, and within half a level all over it.
                assert_eq!(
                    along(&before, x, y + 0.5),
                    along(&after, x, y + 0.5),
                    "{x} {y}"
                );
                for part in [0.125, 0.875] {
                    let (a, b) = (along(&before, x, y + part), along(&after, x, y + part));
                    assert_eq!(a.len(), b.len());
                    for (a, b) in a.iter().zip(&b) {
                        assert_eq!((a.0, a.1), (b.0, b.1));
                        assert!((0..2).all(|k| (a.2[k] - b.2[k]).abs() <= 8.0), "{x} {y}");
                    }
                }
            }
        }
        // 0-5, 6-9, 10-13, 14 with the tip; 0-1, 3 and 4-5.
        assert_eq!(after.len() / 4, 4 + 3);
    }
    #[test]
    fn a_tip_joins_only_with_the_sprite_next_to_its_own() {
        // Kelp (the tip's sprite is the one before), tall seagrass (after), and two others.
        for (low, tip, quads) in [(5, 4, 1), (4, 5, 1), (4, 6, 2), (6, 4, 2)] {
            let mut before = plant(2.0, 3, low, [48, 0]).to_vec();
            before.extend(plant(2.0, 4, tip, [64, 0]));
            let mut after = before.clone();
            stalks(&mut after);
            assert_eq!(after.len() / 4, quads, "{low} {tip}");
            for y in [3.25, 3.5, 3.75, 4.25, 4.5, 4.75] {
                let (a, b) = (along(&before, 2.0, y), along(&after, 2.0, y));
                assert_eq!((a[0].0, a[0].1), (b[0].0, b[0].1), "{low} {tip} {y}");
            }
        }
        // Nothing but the top may differ: a stalk goes on over neither.
        let mut mixed: Vec<_> = plant(2.0, 3, 4, [48, 0]).to_vec();
        mixed.extend(plant(2.0, 4, 5, [48, 0]));
        mixed.extend(plant(2.0, 5, 4, [48, 0]));
        let before = mixed.clone();
        stalks(&mut mixed);
        assert_eq!(mixed.len() / 4, 2);
        for y in [3.5, 4.5, 5.5] {
            assert_eq!(along(&before, 2.0, y), along(&mixed, 2.0, y), "{y}");
        }
    }
    /// Tall seagrass: upright quads in its block's planes, moved a little aside.
    #[test]
    fn tall_seagrass_joins_its_halves_and_faces_on_a_side_stay() {
        let half = |x: f32, y: f32, layer| {
            [
                ([x, y + 1.0, 3.1], [0.0, 0.0]),
                ([x, y, 3.1], [0.0, 1.0]),
                ([x, y, 4.1], [1.0, 1.0]),
                ([x, y + 1.0, 4.1], [1.0, 0.0]),
            ]
            .map(|(p, uv)| TerrainVertex::new(p, uv, layer, C, 64))
        };
        for (x, quads) in [(2.35, 1), (2.0, 2)] {
            let mut after = [half(x, 6.0, 4), half(x, 7.0, 5)].concat();
            let before = after.clone();
            stalks(&mut after);
            assert_eq!(after.len() / 4, quads, "{x}");
            for y in [6.25, 6.75, 7.25, 7.75] {
                assert_eq!(along(&before, x, y), along(&after, x, y), "{x} {y}");
            }
        }
    }
    /// The same with the foot's shade and the smooth light the game gives it, and where
    /// either is another.
    #[test]
    fn halves_join_where_shade_and_light_run_on() {
        let half = |y: f32, layer, light: [u8; 4], shades: [u32; 4]| {
            [
                ([2.35, y + 1.0, 3.1], [0.0, 0.0]),
                ([2.35, y, 3.1], [0.0, 1.0]),
                ([2.35, y, 4.1], [1.0, 1.0]),
                ([2.35, y + 1.0, 4.1], [1.0, 0.0]),
            ]
            .into_iter()
            .zip(light.into_iter().zip(shades))
            .map(|((p, uv), (l, shade))| {
                let light = u16::from_le_bytes([l, 0]);
                TerrainVertex::new(p, uv, layer, 0x2F00_0000 | shade * 0x01_0101, light)
            })
            .collect::<Vec<_>>()
        };
        // The shade at `y`: as the shader has it over a joined pair.
        let shade = |quads: &[TerrainVertex], y: f32| {
            let quads = quads.as_chunks::<4>().0.iter();
            let q = quads
                .clone()
                .find(|q| q[1].pos[1] < y && y < q[0].pos[1])
                .unwrap();
            let t = (y - q[1].pos[1]) / (q[0].pos[1] - q[1].pos[1]);
            let at = |i: usize| (q[i].color & 255) as f32;
            let v = q[1].uv()[1] * (1.0 - t);
            let shaded = q[0].layer & BELOW_SHADED == BELOW_SHADED;
            let foot = if shaded {
                1.0 - 0.4 * (v - 1.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            (at(1) + (at(0) - at(1)) * t) * foot
        };
        let lit = [255; 4];
        for (upper, light, quads) in [
            (lit, [88, 70, 50, 68], 1),
            // A corner's light a level off, and an upper half in some shade.
            (lit, [88, 90, 50, 68], 2),
            ([255, 230, 255, 255], [88, 70, 50, 68], 2),
        ] {
            let mut after = half(6.0, 4, [72, 56, 36, 52], [255, 0x99, 0x99, 255]);
            after.extend(half(7.0, 5, light, upper));
            let before = after.clone();
            halves(&mut after);
            assert_eq!(after.len() / 4, quads);
            for y in [6.0625, 6.5, 6.9375, 7.0625, 7.5, 7.9375] {
                let (a, b) = (along(&before, 2.35, y), along(&after, 2.35, y));
                assert_eq!((a[0].0, a[0].1), (b[0].0, b[0].1), "{y}");
                assert!((0..2).all(|k| (a[0].2[k] - b[0].2[k]).abs() <= 8.0), "{y}");
                assert!((shade(&before, y) - shade(&after, y)).abs() < 0.01, "{y}");
            }
        }
    }
    #[test]
    fn a_flat_field_becomes_four_quads() {
        for turn in 0..4 {
            let quads = (0..256).flat_map(|i| top(i % 16, 1.0, i / 16, 3, C, turn));
            assert_eq!(check(quads.collect(), &[1.0]), 4, "turn {turn}");
        }
    }
    #[test]
    fn every_point_keeps_its_sprite_colour_and_order() {
        // Uneven ground: heights, colours, sprites and turns by a small hash, overlays on some.
        let mut quads = Vec::new();
        for i in 0..256usize {
            let (x, z) = (i % 16, i / 16);
            let h = (x / 3 * 7 + z / 4 * 5) % 11;
            let y = if h > 7 { 2.0 } else { 1.0 };
            let color = if h % 5 == 0 { 0xFF80_8080 } else { C };
            quads.extend(top(x, y, z, 3 + (h % 2) as u16, color, h % 4));
            if (x / 2 + z) % 3 != 0 {
                quads.extend(top(x, y, z, 9, C, 0));
            }
        }
        let before = quads.len() / 4;
        let after = check(quads, &[1.0, 2.0]);
        assert!(after < before * 2 / 3, "{after} of {before}");
    }
    /// A grass block's side: a dirt face shaded across under a plain overlay.
    #[test]
    fn an_overlay_stays_over_a_base_that_does_not_join() {
        let mut quads = Vec::new();
        for x in 0..6 {
            let mut base = top(x, 1.0, 2, 3, C, 0);
            if x % 2 == 0 {
                base[2].color = 0xFF80_8080;
            }
            quads.extend(base);
            quads.extend(top(x, 1.0, 2, 9, C, 0));
        }
        // `seen` reads a quad's first corner, which every base here has in one colour.
        assert_eq!(check(quads, &[1.0]), 7);
    }
    #[test]
    fn other_quads_stay_as_they_were() {
        let mut quads: Vec<TerrainVertex> = Vec::new();
        // Shaded across, off the grid, part of a sprite, and a cross.
        let mut shaded = top(0, 1.0, 0, 3, C, 0);
        shaded[2].color = 0xFF00_0000;
        quads.extend(shaded);
        quads.extend(top(1, 1.0, 0, 3, C, 0).map(|mut v| {
            v.pos[0] += 0.25;
            v
        }));
        quads.extend(top(2, 1.0, 0, 3, C, 0).map(|mut v| {
            v.uv[0] /= 2;
            v
        }));
        let mut cross = top(3, 1.0, 0, 3, C, 0);
        cross[1].pos[1] = 0.0;
        cross[2].pos[1] = 0.0;
        quads.extend(cross);
        let before = quads.clone();
        faces(&mut quads);
        assert_eq!(quads.len(), before.len());
        assert!(bytemuck::cast_slice::<_, u8>(&quads) == bytemuck::cast_slice::<_, u8>(&before));
    }
    #[test]
    fn only_a_single_surface_of_water_joins() {
        let sea: Vec<_> = (0..4).flat_map(|x| top(x, 0.875, 0, 5, C, 0)).collect();
        assert!(one_surface(&sea));
        let mut step = sea.clone();
        step.extend(top(5, 0.5, 0, 5, C, 0));
        assert!(!one_surface(&step) && !one_surface(&[]));
    }
}
