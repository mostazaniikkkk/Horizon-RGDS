//! The bottom screen of a two-screen handheld (`horizon_client::dual_screen`). While
//! playing: the inventory, open and usable as the player moves; the map in hand, the
//! minimap where cheats are allowed, or else the chat; buttons; and the enlarged
//! hotbar and bars. With a screen open, that screen. The top screen only shows.
use super::*;
use horizon_client::{
    dual_screen::panel::{BUTTONS, FRAME, Hit, INVENTORY, button_rects, hit, map_rect},
    hud::MINIMAP_SPRITE,
};
use winit::event::{Touch, TouchPhase};

/// Blocks per map pixel; tapping the map steps through them.
const MAP_ZOOMS: [f32; 3] = [1.0, 2.0, 0.5];
const MAP_INTERVAL: Duration = Duration::from_millis(66);
/// The panel is composed at most about 30 times a second.
const PANEL_INTERVAL: Duration = Duration::from_millis(32);
/// Composing it takes the RG DS about 5 ms, so it leaves the world's slower frames alone:
/// untouched, it waits for a frame quicker than `ROOMY`, though never past `PANEL_WAIT`.
const PANEL_WAIT: Duration = Duration::from_millis(100);
const ROOMY: Duration = Duration::from_millis(24);
/// Holding a slot this long takes half its stack.
const HOLD: Duration = Duration::from_millis(400);
/// A finger that moved this far (screen pixels) is dragging.
const DRAG: f64 = 24.0;
const SHEET_SLIDE: Duration = Duration::from_millis(140);
const CHAT_LINES: usize = 6;
/// Where the cursor rests with no finger down: on the player's picture, which then
/// faces out, and on no slot.
const IDLE: (f32, f32) = (INVENTORY[0] + 50.5, INVENTORY[1] + 43.0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Inventory,
    Chat,
    Camera,
    Debug,
    Menu,
}
impl Action {
    const ALL: [Self; BUTTONS] = [
        Self::Inventory,
        Self::Chat,
        Self::Camera,
        Self::Debug,
        Self::Menu,
    ];
    /// An item's picture, or a word.
    fn face(self, spanish: bool) -> std::result::Result<&'static str, &'static str> {
        match self {
            Self::Inventory => Ok("minecraft:chest"),
            Self::Chat => Ok("minecraft:writable_book"),
            Self::Camera => Ok("minecraft:spyglass"),
            Self::Debug => Err("F3"),
            Self::Menu => Err(if spanish { "Menú" } else { "Menu" }),
        }
    }
    /// The vanilla mapping it presses.
    fn mapping(self) -> Option<&'static str> {
        match self {
            Self::Inventory => Some("key.inventory"),
            Self::Chat => Some("key.chat"),
            Self::Camera => Some("key.togglePerspective"),
            Self::Debug | Self::Menu => None,
        }
    }
}
/// What the paper beside the inventory shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paper {
    /// The filled map in either hand.
    Held(i32),
    /// Only with cheats allowed: it tells what a survival player must find out.
    Minimap,
    Chat,
}
/// A finger on the slots.
#[derive(Clone, Copy)]
struct Hold {
    finger: u64,
    from: [f64; 2],
    at: Instant,
    /// Its press took a stack into an empty hand.
    lifted: bool,
    moved: bool,
    /// Half was taken: its press already ended.
    split: bool,
}
#[derive(Default)]
pub(super) struct Panel {
    /// The button a finger holds down.
    held: Option<(u64, Action)>,
    hold: Option<Hold>,
    zoom: usize,
    map_at: Option<Instant>,
    drawn_at: Option<Instant>,
    /// The hotbar slot it shows selected.
    slot: usize,
    /// The game ticked in this frame.
    pub(super) ticked: bool,
    /// When the F3 sheet was pulled down.
    sheet_at: Option<Instant>,
    /// Set while the inventory window is drawn or pressed on the panel.
    pub(super) docked: bool,
}

impl Game<'_> {
    /// The panel shows: playing, with no screen open.
    pub(super) fn dual_panel(&self) -> bool {
        horizon_client::dual_screen::active() && self.player.is_some() && !self.pad_in_menu()
    }
    /// Whether the panel is due another frame.
    pub(super) fn dual_panel_due(&mut self) -> bool {
        let last = Duration::from_secs_f32((self.frame_ticks / 20.0).max(0.0));
        let panel = &self.pad.panel;
        let touched = panel.held.is_some() || panel.hold.is_some()
            || panel.sheet_at.is_some_and(|at| at.elapsed() < SHEET_SLIDE * 2)
            || panel.slot != self.selected;
        // The map recomposed in this frame: the panel takes the next one.
        let map = panel.map_at.is_some_and(|at| at.elapsed() < ROOMY / 2);
        let due = panel.drawn_at.is_none_or(|at| {
            let since = at.elapsed();
            since >= PANEL_INTERVAL
                && (touched || since >= PANEL_WAIT || (last < ROOMY && !map && !panel.ticked))
        });
        if due {
            self.pad.panel.slot = self.selected;
            self.pad.panel.drawn_at = Some(Instant::now());
        }
        due
    }
    /// The filled map in either hand.
    fn dual_held_map(&self) -> Option<i32> {
        [self.stack_in(self.selected), self.offhand.as_ref()]
            .into_iter()
            .flatten()
            .find_map(maps::map_id)
    }
    fn dual_paper(&self) -> Paper {
        match self.dual_held_map() {
            Some(id) => Paper::Held(id),
            None if self.gamemaster() => Paper::Minimap,
            None => Paper::Chat,
        }
    }
    /// The minimap's scale while the bottom screen shows it.
    pub(super) fn dual_map(&self) -> Option<f32> {
        (self.dual_panel()
            && !self.ui.hide_gui
            && !self.debug
            && self.dual_paper() == Paper::Minimap)
            .then(|| MAP_ZOOMS[self.pad.panel.zoom])
    }
    /// Whether the minimap's image is due (it recomposes on the CPU).
    pub(super) fn dual_map_due(&mut self) -> bool {
        if !horizon_client::dual_screen::active() {
            return true;
        }
        let due = self
            .pad
            .panel
            .map_at
            .is_none_or(|at| at.elapsed() >= MAP_INTERVAL);
        if due {
            self.pad.panel.map_at = Some(Instant::now());
        }
        due
    }
    /// The bottom screen has no world behind its menus.
    pub(super) fn draw_dual_backdrop(&self, batch: &mut HudBatch) {
        let (atlas, w, h) = (&self.gui.atlas, batch.width, batch.height);
        batch.fill(atlas, 0.0, 0.0, w, h, rgba(38, 36, 40, 255));
        // The old menus' dirt: 32 pixels a tile and darkened.
        let shade = rgba(96, 96, 96, 255);
        horizon_client::ui::tiled(batch, atlas, "block/dirt", 0.0, 0.0, w, h, 32.0, shade);
    }
    /// The map and the buttons; the bars and the inventory are drawn after.
    pub(super) fn draw_dual_panel(&mut self, batch: &mut HudBatch) {
        let [x, y, side, _] = map_rect(batch.width);
        let (x, y, inner) = (x + FRAME, y + FRAME, side - 2.0 * FRAME);
        if let Some(r) = self.gui.atlas.sprites.get("map/map_background").copied() {
            batch.rect_uv(x - FRAME, y - FRAME, side, side, r, u32::MAX);
        }
        match self.dual_paper() {
            Paper::Held(id) => {
                let mut out = Vec::new();
                self.map_vertices(id, false, glam::Mat4::IDENTITY, 0, &mut out);
                for q in out.as_chunks::<4>().0 {
                    batch.quad(
                        q.map(|v| [x + v.pos[0], y + v.pos[1]]),
                        q.map(|v| v.uv),
                        u32::MAX,
                    );
                }
            }
            Paper::Minimap => self.draw_dual_minimap(batch, [x, y, inner, inner]),
            Paper::Chat => self.draw_dual_log(batch, [x, y, inner, inner]),
        }
        if self.gamemaster() {
            self.draw_dual_position(batch, [x, y, inner, inner]);
        }
        let atlas = &self.gui.atlas;
        let spanish = self.settings.language.starts_with("es");
        for ([x, y, w, h], action) in button_rects(batch.width).into_iter().zip(Action::ALL) {
            let held = self.pad.panel.held.is_some_and(|(_, a)| a == action);
            horizon_client::ui::nine_slice(
                batch,
                atlas,
                if held {
                    "gui/sprites/widget/button_highlighted"
                } else {
                    "gui/sprites/widget/button"
                },
                x,
                y,
                w,
                h,
                u32::MAX,
            );
            match action.face(spanish) {
                Ok(item) => self.draw_item(
                    batch,
                    &ItemStack::new(item, 1),
                    x + (w - 16.0) / 2.0,
                    y + (h - 16.0) / 2.0,
                ),
                Err(word) => {
                    let tw = HudBatch::text_width(atlas, word);
                    batch.text(
                        atlas,
                        word,
                        (x + (w - tw + 1.0) / 2.0).floor(),
                        y + (h - 8.0) / 2.0,
                        u32::MAX,
                        true,
                    );
                }
            }
        }
    }
    fn draw_dual_minimap(&self, batch: &mut HudBatch, [x, y, w, h]: [f32; 4]) {
        let atlas = &self.gui.atlas;
        batch.fill(atlas, x, y, w, h, rgba(12, 12, 14, 255));
        if let Some(r) = atlas.sprites.get(MINIMAP_SPRITE).copied()
            && self.minimap_ready()
        {
            batch.rect_uv(x, y, w, h, r, u32::MAX);
        }
        if let Some(r) = atlas.sprites.get("map/decorations/player").copied() {
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            // North is up; the sprite's arrow points down its texture.
            let (s, c) = self.yaw.to_radians().sin_cos();
            let p = |dx: f32, dy: f32| [cx + dx * c - dy * s, cy + dx * s + dy * c];
            let half = 6.0;
            batch.quad(
                [
                    p(-half, half),
                    p(half, half),
                    p(half, -half),
                    p(-half, -half),
                ],
                [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
                u32::MAX,
            );
        }
    }
    fn draw_dual_position(&self, batch: &mut HudBatch, [x, y, w, _]: [f32; 4]) {
        let atlas = &self.gui.atlas;
        if let Some(p) = &self.player
            && !self.reduced_debug_info()
        {
            let at = format!(
                "{} {} {}",
                p.position.x.floor(),
                p.position.y.floor(),
                p.position.z.floor()
            );
            batch.fill(atlas, x, y, w, 11.0, rgba(0, 0, 0, 120));
            let tw = HudBatch::text_width(atlas, &at);
            let tx = (x + (w - tw) / 2.0).floor();
            batch.text(atlas, &at, tx, y + 2.0, u32::MAX, true);
        }
    }
    /// The chat log in the map's place: the newest lines, which stay.
    fn draw_dual_log(&self, batch: &mut HudBatch, [x, y, w, h]: [f32; 4]) {
        let atlas = &self.gui.atlas;
        batch.fill(atlas, x, y, w, h, rgba(24, 22, 27, 255));
        batch.fill(atlas, x, y, w, 11.0, rgba(60, 57, 66, 255));
        let title = "Chat";
        let tw = HudBatch::text_width(atlas, title);
        let tx = (x + (w - tw) / 2.0).floor();
        batch.text(atlas, title, tx, y + 2.0, u32::MAX, true);
        let (top, mut bottom) = (y + 12.0, y + h - 1.0);
        for text in self.ui.chat.log() {
            for line in atlas.font.split(text, w - 4.0).into_iter().rev() {
                if bottom - 9.0 < top {
                    return;
                }
                bottom -= 9.0;
                batch.text_styled(atlas, &line, x + 2.0, bottom, u32::MAX, true);
            }
        }
    }
    /// The newest chat over the map's foot, wrapped to it and fading as in vanilla.
    pub(super) fn draw_dual_chat(&self, batch: &mut HudBatch) {
        if self.dual_paper() == Paper::Chat {
            return;
        }
        let atlas = &self.gui.atlas;
        let [x, y, side, _] = map_rect(batch.width);
        let (x, width) = (x + FRAME, side - 2.0 * FRAME);
        let mut bottom = y + side - FRAME;
        let mut left = CHAT_LINES;
        for (text, alpha) in self.ui.chat.fading(self.ticks) {
            for line in atlas.font.split(text, width - 4.0).into_iter().rev() {
                if left == 0 {
                    return;
                }
                left -= 1;
                bottom -= 9.0;
                let fade = |a: f32| (a * alpha) as u8;
                batch.fill(atlas, x, bottom, width, 9.0, rgba(0, 0, 0, fade(150.0)));
                let white = rgba(255, 255, 255, fade(255.0));
                batch.text_styled(atlas, &line, x + 2.0, bottom + 1.0, white, true);
            }
        }
    }
    /// Run `f` as if the inventory screen were open in its place on the panel: the
    /// world keeps running and the pad keeps playing.
    fn docked<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let screen = std::mem::replace(&mut self.screen, Screen::Inventory);
        self.pad.panel.docked = true;
        let out = f(self);
        self.pad.panel.docked = false;
        self.screen = screen;
        out
    }
    pub(super) fn draw_docked_inventory(&mut self, batch: &mut HudBatch) {
        if !self.spectator() {
            self.docked(|game| game.draw_inventory(batch));
        }
    }
    /// What the hand or the crafting grid holds goes back, as closing the
    /// inventory does: before another menu can open, or the hands are used.
    pub(super) fn settle_docked(&mut self) {
        if self.dual_panel()
            && (self.carried.is_some() || self.craft_grid.iter().any(Option::is_some))
        {
            self.pad.panel.hold = None;
            self.close_container();
        }
    }
    /// Run `draw` in the map's area: overlays that hang from the right edge.
    pub(super) fn over_dual_map(
        &mut self,
        batch: &mut HudBatch,
        draw: impl FnOnce(&mut Self, &mut HudBatch),
    ) {
        let full = [batch.width, batch.height];
        let map = map_rect(full[0]);
        batch.width = map[0] + map[2];
        batch.height = map[1] + map[3];
        draw(self, batch);
        [batch.width, batch.height] = full;
    }
    /// The debug overlay: on two screens a sheet that slides down over the panel, and
    /// nothing over an open screen.
    pub(super) fn dual_debug(
        &mut self,
        batch: &mut HudBatch,
        draw: impl FnOnce(&Self, &mut HudBatch),
    ) {
        if !horizon_client::dual_screen::active() {
            return draw(self, batch);
        }
        if !self.dual_panel() || batch.bottom_kept {
            return;
        }
        if !self.debug {
            self.pad.panel.sheet_at = None;
            return draw(self, batch);
        }
        let at = *self.pad.panel.sheet_at.get_or_insert_with(Instant::now);
        let start = batch.vertices.len();
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        batch.fill(atlas, 0.0, 0.0, w, h, rgba(24, 22, 27, 255));
        batch.fill(atlas, 0.0, h - 13.0, w, 13.0, rgba(60, 57, 66, 255));
        let hint = if self.settings.language.starts_with("es") {
            "Toca para cerrar"
        } else {
            "Tap to close"
        };
        draw(self, batch);
        let tw = HudBatch::text_width(atlas, hint);
        let tx = ((w - tw) / 2.0).floor();
        batch.text(atlas, hint, tx, h - 10.0, u32::MAX, true);
        let open = (at.elapsed().as_secs_f32() / SHEET_SLIDE.as_secs_f32()).min(1.0);
        let lift = h * (1.0 - open) * (1.0 - open);
        batch.raise_since(start, lift.round());
    }

    /// A finger on the bottom screen.
    pub(super) fn dual_touch(
        &mut self,
        touch: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) -> Result<()> {
        self.pad.panel.drawn_at = None;
        let ended = matches!(touch.phase, TouchPhase::Ended | TouchPhase::Cancelled);
        if ended
            && let Some((_, action)) = self
                .pad
                .panel
                .held
                .take_if(|(finger, _)| *finger == touch.id)
        {
            // Releases always land, whatever opened in between.
            if let Some(mapping) = action.mapping() {
                self.pad_action(mapping, false)?;
            }
            return Ok(());
        }
        if self.pad_in_menu() {
            self.dual_menu_touch(touch, events, id);
            return Ok(());
        }
        if self.player.is_none() || self.ui.hide_gui {
            return Ok(());
        }
        let Some(batch) = self.gui_scale() else {
            return Ok(());
        };
        let point = [
            touch.location.x as f32 / batch.scale,
            touch.location.y as f32 / batch.scale,
        ];
        let on = hit([batch.width, batch.height], point);
        let slots = self.pad.panel.hold.is_some_and(|h| h.finger == touch.id);
        if touch.phase != TouchPhase::Started {
            if slots {
                self.dual_point(on, point);
                self.docked(|game| game.slot_touch(touch));
            }
            return Ok(());
        }
        if self.debug {
            self.debug = false;
            self.audio.play_button_click();
            return Ok(());
        }
        let inventory = !self.spectator();
        match on {
            // A stack in hand goes into the hotbar slot; else the slot is selected.
            Some(Hit::Hotbar(_)) if inventory && self.carried.is_some() => {
                self.dual_point(on, point);
                self.docked(|game| game.slot_touch(touch));
            }
            Some(Hit::Inventory) if inventory => {
                self.dual_point(on, point);
                self.docked(|game| game.slot_touch(touch));
            }
            Some(Hit::Hotbar(slot)) => self.selected = slot,
            Some(Hit::Map) if self.dual_paper() == Paper::Minimap => {
                self.pad.panel.zoom = (self.pad.panel.zoom + 1) % MAP_ZOOMS.len();
                self.pad.panel.map_at = None;
                self.audio.play_button_click();
            }
            Some(Hit::Map) if self.dual_paper() == Paper::Chat => {
                self.dual_press(touch.id, Action::Chat)?;
            }
            Some(Hit::Button(i)) => self.dual_press(touch.id, Action::ALL[i])?,
            Some(Hit::Map | Hit::Inventory) | None => {}
        }
        Ok(())
    }
    /// A finger presses a button.
    fn dual_press(&mut self, finger: u64, action: Action) -> Result<()> {
        self.audio.play_button_click();
        self.pad.panel.held = Some((finger, action));
        match action {
            Action::Debug => self.debug = true,
            Action::Menu => self.pad_back()?,
            _ => {
                if let Some(mapping) = action.mapping() {
                    self.pad_action(mapping, true)?;
                }
            }
        }
        if action == Action::Chat && self.screen == Screen::Chat {
            self.android_show_keyboard();
        }
        Ok(())
    }
    /// The cursor under the finger; the enlarged hotbar stands for the window's own.
    fn dual_point(&mut self, on: Option<Hit>, point: [f32; 2]) {
        self.cursor = match on {
            Some(Hit::Hotbar(slot)) => {
                let (x, y) = self.docked(|game| game.slot_position(slot));
                (INVENTORY[0] + x + 8.0, INVENTORY[1] + y + 8.0)
            }
            _ => (point[0], point[1]),
        };
    }
    /// One edge of a mouse button on the open slots, as `handle_window_event` gives it.
    fn slot_button(&mut self, right: bool, down: bool) {
        match (self.screen, down) {
            (Screen::Creative, true) => self.click_creative(right),
            (Screen::Creative, false) => {
                self.creative_screen.release();
                self.inventory_mouse_release(right);
            }
            (_, true) => {
                self.inventory_press(right);
                if let Some(key) = self.container {
                    self.container_changed(key);
                }
            }
            (_, false) => {
                self.inventory_mouse_release(right);
                self.station_release();
                self.recipe_book_release();
            }
        }
    }
    /// A finger on the slots, the cursor already under it. A tap clicks; dragging a
    /// stack puts it where the finger lets go; dragging with a stack in hand spreads it.
    fn slot_touch(&mut self, touch: &Touch) {
        let at = [touch.location.x, touch.location.y];
        match touch.phase {
            TouchPhase::Started => {
                if self.pad.panel.hold.is_some() {
                    return;
                }
                let empty = self.carried.is_none();
                self.slot_button(false, true);
                self.pad.panel.hold = Some(Hold {
                    finger: touch.id,
                    from: at,
                    at: Instant::now(),
                    lifted: empty && self.carried.is_some(),
                    moved: false,
                    split: false,
                });
            }
            TouchPhase::Moved => {
                if let Some(hold) = &mut self.pad.panel.hold
                    && hold.finger == touch.id
                {
                    hold.moved |= (at[0] - hold.from[0]).hypot(at[1] - hold.from[1]) > DRAG;
                    self.inventory_drag_move();
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(hold) = self.pad.panel.hold.take_if(|hold| hold.finger == touch.id) else {
                    return;
                };
                if !hold.split {
                    self.slot_button(false, false);
                }
                if hold.lifted
                    && hold.moved
                    && touch.phase == TouchPhase::Ended
                    && self.carried.is_some()
                {
                    self.slot_button(false, true);
                    self.slot_button(false, false);
                }
                if self.pad.panel.docked && self.carried.is_none() {
                    self.cursor = IDLE;
                }
            }
        }
    }
    /// Holding a slot still puts its stack back and takes half, as a right click.
    fn slot_hold(&mut self) {
        let due = self
            .pad
            .panel
            .hold
            .is_some_and(|h| h.lifted && !h.moved && !h.split && h.at.elapsed() >= HOLD);
        let docked = self.dual_panel();
        if !due || !(docked || matches!(self.screen, Screen::Inventory | Screen::Creative)) {
            return;
        }
        if let Some(hold) = &mut self.pad.panel.hold {
            hold.split = true;
        }
        let split = |game: &mut Self| {
            game.slot_button(false, false);
            // The result slot and the creative list take nothing back.
            let own = game.inventory_target().0.is_some_and(|s| {
                s != 200 && s != 302 && s < horizon_client::creative::Creative::DISPLAY
            });
            if own && game.carried.as_ref().is_some_and(|c| c.count > 1) {
                game.slot_button(false, true);
                game.slot_button(false, false);
                if game.carried.is_none() {
                    game.slot_button(true, true);
                    game.slot_button(true, false);
                }
            }
        };
        if docked {
            self.docked(split);
        } else {
            split(self);
        }
        self.pad.panel.drawn_at = None;
    }
    fn dual_menu_touch(
        &mut self,
        touch: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) {
        if !matches!(self.screen, Screen::Inventory | Screen::Creative)
            || self.dialog_open()
            || self.server_packs.prompt.is_some()
            || self.link_prompt.is_some()
        {
            self.pad.panel.hold = None;
            self.android_menu_touch(touch, events, id);
            return;
        }
        self.handle_window_event(
            events,
            id,
            WindowEvent::CursorMoved {
                device_id: touch.device_id,
                position: touch.location,
            },
        );
        self.slot_touch(touch);
        if touch.phase == TouchPhase::Ended
            && let Some(b) = self.gui_scale()
            && crate::platform::field_at([
                touch.location.x as f32 / b.scale,
                touch.location.y as f32 / b.scale,
            ])
        {
            self.android_show_keyboard();
        }
    }
    /// Each frame: a held slot, and Back while the top window had the focus (it never
    /// reaches winit).
    pub(super) fn dual_frame(&mut self) {
        self.slot_hold();
        if !horizon_client::dual_screen::take_back() {
            return;
        }
        crate::platform::hide();
        if let Err(error) = self.pad_back() {
            log::warn!("Android Back: {error}");
        }
    }
}
