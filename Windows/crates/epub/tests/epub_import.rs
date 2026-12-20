//! Importer behaviour: the EPUB parts of `EPUBBundleImportTests.swift` (as packed EPUBs), plus the
//! importer's validation, navigation, cover, font-obfuscation and hostile-archive rules.

mod common;

use std::fs;

use common::{book_entries, epub, opf, zip, zip_with_layout, ZipEntry, CHAPTER, CONTAINER};
use sha1::{Digest, Sha1};
use stillleaf_epub::{
    import_epub, publication_cover_file, read_publication, CoverCache, EpubNavigationLink,
    EpubPublication, EpubPublicationImporter, ImportStatus, Limits, COVER_SOURCE_EPUB,
    PUBLICATION_WARNING,
};

fn link(href: &str, title: &str, children: Option<Vec<EpubNavigationLink>>) -> EpubNavigationLink {
    EpubNavigationLink {
        href: href.into(),
        title: title.into(),
        children,
    }
}

/// Imports `bytes` and expects a refusal with `expected`, leaving nothing behind in the library.
fn assert_refused(bytes: &[u8], expected: &str) {
    assert_refused_with(bytes, expected, Limits::default());
}

fn assert_refused_with(bytes: &[u8], expected: &str, limits: Limits) {
    let directory = tempfile::tempdir().unwrap();
    let source = common::write(directory.path(), "book.epub", bytes);
    let root = directory.path().join("Publications");
    let error = EpubPublicationImporter::with_limits(&root, limits)
        .import_publication(&source)
        .expect_err(expected);
    assert_eq!(error.to_string(), expected);
    assert!(
        common::listing(&root).is_empty(),
        "nothing is kept from a refused book: {:?}",
        common::listing(&root)
    );
}

#[test]
fn a_packed_book_imports_as_one_stable_edition() {
    let directory = tempfile::tempdir().unwrap();
    let bytes = epub(vec![]);
    let source = common::write(directory.path(), "Folder book.epub", &bytes);
    let root = directory.path().join("Publications");

    let first = import_epub(&source, &root).unwrap();
    assert_eq!(first.status, ImportStatus::Imported);
    assert!(!first.already_imported());
    assert_eq!(first.edition_id, common::sha256_hex(&bytes));
    assert_eq!(first.publication.id, first.edition_id);
    assert_eq!(first.directory, root.join(&first.edition_id));
    assert_eq!(
        common::listing(&root),
        std::slice::from_ref(&first.edition_id),
        "staging is gone"
    );
    assert_eq!(
        common::listing(&first.directory),
        ["original.epub", "publication.json", "resources"]
    );
    assert_eq!(
        fs::read(first.directory.join("original.epub")).unwrap(),
        bytes
    );
    assert_eq!(
        fs::read_to_string(first.directory.join("resources/OEBPS/chapter.xhtml")).unwrap(),
        CHAPTER
    );

    let publication = &first.publication;
    assert_eq!(publication.title, "Folder book");
    assert_eq!(publication.authors, ["Folder author"]);
    assert_eq!(publication.package_path, "OEBPS/book.opf");
    assert_eq!(publication.spine, ["OEBPS/chapter.xhtml"]);
    assert_eq!(publication.warnings, [PUBLICATION_WARNING]);
    assert_eq!(publication.layout.as_deref(), Some("reflowable"));
    assert_eq!(
        publication.languages.as_deref(),
        Some(&["en".to_string()][..])
    );
    assert_eq!(publication.cover_path, None);
    assert_eq!(publication.toc, None);

    let receipt = fs::read(first.directory.join("publication.json")).unwrap();
    assert_eq!(receipt, publication.to_json());
    let text = String::from_utf8(receipt).unwrap();
    assert!(text.starts_with(&format!(r#"{{"id":"{}","title":"Folder book","authors":["Folder author"],"packagePath":"OEBPS\/book.opf","#, first.edition_id)), "{text}");
    assert!(
        !text.contains("coverPath") && !text.contains("null"),
        "nil optionals are omitted: {text}"
    );
    println!("publication.json: {text}");

    let again = import_epub(&source, &root).unwrap();
    assert_eq!(
        again.status,
        ImportStatus::Duplicate,
        "the same bytes are the same edition"
    );
    assert_eq!(again.publication, first.publication);
    assert_eq!(
        common::listing(&root),
        std::slice::from_ref(&first.edition_id)
    );
    assert_eq!(
        read_publication(&root, &first.edition_id).unwrap(),
        first.publication
    );
    assert!(read_publication(&root, "not-an-edition").is_err());

    let importer = EpubPublicationImporter::new(&root);
    assert_eq!(importer.load_library().unwrap().len(), 1);
}

#[test]
fn fairplay_rights_are_refused() {
    let expected = "This book is protected by Apple Books, so it can only be read in Apple Books.";
    assert_refused(
        &epub(vec![ZipEntry::stored("META-INF/rights.xml", "<rights/>")]),
        expected,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("META-INF/sinf.xml", "<fairplay/>")]),
        expected,
    );
}

#[test]
fn unpacked_folders_are_refused_on_windows() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("Folder book.epub");
    fs::create_dir_all(folder.join("META-INF")).unwrap();
    fs::write(folder.join("mimetype"), "application/epub+zip").unwrap();
    fs::write(folder.join("META-INF/sinf.xml"), "<fairplay/>").unwrap();
    let root = directory.path().join("Publications");
    let error = import_epub(&folder, &root).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Choose an .epub file. Unpacked book folders can be imported on a Mac."
    );
    assert!(common::listing(&root).is_empty());
    assert_eq!(
        EpubPublicationImporter::is_protected_bundle(&folder),
        Some(true)
    );
    assert_eq!(
        EpubPublicationImporter::is_protected_bundle(&folder.join("mimetype")),
        None
    );
}

#[test]
fn hostile_archives_are_refused() {
    let unsafe_path = "Unsafe or nonportable EPUB resource path.";
    let malformed = "Malformed, unsupported, or unsafe ZIP directory.";
    assert_refused(
        &epub(vec![ZipEntry::stored("../evil.txt", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/../../evil.txt", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("/etc/passwd", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS\\evil.txt", "x")]),
        unsafe_path,
    );
    // Windows: reserved device names, also before an extension, and alternate data streams.
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/CON.xhtml", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/nul .css", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/a.css:stream", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/trailing. ", "x")]),
        unsafe_path,
    );
    assert_refused(
        &epub(vec![
            ZipEntry::stored("OEBPS/link.xhtml", "/etc/hosts").mode(0o120777)
        ]),
        "ZIP links, encryption, or entry limit rejected.",
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/secret.xhtml", "x").flags(1)]),
        malformed,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("OEBPS/chapter.xhtml", "again")]),
        malformed,
    );
    assert_refused(
        &epub(vec![ZipEntry::stored("oebps/other.xhtml", "case alias")]),
        malformed,
    );
    // A ratio above 1000:1 is refused before inflating.
    assert_refused(
        &epub(vec![ZipEntry::deflated(
            "OEBPS/bomb.txt",
            vec![0u8; 4 * 1024 * 1024],
        )]),
        malformed,
    );
    assert_refused(b"PK\x03\x04 truncated", malformed);
}

#[test]
fn size_limits_are_enforced() {
    let bytes = epub(vec![ZipEntry::deflated(
        "OEBPS/big.css",
        "body{}".repeat(100),
    )]);
    assert_refused_with(
        &bytes,
        "Malformed, unsupported, or unsafe ZIP directory.",
        Limits {
            resource_bytes: 300,
            ..Limits::default()
        },
    );
    assert_refused_with(
        &bytes,
        "Malformed, unsupported, or unsafe ZIP directory.",
        Limits {
            expanded_bytes: 500,
            ..Limits::default()
        },
    );
    assert_refused_with(
        &bytes,
        "Malformed, unsupported, or unsafe ZIP directory.",
        Limits {
            entries: 3,
            ..Limits::default()
        },
    );
    assert_refused_with(
        &bytes,
        "Choose a regular EPUB within the import size limit.",
        Limits {
            compressed_bytes: 100,
            ..Limits::default()
        },
    );
    assert_refused(b"", "Choose a regular EPUB within the import size limit.");
}

#[test]
fn a_bad_checksum_is_refused() {
    let (mut bytes, layout) = zip_with_layout(&book_entries(&opf("", "", "")));
    bytes[layout.payload_offsets[0]] ^= 0x20; // the stored mimetype
    assert_refused(&bytes, "Corrupt ZIP resource.");
}

#[test]
fn the_mimetype_must_be_present_and_exact() {
    let mut entries = book_entries(&opf("", "", ""));
    entries.remove(0);
    assert_refused(&zip(&entries), "Missing EPUB mimetype.");
    entries.insert(0, ZipEntry::stored("mimetype", "application/epub+zip\n"));
    assert_refused(&zip(&entries), "Missing EPUB mimetype.");
}

#[test]
fn package_documents_are_validated() {
    let with_opf = |text: &str| zip(&book_entries(text));
    assert_refused(
        &with_opf(&opf("", "", "").replace("http://www.idpf.org/2007/opf", "urn:other")),
        "Invalid EPUB package root, namespace, or version.",
    );
    assert_refused(
        &with_opf(&opf("", "", "").replace(r#"version="3.0""#, r#"version="1.0""#)),
        "Invalid EPUB package root, namespace, or version.",
    );
    assert_refused(
        &with_opf(&format!(
            r#"<!DOCTYPE package [<!ENTITY t "x">]>{}"#,
            opf("", "", "")
        )),
        "XML metadata must be bounded UTF-8 without DTD subsets or entities.",
    );
    assert_refused(&with_opf("<package"), "Invalid EPUB XML metadata.");
    assert_refused(
        &with_opf(&opf(
            "",
            r#"<item id="x" href="../outside.css" media-type="text/css"/>"#,
            "",
        )),
        "Unsafe or nonportable EPUB resource path.",
    );
    assert_refused(
        &with_opf(&opf(
            "",
            r#"<item id="x" href="missing.css" media-type="text/css"/>"#,
            "",
        )),
        "Manifest references missing or duplicate resources.",
    );
    assert_refused(
        &with_opf(&opf(
            "",
            r#"<item id="ch" href="chapter.xhtml" media-type="text/css"/>"#,
            "",
        )),
        "Manifest references missing or duplicate resources.",
    );
    assert_refused(
        &with_opf(&opf("", "", r#"<itemref idref="nope"/>"#)),
        "Invalid or unsupported reading-order resource.",
    );
    assert_refused(
        &with_opf(&opf("", "", "").replace(
            r#"<itemref idref="ch"/>"#,
            r#"<itemref idref="ch" linear="no"/>"#,
        )),
        "EPUB has no readable spine.",
    );
    assert_refused(
        &with_opf(
            &opf(r#"<meta property="x"/>"#, "", "")
                .replace("<spine>", r#"<spine page-progression-direction="up">"#),
        ),
        "Publication metadata exceeds limits.",
    );

    let mut entries = book_entries(&opf("", "", ""));
    entries[1] = ZipEntry::deflated(
        "META-INF/container.xml",
        CONTAINER.replace("opendocument:xmlns:container", "other"),
    );
    assert_refused(&zip(&entries), "EPUB container has no package.");
    entries[1] = ZipEntry::deflated(
        "META-INF/container.xml",
        CONTAINER.replace("OEBPS/book.opf", "OEBPS/none.opf"),
    );
    assert_refused(&zip(&entries), "Package document is missing.");
}

fn import(bytes: &[u8]) -> (tempfile::TempDir, stillleaf_epub::ImportOutcome) {
    let directory = tempfile::tempdir().unwrap();
    let source = common::write(directory.path(), "book.epub", bytes);
    let outcome = import_epub(&source, &directory.path().join("Publications")).unwrap();
    (directory, outcome)
}

const NAV: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
<nav epub:type="toc"><ol>
  <li><a href="../OEBPS/chapter.xhtml">Chapter
      One</a><ol><li><a href="chapter.xhtml#p1">Part &amp; one</a></li></ol></li>
  <li><span>Group</span><ol><li><a href="text/two%20b.xhtml">Two</a></li></ol></li>
</ol></nav>
<nav epub:type="landmarks"><ol><li><a epub:type="bodymatter" href="chapter.xhtml">Start</a></li></ol></nav>
<nav epub:type="page-list" hidden=""><ol><li><a href="chapter.xhtml#p1">1</a></li></ol></nav>
</body></html>"#;

#[test]
fn epub3_navigation_cover_and_layout_are_read() {
    let manifest = r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="two" href="text/two%20b.xhtml" media-type="application/xhtml+xml"/><item id="cov" href="images/cover.png" media-type="image/png" properties="cover-image"/>"#;
    let metadata = r#"<meta property="rendition:layout">pre-paginated</meta>"#;
    let mut entries = book_entries(&opf(metadata, manifest, r#"<itemref idref="two"/>"#));
    entries.push(ZipEntry::deflated("OEBPS/nav.xhtml", NAV));
    entries.push(ZipEntry::deflated("OEBPS/text/two b.xhtml", CHAPTER));
    entries.push(ZipEntry::stored("OEBPS/images/cover.png", common::PNG));
    let (directory, outcome) = import(&zip(&entries));
    let publication = &outcome.publication;
    assert_eq!(
        publication.spine,
        ["OEBPS/text/two b.xhtml", "OEBPS/chapter.xhtml"]
    );
    assert_eq!(publication.layout.as_deref(), Some("pre-paginated"));
    assert_eq!(
        publication.cover_path.as_deref(),
        Some("OEBPS/images/cover.png")
    );
    assert_eq!(
        publication.toc,
        Some(vec![
            link(
                "OEBPS/chapter.xhtml",
                "Chapter One",
                Some(vec![link("OEBPS/chapter.xhtml#p1", "Part & one", None)])
            ),
            link("OEBPS/text/two b.xhtml", "Two", None),
        ])
    );
    assert_eq!(
        publication.landmarks,
        Some(vec![link("OEBPS/chapter.xhtml", "Start", None)])
    );
    assert_eq!(
        publication.page_list,
        Some(vec![link("OEBPS/chapter.xhtml#p1", "1", None)])
    );

    // The cover is what the app caches for the book's artwork.
    let file = publication_cover_file(&outcome.directory, publication).unwrap();
    let cache = CoverCache::new(directory.path().join("Covers")).unwrap();
    let cover = cache.explicit_epub_image(&file).unwrap();
    assert_eq!(cover.source, COVER_SOURCE_EPUB);
    assert_eq!(
        cover.path,
        directory
            .path()
            .join("Covers")
            .join(format!("{}.image", common::sha256_hex(common::PNG)))
    );
    assert_eq!(fs::read(&cover.path).unwrap(), common::PNG);
    assert!(
        cache
            .explicit_epub_image(&outcome.directory.join("resources/OEBPS/chapter.xhtml"))
            .is_err(),
        "not an image"
    );
}

const NCX: &str = r#"<?xml version="1.0"?><!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap>
<navPoint id="n1"><navLabel><text>One</text></navLabel><content src="chapter.xhtml"/>
  <navPoint id="n2"><navLabel><text> Inner </text></navLabel><content src="chapter.xhtml#p1"/></navPoint></navPoint>
</navMap><pageList><pageTarget type="normal" value="1"><navLabel><text>1</text></navLabel><content src="chapter.xhtml#p1"/></pageTarget></pageList></ncx>"#;

#[test]
fn epub2_ncx_guide_and_meta_cover_are_read() {
    let opf2 = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:title>Old book</dc:title><dc:identifier id="id">isbn</dc:identifier><meta name="cover" content="cov"/></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="cov" href="cover.jpg" media-type="image/jpeg"/></manifest><spine toc="ncx" page-progression-direction="rtl"><itemref idref="ch"/></spine><guide><reference type="text" title="Start" href="chapter.xhtml"/><reference type="cover" href="chapter.xhtml#p1"/></guide></package>"#;
    let mut entries = book_entries(opf2);
    entries.push(ZipEntry::deflated("OEBPS/toc.ncx", NCX));
    entries.push(ZipEntry::stored(
        "OEBPS/cover.jpg",
        b"\xFF\xD8\xFF\xE0 jpeg",
    ));
    let (_directory, outcome) = import(&zip(&entries));
    let publication = &outcome.publication;
    assert_eq!(publication.title, "Old book");
    assert!(publication.authors.is_empty());
    assert_eq!(publication.languages, None);
    assert_eq!(publication.reading_progression.as_deref(), Some("rtl"));
    assert_eq!(publication.cover_path.as_deref(), Some("OEBPS/cover.jpg"));
    assert_eq!(
        publication.toc,
        Some(vec![link(
            "OEBPS/chapter.xhtml",
            "One",
            Some(vec![link("OEBPS/chapter.xhtml#p1", "Inner", None)])
        )])
    );
    assert_eq!(
        publication.page_list,
        Some(vec![link("OEBPS/chapter.xhtml#p1", "1", None)])
    );
    assert_eq!(
        publication.landmarks,
        Some(vec![
            link("OEBPS/chapter.xhtml", "Start", None),
            link("OEBPS/chapter.xhtml#p1", "cover", None)
        ])
    );
    let text = String::from_utf8(publication.to_json()).unwrap();
    assert!(text.contains(r#""readingProgression":"rtl","toc":[{"href":"OEBPS\/chapter.xhtml","title":"One","children":[{"href":"OEBPS\/chapter.xhtml#p1","title":"Inner"}]}],"landmarks":"#), "{text}");
}

#[test]
fn unsafe_navigation_is_refused() {
    let manifest =
        r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#;
    for (href, expected) in [
        ("https://example.com/", "Unsafe EPUB navigation target."),
        ("../../escape.xhtml", "Navigation escapes the EPUB root."),
        (
            "missing.xhtml",
            "Navigation references a missing manifest resource.",
        ),
    ] {
        let nav = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="{href}">x</a></li></ol></nav></body></html>"#
        );
        let mut entries = book_entries(&opf("", manifest, ""));
        entries.push(ZipEntry::deflated("OEBPS/nav.xhtml", nav));
        assert_refused(&zip(&entries), expected);
    }
    let mut entries = book_entries(&opf("", manifest, ""));
    entries.push(ZipEntry::deflated(
        "OEBPS/nav.xhtml",
        r#"<html xmlns="urn:not-xhtml"/>"#,
    ));
    assert_refused(&zip(&entries), "Invalid EPUB navigation XML.");
}

const IDENTIFIER: &str = "urn:uuid:12345678-9abc-def0-1234-56789abcdef0";

fn font() -> Vec<u8> {
    let mut bytes = b"OTTO".to_vec();
    bytes.extend((0..3000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8));
    bytes
}

fn obfuscated(font: &[u8], key: &[u8], length: usize) -> Vec<u8> {
    let mut bytes = font.to_vec();
    for (index, byte) in bytes.iter_mut().take(length).enumerate() {
        *byte ^= key[index % key.len()];
    }
    bytes
}

fn encryption(algorithm: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{algorithm}"/><enc:CipherData><enc:CipherReference URI="OEBPS/fonts/f%2Dregular.otf"/></enc:CipherData></enc:EncryptedData></encryption>"#
    )
}

fn font_book(stored_font: Vec<u8>, algorithm: &str) -> Vec<u8> {
    let manifest =
        r#"<item id="f" href="fonts/f-regular.otf" media-type="application/vnd.ms-opentype"/>"#;
    let mut entries = book_entries(&opf("", manifest, ""));
    entries.push(ZipEntry::deflated(
        "META-INF/encryption.xml",
        encryption(algorithm),
    ));
    entries.push(ZipEntry::deflated("OEBPS/fonts/f-regular.otf", stored_font));
    zip(&entries)
}

#[test]
fn idpf_obfuscated_fonts_round_trip() {
    let key = Sha1::digest(IDENTIFIER.as_bytes());
    let bytes = font_book(
        obfuscated(&font(), &key, 1040),
        "http://www.idpf.org/2008/embedding",
    );
    let (_directory, outcome) = import(&bytes);
    assert_eq!(
        fs::read(
            outcome
                .directory
                .join("resources/OEBPS/fonts/f-regular.otf")
        )
        .unwrap(),
        font()
    );
    assert_eq!(
        fs::read(outcome.directory.join("original.epub")).unwrap(),
        bytes,
        "the original keeps its obfuscated bytes"
    );
    assert_eq!(outcome.edition_id, common::sha256_hex(&bytes));
}

#[test]
fn adobe_obfuscated_fonts_round_trip() {
    let key = hex::decode("123456789abcdef0123456789abcdef0").unwrap();
    let bytes = font_book(
        obfuscated(&font(), &key, 1024),
        "http://ns.adobe.com/pdf/enc#RC",
    );
    let (_directory, outcome) = import(&bytes);
    assert_eq!(
        fs::read(
            outcome
                .directory
                .join("resources/OEBPS/fonts/f-regular.otf")
        )
        .unwrap(),
        font()
    );

    // A wrong key yields noise, so the font is left exactly as archived.
    let wrong = obfuscated(&font(), &[0x55; 16], 1024);
    let (_directory, outcome) = import(&font_book(wrong.clone(), "http://ns.adobe.com/pdf/enc#RC"));
    assert_eq!(
        fs::read(
            outcome
                .directory
                .join("resources/OEBPS/fonts/f-regular.otf")
        )
        .unwrap(),
        wrong
    );
}

#[test]
fn real_encryption_is_refused() {
    assert_refused(
        &font_book(font(), "http://www.w3.org/2001/04/xmlenc#aes128-cbc"),
        "Unsupported encryption or missing unique publication identifier.",
    );
}

#[test]
fn damaged_editions_are_isolated_on_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("Publications");
    let good = import_epub(
        &common::write(directory.path(), "a.epub", &epub(vec![])),
        &root,
    )
    .unwrap();
    let bad_bytes = epub(vec![ZipEntry::stored("OEBPS/extra.css", "p{}")]);
    let bad = import_epub(
        &common::write(directory.path(), "b.epub", &bad_bytes),
        &root,
    )
    .unwrap();
    let mut tampered = fs::read(bad.directory.join("original.epub")).unwrap();
    tampered[40] ^= 1;
    fs::write(bad.directory.join("original.epub"), tampered).unwrap();
    fs::create_dir(root.join(".import-leftover")).unwrap();

    let importer = EpubPublicationImporter::new(&root);
    let recovery = importer.recover_library().unwrap();
    assert_eq!(recovery.publications.len(), 1);
    assert_eq!(recovery.publications[0].publication, good.publication);
    assert_eq!(recovery.failed_count, 1);
    assert_eq!(
        recovery.warnings,
        [format!(
            "Edition {}: Managed original is corrupted; the existing edition was preserved.",
            &bad.edition_id[..12]
        )]
    );
    assert!(
        importer.load_library().is_err(),
        "strict loading needs every edition valid"
    );
    let error = import_epub(
        &common::write(directory.path(), "b2.epub", &bad_bytes),
        &root,
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Managed original is corrupted; the existing edition was preserved."
    );
}

#[test]
fn receipts_written_by_the_mac_are_read() {
    // A receipt as the Mac's JSONEncoder writes it (key order may differ on older macOS).
    let (_directory, outcome) = import(&epub(vec![]));
    let mac = format!(
        r#"{{"warnings":["{PUBLICATION_WARNING}"],"spine":["OEBPS\/chapter.xhtml"],"title":"Folder book","layout":"reflowable","packagePath":"OEBPS\/book.opf","id":"{}","languages":["en"],"authors":["Folder author"],"resources":[{{"mediaType":"application\/xhtml+xml","path":"OEBPS\/chapter.xhtml","id":"ch"}}]}}"#,
        outcome.edition_id
    );
    fs::write(outcome.directory.join("publication.json"), &mac).unwrap();
    let root = outcome.directory.parent().unwrap();
    let read: EpubPublication = read_publication(root, &outcome.edition_id).unwrap();
    assert_eq!(read, outcome.publication);
}
