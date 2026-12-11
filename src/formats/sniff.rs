//! Image type detection, by extension (cheap, for listing) and by magic
//! bytes (authoritative, for serving).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageKind {
    Jpeg,
    Png,
    Webp,
    Gif,
    Bmp,
    /// Recognised so they can be reported, but not served: the app's image
    /// decoder (Flutter on Android) cannot display them.
    Avif,
    Jxl,
}

impl ImageKind {
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::Avif | Self::Jxl)
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Bmp => "image/bmp",
            Self::Avif => "image/avif",
            Self::Jxl => "image/jxl",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Avif => "avif",
            Self::Jxl => "jxl",
        }
    }

    /// Guess from a file name's extension (case-insensitive).
    pub fn from_name(name: &str) -> Option<Self> {
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" => Self::Jpeg,
            "png" => Self::Png,
            "webp" => Self::Webp,
            "gif" => Self::Gif,
            "bmp" => Self::Bmp,
            "avif" => Self::Avif,
            "jxl" => Self::Jxl,
            _ => return None,
        })
    }

    /// Identify from the first bytes of the content.
    pub fn sniff(b: &[u8]) -> Option<Self> {
        Some(if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Self::Jpeg
        } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            Self::Png
        } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
            Self::Webp
        } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
            Self::Gif
        } else if b.starts_with(b"BM") && b.len() >= 14 {
            Self::Bmp
        } else if b.len() >= 12 && &b[4..8] == b"ftyp" && matches!(&b[8..12], b"avif" | b"avis") {
            Self::Avif
        } else if b.starts_with(&[0xFF, 0x0A]) || b.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
            Self::Jxl
        } else {
            return None;
        })
    }
}

/// Entries to ignore entirely: hidden files/folders and macOS resource forks.
pub fn is_junk(path: &str) -> bool {
    path.split('/')
        .any(|c| c.starts_with('.') || c == "__MACOSX")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_name() {
        assert_eq!(ImageKind::from_name("a/B.JPEG"), Some(ImageKind::Jpeg));
        assert_eq!(ImageKind::from_name("x.webp"), Some(ImageKind::Webp));
        assert_eq!(ImageKind::from_name("x.avif"), Some(ImageKind::Avif));
        assert_eq!(ImageKind::from_name("ComicInfo.xml"), None);
        assert_eq!(ImageKind::from_name("noext"), None);
    }

    #[test]
    fn sniff_magic() {
        assert_eq!(
            ImageKind::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageKind::Jpeg)
        );
        assert_eq!(
            ImageKind::sniff(b"\x89PNG\r\n\x1a\n...."),
            Some(ImageKind::Png)
        );
        assert_eq!(
            ImageKind::sniff(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageKind::Webp)
        );
        assert_eq!(ImageKind::sniff(b"GIF89a..."), Some(ImageKind::Gif));
        assert_eq!(
            ImageKind::sniff(b"BM\0\0\0\0\0\0\0\0\0\0\0\0"),
            Some(ImageKind::Bmp)
        );
        assert_eq!(
            ImageKind::sniff(b"\0\0\0\x1cftypavif"),
            Some(ImageKind::Avif)
        );
        assert_eq!(ImageKind::sniff(&[0xFF, 0x0A, 0, 0]), Some(ImageKind::Jxl));
        assert_eq!(ImageKind::sniff(b"PK\x03\x04"), None);
        assert_eq!(ImageKind::sniff(b""), None);
    }

    #[test]
    fn support_and_mime() {
        assert!(ImageKind::Webp.is_supported());
        assert!(!ImageKind::Avif.is_supported());
        assert_eq!(ImageKind::Jpeg.mime(), "image/jpeg");
        assert_eq!(ImageKind::Jpeg.ext(), "jpg");
    }

    #[test]
    fn junk() {
        assert!(is_junk("__MACOSX/._001.jpg"));
        assert!(is_junk(".DS_Store"));
        assert!(is_junk("ch1/.hidden.jpg"));
        assert!(!is_junk("ch1/001.jpg"));
        assert!(!is_junk("a.b/001.jpg"));
    }
}
