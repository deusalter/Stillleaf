//! Port of `Tests/BooksPlatformTests/PortableZIPExtractorTests.swift`, plus the hostile entries the
//! extractor itself must refuse even without the importer's preflight.

mod common;

use std::collections::BTreeSet;
use std::fs;

use common::{zip, zip_with_layout, ZipEntry};
use stillleaf_epub::{crc32, Limits, PortableZipExtractor};

fn extractor() -> PortableZipExtractor {
    PortableZipExtractor::new(Limits::default())
}

fn message(result: Result<BTreeSet<String>, stillleaf_epub::ImportError>) -> String {
    result.expect_err("extraction should fail").to_string()
}

#[test]
fn extracts_stored_and_deflated_entries_with_matching_checksums() {
    let directory = tempfile::tempdir().unwrap();
    let text = "Synthetic chapter text. ".repeat(400);
    let archive = zip(&[
        ZipEntry::stored("mimetype", "application/epub+zip"),
        ZipEntry::stored("EPUB/", ""),
        ZipEntry::deflated("EPUB/chapter.xhtml", &text),
        ZipEntry::deflated("EPUB/empty.css", ""),
    ]);
    let path = common::write(directory.path(), "plain.zip", &archive);
    let content = directory.path().join("plain-out");
    fs::create_dir(&content).unwrap();
    let names = extractor().extract(&path, &content).unwrap();
    let expected: BTreeSet<String> = ["mimetype", "EPUB/chapter.xhtml", "EPUB/empty.css"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(names, expected);
    assert_eq!(
        fs::read_to_string(content.join("EPUB").join("chapter.xhtml")).unwrap(),
        text
    );
    assert_eq!(
        fs::read(content.join("EPUB").join("empty.css")).unwrap(),
        b""
    );
}

#[test]
fn rejects_corrupt_checksum_links_and_oversized_entries() {
    let directory = tempfile::tempdir().unwrap();
    // Flip the stored payload byte; the recorded CRC no longer matches.
    let mut corrupt = zip(&[ZipEntry::stored("a.txt", "abc")]);
    corrupt[30 + "a.txt".len()] ^= 0xFF;
    assert_eq!(
        message(extractor().extract_bytes(&corrupt, directory.path())),
        "Corrupt ZIP resource."
    );

    let link = zip(&[ZipEntry::stored("link", "target").mode(0o120777)]);
    assert_eq!(
        message(extractor().extract_bytes(&link, directory.path())),
        "ZIP links, encryption, or entry limit rejected."
    );

    let small = Limits {
        resource_bytes: 4,
        ..Limits::default()
    };
    let big = zip(&[ZipEntry::deflated("big.txt", vec![0u8; 64])]);
    assert_eq!(
        message(PortableZipExtractor::new(small).extract_bytes(&big, directory.path())),
        "ZIP expanded size limit exceeded."
    );
}

#[test]
fn crc32_known_answer() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn rejects_hostile_entries_without_writing_outside_the_target() {
    let outer = tempfile::tempdir().unwrap();
    let content = outer.path().join("content");
    fs::create_dir(&content).unwrap();
    let unsafe_path = "Unsafe or nonportable EPUB resource path.";
    let cases: Vec<(Vec<ZipEntry>, &str)> = vec![
        (vec![ZipEntry::stored("../evil.txt", "x")], unsafe_path),
        (vec![ZipEntry::stored("/abs.txt", "x")], unsafe_path),
        (vec![ZipEntry::stored("a\\..\\evil.txt", "x")], unsafe_path),
        (vec![ZipEntry::stored("C:/evil.txt", "x")], unsafe_path),
        (vec![ZipEntry::stored("aux.css", "x")], unsafe_path),
        (vec![ZipEntry::stored("CONIN$", "x")], unsafe_path),
        (vec![ZipEntry::stored("dots./a", "x")], unsafe_path),
        (
            vec![ZipEntry::stored("a.txt", "x").flags(1)],
            "ZIP links, encryption, or entry limit rejected.",
        ),
        (
            vec![ZipEntry::stored("a.txt", "x").flags(0x40)],
            "ZIP links, encryption, or entry limit rejected.",
        ),
        (
            vec![ZipEntry::stored("fifo", "x").mode(0o010644)],
            "Duplicate, aliased, or special ZIP entry.",
        ),
        (
            vec![
                ZipEntry::stored("a.txt", "x"),
                ZipEntry::stored("a.txt", "y"),
            ],
            "Duplicate, aliased, or special ZIP entry.",
        ),
        (
            vec![
                ZipEntry::stored("Dir/a.txt", "x"),
                ZipEntry::stored("dir/b.txt", "y"),
            ],
            "Case or Unicode alias in ZIP resource path.",
        ),
        (
            vec![
                ZipEntry::stored("caf\u{e9}.txt", "x"),
                ZipEntry::stored("cafe\u{301}.txt", "y"),
            ],
            "Case or Unicode alias in ZIP resource path.",
        ),
    ];
    for (entries, expected) in cases {
        let names: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
        let result = extractor().extract_bytes(&zip(&entries), &content);
        assert_eq!(message(result), expected, "{names:?}");
    }
    assert_eq!(
        common::listing(outer.path()),
        ["content"],
        "nothing escaped the target"
    );
    assert!(!outer.path().join("evil.txt").exists());
}

#[test]
fn rejects_a_truncated_deflate_stream_and_a_short_declared_size() {
    let directory = tempfile::tempdir().unwrap();
    let text = "x".repeat(5000);
    let (mut archive, layout) = zip_with_layout(&[ZipEntry::deflated("a.txt", &text)]);
    // Declare one byte fewer than the stream holds, in both headers: the spare output byte catches it.
    let central = archive.len() - 22 - (46 + "a.txt".len());
    for offset in [layout.local_offsets[0] + 22, central + 24] {
        let declared = u32::from_le_bytes(archive[offset..offset + 4].try_into().unwrap()) - 1;
        archive[offset..offset + 4].copy_from_slice(&declared.to_le_bytes());
    }
    assert_eq!(
        message(extractor().extract_bytes(&archive, directory.path())),
        "Corrupt ZIP resource."
    );
    assert_eq!(
        message(extractor().extract_bytes(b"not a zip at all, just text", directory.path())),
        "Malformed, unsupported, or unsafe ZIP directory."
    );
}
