//! Leaves out the sections hidden behind nearer solid blocks, on the CPU.
//!
//! The RG DS's GPU spends most of a frame on geometry, much of it behind hills and trees,
//! and the GPU's own test (`cull`) would make this tiled GPU store and load the frame's
//! depth halfway. Sections are taken nearest first: each is tested against one bit per
//! screen pixel, set where a nearer section's solid blocks cover the pixel's centre, and
//! if some of it shows, its own solid blocks are added. No depth is needed: along any ray
//! from the eye the sections come in the order of their distance in sections summed over
//! the axes, so whatever is already in the mask lies in front.
use glam::{Mat4, Vec3, Vec4};

/// A box of solid blocks in a section: its lowest corner and the one past its highest.
pub type Solid = [u8; 6];

/// Whether meshes keep their boxes: on the RG DS, whose renderer reads them.
pub fn wanted() -> bool {
    cfg!(any(target_os = "android", test))
}

/// Boxes under this many blocks hide too little to pay for their drawing.
const MIN_BLOCKS: usize = 8;
/// The most boxes kept per section, the largest ones. Over a sea, 48 rather than 4 to 16
/// leave out the caves under its floor and save the RG DS 2 ms, and 0.8 ms over a forest.
const MAX_BOXES: usize = 48;

/// Covers `solid`'s blocks (x + 16 z + 256 y) with disjoint boxes, largest first.
pub fn boxes(solid: &[bool; 4096]) -> Vec<Solid> {
    let at = |x: usize, y: usize, z: usize| y << 8 | z << 4 | x;
    let mut left = *solid;
    let mut out: Vec<Solid> = Vec::new();
    for y in 0..16 {
        for z in 0..16 {
            for x in 0..16 {
                if !left[at(x, y, z)] {
                    continue;
                }
                let (mut x1, mut y1, mut z1) = (x + 1, y + 1, z + 1);
                while x1 < 16 && left[at(x1, y, z)] {
                    x1 += 1;
                }
                while z1 < 16 && (x..x1).all(|x| left[at(x, y, z1)]) {
                    z1 += 1;
                }
                while y1 < 16 && (z..z1).all(|z| (x..x1).all(|x| left[at(x, y1, z)])) {
                    y1 += 1;
                }
                for y in y..y1 {
                    for z in z..z1 {
                        left[at(x, y, z)..at(x, y, z) + (x1 - x)].fill(false);
                    }
                }
                if (x1 - x) * (y1 - y) * (z1 - z) >= MIN_BLOCKS {
                    out.push([x, y, z, x1, y1, z1].map(|v| v as u8));
                }
            }
        }
    }
    let size = |b: &Solid| {
        (0..3)
            .map(|a| usize::from(b[a + 3] - b[a]))
            .product::<usize>()
    };
    out.sort_by_key(|b| std::cmp::Reverse(size(b)));
    out.truncate(MAX_BOXES);
    out
}

/// One bit per pixel of the screen.
pub struct Mask {
    width: usize,
    height: usize,
    stride: usize,
    bits: Vec<u64>,
    /// Per row, how far left and right the box being drawn reaches.
    rows: Vec<[f32; 2]>,
}

/// Points nearer than this in front of the eye are cut away.
const NEAR: f32 = 0.05;
const NONE: [f32; 2] = [f32::INFINITY, f32::NEG_INFINITY];
/// Rows and pixels a tested box is grown by.
const GROW: usize = 1;

impl Mask {
    pub fn new(width: usize, height: usize) -> Self {
        let stride = width.div_ceil(64);
        Self {
            width,
            height,
            stride,
            bits: vec![0; stride * height],
            rows: vec![NONE; height],
        }
    }
    pub fn fits(&self, width: usize, height: usize) -> bool {
        (self.width, self.height) == (width, height)
    }
    pub fn clear(&mut self) {
        self.bits.fill(0);
    }
    /// Finds the rows the box `min..max` spans and leaves in `rows` its reach along each
    /// pixel centre line. With `whole`, the rows its corners lie in count too. `None`
    /// where the eye is inside. A box is convex on the screen: its outline is all it takes.
    fn outline(
        &mut self,
        view_proj: &Mat4,
        eye: Vec3,
        [min, max]: [Vec3; 2],
        whole: bool,
    ) -> Option<(usize, usize)> {
        if eye.cmpge(min).all() && eye.cmple(max).all() {
            return None;
        }
        // Corner c takes max on the axes whose bit is set.
        let base = *view_proj * min.extend(1.0);
        let size = max - min;
        let step = [
            view_proj.x_axis * size.x,
            view_proj.y_axis * size.y,
            view_proj.z_axis * size.z,
        ];
        let mut corners = [base; 8];
        for c in 1..8usize {
            let bit = c.trailing_zeros() as usize;
            corners[c] = corners[c & (c - 1)] + step[bit];
        }
        let (w, h) = (self.width as f32 * 0.5, self.height as f32 * 0.5);
        let screen = |p: Vec4| {
            let inverse = 1.0 / p.w;
            [w + p.x * inverse * w, h - p.y * inverse * h]
        };
        // Per axis, the side seen: 0 the low one, 1 the high one, 2 neither.
        let seen: [usize; 3] = std::array::from_fn(|a| {
            if eye[a] < min[a] {
                0
            } else if eye[a] > max[a] {
                1
            } else {
                2
            }
        });
        let mut edges = [([0f32; 2], [0f32; 2]); 16];
        let mut n = 0;
        if corners.iter().all(|c| c.w >= NEAR) {
            let points = corners.map(screen);
            // An edge along `axis` lies between a side of each other axis: it is on the
            // outline where the eye sees just one of the two.
            for axis in 0..3 {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for side in 0..4usize {
                    let (su, sv) = (side & 1, side >> 1);
                    if (seen[u] == su) != (seen[v] == sv) {
                        let c = su << u | sv << v;
                        edges[n] = (points[c], points[c | 1 << axis]);
                        n += 1;
                    }
                }
            }
        } else {
            // Cut at the near plane, face by face: at most five edges each.
            for axis in 0..3 {
                if seen[axis] == 2 {
                    continue;
                }
                let side = seen[axis] << axis;
                let (u, v) = (1 << ((axis + 1) % 3), 1 << ((axis + 2) % 3));
                let quad = [side, side | u, side | u | v, side | v].map(|c| corners[c]);
                let mut points = [[0f32; 2]; 6];
                let mut count = 0;
                for i in 0..4 {
                    let (a, b) = (quad[i], quad[(i + 1) % 4]);
                    if a.w >= NEAR {
                        points[count] = screen(a);
                        count += 1;
                    }
                    if (a.w >= NEAR) != (b.w >= NEAR) {
                        points[count] = screen(a.lerp(b, (NEAR - a.w) / (b.w - a.w)));
                        count += 1;
                    }
                }
                if count >= 3 {
                    for i in 0..count {
                        edges[n] = (points[i], points[(i + 1) % count]);
                        n += 1;
                    }
                }
            }
        }
        let height = self.height as f32;
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        for (a, b) in &edges[..n] {
            low = low.min(a[1]).min(b[1]);
            high = high.max(a[1]).max(b[1]);
        }
        // Row y's centre is at y + 0.5.
        let (first, last) = if whole {
            (low.floor(), high.floor() + 1.0)
        } else {
            ((low - 0.5).ceil(), (high - 0.5).ceil())
        };
        let first = first.clamp(0.0, height) as usize;
        let last = last.clamp(0.0, height) as usize;
        if first >= last {
            return Some((0, 0));
        }
        self.rows[first..last].fill(NONE);
        for &(a, b) in &edges[..n] {
            let (a, b) = if a[1] <= b[1] { (a, b) } else { (b, a) };
            let from = (a[1] - 0.5).ceil().clamp(0.0, height) as usize;
            let to = (b[1] - 0.5).ceil().clamp(0.0, height) as usize;
            if from < to {
                let slope = (b[0] - a[0]) / (b[1] - a[1]);
                let start = a[0] + (0.5 - a[1]) * slope;
                for (y, row) in self.rows[from..to].iter_mut().enumerate() {
                    let x = start + (from + y) as f32 * slope;
                    row[0] = row[0].min(x);
                    row[1] = row[1].max(x);
                }
            }
            if whole {
                for p in [a, b] {
                    if p[1] >= 0.0 && p[1] < height {
                        let row = &mut self.rows[p[1] as usize];
                        row[0] = row[0].min(p[0]);
                        row[1] = row[1].max(p[0]);
                    }
                }
            }
        }
        Some((first, last))
    }
    /// Marks what the box covers.
    pub fn cover(&mut self, view_proj: &Mat4, eye: Vec3, bounds: [Vec3; 2]) {
        let Some((first, last)) = self.outline(view_proj, eye, bounds, false) else {
            return;
        };
        let w = self.width as f32;
        for y in first..last {
            let [left, right] = self.rows[y];
            let from = (left - 0.5).ceil().clamp(0.0, w) as usize;
            let to = (right - 0.5).ceil().clamp(0.0, w) as usize;
            if from < to {
                let line = &mut self.bits[y * self.stride..(y + 1) * self.stride];
                words(from, to, |word, mask| {
                    line[word] |= mask;
                    true
                });
            }
        }
    }
    /// Whether every pixel the box touches, and those around them, are covered.
    pub fn hides(&mut self, view_proj: &Mat4, eye: Vec3, bounds: [Vec3; 2]) -> bool {
        let Some((first, last)) = self.outline(view_proj, eye, bounds, true) else {
            return false;
        };
        let (w, grow) = (self.width as f32, GROW as f32);
        for y in first.saturating_sub(GROW)..(last + GROW).min(self.height) {
            let near = &self.rows
                [y.saturating_sub(GROW).max(first).min(last)..(y + GROW + 1).min(last).max(first)];
            let [left, right] = near
                .iter()
                .fold(NONE, |all, row| [all[0].min(row[0]), all[1].max(row[1])]);
            let from = (left - grow).floor().clamp(0.0, w) as usize;
            let to = (right + grow).ceil().clamp(0.0, w) as usize;
            let line = &self.bits[y * self.stride..(y + 1) * self.stride];
            if from < to && !words(from, to, |word, mask| line[word] & mask == mask) {
                return false;
            }
        }
        true
    }
}

/// Calls `f(word, bits)` for each word of the bits `from..to`, until it returns false.
fn words(from: usize, to: usize, mut f: impl FnMut(usize, u64) -> bool) -> bool {
    let (first, last) = (from / 64, (to - 1) / 64);
    (first..=last).all(|word| {
        let mut mask = !0u64;
        if word == first {
            mask &= !0 << (from % 64);
        }
        if word == last {
            mask &= !0 >> (63 - (to - 1) % 64);
        }
        f(word, mask)
    })
}

/// How many sections a ray from `eye` crosses to reach the one at `origin`.
pub fn steps(eye: Vec3, origin: Vec3) -> u32 {
    let cells = ((origin + 8.0 - eye) / 16.0).round().abs();
    (cells.x + cells.y + cells.z) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(eye: Vec3, look: Vec3) -> Mat4 {
        // Reversed depth without a far plane, as the world's.
        Mat4::perspective_infinite_reverse_rh(1.2, 4.0 / 3.0, 0.05)
            * Mat4::look_to_rh(eye, look.normalize(), Vec3::Y)
    }
    fn at(x: f32, y: f32, z: f32, size: f32) -> [Vec3; 2] {
        [Vec3::new(x, y, z), Vec3::new(x + size, y + size, z + size)]
    }

    #[test]
    fn boxes_cover_only_solid_blocks_and_never_overlap() {
        let mut solid = [false; 4096];
        let mut seed = 7u32;
        for (i, s) in solid.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *s = i >> 8 < 5 || seed >> 30 == 0;
        }
        let mut seen = [false; 4096];
        let boxes = boxes(&solid);
        assert!(boxes.len() <= MAX_BOXES);
        assert_eq!(boxes[0], [0, 0, 0, 16, 5, 16]);
        for b in boxes.iter().map(|b| b.map(usize::from)) {
            for y in b[1]..b[4] {
                for z in b[2]..b[5] {
                    for x in b[0]..b[3] {
                        let i = y << 8 | z << 4 | x;
                        assert!(solid[i] && !seen[i]);
                        seen[i] = true;
                    }
                }
            }
        }
    }

    #[test]
    fn a_wall_hides_what_is_behind_it_and_nothing_beside_it() {
        let eye = Vec3::new(0.3, 0.2, 0.1);
        let vp = view(eye, Vec3::NEG_Z);
        let mut mask = Mask::new(640, 480);
        let behind = at(-4.0, -4.0, -60.0, 8.0);
        assert!(!mask.hides(&vp, eye, behind));
        // Separate boxes side by side: no crack between them.
        for x in -8..8 {
            for y in -8..8 {
                mask.cover(&vp, eye, at(x as f32, y as f32, -10.0, 1.0));
            }
        }
        assert!(mask.hides(&vp, eye, behind));
        assert!(!mask.hides(&vp, eye, at(40.0, -4.0, -60.0, 8.0)));
        // Around the eye: never hidden, never hiding.
        assert!(!mask.hides(&vp, eye, at(-8.0, -8.0, -8.0, 16.0)));
    }

    #[test]
    fn a_gap_of_one_pixel_still_shows_what_is_behind() {
        let eye = Vec3::ZERO;
        let vp = view(eye, Vec3::NEG_Z);
        let mut mask = Mask::new(640, 480);
        // At this distance a pixel is about 0.03 blocks.
        mask.cover(
            &vp,
            eye,
            [
                Vec3::new(-20.0, -20.0, -11.0),
                Vec3::new(-0.03, 20.0, -10.0),
            ],
        );
        mask.cover(
            &vp,
            eye,
            [Vec3::new(0.03, -20.0, -11.0), Vec3::new(20.0, 20.0, -10.0)],
        );
        assert!(!mask.hides(&vp, eye, at(-4.0, -4.0, -60.0, 8.0)));
    }

    #[test]
    fn the_ground_underfoot_hides_through_the_near_plane() {
        let eye = Vec3::new(0.0, 1.6, 0.0);
        let vp = view(eye, Vec3::new(0.0, -0.6, -1.0));
        let mut mask = Mask::new(640, 480);
        mask.cover(
            &vp,
            eye,
            [
                Vec3::new(-300.0, -4.0, -300.0),
                Vec3::new(300.0, 0.0, 300.0),
            ],
        );
        assert!(mask.hides(&vp, eye, at(-8.0, -40.0, -40.0, 16.0)));
        assert!(!mask.hides(&vp, eye, at(-8.0, 0.0, -20.0, 2.0)));
    }

    #[test]
    #[ignore = "timing, not a check"]
    fn speed() {
        let eye = Vec3::splat(0.5);
        let vp = view(eye, Vec3::NEG_Z);
        let mut mask = Mask::new(640, 480);
        let start = std::time::Instant::now();
        for i in 0..160_000 {
            let i = i as f32 * 0.37;
            let min = Vec3::new(i % 60.0 - 30.0, i % 14.0 - 7.0, -8.0 - i % 70.0);
            mask.cover(&vp, eye, [min, min + Vec3::new(6.0, 3.0, 5.0)]);
        }
        println!("1600 boxes: {:.2} ms", start.elapsed().as_secs_f64() * 10.0);
    }

    /// Every pixel a hidden box would draw is behind a covering one, by casting its ray.
    #[test]
    fn nothing_visible_is_ever_hidden() {
        let hit = |eye: Vec3, dir: Vec3, b: &[Vec3; 2]| {
            let (a, c) = ((b[0] - eye) / dir, (b[1] - eye) / dir);
            let (near, far) = (a.min(c).max_element(), a.max(c).min_element());
            (near <= far && far > 0.0).then_some(near.max(0.0))
        };
        let mut seed = 99u32;
        let mut random = |low: f32, high: f32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            low + (high - low) * (seed >> 8) as f32 / (1 << 24) as f32
        };
        let mut hidden = 0;
        for _ in 0..60 {
            let eye = Vec3::new(random(0.1, 0.9), random(0.1, 0.9), random(0.1, 0.9));
            let look = Vec3::new(random(-1.0, 1.0), random(-0.6, 0.6), random(-1.0, 1.0));
            let vp = view(eye, look);
            let inverse = vp.inverse();
            let mut mask = Mask::new(160, 120);
            let mut near: Vec<[Vec3; 2]> = Vec::new();
            for _ in 0..40 {
                let min = Vec3::new(random(-14.0, 12.0), random(-10.0, 8.0), random(-14.0, 12.0));
                let b = [
                    min,
                    min + Vec3::new(random(1.0, 6.0), random(1.0, 6.0), random(1.0, 6.0)),
                ];
                mask.cover(&vp, eye, b);
                if !(eye.cmpge(b[0]).all() && eye.cmple(b[1]).all()) {
                    near.push(b);
                }
            }
            for _ in 0..60 {
                let far = Vec3::new(random(-1.0, 1.0), random(-0.6, 0.6), random(-1.0, 1.0))
                    .normalize()
                    * 60.0;
                let b = [far, far + 8.0];
                if !mask.hides(&vp, eye, b) {
                    continue;
                }
                for y in 0..120 {
                    for x in 0..160 {
                        let ndc = Vec3::new(
                            (x as f32 + 0.5) / 80.0 - 1.0,
                            1.0 - (y as f32 + 0.5) / 60.0,
                            0.5,
                        );
                        let dir = inverse.project_point3(ndc) - eye;
                        if hit(eye, dir, &b).is_some() {
                            hidden += 1;
                            assert!(near.iter().any(|n| hit(eye, dir, n).is_some()));
                        }
                    }
                }
            }
        }
        assert!(hidden > 1000, "nothing was hidden: {hidden}");
    }
}
