//! Two-screen handhelds (Anbernic RG DS): the activity's window is the bottom
//! touch screen, and a `Presentation` hands over the top screen's surface.
//!
//! The renderer draws the world on the top one and the HUD vertices from
//! `HudBatch::bottom_at` on the bottom one. Without a top surface nothing changes.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static BACK: AtomicBool = AtomicBool::new(false);
static NINTENDO_FACE: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// A renderer is presenting on both screens.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}
pub(crate) fn set_active(active: bool) {
    if ACTIVE.swap(active, Ordering::AcqRel) != active {
        log::info!("Horizon dual screen: {}", if active { "on" } else { "off" });
    }
}
/// Counts the top surfaces Android handed over or took back; 0 before the first.
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}
/// Back pressed while the top window had the focus.
pub fn press_back() {
    BACK.store(true, Ordering::Release);
}
pub fn take_back() -> bool {
    BACK.swap(false, Ordering::AcqRel)
}
/// The face buttons sit as on a Nintendo pad: X on top, Y on the left.
pub fn set_nintendo_face(on: bool) {
    NINTENDO_FACE.store(on, Ordering::Release);
}
pub fn nintendo_face() -> bool {
    NINTENDO_FACE.load(Ordering::Acquire)
}
/// On the RG DS itself. Its pad and its two 640x480 screens are fixed, so the on-screen
/// buttons and the resolution and shape of the picture are not settings there.
pub fn console() -> bool {
    nintendo_face() || active()
}
/// Key codes by what the button does: X opens the inventory (`North`) wherever
/// it sits, so on a Nintendo face X and Y trade places.
pub fn face_code(code: u32) -> u32 {
    face_code_for(nintendo_face(), code)
}
fn face_code_for(nintendo: bool, code: u32) -> u32 {
    match code {
        99 if nintendo => 100,
        100 if nintendo => 99,
        _ => code,
    }
}
/// The axes `gamepad_event` reads, in the order the top window sends them.
pub const AXES: [u32; 10] = [0, 1, 11, 14, 15, 16, 17, 18, 22, 23];

#[cfg(target_os = "android")]
pub(crate) use window::window;
#[cfg(target_os = "android")]
pub use window::{NativeWindow, set_window};

#[cfg(target_os = "android")]
mod window {
    use super::{GENERATION, Ordering};
    use wgpu::rwh;

    /// The top screen's window. Counted by Android: it stays valid (if abandoned)
    /// after the surface behind it is destroyed.
    #[derive(Clone)]
    pub struct NativeWindow {
        pub window: ndk::native_window::NativeWindow,
        pub size: [u32; 2],
    }
    impl rwh::HasWindowHandle for NativeWindow {
        fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
            self.window.window_handle()
        }
    }
    impl rwh::HasDisplayHandle for NativeWindow {
        fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
            Ok(rwh::DisplayHandle::android())
        }
    }

    static WINDOW: std::sync::Mutex<Option<NativeWindow>> = std::sync::Mutex::new(None);
    /// The top screen's window, or `None` when Android takes it back.
    pub fn set_window(window: Option<NativeWindow>) {
        *WINDOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = window;
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
    pub(crate) fn window() -> Option<NativeWindow> {
        WINDOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Where things sit on the bottom screen while playing, in GUI pixels.
pub mod panel {
    /// The vanilla hotbar and bars, enlarged: 3 screen pixels per GUI pixel at scale 2.
    pub const BARS_SCALE: f32 = 1.5;
    /// Space above the bars' top row (armour), in GUI pixels from the bottom.
    pub const BARS_HEIGHT: f32 = 74.0;
    /// The inventory window.
    pub const INVENTORY: Rect = [3.0, 0.0, 176.0, 166.0];
    /// The paper around the 128-pixel map.
    pub const FRAME: f32 = 3.0;
    pub const BUTTONS: usize = 5;

    pub type Rect = [f32; 4];

    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Hit {
        Hotbar(usize),
        Inventory,
        Map,
        /// A button, by its place in `button_rects`.
        Button(usize),
    }
    fn inside([x, y, w, h]: Rect, p: [f32; 2]) -> bool {
        p[0] >= x && p[0] < x + w && p[1] >= y && p[1] < y + h
    }
    /// The map with its frame, against the right edge.
    pub fn map_rect(width: f32) -> Rect {
        let side = 128.0 + 2.0 * FRAME;
        [width - 4.0 - side, 1.0, side, side]
    }
    /// A row under the map.
    pub fn button_rects(width: f32) -> [Rect; BUTTONS] {
        let [x, y, _, h] = map_rect(width);
        std::array::from_fn(|i| [x + 27.0 * i as f32, y + h + 2.0, 26.0, 28.0])
    }
    pub fn hit([w, h]: [f32; 2], p: [f32; 2]) -> Option<Hit> {
        if inside(INVENTORY, p) {
            return Some(Hit::Inventory);
        }
        let vanilla = [
            w / 2.0 + (p[0] - w / 2.0) / BARS_SCALE,
            h + (p[1] - h) / BARS_SCALE,
        ];
        if let Some(slot) = crate::touch::hotbar_slot(w, h, vanilla) {
            return Some(Hit::Hotbar(slot));
        }
        if inside(map_rect(w), p) {
            return Some(Hit::Map);
        }
        button_rects(w)
            .into_iter()
            .position(|rect| inside(rect, p))
            .map(Hit::Button)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        const SIZE: [f32; 2] = [320.0, 240.0];
        #[test]
        fn enlarged_hotbar_slots_are_30_gui_pixels_wide() {
            // 9 slots of 30 centred on 320: the first starts at 25.
            assert_eq!(hit(SIZE, [26.0, 230.0]), Some(Hit::Hotbar(0)));
            assert_eq!(hit(SIZE, [56.0, 210.0]), Some(Hit::Hotbar(1)));
            assert_eq!(hit(SIZE, [294.0, 238.0]), Some(Hit::Hotbar(8)));
            assert_eq!(hit(SIZE, [10.0, 230.0]), None);
            assert_eq!(hit(SIZE, [160.0, 190.0]), None);
        }
        #[test]
        fn nothing_overlaps_and_buttons_fit_a_finger() {
            let map = map_rect(SIZE[0]);
            assert_eq!(hit(SIZE, [90.0, 150.0]), Some(Hit::Inventory));
            assert_eq!(hit(SIZE, [250.0, 60.0]), Some(Hit::Map));
            assert!(INVENTORY[0] + INVENTORY[2] <= map[0]);
            assert!(INVENTORY[1] + INVENTORY[3] <= SIZE[1] - BARS_HEIGHT);
            for (i, r) in button_rects(SIZE[0]).iter().enumerate() {
                assert!(r[0] >= map[0] && r[0] + r[2] <= SIZE[0]);
                assert!(r[1] >= map[1] + map[3] && r[1] + r[3] <= SIZE[1] - BARS_HEIGHT);
                // 48 dp at the bottom screen's 160 dpi, 2 pixels per GUI pixel.
                assert!(r[2] * 2.0 >= 48.0 && r[3] * 2.0 >= 48.0);
                let centre = [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0];
                assert_eq!(hit(SIZE, centre), Some(Hit::Button(i)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x_and_y_trade_places_only_on_a_nintendo_face() {
        assert_eq!(face_code_for(true, 99), 100);
        assert_eq!(face_code_for(true, 100), 99);
        assert_eq!(face_code_for(true, 96), 96);
        assert_eq!(face_code_for(false, 99), 99);
    }
    #[test]
    fn back_is_taken_once() {
        press_back();
        assert!(take_back());
        assert!(!take_back());
    }
}
