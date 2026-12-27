//! The device's pipeline cache: every pipeline is made through it, and it is
//! written to the app's cache folder once no new pipeline has come for a while.
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long after the last pipeline the cache is written.
const QUIET: Duration = Duration::from_secs(3);

struct Current {
    device: wgpu::Device,
    cache: wgpu::PipelineCache,
    path: PathBuf,
    /// The size last read or written; a cache only grows.
    known: usize,
    last_used: Option<Instant>,
}
static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

fn current() -> std::sync::MutexGuard<'static, Option<Current>> {
    CURRENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The feature a device needs for it. Desktop drivers keep their own cache.
pub(crate) fn feature(adapter: wgpu::Features) -> wgpu::Features {
    if cfg!(target_os = "android") {
        adapter & wgpu::Features::PIPELINE_CACHE
    } else {
        wgpu::Features::empty()
    }
}

/// Reads the cache kept for this adapter and driver, for the pipelines of `device`.
#[cfg(target_os = "android")]
pub(crate) fn open(device: &wgpu::Device, info: &wgpu::AdapterInfo) {
    // The launcher's device was the last one: the game's starts from what it compiled.
    let last = current().take();
    if let Some(last) = last.filter(|last| last.last_used.is_some())
        && let Err(error) =
            horizon_hdr::pipeline_cache::save(&last.cache, &last.path, last.known)
    {
        log::warn!("Horizon renderer: pipeline cache not kept: {error}");
    }
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return;
    }
    let (Some(folder), Some(name)) = (
        crate::android_runtime::cache_dir(),
        wgpu::util::pipeline_cache_key(info),
    ) else {
        return;
    };
    let path = folder.join("pipelines").join(format!("{name}.bin"));
    let (cache, known) = horizon_hdr::pipeline_cache::open(device, &path);
    log::info!("Horizon renderer: pipeline cache of {known} bytes");
    *current() = Some(Current {
        device: device.clone(),
        cache,
        path,
        known,
        last_used: None,
    });
}

/// The cache for a pipeline about to be made on `device`.
pub(crate) fn of(device: &wgpu::Device) -> Option<wgpu::PipelineCache> {
    let mut current = current();
    let current = current.as_mut().filter(|c| c.device == *device)?;
    current.last_used = Some(Instant::now());
    Some(current.cache.clone())
}

/// Called each frame, and with `now` when the app may be about to end.
pub(crate) fn save(now: bool) {
    let mut guard = current();
    let Some(current) = guard.as_mut() else {
        return;
    };
    if !current
        .last_used
        .is_some_and(|used| now || used.elapsed() >= QUIET)
    {
        return;
    }
    current.last_used = None;
    let (cache, path, known) = (current.cache.clone(), current.path.clone(), current.known);
    drop(guard);
    let written = std::thread::Builder::new()
        .name("pipeline-cache".into())
        .spawn(move || match horizon_hdr::pipeline_cache::save(&cache, &path, known) {
            Ok(size) => {
                if size != known {
                    log::info!("Horizon renderer: kept a pipeline cache of {size} bytes");
                }
                if let Some(current) = self::current().as_mut().filter(|c| c.cache == cache) {
                    current.known = size;
                }
            }
            Err(error) => log::warn!("Horizon renderer: pipeline cache not kept: {error}"),
        });
    if let Err(error) = written {
        log::warn!("Horizon renderer: pipeline cache not kept: {error}");
    }
}
