//! Test-only ZIP writer (stored and raw-deflate entries, as Python's `zipfile` writes them for the
//! Mac tests) and synthetic EPUB fixtures. It is independent of the reader under test.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::write::DeflateEncoder;
use flate2::Compression;

#[derive(Clone)]
pub struct ZipEntry {
    pub path: String,
    pub data: Vec<u8>,
    pub deflate: bool,
    pub unix_mode: Option<u32>,
    pub flags: u16,
}

impl ZipEntry {
    pub fn stored(path: &str, data: impl AsRef<[u8]>) -> Self {
        ZipEntry {
            path: path.into(),
            data: data.as_ref().to_vec(),
            deflate: false,
            unix_mode: None,
            flags: 0,
        }
    }
    pub fn deflated(path: &str, data: impl AsRef<[u8]>) -> Self {
        ZipEntry {
            deflate: true,
            ..Self::stored(path, data)
        }
    }
    pub fn mode(mut self, mode: u32) -> Self {
        self.unix_mode = Some(mode);
        self
    }
    pub fn flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }
}

/// Offsets of each entry's local header and payload in a written archive.
pub struct Layout {
    pub local_offsets: Vec<usize>,
    pub payload_offsets: Vec<usize>,
}

pub fn zip(entries: &[ZipEntry]) -> Vec<u8> {
    zip_with_layout(entries).0
}

pub fn zip_with_layout(entries: &[ZipEntry]) -> (Vec<u8>, Layout) {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut layout = Layout {
        local_offsets: Vec::new(),
        payload_offsets: Vec::new(),
    };
    for entry in entries {
        let directory = entry.path.ends_with('/');
        let crc = if directory {
            0
        } else {
            crc32fast::hash(&entry.data)
        };
        let payload = if entry.deflate && !directory {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&entry.data).unwrap();
            encoder.finish().unwrap()
        } else {
            entry.data.clone()
        };
        let method: u16 = if entry.deflate && !directory { 8 } else { 0 };
        let flags = entry.flags | if entry.path.is_ascii() { 0 } else { 0x800 };
        let external: u32 = match entry.unix_mode {
            Some(mode) => mode << 16,
            None if directory => (0o40775 << 16) | 0x10,
            None => 0,
        };
        let name = entry.path.as_bytes();
        let offset = out.len();
        layout.local_offsets.push(offset);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        layout.payload_offsets.push(out.len());
        out.extend_from_slice(&payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes()); // made by Unix
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        central.extend_from_slice(&external.to_le_bytes());
        central.extend_from_slice(&(offset as u32).to_le_bytes());
        central.extend_from_slice(name);
    }
    let start = out.len();
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&(start as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    (out, layout)
}

pub const CONTAINER: &str = r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;

pub const CHAPTER: &str = r#"<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><body><p id="p1">Hello</p></body></html>"#;

/// A minimal EPUB 3 package. `manifest` and `metadata` are spliced in verbatim.
pub fn opf(metadata: &str, manifest: &str, spine: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">urn:uuid:12345678-9abc-def0-1234-56789abcdef0</dc:identifier><dc:title>Folder book</dc:title><dc:creator>Folder author</dc:creator><dc:language>en</dc:language>{metadata}</metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/>{manifest}</manifest><spine>{spine}<itemref idref="ch"/></spine></package>"#
    )
}

/// The Mac test's folder book, as a packed EPUB: mimetype stored first, then the package files.
pub fn book_entries(opf_text: &str) -> Vec<ZipEntry> {
    vec![
        ZipEntry::stored("mimetype", "application/epub+zip"),
        ZipEntry::deflated("META-INF/container.xml", CONTAINER),
        ZipEntry::deflated("OEBPS/book.opf", opf_text),
        ZipEntry::deflated("OEBPS/chapter.xhtml", CHAPTER),
    ]
}

pub fn basic_entries() -> Vec<ZipEntry> {
    book_entries(&opf("", "", ""))
}

pub fn epub(extra: Vec<ZipEntry>) -> Vec<u8> {
    let mut entries = basic_entries();
    entries.extend(extra);
    zip(&entries)
}

pub fn write(directory: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// Names directly inside `directory`, sorted.
pub fn listing(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A 1-pixel PNG.
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\0\x05\0\x01\xff\x89\x99=\x1d\0\0\0\0IEND\xaeB`\x82";
