mod common;

use std::fs;
use std::path::Path;

use common::fixtures::{comic_info, jpeg, png, write_epub, write_sample_epub, write_zip, xhtml};
use shelfd::formats::cbz::Cbz;
use shelfd::formats::epub::Epub;
use shelfd::formats::image_dir::ImageDir;
use shelfd::formats::reflow::{BlockKind, Link, ReflowSource};
use shelfd::formats::{
    Content, Direction, Format, FormatError, ImageKind, PagedSource, ReadingMode, Registry,
};

fn names(pages: &[shelfd::formats::PageEntry]) -> Vec<&str> {
    pages.iter().map(|p| p.name.as_str()).collect()
}

fn paged(format: &dyn Format, path: &Path) -> Box<dyn PagedSource> {
    match format.open(path).unwrap() {
        Content::Paged(src) => src,
        Content::Reflowable(_) => panic!("not paged"),
    }
}

fn reflowable(format: &dyn Format, path: &Path) -> Box<dyn ReflowSource> {
    match format.open(path).unwrap() {
        Content::Reflowable(src) => src,
        Content::Paged(_) => panic!("not reflowable"),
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

// ---------- EPUB ----------

#[test]
fn epub_detection() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let reg = Registry::default();
    write_sample_epub(&d.join("book.EPUB"));
    fs::write(d.join("fake.epub"), b"not a zip at all").unwrap();

    let epub = reg.detect_file(&d.join("book.EPUB")).unwrap().unwrap();
    assert_eq!(epub.id(), "epub");
    assert_eq!(epub.reading_mode(), ReadingMode::Reflowable);
    assert!(reg.detect_file(&d.join("fake.epub")).unwrap().is_none());
}

#[test]
fn epub_inspection_reads_metadata_and_reading_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    write_sample_epub(&path);
    let ins = Epub.inspect(&path).unwrap();
    assert_eq!(ins.meta.title.as_deref(), Some("The Test Book"));
    assert_eq!(ins.meta.authors, ["Ann Author"]);
    assert_eq!(ins.meta.series.as_deref(), Some("Test Series"));
    assert_eq!(ins.meta.volume, Some(2.0));
    assert_eq!(ins.meta.summary.as_deref(), Some("A book & its tests."));
    assert!(ins.pages.is_empty());
    let sections: Vec<(&str, bool)> = ins
        .sections
        .iter()
        .map(|s| (s.name.as_str(), s.linear))
        .collect();
    assert_eq!(
        sections,
        [
            ("OEBPS/Text/cover.xhtml", true),
            ("OEBPS/Text/ch1.xhtml", true),
            ("OEBPS/Text/ch2.xhtml", true),
            ("OEBPS/Text/notes.xhtml", false),
        ]
    );
    assert!(ins.sections.iter().all(|s| s.size > 0));
}

#[test]
fn epub_book_toc_sections_and_resources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let sample = write_sample_epub(&path);
    let mut src = reflowable(&Epub, &path);

    let book = src.book().clone();
    let titles: Vec<Option<&str>> = book.sections.iter().map(|s| s.title.as_deref()).collect();
    assert_eq!(
        titles,
        [None, Some("Chapter One"), Some("Chapter Two"), None]
    );
    assert_eq!(book.toc.len(), 2);
    assert_eq!(
        (book.toc[0].section, book.toc[0].anchor.as_deref()),
        (Some(1), None)
    );
    assert_eq!(
        (book.toc[1].section, book.toc[1].anchor.as_deref()),
        (Some(2), Some("start"))
    );
    assert_eq!(book.toc[1].children[0].title, "Part B");
    assert_eq!(book.toc[1].children[0].anchor.as_deref(), Some("b"));

    let ch1 = src.section(1).unwrap();
    assert_eq!(ch1[0].kind, BlockKind::Heading { level: 1 });
    assert_eq!(ch1[1].text(), "It was a dark night.1");
    let note = ch1[1].spans.last().unwrap();
    assert_eq!(
        note.link,
        Some(Link::Internal {
            section: 3,
            anchor: Some("n1".into())
        })
    );
    let BlockKind::Image {
        path: image, alt, ..
    } = &ch1[2].kind
    else {
        panic!("not an image: {:?}", ch1[2]);
    };
    assert_eq!(
        (image.as_str(), alt.as_deref()),
        ("OEBPS/Images/fig 1.jpg", Some("A figure"))
    );
    assert_eq!(src.resource(image).unwrap(), sample.figure);
    assert_eq!(src.resource_head(image, 4).unwrap(), sample.figure[..4]);
    // Links with the wrong case still find their file.
    assert_eq!(
        src.resource("oebps/images/FIG 1.JPG").unwrap(),
        sample.figure
    );

    assert!(matches!(
        src.resource("OEBPS/nope.png"),
        Err(FormatError::MissingEntry(_))
    ));
    assert!(matches!(
        src.section(4),
        Err(FormatError::SectionOutOfRange { index: 4, count: 4 })
    ));
}

#[test]
fn epub_cover_declared_or_first_image() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let sample = write_sample_epub(&path);
    let epub: &dyn Format = &Epub;
    assert_eq!(
        epub.cover(&path).unwrap(),
        Some((sample.cover, ImageKind::Png))
    );

    // No cover metadata: the first image of the first section.
    let pic = jpeg(10, 10, 1);
    let opf = br#"<package><metadata/><manifest>
        <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
        <item id="p" href="p.jpg" media-type="image/jpeg"/>
      </manifest><spine><itemref idref="a"/></spine></package>"#;
    let a = xhtml(r#"<p>Hi</p><img src="p.jpg"/>"#);
    write_epub(
        &path,
        &[
            ("OEBPS/content.opf", opf),
            ("OEBPS/a.xhtml", &a),
            ("OEBPS/p.jpg", &pic),
        ],
    );
    assert_eq!(epub.cover(&path).unwrap(), Some((pic, ImageKind::Jpeg)));

    // No image at all.
    let a = xhtml("<p>Only text</p>");
    write_epub(&path, &[("OEBPS/content.opf", opf), ("OEBPS/a.xhtml", &a)]);
    assert_eq!(epub.cover(&path).unwrap(), None);
}

#[test]
fn epub2_with_ncx_and_rtl() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let opf = br#"<package version="2.0"><metadata><dc:title>Old</dc:title></metadata>
      <manifest>
        <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
        <item id="c" href="c.html" media-type="text/html"/>
      </manifest>
      <spine toc="ncx" page-progression-direction="rtl"><itemref idref="c"/></spine></package>"#;
    let ncx = br#"<ncx><navMap><navPoint><navLabel><text>Only</text></navLabel>
      <content src="c.html#x"/></navPoint></navMap></ncx>"#;
    let c = xhtml(r#"<p id="x">Caf&eacute;&nbsp;time</p>"#);
    write_epub(
        &path,
        &[
            ("OEBPS/content.opf", opf),
            ("OEBPS/toc.ncx", ncx),
            ("OEBPS/c.html", &c),
        ],
    );
    let epub: &dyn Format = &Epub;
    assert_eq!(
        epub.inspect(&path).unwrap().meta.direction,
        Some(Direction::Rtl)
    );
    let mut src = reflowable(epub, &path);
    assert_eq!(src.book().toc[0].title, "Only");
    assert_eq!(src.book().toc[0].anchor.as_deref(), Some("x"));
    assert_eq!(src.book().sections[0].title.as_deref(), Some("Only"));
    assert_eq!(src.section(0).unwrap()[0].text(), "Café\u{a0}time");
}

#[test]
fn broken_and_protected_epubs_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let epub: &dyn Format = &Epub;

    write_zip(&path, &[("mimetype", b"application/epub+zip")]);
    assert!(matches!(epub.inspect(&path), Err(FormatError::Corrupt(m)) if m.contains("container")));

    write_epub(&path, &[]);
    assert!(
        matches!(epub.inspect(&path), Err(FormatError::Corrupt(m)) if m.contains("content.opf"))
    );

    // A package with nothing in its spine inspects fine but has no sections.
    write_epub(
        &path,
        &[("OEBPS/content.opf", b"<package><spine/></package>")],
    );
    assert!(epub.inspect(&path).unwrap().is_empty());

    let opf =
        br#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
      </manifest><spine><itemref idref="a"/></spine></package>"#;
    let enc = br#"<encryption><EncryptedData><CipherData>
      <CipherReference URI="OEBPS/a.xhtml"/></CipherData></EncryptedData></encryption>"#;
    write_epub(
        &path,
        &[
            ("OEBPS/content.opf", opf),
            ("OEBPS/a.xhtml", b"\x00\x01"),
            ("META-INF/encryption.xml", enc),
        ],
    );
    assert!(matches!(epub.inspect(&path), Err(FormatError::Unsupported(m)) if m.contains("DRM")));

    // Obfuscated fonts are fine.
    let enc = br#"<encryption><EncryptedData><CipherData>
      <CipherReference URI="OEBPS/font.otf"/></CipherData></EncryptedData></encryption>"#;
    let a = xhtml("<p>ok</p>");
    write_epub(
        &path,
        &[
            ("OEBPS/content.opf", opf),
            ("OEBPS/a.xhtml", &a),
            ("META-INF/encryption.xml", enc),
        ],
    );
    assert_eq!(epub.inspect(&path).unwrap().sections.len(), 1);
}
