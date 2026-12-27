//! Distant mobs are posed a few times a second instead of every frame, as open-world games do:
//! between poses the last geometry is drawn again, moved to where the mob is now. Only drawing
//! changes; the mob keeps ticking, and its hitbox and its position are always the current ones.
use super::{Game, Vertex};
use horizon_client::mobs::{Mob, Species};
use std::collections::HashMap;

/// Ticks between two poses of a mob past the distance, and past twice the distance.
const FAR: f64 = 2.0;
const FARTHER: f64 = 4.0;
/// Views drawn without a mob before its geometry is dropped: a split screen draws several a frame.
const UNSEEN: u64 = 8;

/// What a kept pose holds for: the step of the mob's own clock, and its light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    interval: u8,
    step: i64,
    light: u32,
}

struct Kept {
    pose: Pose,
    /// The mob's position from the camera when it was posed.
    offset: glam::DVec3,
    vertices: Vec<Vertex>,
    seen: u64,
}

#[derive(Default)]
pub(super) struct DistantMobs {
    kept: HashMap<u32, Kept>,
    view: u64,
    reused: usize,
}

impl DistantMobs {
    pub(super) fn begin_frame(&mut self) {
        self.view += 1;
        self.reused = 0;
        let view = self.view;
        self.kept.retain(|_, k| view - k.seen <= UNSEEN);
    }
    /// How many mobs the last view drew without posing them.
    pub(super) fn reused(&self) -> usize {
        self.reused
    }
    /// Draws the mob's last pose at `offset` from the camera, if it still holds.
    pub(super) fn reuse(
        &mut self,
        id: u32,
        pose: Pose,
        offset: glam::DVec3,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let Some(kept) = self.kept.get_mut(&id).filter(|k| k.pose == pose) else {
            return false;
        };
        kept.seen = self.view;
        self.reused += 1;
        let moved = (offset - kept.offset).as_vec3();
        out.extend(kept.vertices.iter().map(|v| Vertex {
            pos: (glam::Vec3::from_array(v.pos) + moved).to_array(),
            ..*v
        }));
        true
    }
    pub(super) fn keep(&mut self, id: u32, pose: Pose, offset: glam::DVec3, drawn: &[Vertex]) {
        let seen = self.view;
        let kept = self.kept.entry(id).or_insert_with(|| Kept {
            pose,
            offset,
            vertices: Vec::new(),
            seen,
        });
        kept.pose = pose;
        kept.offset = offset;
        kept.seen = seen;
        kept.vertices.clear();
        kept.vertices.extend_from_slice(drawn);
    }
}

/// The pose of mob `id` at `time` (in ticks), `distance` blocks away; `None` while it is near
/// enough to be posed every frame. A mob larger than a block (`edge`, its box's mean edge) counts
/// as nearer: it looks as large as a small one closer by. Mobs take turns, so that a herd is not
/// posed all at once.
fn pose_at(
    id: u32,
    distance: f64,
    edge: f64,
    detail_distance: u32,
    time: f64,
    light: u32,
) -> Option<Pose> {
    let near = f64::from(detail_distance) * edge.max(1.0);
    if detail_distance == 0 || distance <= near {
        return None;
    }
    let interval = if distance <= near * 2.0 { FAR } else { FARTHER };
    Some(Pose {
        interval: interval as u8,
        step: ((time + f64::from(id % 4)) / interval).floor() as i64,
        light,
    })
}

/// The mob's position from the camera, between its ticks (`render::base_transform`).
pub(super) fn mob_offset(mob: &Mob, camera: glam::DVec3, alpha: f64) -> glam::DVec3 {
    let at = |p: horizon_core::geometry::Vec3| glam::DVec3::new(p.x, p.y, p.z);
    at(mob.previous).lerp(at(mob.position), alpha) - camera
}

impl Game<'_> {
    /// The pose a distant mob may keep; `None` when it has to be posed this frame. What the
    /// player must see at once is never held back: a mob hurt, dying or about to explode.
    pub(super) fn distant_pose(
        &self,
        mob: &Mob,
        distance: f64,
        edge: f64,
        alpha: f64,
        light: u32,
    ) -> Option<Pose> {
        if mob.hurt_time > 0
            || mob.death_time > 0
            || (mob.species() == Species::Creeper
                && horizon_client::mobs::render::creeper_swelling(mob, alpha as f32) > 0.0)
        {
            return None;
        }
        pose_at(
            mob.id,
            distance,
            edge,
            self.settings.horizon.mob_detail_distance,
            self.world.game_time as f64 + alpha,
            light,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(x: f32) -> Vertex {
        Vertex {
            pos: [x, 1.0, 2.0],
            uv: [0.25, 0.5],
            layer: 7,
            color: 0xFFFF_FFFF,
            light: 240,
            normal: [0, 127, 0, -127],
            glint_uv: [0.0; 2],
        }
    }

    #[test]
    fn only_mobs_past_the_distance_skip_poses() {
        assert_eq!(pose_at(1, 100.0, 1.0, 0, 0.0, 0), None);
        assert_eq!(pose_at(1, 16.0, 1.0, 16, 0.0, 0), None);
        assert_eq!(pose_at(1, 17.0, 0.5, 16, 0.0, 0).unwrap().interval, 2);
        assert_eq!(pose_at(1, 33.0, 0.5, 16, 0.0, 0).unwrap().interval, 4);
        // A ghast's four blocks look at 60 as a pig does at 15.
        assert_eq!(pose_at(1, 60.0, 4.0, 16, 0.0, 0), None);
    }

    #[test]
    fn a_far_mob_is_posed_ten_and_then_five_times_a_second() {
        // A second of 20 ticks at 30 frames.
        let poses = |distance: f64| {
            let mut steps: Vec<_> = (0..30)
                .map(|f| pose_at(4, distance, 1.0, 16, f64::from(f) * 20.0 / 30.0, 0))
                .collect();
            steps.dedup();
            steps.len()
        };
        assert_eq!(poses(20.0), 10);
        assert_eq!(poses(40.0), 5);
    }

    #[test]
    fn a_kept_pose_follows_the_mob_until_its_step_or_light_changes() {
        let pose = pose_at(1, 20.0, 1.0, 16, 0.0, 240).unwrap();
        let mut mobs = DistantMobs::default();
        mobs.begin_frame();
        let mut out = Vec::new();
        assert!(!mobs.reuse(1, pose, glam::DVec3::ZERO, &mut out));
        mobs.keep(1, pose, glam::DVec3::new(20.0, 0.0, 0.0), &[vertex(20.0)]);
        // The mob or the camera moved by half a block.
        assert!(mobs.reuse(1, pose, glam::DVec3::new(20.5, 0.0, -1.0), &mut out));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].pos, [20.5, 1.0, 1.0]);
        assert_eq!((out[0].layer, out[0].uv), (7, [0.25, 0.5]));
        assert_eq!(mobs.reused(), 1);
        let darker = Pose { light: 0, ..pose };
        let later = Pose {
            step: pose.step + 1,
            ..pose
        };
        for changed in [darker, later] {
            assert!(!mobs.reuse(1, changed, glam::DVec3::ZERO, &mut out));
        }
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn a_mob_no_longer_drawn_is_forgotten() {
        let pose = pose_at(1, 20.0, 1.0, 16, 0.0, 240).unwrap();
        let mut mobs = DistantMobs::default();
        mobs.keep(1, pose, glam::DVec3::ZERO, &[vertex(0.0)]);
        for _ in 0..=UNSEEN {
            mobs.begin_frame();
        }
        assert!(mobs.kept.is_empty());
    }
}
