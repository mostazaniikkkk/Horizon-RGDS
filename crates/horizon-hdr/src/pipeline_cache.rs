//! The compiled shaders kept between runs. Android's Vulkan drivers leave this to
//! the application: without it a Mali-G52 compiles for about nine seconds on every
//! start, long enough for the system to call the game unresponsive.
use std::hash::Hasher as _;
use std::io::Write as _;
use std::path::Path;

/// A file starts with the sum of its data: a torn or altered one is not read.
const SUM: usize = 8;
/// Pipelines of older versions are never dropped from a cache, so a file this large starts over.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

fn sum(data: &[u8]) -> [u8; SUM] {
    #[expect(deprecated, reason = "a fixed algorithm: the sum is kept in a file")]
    let mut hasher = std::hash::SipHasher::new();
    hasher.write(data);
    hasher.finish().to_le_bytes()
}

fn read(path: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let file = std::fs::read(path).ok()?;
    let (head, data) = file.split_at_checked(SUM)?;
    (head == sum(data)).then(|| data.to_vec())
}

fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = path.with_extension("partial");
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(&sum(data))?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(partial, path)
}

/// The cache kept in `path`, or an empty one. `device` needs `PIPELINE_CACHE`.
/// The second value is the size of what was read.
pub fn open(device: &wgpu::Device, path: &Path) -> (wgpu::PipelineCache, usize) {
    let data = read(path);
    // Safety: the data is what `save` got from wgpu, unaltered by its sum; wgpu itself
    // refuses data of another adapter or driver, and then starts empty.
    let cache = unsafe {
        device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("Horizon pipeline cache"),
            data: data.as_deref(),
            fallback: true,
        })
    };
    (cache, data.map_or(0, |data| data.len()))
}

/// Writes `cache` to `path` unless it still has `known` bytes; the size it has now.
pub fn save(cache: &wgpu::PipelineCache, path: &Path, known: usize) -> std::io::Result<usize> {
    match cache.get_data() {
        Some(data) if data.len() != known => write(path, &data).map(|()| data.len()),
        _ => Ok(known),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_back_and_a_damaged_one_is_not() {
        let folder = std::env::temp_dir().join(format!("horizon-pipelines-{}", std::process::id()));
        let path = folder.join("cache.bin");
        assert!(read(&path).is_none());
        write(&path, b"pipelines").unwrap();
        assert_eq!(read(&path).as_deref(), Some(&b"pipelines"[..]));
        write(&path, b"more pipelines").unwrap();
        assert_eq!(read(&path).as_deref(), Some(&b"more pipelines"[..]));
        let mut file = std::fs::read(&path).unwrap();
        file[SUM] ^= 1;
        std::fs::write(&path, &file).unwrap();
        assert!(read(&path).is_none());
        std::fs::write(&path, &file[..SUM - 1]).unwrap();
        assert!(read(&path).is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
