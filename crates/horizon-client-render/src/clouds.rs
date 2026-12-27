//! Cloud visibility and flat/fancy cell geometry (`CloudRenderer`).
/// `LevelRenderer`: skip OFF clouds and colors with no packed alpha.
pub fn visible(mode: &str, alpha: f32) -> bool {
    mode != "false" && (alpha.clamp(0.0, 1.0) * 255.0) as u8 > 0
}

/// `buildFlatCell`: bottom plane, in both windings for the culled cloud pipeline.
pub fn flat_cell(x: f32, z: f32, bottom: f32) -> [[[f32; 3]; 4]; 2] {
    let p = [
        [x + 12.0, bottom, z],
        [x + 12.0, bottom, z + 12.0],
        [x, bottom, z + 12.0],
        [x, bottom, z],
    ];
    [p, [p[3], p[2], p[1], p[0]]]
}

/// Direction order is DOWN, UP, NORTH, SOUTH, WEST, EAST; inward faces use bits 6..12.
pub fn face_mask(x: i32, z: i32, bottom: f32, empty: [bool; 4]) -> u16 {
    let mut mask = 0;
    if bottom <= 0.0 {
        mask |= 1 << 1;
    }
    if bottom + 4.0 >= 0.0 {
        mask |= 1;
    }
    for (i, visible) in [z > 0, z < 0, x > 0, x < 0].into_iter().enumerate() {
        if empty[i] && visible {
            mask |= 1 << (i + 2);
        }
    }
    if x.abs() <= 1 && z.abs() <= 1 {
        mask |= 63 << 6;
    }
    mask
}

/// Exterior faces first, then reversed interior faces, in vanilla emission order.
pub fn faces(mask: u16) -> impl Iterator<Item = (u8, bool)> {
    [1, 0, 2, 3, 4, 5]
        .into_iter()
        .filter(move |d| mask & (1 << d) != 0)
        .map(|d| (d, false))
        .chain(
            (0..6)
                .filter(move |d| mask & (1 << (d + 6)) != 0)
                .map(|d| (d, true)),
        )
}

/// `CloudRenderer.prepare`: the cell radius for the Cloud Distance option
/// (in chunks), independent of the render distance.
pub fn radius_cells(cloud_range_chunks: i32) -> i32 {
    ((cloud_range_chunks * 16) as f32 / 12.0).ceil() as i32
}

/// CloudRenderer builds cells in expanding Manhattan rings, nearest first.
pub fn cells(radius: i32) -> impl Iterator<Item = (i32, i32)> {
    (0..=2 * radius).flat_map(move |ring| {
        (-ring..=ring).flat_map(move |x| {
            let z = ring - x.abs();
            let visible = z <= radius && x * x + z * z <= radius * radius;
            (visible && z != 0)
                .then_some((x, -z))
                .into_iter()
                .chain(visible.then_some((x, z)))
        })
    })
}

/// A cloud face's corners, its shade in `Uniform::colors` and its normal (for shader packs).
fn face_corners([x0, z0, x1, z1]: [f32; 4], direction: u8) -> ([[f32; 3]; 4], u32, [i8; 4]) {
    let (y0, y1) = (0.0, 4.0);
    match direction {
        0 => (
            [[x1, y0, z0], [x1, y0, z1], [x0, y0, z1], [x0, y0, z0]],
            1,
            [0, -127, 0, 0],
        ),
        1 => (
            [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            0,
            [0, 127, 0, 0],
        ),
        2 => (
            [[x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]],
            2,
            [0, 0, -127, 0],
        ),
        3 => (
            [[x1, y0, z1], [x1, y1, z1], [x0, y1, z1], [x0, y0, z1]],
            2,
            [0, 0, 127, 0],
        ),
        4 => (
            [[x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [x0, y0, z0]],
            3,
            [-127, 0, 0, 0],
        ),
        _ => (
            [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
            3,
            [127, 0, 0, 0],
        ),
    }
}

/// `at` as rectangles [x0, z0, x1, z1) that cover exactly its cells: rows grown along x, then z.
fn rectangles(radius: i32, at: impl Fn(i32, i32) -> bool) -> Vec<[i32; 4]> {
    let side = 2 * radius + 1;
    let mut open: Vec<bool> = (0..side * side)
        .map(|i| at(i % side - radius, i / side - radius))
        .collect();
    let mut out = Vec::new();
    for z in 0..side {
        let mut x = 0;
        while x < side {
            if !open[(z * side + x) as usize] {
                x += 1;
                continue;
            }
            let mut x1 = x + 1;
            while x1 < side && open[(z * side + x1) as usize] {
                x1 += 1;
            }
            let row = |z: i32| (z * side + x) as usize..(z * side + x1) as usize;
            let mut z1 = z + 1;
            while z1 < side && open[row(z1)].iter().all(|&o| o) {
                z1 += 1;
            }
            for z in z..z1 {
                open[row(z)].fill(false);
            }
            out.push([x - radius, z - radius, x1 - radius, z1 - radius]);
            x = x1;
        }
    }
    out
}

/// Per-frame cloud inputs. Resources are immutable for the renderer's lifetime:
/// resource-pack reloads replace the renderer and its cache together.
pub struct Input<'a> {
    pub texture: &'a (u32, u32, Vec<bool>),
    pub uv: [f32; 2],
    pub camera: glam::DVec3,
    pub time: i64,
    pub partial_tick: f64,
    pub range: i32,
    pub fast: bool,
    pub color: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MeshKey {
    cell_x: i64,
    cell_z: i64,
    radius: i32,
    fast: bool,
    merged: bool,
    // The two vertical face tests include both surfaces at the boundaries.
    top: bool,
    bottom: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Uniform {
    offset: [f32; 4],
    colors: [[f32; 4]; 4],
}

impl Input<'_> {
    fn state(&self) -> (MeshKey, Uniform) {
        let (w, h, _) = self.texture;
        let offset = self.time.rem_euclid(i64::from(*w) * 400) as f64 + self.partial_tick;
        let mut x = self.camera.x + offset * 0.030_000_001;
        let mut z = self.camera.z + 3.96;
        let (tw, th) = (f64::from(*w) * 12.0, f64::from(*h) * 12.0);
        x -= (x / tw).floor() * tw;
        z -= (z / th).floor() * th;
        let cell_x = (x / 12.0).floor() as i64;
        let cell_z = (z / 12.0).floor() as i64;
        let bottom = (192.33 - self.camera.y) as f32;
        let key = MeshKey {
            cell_x,
            cell_z,
            radius: radius_cells(self.range),
            fast: self.fast,
            merged: false,
            top: bottom <= 0.0,
            bottom: bottom + 4.0 >= 0.0,
        };
        let colors = [1.0, 0.7, 0.8, 0.9].map(|shade| {
            let [r, g, b, a] = self.color;
            [r * shade, g * shade, b * shade, a]
                .map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8 as f32 / 255.0)
        });
        (
            key,
            Uniform {
                offset: [
                    -(x - cell_x as f64 * 12.0) as f32,
                    bottom,
                    -(z - cell_z as f64 * 12.0) as f32,
                    0.0,
                ],
                colors,
            },
        )
    }
}

#[derive(Default)]
pub(crate) struct Mesh {
    key: Option<MeshKey>,
    pub vertices: Vec<crate::mesher::Vertex>,
    /// Where the vertices of a joined mesh lie: only what is in view is drawn.
    tiles: Vec<Tile>,
    offset: [f32; 3],
    /// There is no mesh for where the camera is until the worker's is done.
    missing: bool,
    /// The mesh a worker is building (`prepare_ahead`).
    building: Option<std::thread::JoinHandle<(MeshKey, Tiled)>>,
}

/// A run of quads near each other, and the box around them.
#[derive(Clone, Debug)]
struct Tile {
    quads: std::ops::Range<u32>,
    min: glam::Vec3,
    max: glam::Vec3,
}
type Tiled = (Vec<crate::mesher::Vertex>, Vec<Tile>);
/// The side of a tile, in blocks.
const TILE: f32 = 256.0;

/// The quads of `vertices` tile by tile. The clouds reach 2048 blocks to every side, and each
/// corner behind the camera costs the RG DS as much as one in view: 3 ms of a frame that
/// looks at the ground.
fn tiled(vertices: &[crate::mesher::Vertex]) -> Tiled {
    let quads = vertices.as_chunks::<4>().0;
    let tile = |q: &[crate::mesher::Vertex; 4]| {
        let middle = |a: usize| (q[0].pos[a] + q[2].pos[a]) * 0.5;
        (
            (middle(2) / TILE).floor() as i32,
            (middle(0) / TILE).floor() as i32,
        )
    };
    let mut order: Vec<_> = quads.iter().map(|q| (tile(q), q)).collect();
    order.sort_by_key(|(at, _)| *at);
    let mut out = Vec::with_capacity(vertices.len());
    let mut tiles: Vec<Tile> = Vec::new();
    for run in order.chunk_by(|a, b| a.0 == b.0) {
        let from = (out.len() / 4) as u32;
        let (mut min, mut max) = (glam::Vec3::INFINITY, glam::Vec3::NEG_INFINITY);
        for (_, q) in run {
            for v in *q {
                min = min.min(v.pos.into());
                max = max.max(v.pos.into());
            }
            out.extend_from_slice(*q);
        }
        tiles.push(Tile {
            quads: from..from + run.len() as u32,
            min,
            max,
        });
    }
    (out, tiles)
}
/// Whether part of the box may be in view: not when all of it is past one side of the view.
fn in_view(view_proj: &glam::Mat4, min: glam::Vec3, max: glam::Vec3) -> bool {
    let corners: [glam::Vec4; 8] = std::array::from_fn(|i| {
        let at = |bit: usize, a: usize| if i >> bit & 1 == 0 { min[a] } else { max[a] };
        *view_proj * glam::vec4(at(0, 0), at(1, 1), at(2, 2), 1.0)
    });
    let past = |side: fn(&glam::Vec4) -> bool| corners.iter().all(side);
    !(past(|c| c.x < -c.w) || past(|c| c.x > c.w) || past(|c| c.y < -c.w) || past(|c| c.y > c.w))
}

/// How many cells the camera may move from the centre of a mesh built ahead, and after how
/// many the next one is begun.
const SLACK: i32 = 4;
const AHEAD: i64 = 2;

/// Neighbouring faces of one plane as one quad each, for every camera up to `slack` cells
/// from the centre.
fn merged_mesh(
    (w, h, cells): &(u32, u32, Vec<bool>),
    key: &MeshKey,
    uv: [f32; 2],
    slack: i32,
) -> Vec<crate::mesher::Vertex> {
    let mut vertices = Vec::new();
    let radius = key.radius + slack;
    let raw = |x: i32, z: i32| {
        let cx = (key.cell_x + i64::from(x)).rem_euclid(i64::from(*w)) as usize;
        let cz = (key.cell_z + i64::from(z)).rem_euclid(i64::from(*h)) as usize;
        cells[cz * *w as usize + cx]
    };
    let at = |x: i32, z: i32| x * x + z * z <= radius * radius && raw(x, z);
    // `face_mask` for the exterior faces, seen from any of those cameras.
    let mask = |x: i32, z: i32| {
        let mut mask = u16::from(key.bottom) | u16::from(key.top) << 1;
        for (i, (seen, dx, dz)) in [
            (z > -slack, 0, -1),
            (z < slack, 0, 1),
            (x > -slack, -1, 0),
            (x < slack, 1, 0),
        ]
        .into_iter()
        .enumerate()
        {
            if seen && !raw(x + dx, z + dz) {
                mask |= 1 << (i + 2);
            }
        }
        mask
    };
    let mut push = |p: [[f32; 3]; 4], shade: u32| {
        vertices.extend(p.map(|pos| crate::mesher::Vertex {
            normal: [0; 4],
            pos,
            uv,
            layer: 4,
            color: u32::MAX,
            light: shade,
            glint_uv: [0.0, 0.0],
        }));
    };
    if key.fast {
        // The bottom alone, lit as `flat_cell`'s (shade 0), in both windings.
        for rect in rectangles(radius, at) {
            let [x0, z0, x1, z1] = rect.map(|v| v as f32 * 12.0);
            let p = [[x1, 0.0, z0], [x1, 0.0, z1], [x0, 0.0, z1], [x0, 0.0, z0]];
            push(p, 0);
            push([p[3], p[2], p[1], p[0]], 0);
        }
        return vertices;
    }
    let mut face = |rect: [i32; 4], direction: u8, inside: bool| {
        let (p, shade, _) = face_corners(rect.map(|v| v as f32 * 12.0), direction);
        push(if inside { [p[3], p[2], p[1], p[0]] } else { p }, shade);
    };
    for direction in 0..2u8 {
        let shown = |x, z| at(x, z) && mask(x, z) & (1 << direction) != 0;
        for rect in rectangles(radius, shown) {
            face(rect, direction, false);
        }
    }
    // Walls: runs of cells along the wall.
    for direction in 2..6u8 {
        let along_x = direction < 4;
        let shown = |along: i32, across: i32| {
            let (x, z) = if along_x {
                (along, across)
            } else {
                (across, along)
            };
            at(x, z) && mask(x, z) & (1 << direction) != 0
        };
        for across in -radius..=radius {
            let mut from = None;
            for along in -radius..=radius + 1 {
                match (from, shown(along, across)) {
                    (None, true) => from = Some(along),
                    (Some(start), false) => {
                        let rect = if along_x {
                            [start, across, along, across + 1]
                        } else {
                            [across, start, across + 1, along]
                        };
                        face(rect, direction, false);
                        from = None;
                    }
                    _ => {}
                }
            }
        }
    }
    // The insides of the cells around the camera.
    let near = 1 + slack;
    for (x, z) in (-near..=near).flat_map(|x| (-near..=near).map(move |z| (x, z))) {
        if at(x, z) {
            for direction in 0..6u8 {
                face([x, z, x + 1, z + 1], direction, true);
            }
        }
    }
    vertices
}

impl Mesh {
    /// Returns true only when vertices must be uploaded. Sub-cell motion and
    /// color changes update only the uniform, as in CloudRenderer.prepare.
    pub fn prepare(&mut self, input: &Input<'_>) -> (bool, Uniform) {
        self.prepare_with(input, false)
    }
    /// `prepare_with(input, true)` without its pause: the mesh serves the cells around its
    /// centre too, and a worker builds the next one before the camera leaves them. Walking
    /// crosses a cell every 12 blocks, and building on the RG DS takes about 50 ms.
    pub fn prepare_ahead(&mut self, input: &Input<'_>) -> (bool, Uniform) {
        let (mut wanted, mut uniform) = input.state();
        wanted.merged = true;
        let (w, h, _) = input.texture;
        if *w == 0 || *h == 0 {
            return self.prepare_with(input, true);
        }
        let mut rebuilt = false;
        if self.building.as_ref().is_some_and(|b| b.is_finished())
            && let Some(Ok((key, (vertices, tiles)))) = self.building.take().map(|b| b.join())
        {
            self.key = Some(key);
            self.vertices = vertices;
            self.tiles = tiles;
            rebuilt = true;
        }
        // The camera's cell from the mesh's centre, on a texture that repeats.
        let moved = |key: &MeshKey| {
            [
                (wanted.cell_x - key.cell_x, *w),
                (wanted.cell_z - key.cell_z, *h),
            ]
            .map(|(d, size)| {
                let size = i64::from(size);
                (d + size / 2).rem_euclid(size) - size / 2
            })
        };
        let far = |d: [i64; 2]| d[0].abs().max(d[1].abs());
        let usable = |key: &MeshKey| {
            key.merged
                && (key.radius, key.fast) == (wanted.radius, wanted.fast)
                && far(moved(key)) <= i64::from(SLACK)
        };
        if self.key.is_none() && !self.missing {
            // The first one, as the world opens.
            (self.vertices, self.tiles) =
                tiled(&merged_mesh(input.texture, &wanted, input.uv, SLACK));
            self.key = Some(wanted.clone());
            rebuilt = true;
        } else if !self.key.as_ref().is_some_and(usable) {
            // A new setting or a teleport: no clouds for the few frames theirs take.
            rebuilt |= !self.vertices.is_empty();
            self.vertices.clear();
            self.tiles.clear();
            self.key = None;
            self.missing = true;
            if self.building.is_none() {
                self.build(input, wanted);
            }
            return (rebuilt, uniform);
        }
        self.missing = false;
        let key = self.key.as_ref().expect("built above");
        let d = moved(key);
        if self.building.is_none()
            && (far(d) >= AHEAD || (key.top, key.bottom) != (wanted.top, wanted.bottom))
        {
            self.build(input, wanted.clone());
        }
        uniform.offset[0] -= d[0] as f32 * 12.0;
        uniform.offset[2] -= d[1] as f32 * 12.0;
        self.offset = [uniform.offset[0], uniform.offset[1], uniform.offset[2]];
        (rebuilt, uniform)
    }
    /// The runs of quads to draw of a mesh of `prepare_ahead`, for a camera-relative view.
    pub fn visible_quads(&self, view_proj: &glam::Mat4) -> Vec<std::ops::Range<u32>> {
        let offset = glam::Vec3::from(self.offset);
        let mut runs: Vec<std::ops::Range<u32>> = Vec::new();
        for tile in &self.tiles {
            if in_view(view_proj, tile.min + offset, tile.max + offset) {
                match runs.last_mut() {
                    Some(last) if last.end == tile.quads.start => last.end = tile.quads.end,
                    _ => runs.push(tile.quads.clone()),
                }
            }
        }
        runs
    }
    /// Starts a worker on the mesh around `next`.
    fn build(&mut self, input: &Input<'_>, next: MeshKey) {
        let (texture, uv) = (input.texture.clone(), input.uv);
        self.building = std::thread::Builder::new()
            .name("Clouds".into())
            .spawn(move || {
                horizon_threads::behind_server();
                let mesh = tiled(&merged_mesh(&texture, &next, uv, SLACK));
                (next, mesh)
            })
            .ok();
    }
    /// `merged`: neighbouring faces of one plane as one quad, a third of the geometry. The same
    /// surface, but in no order and too large for a fog worked out at its corners, so only for
    /// clouds.wgsl's depth pass and per-pixel fog.
    pub fn prepare_with(&mut self, input: &Input<'_>, merged: bool) -> (bool, Uniform) {
        let (mut key, uniform) = input.state();
        key.merged = merged;
        if self.key.as_ref() == Some(&key) {
            return (false, uniform);
        }
        self.vertices.clear();
        let (w_u32, h_u32, cells) = input.texture;
        let (w_usize, h_usize) = (*w_u32 as usize, *h_u32 as usize);
        if w_usize == 0 || h_usize == 0 {
            self.key = Some(key);
            return (true, uniform);
        }
        let (w, h) = (i64::from(*w_u32), i64::from(*h_u32));
        let w_pow2 = w_usize.is_power_of_two();
        let h_pow2 = h_usize.is_power_of_two();
        let w_mask = w_usize.wrapping_sub(1);
        let h_mask = h_usize.wrapping_sub(1);
        let wrap_x = |cx: i64| -> usize {
            if w_pow2 {
                (cx as usize) & w_mask
            } else {
                cx.rem_euclid(w) as usize
            }
        };
        let wrap_z = |cz: i64| -> usize {
            if h_pow2 {
                (cz as usize) & h_mask
            } else {
                cz.rem_euclid(h) as usize
            }
        };
        let (cell_x, cell_z, radius) = (key.cell_x, key.cell_z, key.radius);
        let bottom = uniform.offset[1];
        let uv = input.uv;
        if merged {
            self.vertices = merged_mesh(input.texture, &key, uv, 0);
            self.key = Some(key);
            return (true, uniform);
        }
        for (dx_i32, dz_i32) in self::cells(radius) {
            let (cx, cz) = (cell_x + i64::from(dx_i32), cell_z + i64::from(dz_i32));
            let ux = wrap_x(cx);
            let uz = wrap_z(cz);
            let row = uz * w_usize;
            if !cells[row + ux] {
                continue;
            }
            let x0 = dx_i32 as f32 * 12.0;
            let z0 = dz_i32 as f32 * 12.0;
            let (x1, z1) = (x0 + 12.0, z0 + 12.0);
            // The face's normal is for shader packs (`gl_Normal`); the game's clouds shade by
            // `shade`.
            let mut quad = |p: [[f32; 3]; 4], shade: u32, normal: [i8; 4]| {
                for v in p {
                    // Overlay 4: clouds (unlit, faded by the cloud fog end).
                    self.vertices.push(crate::mesher::Vertex {
                        normal,
                        pos: v,
                        uv,
                        layer: 4,
                        color: u32::MAX,
                        light: shade,

                        glint_uv: [0.0, 0.0],
                    });
                }
            };
            if input.fast {
                for p in flat_cell(x0, z0, 0.0) {
                    quad(p, 0, [0; 4]);
                }
                continue;
            }
            let uz_prev = if uz == 0 { h_usize - 1 } else { uz - 1 };
            let uz_next = if uz + 1 == h_usize { 0 } else { uz + 1 };
            let ux_prev = if ux == 0 { w_usize - 1 } else { ux - 1 };
            let ux_next = if ux + 1 == w_usize { 0 } else { ux + 1 };
            let mask = face_mask(
                dx_i32,
                dz_i32,
                bottom,
                [
                    !cells[uz_prev * w_usize + ux],
                    !cells[uz_next * w_usize + ux],
                    !cells[row + ux_prev],
                    !cells[row + ux_next],
                ],
            );
            for (direction, inside) in faces(mask) {
                let (p, shade, n) = face_corners([x0, z0, x1, z1], direction);
                if inside {
                    quad([p[3], p[2], p[1], p[0]], shade, n.map(|c| -c));
                } else {
                    quad(p, shade, n);
                }
            }
        }
        self.key = Some(key);
        (true, uniform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_mesh_tracks_geometry_but_not_subcell_motion_or_color() {
        let texture = (8, 8, (0..64).map(|i| i % 3 != 0).collect());
        let mut input = Input {
            texture: &texture,
            uv: [0.5; 2],
            camera: glam::DVec3::new(1.0, 100.0, 1.0),
            time: 0,
            partial_tick: 0.0,
            range: 2,
            fast: false,
            color: [1.0; 4],
        };
        let mut mesh = Mesh::default();
        assert!(mesh.prepare(&input).0);
        let vertices = bytemuck::cast_slice::<_, u8>(&mesh.vertices).to_vec();
        let pointer = mesh.vertices.as_ptr();
        for tick in 0..100 {
            input.time = tick;
            input.partial_tick = 0.5;
            input.camera.x = 2.0;
            input.camera.y = 101.0;
            input.color = [0.8, 0.7, 0.6, 0.5];
            let (rebuilt, uniform) = mesh.prepare(&input);
            assert!(!rebuilt);
            assert_eq!(mesh.vertices.as_ptr(), pointer);
            assert_eq!(bytemuck::cast_slice::<_, u8>(&mesh.vertices), vertices);
            assert_eq!(uniform.offset[1], (192.33 - input.camera.y) as f32);
            assert_eq!(
                uniform.colors[1],
                [0.8 * 0.7, 0.7 * 0.7, 0.6 * 0.7, 0.5].map(|v| (v * 255.0) as u8 as f32 / 255.0)
            );
            for color in uniform.colors {
                assert_eq!(color[3], 127.0 / 255.0);
            }
        }
        for (x, y, z, range, fast) in [
            (13.0, 101.0, 1.0, 2, false),
            (13.0, 101.0, -5.0, 2, false),
            (13.0, 192.33, -5.0, 2, false),
            (13.0, 196.34, -5.0, 2, false),
            (13.0, 196.34, -5.0, 3, false),
            (13.0, 196.34, -5.0, 3, true),
        ] {
            input.camera = glam::DVec3::new(x, y, z);
            input.range = range;
            input.fast = fast;
            assert!(mesh.prepare(&input).0);
            let mut fresh = Mesh::default();
            fresh.prepare(&input);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&mesh.vertices),
                bytemuck::cast_slice::<_, u8>(&fresh.vertices)
            );
            assert!(!mesh.prepare(&input).0);
        }
        // Drift alone crosses a cell, even with a stationary camera.
        input.time += 400;
        assert!(mesh.prepare(&input).0);
        // Resource reload constructs a new renderer and cache, including empty packs.
        let mut reloaded = Mesh::default();
        let empty = (1, 1, vec![false]);
        input.texture = &empty;
        assert!(reloaded.prepare(&input).0);
        assert!(reloaded.vertices.is_empty());
        assert!(!reloaded.prepare(&input).0);
    }

    /// Every quad of a mesh as its 12x12 (or 12x4) pieces: plane, side, shade and place.
    fn pieces(mesh: &Mesh) -> Vec<([i32; 3], [i32; 3], u32)> {
        let mut out = Vec::new();
        for q in mesh.vertices.chunks(4) {
            let p = [0, 1, 2, 3].map(|i| q[i].pos.map(|v| v as i32));
            let (a, b, c) = (0, 1, 2);
            let e = |i: usize, j: usize| [0, 1, 2].map(|k| p[j][k] - p[i][k]);
            let (u, v) = (e(a, b), e(b, c));
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
            .map(i32::signum);
            let low = [0, 1, 2].map(|k| p.iter().map(|p| p[k]).min().unwrap());
            let high = [0, 1, 2].map(|k| p.iter().map(|p| p[k]).max().unwrap());
            for x in (low[0]..high[0].max(low[0] + 1)).step_by(12) {
                for z in (low[2]..high[2].max(low[2] + 1)).step_by(12) {
                    out.push(([x, low[1], z], n, q[0].light));
                }
            }
        }
        out.sort_unstable();
        out
    }
    #[test]
    fn merged_clouds_cover_exactly_the_same_faces() {
        let texture = (
            16,
            16,
            (0..256).map(|i| (i * 7 + i / 16) % 5 != 0).collect(),
        );
        for (y, fast) in [(80.0, false), (194.0, false), (250.0, false), (80.0, true)] {
            let input = Input {
                texture: &texture,
                uv: [0.5; 2],
                camera: glam::DVec3::new(30.0, y, -50.0),
                time: 50,
                partial_tick: 0.0,
                range: 12,
                fast,
                color: [1.0; 4],
            };
            let (mut cells, mut merged) = (Mesh::default(), Mesh::default());
            cells.prepare(&input);
            assert!(merged.prepare_with(&input, true).0);
            assert!(merged.vertices.len() < cells.vertices.len());
            assert_eq!(pieces(&merged), pieces(&cells));
            // Changing the kind of mesh rebuilds it.
            assert!(merged.prepare(&input).0);
        }
    }
    #[test]
    fn settings_and_packed_alpha_gate_clouds() {
        for mode in ["false", "fast", "true"] {
            assert_eq!(visible(mode, 1.0), mode != "false");
            assert!(!visible(mode, 0.0));
            assert!(!visible(mode, 0.5 / 255.0));
        }
        assert!(visible("fast", 1.0 / 255.0));
    }

    #[test]
    fn fast_cells_are_flat_at_the_bottom_and_visible_from_both_sides() {
        for bottom in [-10.0, 0.0, 10.0] {
            let [down, up] = flat_cell(-3.0, 7.0, bottom);
            assert_eq!(
                down,
                [
                    [9.0, bottom, 7.0],
                    [9.0, bottom, 19.0],
                    [-3.0, bottom, 19.0],
                    [-3.0, bottom, 7.0],
                ]
            );
            assert_eq!(up, [down[3], down[2], down[1], down[0]]);
            for (quad, sign) in [(down, -1.0), (up, 1.0)] {
                let [a, b, c] = [quad[0], quad[1], quad[2]].map(glam::Vec3::from_array);
                assert!((b - a).cross(c - a).y * sign > 0.0);
            }
        }
    }

    #[test]
    fn cells_are_nearest_first_and_unique() {
        let cells: Vec<_> = cells(2).collect();
        assert_eq!(cells[0], (0, 0));
        assert_eq!(cells.len(), 13);
        assert!(
            cells
                .windows(2)
                .all(|w| w[0].0.abs() + w[0].1.abs() <= w[1].0.abs() + w[1].1.abs())
        );
        assert_eq!(
            cells.iter().collect::<std::collections::HashSet<_>>().len(),
            cells.len()
        );
    }
    #[test]
    fn only_camera_facing_exterior_faces() {
        assert_eq!(face_mask(2, 2, 10.0, [true; 4]), 1 | 4 | 16);
        assert_eq!(face_mask(-2, -2, -5.0, [true; 4]), 2 | 8 | 32);
        assert_eq!(face_mask(2, 2, 0.0, [false; 4]), 3);
    }
    #[test]
    fn cloud_distance_sets_the_radius() {
        assert_eq!(radius_cells(2), 3);
        assert_eq!(radius_cells(12), 16);
        assert_eq!(radius_cells(128), 171);
    }
    #[test]
    fn connected_cells_have_no_exterior_walls() {
        assert_eq!(face_mask(2, 2, 10.0, [false; 4]), 1);
    }
    #[test]
    fn nearby_cells_keep_inward_faces_for_camera_inside_clouds() {
        assert_eq!(face_mask(0, 0, 0.0, [false; 4]), 3 | (63 << 6));
    }

    #[test]
    fn non_power_of_two_cloud_textures_wrap_cleanly_across_negative_coords() {
        let texture = (6, 5, (0..30).map(|i| (i * 7 + 3) % 4 != 0).collect());
        let input = Input {
            texture: &texture,
            uv: [0.25, 0.75],
            camera: glam::DVec3::new(-43.5, 194.0, -71.25),
            time: 123,
            partial_tick: 0.5,
            range: 3,
            fast: false,
            color: [1.0; 4],
        };
        let mut mesh = Mesh::default();
        assert!(mesh.prepare(&input).0);
        assert!(!mesh.vertices.is_empty());
        assert_eq!(mesh.vertices.len() % 4, 0);
    }

    /// A mesh built ahead holds, for every camera it serves, each face its own mesh would,
    /// in the same place.
    #[test]
    fn meshes_built_ahead_hold_the_faces_of_every_camera_they_serve() {
        let texture = (
            64,
            64,
            (0..4096u32)
                .map(|i| i.wrapping_mul(2654435761) >> 30 != 0)
                .collect(),
        );
        let input = |x: f64| Input {
            texture: &texture,
            uv: [0.0; 2],
            camera: glam::DVec3::new(x, 70.0, 5.0),
            time: 0,
            partial_tick: 0.0,
            range: 8,
            fast: false,
            color: [1.0; 4],
        };
        // Unit faces, each by its lowest corner in twelfths of a block and its shade.
        let units = |mesh: &Mesh, uniform: &Uniform| {
            let mut out = std::collections::HashSet::new();
            for q in mesh.vertices.as_chunks::<4>().0 {
                let at = |v: usize, a: usize| (q[v].pos[a] + uniform.offset[a]).round() as i32;
                let span = |a: usize| {
                    let all = [0, 1, 2, 3].map(|v| at(v, a));
                    (*all.iter().min().unwrap(), *all.iter().max().unwrap())
                };
                let (x, y, z) = (span(0), span(1), span(2));
                let wide =
                    |s: (i32, i32)| (0..((s.1 - s.0) / 12).max(1)).map(move |i| s.0 + i * 12);
                // Its winding, which tells the two sides apart.
                let side = {
                    let p = [0, 1, 2].map(|v| glam::Vec3::from(q[v].pos));
                    let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
                    (n.x as i32, n.y as i32, n.z as i32)
                };
                for ux in wide(x) {
                    for uz in wide(z) {
                        out.insert((ux, y, uz, side, q[0].light));
                    }
                }
            }
            out
        };
        let mut ahead = Mesh::default();
        ahead.prepare_ahead(&input(3.0));
        for x in [3.0, 14.0, 27.0, 40.0, 51.0, -9.0, -40.0] {
            // A mesh of its own centre alone: not the next one a worker may have built.
            ahead.building = None;
            let mut own = Mesh::default();
            let (_, own_uniform) = own.prepare_with(&input(x), true);
            let (rebuilt, uniform) = ahead.prepare_ahead(&input(x));
            assert!(!rebuilt, "{x}");
            let (own, ahead) = (units(&own, &own_uniform), units(&ahead, &uniform));
            assert!(!own.is_empty() && own.is_subset(&ahead), "{x}");
        }
    }

    /// Every quad with a corner in view is drawn, and little of what is behind the camera.
    #[test]
    fn only_clouds_in_view_are_drawn() {
        let texture = (
            64,
            64,
            (0..64 * 64u32)
                .map(|i| i.wrapping_mul(2_654_435_761) >> 30 != 0)
                .collect(),
        );
        let input = Input {
            texture: &texture,
            uv: [0.0; 2],
            camera: glam::DVec3::new(3.0, 70.0, 5.0),
            time: 0,
            partial_tick: 0.0,
            range: 128,
            fast: false,
            color: [1.0; 4],
        };
        let mut mesh = Mesh::default();
        let (_, uniform) = mesh.prepare_ahead(&input);
        let quads = mesh.vertices.as_chunks::<4>().0;
        assert_eq!(
            mesh.tiles.iter().map(|t| t.quads.len()).sum::<usize>(),
            quads.len()
        );
        let offset = glam::Vec3::new(uniform.offset[0], uniform.offset[1], uniform.offset[2]);
        let projection = glam::Mat4::perspective_infinite_reverse_rh(1.2, 4.0 / 3.0, 0.05);
        for (pitch, most) in [(0.0, 0.5), (0.6, 0.6), (-0.4, 0.3), (-1.2, 0.02)] {
            for yaw in 0..8 {
                let view = glam::Mat4::from_rotation_x(-pitch)
                    * glam::Mat4::from_rotation_y(yaw as f32 * 0.8);
                let view_proj = projection * view;
                let runs = mesh.visible_quads(&view_proj);
                let drawn = |i: usize| runs.iter().any(|r| r.contains(&(i as u32)));
                for (i, q) in quads.iter().enumerate() {
                    let seen = q.iter().any(|v| {
                        let c = view_proj * (glam::Vec3::from(v.pos) + offset).extend(1.0);
                        c.w > 0.0 && c.x.abs() <= c.w && c.y.abs() <= c.w
                    });
                    assert!(!seen || drawn(i), "{pitch} {yaw} {i}");
                }
                let share = runs.iter().map(|r| r.len()).sum::<usize>() as f32 / quads.len() as f32;
                assert!(share <= most, "{pitch} {yaw}: {share}");
            }
        }
    }
}
