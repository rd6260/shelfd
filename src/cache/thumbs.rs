//! Cover thumbnails: generated on first request from the format's cover
//! image, then served from `cache/thumbs/`. The file name includes the
//! item's version, so a changed file gets a new thumbnail automatically.

use std::collections::HashMap;
use std::fmt;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, Limits, Rgb, RgbImage};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use super::write_atomic;
use crate::formats::{FormatError, Registry};
use crate::library::ItemSource;

pub const THUMB_WIDTH: u32 = 480;
pub const JPEG_QUALITY: u8 = 80;
/// Taller covers (webtoon strips) are cropped from the top to this ratio.
pub const MAX_HEIGHT_RATIO: u32 = 2;

#[derive(Debug)]
pub enum ThumbError {
    /// The item has no image to make a cover from.
    NoCover,
    Format(FormatError),
    Decode(String),
    Io(std::io::Error),
}

impl fmt::Display for ThumbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCover => write!(f, "no cover image"),
            Self::Format(e) => write!(f, "{e}"),
            Self::Decode(e) => write!(f, "cannot decode cover: {e}"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ThumbError {}

pub struct Thumbnails {
    dir: PathBuf,
    /// One generation per thumbnail at a time; later requests wait for it.
    inflight: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
    /// Decoding and resizing are CPU-heavy: bound how many run at once.
    workers: Semaphore,
}

impl Thumbnails {
    pub fn new(cache_dir: &Path) -> Self {
        let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            dir: cache_dir.join("thumbs"),
            inflight: Mutex::default(),
            workers: Semaphore::new(cpus),
        }
    }

    /// `thumbs/<shard>/<id>-<version>.jpg`, sharded so no folder gets huge.
    pub fn path_for(&self, item: &ItemSource) -> PathBuf {
        self.dir
            .join(format!("{:02x}", item.id & 0xff))
            .join(format!("{}-{}.jpg", item.id, item.version()))
    }

    /// The cached thumbnail for this version of the item, generating it if needed.
    pub async fn get(
        &self,
        registry: &Arc<Registry>,
        item: &ItemSource,
    ) -> Result<PathBuf, ThumbError> {
        let path = self.path_for(item);
        if path.exists() {
            return Ok(path);
        }
        let lock = self
            .inflight
            .lock()
            .unwrap()
            .entry(path.clone())
            .or_default()
            .clone();
        let guard = lock.lock().await;
        let result = if path.exists() {
            Ok(path.clone()) // generated while we waited
        } else {
            let _permit = self
                .workers
                .acquire()
                .await
                .expect("semaphore never closed");
            let (registry, item, target) = (registry.clone(), item.clone(), path.clone());
            tokio::task::spawn_blocking(move || generate(&registry, &item, &target))
                .await
                .unwrap_or_else(|e| Err(ThumbError::Decode(format!("panicked: {e}"))))
                .map(|()| path.clone())
        };
        drop(guard);
        self.inflight.lock().unwrap().remove(&path);
        result
    }
}

fn generate(registry: &Registry, item: &ItemSource, path: &Path) -> Result<(), ThumbError> {
    let format = registry
        .by_id(&item.format)
        .ok_or_else(|| ThumbError::Decode(format!("unknown format {}", item.format)))?;
    let (bytes, _) = format
        .cover(&item.path)
        .map_err(ThumbError::Format)?
        .ok_or(ThumbError::NoCover)?;
    let jpeg = make_thumbnail(&bytes)?;
    write_atomic(path, &jpeg).map_err(ThumbError::Io)?;
    remove_old_versions(path, item.id);
    Ok(())
}

/// Delete thumbnails of earlier versions of the same item.
fn remove_old_versions(current: &Path, item_id: i64) {
    let Some(dir) = current.parent() else { return };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{item_id}-");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && entry.path() != current {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Decode, crop very tall images, scale down to [`THUMB_WIDTH`] and encode
/// as JPEG. Small images are not scaled up.
pub fn make_thumbnail(bytes: &[u8]) -> Result<Vec<u8>, ThumbError> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(60_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(ThumbError::Io)?;
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| ThumbError::Decode(e.to_string()))?;

    let (w, h) = (img.width(), img.height());
    let img = if h > w * MAX_HEIGHT_RATIO {
        img.crop_imm(0, 0, w, w * MAX_HEIGHT_RATIO)
    } else {
        img
    };
    let img = if img.width() > THUMB_WIDTH {
        let height =
            (u64::from(img.height()) * u64::from(THUMB_WIDTH) / u64::from(img.width())).max(1);
        img.resize_exact(THUMB_WIDTH, height as u32, FilterType::Triangle)
    } else {
        img
    };

    let rgb = flatten_on_white(img);
    let mut out = Vec::new();
    rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))
        .map_err(|e| ThumbError::Decode(e.to_string()))?;
    Ok(out)
}

/// JPEG has no alpha: composite transparent images over white.
fn flatten_on_white(img: DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }
    let rgba = img.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend =
            |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        Rgb([blend(r), blend(g), blend(b)])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn encode(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn decode(bytes: &[u8]) -> DynamicImage {
        assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]), "not a JPEG");
        image::load_from_memory(bytes).unwrap()
    }

    #[test]
    fn scales_down_keeping_aspect() {
        let src = encode(DynamicImage::new_rgb8(1000, 1500), ImageFormat::Png);
        let t = decode(&make_thumbnail(&src).unwrap());
        assert_eq!((t.width(), t.height()), (480, 720));
    }

    #[test]
    fn small_images_are_not_upscaled() {
        let src = encode(DynamicImage::new_rgb8(200, 300), ImageFormat::Jpeg);
        let t = decode(&make_thumbnail(&src).unwrap());
        assert_eq!((t.width(), t.height()), (200, 300));
    }

    #[test]
    fn tall_strips_are_cropped_from_the_top() {
        let src = encode(DynamicImage::new_rgb8(800, 20_000), ImageFormat::Png);
        let t = decode(&make_thumbnail(&src).unwrap());
        assert_eq!((t.width(), t.height()), (480, 960));
    }

    #[test]
    fn transparency_becomes_white() {
        let img = RgbaImage::from_pixel(10, 10, Rgba([0, 0, 0, 0]));
        let src = encode(DynamicImage::ImageRgba8(img), ImageFormat::Png);
        let t = decode(&make_thumbnail(&src).unwrap()).into_rgb8();
        let p = t.get_pixel(5, 5).0;
        assert!(p.iter().all(|&c| c > 245), "{p:?}");
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(matches!(
            make_thumbnail(b"not an image"),
            Err(ThumbError::Decode(_))
        ));
        assert!(make_thumbnail(b"").is_err());
    }
}
