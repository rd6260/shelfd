//! Tiny fixture files generated on the fly.
#![allow(dead_code)]

use std::io::{Cursor, Write};
use std::path::Path;

use image::{ImageFormat, Rgb, RgbImage};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

/// A `w`×`h` image whose colour encodes `seed`, so pages are distinguishable.
fn img(w: u32, h: u32, seed: u8) -> RgbImage {
    RgbImage::from_pixel(w, h, Rgb([seed, 255 - seed, seed / 2]))
}

pub fn png(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img(w, h, seed)
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

pub fn jpeg(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img(w, h, seed)
        .write_to(&mut out, ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

/// Write a zip at `path`. Names ending in `/` become directory entries.
/// Images are stored, everything else deflated (as real CBZ tools do).
pub fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, data) in entries {
        if name.ends_with('/') {
            zip.add_directory(*name, SimpleFileOptions::default())
                .unwrap();
            continue;
        }
        let method = if name.ends_with(".xml") || name.ends_with(".txt") {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        zip.start_file(
            *name,
            SimpleFileOptions::default().compression_method(method),
        )
        .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

pub fn comic_info(fields: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0" encoding="utf-8"?><ComicInfo>{fields}</ComicInfo>"#).into_bytes()
}
