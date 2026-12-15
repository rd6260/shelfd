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

/// Like [`write_zip`] but every entry is deflated.
pub fn write_zip_deflated(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

/// A JPEG whose size marker sits after ~130 KB of padding segments, beyond
/// the header bytes read for page sizes.
pub fn jpeg_with_big_header(w: u32, h: u32) -> Vec<u8> {
    let base = jpeg(w, h, 1);
    let mut out = base[..2].to_vec(); // SOI
    for _ in 0..2 {
        let payload = vec![0u8; 65_000];
        out.extend_from_slice(&[0xFF, 0xEF]); // APP15: ignored by decoders
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&base[2..]);
    out
}

/// Write an EPUB at `path`: the `mimetype` entry (stored, first), a
/// `container.xml` pointing at `OEBPS/content.opf`, then `entries`.
pub fn write_epub(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    )
    .unwrap();
    for (name, data) in entries {
        zip.start_file(*name, deflated).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

/// An XHTML document with `body` inside.
pub fn xhtml(body: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>t</title><link rel="stylesheet" href="../style.css"/></head><body>{body}</body></html>"#
    )
    .into_bytes()
}

/// The images inside [`write_sample_epub`]'s book.
pub struct SampleEpub {
    pub cover: Vec<u8>,
    pub figure: Vec<u8>,
}

/// An EPUB 3 book: a cover page, two chapters and a non-linear notes
/// section, with a nav TOC, Calibre series metadata and two images.
pub fn write_sample_epub(path: &Path) -> SampleEpub {
    let cover = png(60, 90, 3);
    let figure = jpeg(40, 30, 7);
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="id">urn:uuid:1</dc:identifier>
    <dc:title>The Test Book</dc:title>
    <dc:creator>Ann Author</dc:creator>
    <dc:description>A book &amp; its tests.</dc:description>
    <meta name="calibre:series" content="Test Series"/>
    <meta name="calibre:series_index" content="2"/>
  </metadata>
  <manifest>
    <item id="nav" href="Text/nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="notes" href="Text/notes.xhtml" media-type="application/xhtml+xml"/>
    <item id="cover-img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="fig" href="Images/fig%201.jpg" media-type="image/jpeg"/>
    <item id="css" href="style.css" media-type="text/css"/>
  </manifest>
  <spine>
    <itemref idref="cover"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="notes" linear="no"/>
  </spine>
</package>"#;
    let nav = xhtml(
        r#"<nav epub:type="toc"><ol>
          <li><a href="ch1.xhtml">Chapter One</a></li>
          <li><a href="ch2.xhtml#start">Chapter Two</a>
            <ol><li><a href="ch2.xhtml#b">Part B</a></li></ol></li>
        </ol></nav>"#,
    );
    let cover_page = xhtml(r#"<div><img src="../Images/cover.png" alt="Cover"/></div>"#);
    let ch1 = xhtml(
        r#"<h1>Chapter One</h1>
           <p>It was a <em>dark</em> night.<a href="notes.xhtml#n1"><sup>1</sup></a></p>
           <p><img src="../Images/fig%201.jpg" alt="A figure"/></p>"#,
    );
    let ch2 = xhtml(r#"<h1 id="start">Chapter Two</h1><p>Text.</p><p id="b">Part B begins.</p>"#);
    let notes = xhtml(r#"<p id="n1">1. A note.</p>"#);
    write_epub(
        path,
        &[
            ("OEBPS/content.opf", opf),
            ("OEBPS/Text/nav.xhtml", &nav),
            ("OEBPS/Text/cover.xhtml", &cover_page),
            ("OEBPS/Text/ch1.xhtml", &ch1),
            ("OEBPS/Text/ch2.xhtml", &ch2),
            ("OEBPS/Text/notes.xhtml", &notes),
            ("OEBPS/Images/cover.png", &cover),
            ("OEBPS/Images/fig 1.jpg", &figure),
            ("OEBPS/style.css", b"p { margin: 0 }"),
        ],
    );
    SampleEpub { cover, figure }
}
