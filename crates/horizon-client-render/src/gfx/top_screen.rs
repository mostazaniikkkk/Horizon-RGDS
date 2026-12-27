//! The top screen's surface on a two-screen handheld (`crate::dual_screen`).
use super::Renderer;
use crate::{dual_screen, hud::HudBatch};
use std::time::{Duration, Instant};

/// Animated item sprites move without their vertices changing.
const PANEL_REFRESH: Duration = Duration::from_millis(100);

pub(super) struct TopScreen {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// What the bottom panel shows, and since when.
    panel: Option<(u64, Instant)>,
}
pub(super) enum Acquired {
    Frame(wgpu::SurfaceTexture),
    /// The top screen has no frame to give right now: try again next frame.
    Skip,
    /// One screen only.
    None,
}
impl TopScreen {
    pub(super) fn panel_kept(&self, hash: Option<u64>, hud: &HudBatch) -> bool {
        if hud.bottom_kept {
            return true;
        }
        // Atlas patches change what unchanged vertices show (the map).
        hud.patches.is_empty()
            && self
                .panel
                .is_some_and(|(shown, at)| Some(shown) == hash && at.elapsed() < PANEL_REFRESH)
    }
    pub(super) fn panel_drawn(&mut self, hash: Option<u64>) {
        self.panel = hash.map(|h| (h, Instant::now()));
    }
}
/// A hash of the bottom screen's vertices.
pub(super) fn panel_hash(hud: &HudBatch) -> u64 {
    let start = (hud.bottom_at as usize).min(hud.vertices.len());
    let bytes: &[u8] = bytemuck::cast_slice(&hud.vertices[start..]);
    let (words, rest) = bytes.as_chunks::<8>();
    let mix = |h: u64, v: u64| (h.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    let h = words
        .iter()
        .fold(bytes.len() as u64, |h, w| mix(h, u64::from_ne_bytes(*w)));
    rest.iter().fold(h, |h, b| mix(h, u64::from(*b)))
}
pub(super) fn clear_panel(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Bottom screen clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
}
impl Renderer {
    pub(super) fn drop_top(&mut self) {
        if self.top.take().is_some() {
            dual_screen::set_active(false);
        }
        self.top_generation = 0;
    }
    fn open_top(&self, window: dual_screen::NativeWindow) -> Result<TopScreen, String> {
        let [width, height] = window.size;
        let physical = self.window.outer_size();
        let frame = [self.config.width, self.config.height];
        if [width, height] != frame || [physical.width, physical.height] != frame {
            return Err(format!(
                "the screens differ: top {width}x{height}, bottom {}x{}, frame {}x{}",
                physical.width, physical.height, frame[0], frame[1]
            ));
        }
        // wgpu keeps the window for as long as the surface lives.
        let surface = self
            .instance
            .create_surface(window)
            .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&self.adapter);
        if !caps.formats.contains(&self.config.format) {
            return Err(format!("no {:?} surface", self.config.format));
        }
        let config = self.config.clone();
        Self::configure(&self.device, &surface, &config, None, &self.device_lost)?;
        Ok(TopScreen {
            surface,
            config,
            panel: None,
        })
    }
    /// Follow the surface Android offers, then take its next frame.
    pub(super) fn acquire_top(&mut self) -> Acquired {
        if self.surface.is_none() || self.hdr.is_some() {
            self.drop_top();
            return Acquired::None;
        }
        let frame = [self.config.width, self.config.height];
        if self
            .top
            .as_ref()
            .is_some_and(|t| [t.config.width, t.config.height] != frame)
        {
            self.drop_top();
        }
        let generation = dual_screen::generation();
        if self.top_generation != generation {
            self.drop_top();
            self.top_generation = generation;
            if let Some(window) = dual_screen::window() {
                match self.open_top(window) {
                    Ok(top) => {
                        self.top = Some(top);
                        dual_screen::set_active(true);
                    }
                    Err(error) => log::warn!("Horizon dual screen: {error}"),
                }
            }
        }
        let Some(top) = &mut self.top else {
            return Acquired::None;
        };
        // The game is on this screen: always in step with it (`set_present_mode`).
        let (mode, latency) = (wgpu::PresentMode::Fifo, self.console_latency);
        if top.config.present_mode != mode || top.config.desired_maximum_frame_latency != latency {
            top.config.present_mode = mode;
            top.config.desired_maximum_frame_latency = latency;
            top.surface.configure(&self.device, &top.config);
        }
        match top.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => Acquired::Frame(f),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                Acquired::Skip
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                top.surface.configure(&self.device, &top.config);
                Acquired::Skip
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
                // Until Android hands over another surface, one screen.
                self.drop_top();
                self.top_generation = generation;
                Acquired::None
            }
        }
    }
}
