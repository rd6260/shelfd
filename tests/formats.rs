mod common;

use std::fs;
use std::path::Path;

use common::fixtures::{comic_info, jpeg, png, write_zip};
use shelfd::formats::cbz::Cbz;
use shelfd::formats::image_dir::ImageDir;
use shelfd::formats::{
    Content, Direction, Format, FormatError, ImageKind, PagedSource, ReadingMode, Registry,
};

fn names(pages: &[shelfd::formats::PageEntry]) -> Vec<&str> {
    pages.iter().map(|p| p.name.as_str()).collect()
}

fn paged(format: &dyn Format, path: &Path) -> Box<dyn PagedSource> {
    match format.open(path).unwrap() {
        Content::Paged(src) => src,
    }
}

// ---------- detection ----------

#[test]
fn registry_detects_by_extension_and_magic() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let reg = Registry::default();

    write_zip(&d.join("a.cbz"), &[("1.png", &png(2, 2, 1))]);
    write_zip(&d.join("b.ZIP"), &[("1.png", &png(2, 2, 1))]);
    fs::write(d.join("rar.cbz"), b"Rar!\x1a\x07\x00rest").unwrap();
    fs::write(d.join("notes.txt"), b"PK\x03\x04 but a txt").unwrap();
    fs::write(d.join("tiny.cbz"), b"P").unwrap();

    assert_eq!(
        reg.detect_file(&d.join("a.cbz")).unwrap().map(|f| f.id()),
        Some("cbz")
    );
    assert_eq!(
        reg.detect_file(&d.join("b.ZIP")).unwrap().map(|f| f.id()),
        Some("cbz")
    );
    assert!(
        reg.detect_file(&d.join("rar.cbz")).unwrap().is_none(),
        "RAR in disguise"
    );
    assert!(reg.detect_file(&d.join("notes.txt")).unwrap().is_none());
    assert!(reg.detect_file(&d.join("tiny.cbz")).unwrap().is_none());
    assert!(reg.detect_file(&d.join("missing.cbz")).is_err());

    let cbz = reg.by_id("cbz").unwrap();
    assert_eq!(cbz.reading_mode(), ReadingMode::Paged);
    assert!(reg.by_id("nope").is_none());
}

#[test]
fn registry_detects_image_folders() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let reg = Registry::default();

    fs::create_dir_all(d.join("chapter")).unwrap();
    fs::write(d.join("chapter/01.jpg"), jpeg(2, 2, 1)).unwrap();
    fs::create_dir_all(d.join("series/Volume 1")).unwrap();
    fs::write(d.join("series/Volume 1/ch1.cbz"), b"").unwrap();
    fs::create_dir_all(d.join("only-junk")).unwrap();
    fs::write(d.join("only-junk/.hidden.jpg"), jpeg(2, 2, 1)).unwrap();
    fs::write(d.join("only-junk/Thumbs.db"), b"x").unwrap();
    fs::create_dir_all(d.join("only-avif")).unwrap();
    fs::write(d.join("only-avif/1.avif"), b"x").unwrap();

    assert_eq!(
        reg.detect_dir(&d.join("chapter")).map(|f| f.id()),
        Some("imgdir")
    );
    assert!(
        reg.detect_dir(&d.join("series")).is_none(),
        "folders are not images"
    );
    assert!(
        reg.detect_dir(&d.join("series/Volume 1")).is_none(),
        "archives are not images"
    );
    assert!(reg.detect_dir(&d.join("only-junk")).is_none());
    assert!(reg.detect_dir(&d.join("only-avif")).is_none());
}

// ---------- CBZ ----------

#[test]
fn cbz_pages_in_natural_order_without_junk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    let p = png(2, 2, 0);
    write_zip(
        &path,
        &[
            ("10.jpg", &p),
            ("2.jpg", &p),
            ("1.jpg", &p),
            ("extras/", b""),
            ("extras/1.png", &p),
            ("__MACOSX/._1.jpg", &p),
            (".DS_Store", b"junk"),
            ("Thumbs.db", b"junk"),
            ("credits.txt", b"thanks"),
            ("ComicInfo.xml", &comic_info("")),
            ("cover.webp", &p),
            ("odd.avif", &p),
            ("win\\3.jpg", &p),
        ],
    );
    let ins = Cbz.inspect(&path).unwrap();
    assert_eq!(
        names(&ins.pages),
        [
            "1.jpg",
            "2.jpg",
            "10.jpg",
            "cover.webp",
            "extras/1.png",
            "win/3.jpg"
        ]
    );
    assert_eq!(ins.skipped, ["odd.avif"]);
    assert_eq!(ins.pages[0].size, p.len() as u64);
    assert_eq!(ins.pages[3].kind, ImageKind::Webp);
}

#[test]
fn cbz_reads_pages_and_cover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    let (a, b, c) = (png(3, 4, 1), jpeg(5, 6, 2), png(7, 8, 3));
    write_zip(&path, &[("p3.png", &c), ("p1.png", &a), ("p2.jpg", &b)]);
    let cbz: &dyn Format = &Cbz;

    let mut src = paged(cbz, &path);
    assert_eq!(src.pages().len(), 3);
    assert_eq!(src.read_page(0).unwrap(), a);
    assert_eq!(src.read_page(2).unwrap(), c);
    assert_eq!(src.read_page(1).unwrap(), b);
    assert!(matches!(
        src.read_page(3),
        Err(FormatError::PageOutOfRange { index: 3, count: 3 })
    ));

    let (cover, kind) = cbz.cover(&path).unwrap().unwrap();
    assert_eq!(cover, a, "default cover is the first page");
    assert_eq!(kind, ImageKind::Png);
}

#[test]
fn cbz_comic_info_metadata_and_front_cover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    let pages: Vec<Vec<u8>> = (0..4).map(|i| png(2, 2, i)).collect();
    let info = comic_info(
        r#"<Title>Romance Dawn</Title><Series>One Piece</Series><Number>1</Number>
           <Volume>1</Volume><Writer>Eiichiro Oda</Writer><Manga>YesAndRightToLeft</Manga>
           <Pages><Page Image="2" Type="FrontCover"/></Pages>"#,
    );
    write_zip(
        &path,
        &[
            ("sub/ComicInfo.xml", &comic_info("<Title>Wrong one</Title>")),
            ("ComicInfo.xml", &info),
            ("1.png", &pages[0]),
            ("2.png", &pages[1]),
            ("3.png", &pages[2]),
            ("4.png", &pages[3]),
        ],
    );
    let cbz: &dyn Format = &Cbz;
    let meta = cbz.inspect(&path).unwrap().meta;
    assert_eq!(
        meta.title.as_deref(),
        Some("Romance Dawn"),
        "root ComicInfo wins"
    );
    assert_eq!(meta.series.as_deref(), Some("One Piece"));
    assert_eq!((meta.volume, meta.number), (Some(1.0), Some(1.0)));
    assert_eq!(meta.authors, ["Eiichiro Oda"]);
    assert_eq!(meta.direction, Some(Direction::Rtl));
    assert_eq!(cbz.cover(&path).unwrap().unwrap().0, pages[2]);
}

#[test]
fn cbz_out_of_range_front_cover_falls_back_to_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    let first = png(2, 2, 9);
    write_zip(
        &path,
        &[
            (
                "ComicInfo.xml",
                &comic_info(r#"<Pages><Page Image="99" Type="FrontCover"/></Pages>"#),
            ),
            ("1.png", &first),
        ],
    );
    let cbz: &dyn Format = &Cbz;
    assert_eq!(cbz.cover(&path).unwrap().unwrap().0, first);
}

#[test]
fn cbz_without_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    write_zip(&path, &[("readme.txt", b"no pages here")]);
    let cbz: &dyn Format = &Cbz;
    assert!(cbz.inspect(&path).unwrap().pages.is_empty());
    assert!(cbz.cover(&path).unwrap().is_none());
}

#[test]
fn corrupt_cbz_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.cbz");
    fs::write(&path, b"PK\x03\x04 this is not really a zip file at all").unwrap();
    let cbz: &dyn Format = &Cbz;
    assert!(matches!(cbz.inspect(&path), Err(FormatError::Corrupt(_))));

    // Truncated: valid header, missing central directory.
    let good = dir.path().join("good.cbz");
    write_zip(&good, &[("1.png", &png(50, 50, 1))]);
    let bytes = fs::read(&good).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    assert!(cbz.inspect(&path).is_err());
}

// ---------- image folders ----------

#[test]
fn image_dir_pages_metadata_and_reading() {
    let dir = tempfile::tempdir().unwrap();
    let ch = dir.path().join("Ch 001");
    fs::create_dir_all(ch.join("nested")).unwrap();
    let pages: Vec<Vec<u8>> = (0..3).map(|i| jpeg(4, 6, i)).collect();
    fs::write(ch.join("page10.jpg"), &pages[2]).unwrap();
    fs::write(ch.join("page2.jpg"), &pages[1]).unwrap();
    fs::write(ch.join("Page1.JPG"), &pages[0]).unwrap();
    fs::write(ch.join("nested/99.jpg"), jpeg(2, 2, 7)).unwrap();
    fs::write(ch.join(".hidden.jpg"), jpeg(2, 2, 7)).unwrap();
    fs::write(ch.join("x.jxl"), b"\xff\x0a").unwrap();
    fs::write(
        ch.join("ComicInfo.xml"),
        comic_info("<Manga>No</Manga><Title>Folder</Title>"),
    )
    .unwrap();

    let fmt: &dyn Format = &ImageDir;
    let ins = fmt.inspect(&ch).unwrap();
    assert_eq!(names(&ins.pages), ["Page1.JPG", "page2.jpg", "page10.jpg"]);
    assert_eq!(ins.skipped, ["x.jxl"]);
    assert_eq!(ins.meta.title.as_deref(), Some("Folder"));
    assert_eq!(ins.meta.direction, Some(Direction::Ltr));

    let mut src = paged(fmt, &ch);
    for (i, expected) in pages.iter().enumerate() {
        assert_eq!(&src.read_page(i).unwrap(), expected);
    }
    assert!(src.read_page(3).is_err());
    let (cover, kind) = fmt.cover(&ch).unwrap().unwrap();
    assert_eq!((cover, kind), (pages[0].clone(), ImageKind::Jpeg));
}

#[test]
fn sniffed_kind_wins_over_extension_for_cover() {
    let dir = tempfile::tempdir().unwrap();
    let ch = dir.path().join("ch");
    fs::create_dir_all(&ch).unwrap();
    fs::write(ch.join("1.jpg"), png(2, 2, 1)).unwrap(); // a PNG named .jpg
    let fmt: &dyn Format = &ImageDir;
    assert_eq!(fmt.cover(&ch).unwrap().unwrap().1, ImageKind::Png);
}
