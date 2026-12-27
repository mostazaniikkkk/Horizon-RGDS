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

use super::{OPAQUE_LAYER, TerrainVertex, UV_STEPS, sides};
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
/// `quad`, one block's face, over `size` cells from `from`.
fn stretch(mut quad: [TerrainVertex; 4], from: [usize; 2], size: [usize; 2]) -> [TerrainVertex; 4] {
    let (_, u, w) = axes(sides::bucket(&quad)).expect("a face in an axis plane");
    let low = [u, w].map(|a| quad.iter().map(|v| v.pos[a]).fold(f32::INFINITY, f32::min));
    // Whether the sprite's u runs along the plane's first axis.
    let corner = |s: u16, t: u16| {
        let v = quad.iter().find(|v| (v.uv[0] != 0, v.uv[1] != 0) == (s != 0, t != 0));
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
            TerrainVertex::new([at[i][0], y, at[i][1]], uv[(i + turn) % 4], layer, color, 240)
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
