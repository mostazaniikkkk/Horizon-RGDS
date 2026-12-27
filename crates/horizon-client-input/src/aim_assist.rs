//! A light aim assist for the controller, for worlds played alone: the view turns slower over an
//! enemy, and follows a little of its movement while the player is already on it. It never turns
//! toward an enemy the crosshair is not on, and it never acts with the sticks at rest.

/// How much the controller's aim is helped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AimAssist {
    #[default]
    Off,
    Light,
    Medium,
}
impl AimAssist {
    pub const ALL: [AimAssist; 3] = [AimAssist::Off, AimAssist::Light, AimAssist::Medium];
    pub fn name(self) -> &'static str {
        match self {
            AimAssist::Off => "off",
            AimAssist::Light => "light",
            AimAssist::Medium => "medium",
        }
    }
    pub fn parse(name: &str) -> Self {
        match name {
            "light" => AimAssist::Light,
            "medium" => AimAssist::Medium,
            _ => AimAssist::Off,
        }
    }
    /// How far outside an enemy's box the help starts, in degrees.
    pub fn margin(self) -> f32 {
        match self {
            AimAssist::Off => 0.0,
            AimAssist::Light => 1.5,
            AimAssist::Medium => 2.5,
        }
    }
    /// The part of the turn taken away on the enemy.
    fn friction(self) -> f32 {
        match self {
            AimAssist::Off => 0.0,
            AimAssist::Light => 0.3,
            AimAssist::Medium => 0.45,
        }
    }
    /// The part of the enemy's movement across the view that is followed.
    fn follow(self) -> f32 {
        match self {
            AimAssist::Off => 0.0,
            AimAssist::Light => 0.25,
            AimAssist::Medium => 0.4,
        }
    }
}
/// The fastest the view follows, in degrees a second.
const FOLLOW_SPEED: f32 = 45.0;

/// An enemy as the eye sees it, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sight {
    /// The view angles that point at its middle.
    pub bearing: [f32; 2],
    /// How far the crosshair is outside its box; 0 on it.
    pub outside: f32,
}

/// The shortest way around, in degrees.
fn wrap(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// A box `width` wide and `height` tall standing at `feet`, seen from `eye` with the view at
/// `yaw` and `pitch`. `None` right above or below it, where its yaw means nothing.
pub fn sight(
    eye: [f64; 3],
    yaw: f32,
    pitch: f32,
    feet: [f64; 3],
    width: f64,
    height: f64,
) -> Option<Sight> {
    let (x, z) = (feet[0] - eye[0], feet[2] - eye[2]);
    let flat = x.hypot(z);
    if flat < 0.3 {
        return None;
    }
    let pitch_to = |y: f64| -(y - eye[1]).atan2(flat).to_degrees() as f32;
    let bearing = [
        (-x).atan2(z).to_degrees() as f32,
        pitch_to(feet[1] + height / 2.0),
    ];
    let half = (width / 2.0).atan2(flat).to_degrees() as f32;
    let sideways = (wrap(bearing[0] - yaw).abs() - half).max(0.0);
    // Pitch grows downward: the head has the smaller one.
    let (top, bottom) = (pitch_to(feet[1] + height), pitch_to(feet[1]));
    let upright = (top - pitch).max(pitch - bottom).max(0.0);
    Some(Sight {
        bearing,
        outside: sideways.hypot(upright),
    })
}

/// The turn (yaw, pitch in degrees) after the help, for a frame of `seconds`. `previous` is the
/// enemy's bearing in the last frame, or `None` when it was not the one aimed at or its movement
/// should not be followed; `moving` whether a stick is tilted.
pub fn assist(
    level: AimAssist,
    turn: [f32; 2],
    sight: Sight,
    previous: Option<[f32; 2]>,
    moving: bool,
    seconds: f32,
) -> [f32; 2] {
    if level == AimAssist::Off || !moving || sight.outside >= level.margin() {
        return turn;
    }
    let strength = 1.0 - sight.outside / level.margin();
    let mut out = turn.map(|t| t * (1.0 - level.friction() * strength));
    if let Some(previous) = previous {
        let most = FOLLOW_SPEED * seconds;
        for axis in 0..2 {
            let drift = wrap(sight.bearing[axis] - previous[axis]);
            // The player turning the other way wins.
            if turn[axis] * drift >= 0.0 {
                out[axis] += (drift * level.follow() * strength).clamp(-most, most);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ahead(yaw: f32, pitch: f32) -> Sight {
        // Ten blocks south, eyes at the middle of the box.
        sight([0.0, 1.0, 0.0], yaw, pitch, [0.0, 0.0, 10.0], 0.6, 2.0).unwrap()
    }

    #[test]
    fn a_box_is_seen_where_the_view_vector_points() {
        assert_eq!(ahead(0.0, 0.0).outside, 0.0);
        assert!(ahead(0.0, 0.0).bearing[0].abs() < 1e-4);
        // Yaw 90 looks west (-x), a positive pitch down.
        let west = sight([0.0; 3], 90.0, 0.0, [-10.0, -5.0, 0.0], 0.6, 2.0).unwrap();
        assert!((west.bearing[0] - 90.0).abs() < 1e-4 && west.bearing[1] > 0.0);
        // The half width is 1.7 degrees, the half height 5.7.
        assert!((ahead(3.0, 0.0).outside - 1.28).abs() < 0.01);
        assert!((ahead(360.0 - 3.0, 0.0).outside - 1.28).abs() < 0.01);
        assert!((ahead(0.0, 7.0).outside - 1.29).abs() < 0.01);
        assert_eq!(ahead(0.0, 5.0).outside, 0.0);
        assert!(sight([0.0; 3], 0.0, 90.0, [0.0, -3.0, 0.1], 0.6, 2.0).is_none());
    }

    #[test]
    fn the_view_slows_on_an_enemy_and_nowhere_else() {
        let turn = [2.0, -1.0];
        let on = |level, yaw| assist(level, turn, ahead(yaw, 0.0), None, true, 0.03);
        assert_eq!(on(AimAssist::Off, 0.0), turn);
        assert_eq!(on(AimAssist::Light, 20.0), turn);
        assert_eq!(on(AimAssist::Light, 0.0), [1.4, -0.7]);
        assert_eq!(on(AimAssist::Medium, 0.0), [1.1, -0.55]);
        // Near its edge the help fades in.
        let edge = on(AimAssist::Light, 2.5)[0];
        assert!(edge > 1.4 && edge < 2.0);
    }

    #[test]
    fn it_never_turns_by_itself_nor_against_the_player() {
        let mut moved = ahead(0.0, 0.0);
        moved.bearing[0] = 1.0;
        let from = Some([0.0, moved.bearing[1]]);
        let help = |turn, moving, sight| assist(AimAssist::Medium, turn, sight, from, moving, 0.1);
        // Sticks at rest.
        assert_eq!(help([0.0; 2], false, moved), [0.0; 2]);
        // Walking: part of the enemy's degree is followed.
        assert!((help([0.0; 2], true, moved)[0] - 0.4).abs() < 1e-5);
        // Turning away from its movement: only the friction.
        assert!((help([-1.0, 0.0], true, moved)[0] + 0.55).abs() < 1e-5);
        // Not on it: nothing.
        let off = Sight {
            outside: 3.0,
            ..moved
        };
        assert_eq!(help([0.0; 2], true, off), [0.0; 2]);
    }

    #[test]
    fn a_jump_of_the_enemy_is_not_followed_at_once() {
        let mut far = ahead(0.0, 0.0);
        far.bearing[0] = -170.0;
        let from = Some([170.0, far.bearing[1]]);
        // Twenty degrees the short way, over 180.
        let turn = assist(AimAssist::Medium, [0.0; 2], far, from, true, 0.03);
        assert!((turn[0] - 45.0 * 0.03).abs() < 1e-5);
    }

    #[test]
    fn names_round_trip() {
        for level in AimAssist::ALL {
            assert_eq!(AimAssist::parse(level.name()), level);
        }
        assert_eq!(AimAssist::parse("strong"), AimAssist::Off);
    }
}
