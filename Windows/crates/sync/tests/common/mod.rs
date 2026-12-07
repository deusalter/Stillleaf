//! Fixtures shared by the sync crate's tests.
#![allow(dead_code)]

use std::path::Path;

use serde_json::{json, Value};
use stillleaf_epub::{EpubPublication, EpubResource};

/// `EPUBPublication(id:title:…resources:spine:)` for paths given as both resources and spine.
pub fn publication(id: &str, resources: &[&str], spine: &[&str]) -> EpubPublication {
    EpubPublication {
        id: id.into(),
        title: "Fixture".into(),
        authors: vec![],
        package_path: "package.opf".into(),
        resources: resources
            .iter()
            .map(|p| EpubResource {
                id: p.to_string(),
                path: p.to_string(),
                media_type: "application/xhtml+xml".into(),
            })
            .collect(),
        spine: spine.iter().map(|s| s.to_string()).collect(),
        cover_path: None,
        warnings: vec![],
        layout: None,
        languages: None,
        reading_progression: None,
        toc: None,
        landmarks: None,
        page_list: None,
    }
}

pub fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

pub fn parse(data: &[u8]) -> Value {
    serde_json::from_slice(data).unwrap()
}

/// A stored (uncompressed) ZIP, `mimetype` first, as `Windows/scripts/make-sample-epub.mjs` writes.
pub fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let crc = stillleaf_epub::crc32(data);
        let offset = out.len() as u32;
        let mut local = Vec::new();
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0u16.to_le_bytes()); // flags
        local.extend_from_slice(&0u16.to_le_bytes()); // stored
        local.extend_from_slice(&0u32.to_le_bytes()); // time and date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(name.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&local);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // made by
        central.extend_from_slice(&20u16.to_le_bytes()); // needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // stored
        central.extend_from_slice(&0u32.to_le_bytes()); // time and date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 12]); // extra, comment, disk, internal and external attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let directory_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The scenario's one-chapter book, "The Shared Book" by A. Reader.
pub fn write_shared_epub(path: &Path) {
    let container = r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="EPUB/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let opf = r#"<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:5a7ed000-0000-4000-8000-000000000001</dc:identifier><dc:title>The Shared Book</dc:title><dc:creator>A. Reader</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>"#;
    let chapter = r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title></head><body><p>One page of a shared book.</p></body></html>"#;
    let data = zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container.as_bytes()),
        ("EPUB/book.opf", opf.as_bytes()),
        ("EPUB/chapter.xhtml", chapter.as_bytes()),
    ]);
    std::fs::write(path, data).unwrap();
}

/// A minimal valid state for `id`.
pub fn state(id: &str) -> Value {
    json!({
        "schemaVersion": 1, "editionId": id, "revision": 0, "position": null,
        "preferences": {"theme": "system", "fontFamily": "publisher", "fontSize": 1.2, "lineHeight": 1.6, "measure": 65},
        "bookmarks": [], "annotations": []
    })
}
