//! Which enemy the controller's aim assist acts on (`horizon_client::aim_assist`). Only in a world
//! played alone, with a weapon in hand, and on enemies in plain view: never through walls, on
//! invisible mobs, on peaceful ones or on players.
use super::Game;
use horizon_client::{
    aim_assist::{self, AimAssist, Sight},
    gamepad,
    mobs::{Mob, Species, Who},
};
use horizon_core::geometry::Vec3;

/// How far a melee weapon's help starts past its reach, and a ranged one's from the eye, in blocks.
const MELEE_MARGIN: f64 = 3.0;
const RANGED: f64 = 32.0;

/// The enemy aimed at in the last frame, and where it was seen.
#[derive(Default)]
pub(super) struct AimTarget(Option<(u32, [f32; 2])>);

#[derive(Clone, Copy, PartialEq)]
enum Weapon {
    Melee,
    Ranged,
}

/// Whether the mob is an enemy now: some only are once provoked.
fn enemy(mob: &Mob) -> bool {
    mob.hostile()
        && match mob.species() {
            Species::Enderman => mob.extra.flag || mob.ai.target == Some(Who::Player),
            Species::Piglin | Species::ZombifiedPiglin => {
                mob.ai.aggressive || mob.ai.target == Some(Who::Player)
            }
            _ => true,
        }
}

impl Game<'_> {
    fn assist_weapon(&self) -> Option<Weapon> {
        let item = &*self.held()?.item;
        match item {
            "minecraft:bow" | "minecraft:crossbow" => return Some(Weapon::Ranged),
            // Drawn back to be thrown.
            "minecraft:trident" if self.using.is_some() => return Some(Weapon::Ranged),
            "minecraft:trident" | "minecraft:mace" => return Some(Weapon::Melee),
            _ => {}
        }
        let tags = &self.res.items().item_tags;
        ["minecraft:swords", "minecraft:axes", "minecraft:spears"]
            .iter()
            .any(|tag| tags.get(*tag).is_some_and(|t| t.contains(item)))
            .then_some(Weapon::Melee)
    }

    /// The enemy nearest the crosshair that the assist may act on.
    fn assist_target(&self, level: AimAssist, weapon: Weapon) -> Option<(u32, Sight)> {
        let player = self.player.as_ref()?;
        let feet = self
            .previous_position
            .lerp(player.position, self.clock.camera_fraction());
        let eye = Vec3::new(
            feet.x,
            feet.y + f64::from(player.dimensions.eye_height),
            feet.z,
        );
        let range = match weapon {
            Weapon::Melee => self.entity_reach + MELEE_MARGIN,
            Weapon::Ranged => RANGED,
        };
        let alpha = self.clock.fraction();
        let held_on = self.pad.aim_target.0.map(|(id, _)| id);
        let mut best: Option<(u32, Sight)> = None;
        for mob in &self.mobs {
            if !mob.alive()
                || mob.removed
                || mob.invisible
                || horizon_client::mobs::trader::is_invisible(mob)
                || self.riding == Some(mob.id)
                // A provoked mob stays one while it is aimed at: a zombified piglin's arms
                // go down between its blows.
                || !(enemy(mob) || (mob.hostile() && held_on == Some(mob.id)))
            {
                continue;
            }
            let at = mob.previous.lerp(mob.position, alpha);
            let (width, height, _) = mob.dims();
            let middle = Vec3::new(at.x, at.y + height / 2.0, at.z);
            let away = middle.subtract(eye);
            if away.x * away.x + away.y * away.y + away.z * away.z > range * range {
                continue;
            }
            let Some(sight) = aim_assist::sight(
                [eye.x, eye.y, eye.z],
                self.yaw,
                self.pitch,
                [at.x, at.y, at.z],
                width,
                height,
            ) else {
                continue;
            };
            if sight.outside >= level.margin()
                || best.is_some_and(|(_, b)| b.outside <= sight.outside)
            {
                continue;
            }
            // In plain view: its middle or its eyes.
            let eyes = Vec3::new(at.x, at.y + mob.eye_height(), at.z);
            if self.clip_collider(eye, middle).is_some() && self.clip_collider(eye, eyes).is_some()
            {
                continue;
            }
            best = Some((mob.id, sight));
        }
        best
    }

    /// The right stick's turn (yaw, pitch in degrees) with the aim assist's help.
    pub(super) fn assist_turn(&mut self, turn: [f32; 2], seconds: f32) -> [f32; 2] {
        let settings = &self.settings.controller;
        let level = settings.aim_assist;
        let previous = self.pad.aim_target.0;
        let weapon = if level == AimAssist::Off
            // Alone: not on a server, in a world open to others or on a split screen.
            || !self.has_singleplayer_server()
            || self.is_published()
            || self.pad.feed.is_some()
            || self.spectator()
            || self.mining.is_some()
            || self.scoping()
            || !self.camera_type.first_person()
            || self.camera_mob().is_some()
        {
            None
        } else {
            self.assist_weapon()
        };
        let Some((weapon, (id, sight))) =
            weapon.and_then(|w| self.assist_target(level, w).map(|t| (w, t)))
        else {
            self.pad.aim_target.0 = None;
            return turn;
        };
        let moving = turn != [0.0; 2]
            || gamepad::radial(self.pad.state.left, settings.move_deadzone) != [0.0; 2];
        // An arrow is led by the player alone.
        let follow = previous
            .filter(|(last, _)| *last == id && weapon == Weapon::Melee)
            .map(|(_, bearing)| bearing);
        self.pad.aim_target.0 = Some((id, sight.bearing));
        aim_assist::assist(level, turn, sight, follow, moving, seconds)
    }
}
