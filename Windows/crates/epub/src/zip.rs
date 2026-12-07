//! `PortableZIPExtractor.swift` and `EPUBPublicationImporter.preflightZIP`: a hand-written ZIP reader
//! with the Mac's safety rules. ZIP64 and split archives are intentionally unsupported.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use flate2::{Decompress, FlushDecompress};

use crate::error::{ImportError, Result};
use crate::importer::Limits;
use crate::paths::{alias_key, safe_path};

const END_OF_CENTRAL_DIRECTORY: usize = 0x0605_4b50;
const CENTRAL_HEADER: usize = 0x0201_4b50;
const LOCAL_HEADER: usize = 0x0403_4b50;
/// Bit 0 (encrypted) and bit 6 (strong encryption).
const ENCRYPTION_FLAGS: usize = 0x0041;
const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;

/// CRC-32 (IEEE 802.3), the checksum every ZIP entry records.
pub fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

fn u16_at(data: &[u8], p: usize) -> usize {
    data[p] as usize | (data[p + 1] as usize) << 8
}

fn u32_at(data: &[u8], p: usize) -> usize {
    u16_at(data, p) | u16_at(data, p + 2) << 16
}

/// The end-of-central-directory record: the last signature whose comment reaches exactly to EOF.
fn find_end(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let lowest = data.len().saturating_sub(65557);
    (lowest..=data.len() - 22).rev().find(|&offset| {
        u32_at(data, offset) == END_OF_CENTRAL_DIRECTORY
            && offset + 22 + u16_at(data, offset + 20) == data.len()
    })
}

fn alias_check(name: &str, components: &mut HashMap<String, String>) -> bool {
    let mut parent = String::new();
    for component in name.split('/').filter(|c| !c.is_empty()) {
        if !parent.is_empty() {
            parent.push('/');
        }
        parent.push_str(component);
        let key = alias_key(&parent);
        if components
            .get(&key)
            .is_some_and(|existing| *existing != parent)
        {
            return false;
        }
        components.insert(key, parent.clone());
    }
    true
}

/// Raw central-directory validation that precedes extraction: every offset bounded, local headers
/// consistent with the directory, no overlapping entries, no encryption, only stored/deflate, sizes
/// and expansion ratios within `limits`, and safe, unique, alias-free names.
pub(crate) fn preflight_zip(data: &[u8], limits: &Limits) -> Result<()> {
    let fail = || ImportError::invalid("Malformed, unsupported, or unsafe ZIP directory.");
    let end = find_end(data).ok_or_else(fail)?;
    if u16_at(data, end + 4) != 0
        || u16_at(data, end + 6) != 0
        || u16_at(data, end + 8) != u16_at(data, end + 10)
    {
        return Err(fail());
    }
    let count = u16_at(data, end + 10);
    let length = u32_at(data, end + 12);
    let start = u32_at(data, end + 16);
    if !(count > 0
        && count < 65535
        && count <= limits.entries
        && start < end
        && length == end - start)
    {
        return Err(fail());
    }
    let mut cursor = start;
    let mut expanded = 0usize;
    let mut names = HashSet::new();
    let mut aliases = HashMap::new();
    let mut regions: Vec<Range<usize>> = Vec::new();
    for _ in 0..count {
        if !(cursor + 46 <= end && u32_at(data, cursor) == CENTRAL_HEADER) {
            return Err(fail());
        }
        let flags = u16_at(data, cursor + 8);
        let method = u16_at(data, cursor + 10);
        let compressed = u32_at(data, cursor + 20);
        let size = u32_at(data, cursor + 24);
        let n = u16_at(data, cursor + 28);
        let extra = u16_at(data, cursor + 30);
        let comment = u16_at(data, cursor + 32);
        let local = u32_at(data, cursor + 42);
        if !(flags & ENCRYPTION_FLAGS == 0
            && (method == 0 || method == 8)
            && u16_at(data, cursor + 34) == 0
            && cursor + 46 + n + extra + comment <= end
            && n > 0
            && compressed < 0xffff_ffff
            && size <= limits.resource_bytes
            && size <= limits.expanded_bytes.saturating_sub(expanded)
            && size <= compressed.max(1) * 1000)
        {
            return Err(fail());
        }
        let raw = &data[cursor + 46..cursor + 46 + n];
        let mut name = std::str::from_utf8(raw).map_err(|_| fail())?;
        if let Some(stripped) = name.strip_suffix('/') {
            name = stripped;
        }
        let name = safe_path(name)?;
        if !names.insert(name.clone()) || !alias_check(&name, &mut aliases) {
            return Err(fail());
        }
        if !(local + 30 <= start
            && u32_at(data, local) == LOCAL_HEADER
            && u16_at(data, local + 6) == flags
            && u16_at(data, local + 8) == method
            && u16_at(data, local + 26) == n)
        {
            return Err(fail());
        }
        let payload = local + 30 + n + u16_at(data, local + 28);
        if !(payload <= start
            && compressed <= start - payload
            && &data[local + 30..local + 30 + n] == raw)
        {
            return Err(fail());
        }
        if flags & 8 == 0
            && !(u32_at(data, local + 18) == compressed
                && u32_at(data, local + 22) == size
                && u32_at(data, local + 14) == u32_at(data, cursor + 16))
        {
            return Err(fail());
        }
        let region = local..payload + compressed;
        if regions
            .iter()
            .any(|r| r.start < region.end && region.start < r.end)
        {
            return Err(fail());
        }
        regions.push(region);
        expanded += size;
        cursor += 46 + n + extra + comment;
    }
    if cursor != end {
        return Err(fail());
    }
    Ok(())
}

struct Entry {
    name: String,
    flags: usize,
    method: usize,
    crc: u32,
    compressed: usize,
    size: usize,
    local_offset: usize,
    host: usize,
    external_attributes: u32,
}

/// Extracts an EPUB whose central directory preflight has already validated. It applies the same
/// entry rules as the Mac: no encryption, links or special files, safe and alias-free paths, bounded
/// sizes, and an exact length and CRC-32 for every file.
#[derive(Debug, Clone)]
pub struct PortableZipExtractor {
    pub limits: Limits,
}

impl PortableZipExtractor {
    pub fn new(limits: Limits) -> Self {
        PortableZipExtractor { limits }
    }

    pub fn extract(&self, archive: &Path, content: &Path) -> Result<BTreeSet<String>> {
        let data = fs::read(archive)?;
        self.extract_bytes(&data, content)
    }

    /// Returns the names of the regular files written below `content`.
    pub fn extract_bytes(&self, data: &[u8], content: &Path) -> Result<BTreeSet<String>> {
        let links = || ImportError::invalid("ZIP links, encryption, or entry limit rejected.");
        let mut names = BTreeSet::new();
        let mut aliases = HashSet::new();
        let mut components = HashMap::new();
        let mut total = 0usize;
        for (index, entry) in Self::entries(data)?.into_iter().enumerate() {
            if index + 1 > self.limits.entries || entry.flags & ENCRYPTION_FLAGS != 0 {
                return Err(links());
            }
            let kind = Self::file_type(&entry);
            if kind == S_IFLNK {
                return Err(links());
            }
            let directory = kind == S_IFDIR;
            let mut name = entry.name.as_str();
            if directory {
                if let Some(stripped) = name.strip_suffix('/') {
                    name = stripped;
                }
            }
            let name = safe_path(name)?;
            if !alias_check(&name, &mut components) {
                return Err(ImportError::invalid(
                    "Case or Unicode alias in ZIP resource path.",
                ));
            }
            if !aliases.insert(alias_key(&name)) || !(kind == S_IFREG || directory) {
                return Err(ImportError::invalid(
                    "Duplicate, aliased, or special ZIP entry.",
                ));
            }
            let target = join(content, &name);
            if directory {
                fs::create_dir_all(&target)?;
                continue;
            }
            if !(entry.size <= self.limits.resource_bytes
                && entry.size <= self.limits.expanded_bytes.saturating_sub(total))
            {
                return Err(ImportError::invalid("ZIP expanded size limit exceeded."));
            }
            let bytes = Self::payload(&entry, data)?;
            if bytes.len() != entry.size {
                return Err(ImportError::invalid("Truncated ZIP resource."));
            }
            if crc32(&bytes) != entry.crc {
                return Err(ImportError::invalid("Corrupt ZIP resource."));
            }
            total += bytes.len();
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            // `create_new` never replaces a file; the alias rules above already exclude that case.
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|_| ImportError::invalid("Cannot stage resource."))?;
            output.write_all(&bytes)?;
            names.insert(name);
        }
        Ok(names)
    }

    /// Central-directory records in archive order.
    fn entries(data: &[u8]) -> Result<Vec<Entry>> {
        let fail = || ImportError::invalid("Malformed, unsupported, or unsafe ZIP directory.");
        let end = find_end(data).ok_or_else(fail)?;
        let mut cursor = u32_at(data, end + 16);
        let mut result = Vec::new();
        for _ in 0..u16_at(data, end + 10) {
            if !(cursor + 46 <= end && u32_at(data, cursor) == CENTRAL_HEADER) {
                return Err(fail());
            }
            let n = u16_at(data, cursor + 28);
            let extra = u16_at(data, cursor + 30);
            let comment = u16_at(data, cursor + 32);
            if cursor + 46 + n > end {
                return Err(fail());
            }
            let name = std::str::from_utf8(&data[cursor + 46..cursor + 46 + n])
                .map_err(|_| fail())?
                .to_owned();
            result.push(Entry {
                name,
                flags: u16_at(data, cursor + 8),
                method: u16_at(data, cursor + 10),
                crc: u32_at(data, cursor + 16) as u32,
                compressed: u32_at(data, cursor + 20),
                size: u32_at(data, cursor + 24),
                local_offset: u32_at(data, cursor + 42),
                host: u16_at(data, cursor + 4) >> 8,
                external_attributes: u32_at(data, cursor + 38) as u32,
            });
            cursor += 46 + n + extra + comment;
        }
        Ok(result)
    }

    /// The POSIX file type, read as libarchive does: Unix hosts carry a mode in the high attribute
    /// bits; otherwise a trailing slash or the DOS directory bit marks a directory.
    fn file_type(entry: &Entry) -> u32 {
        let unix_type = entry.external_attributes >> 16 & S_IFMT;
        if entry.host == 3 && unix_type != 0 {
            return unix_type;
        }
        if entry.name.ends_with('/') || entry.external_attributes & 0x10 != 0 {
            return S_IFDIR;
        }
        S_IFREG
    }

    fn payload(entry: &Entry, data: &[u8]) -> Result<Vec<u8>> {
        let malformed = || ImportError::invalid("Truncated or malformed ZIP archive.");
        // Preflight bounds these offsets; checking again keeps direct callers from panicking.
        if entry.local_offset + 30 > data.len() {
            return Err(malformed());
        }
        let start = entry.local_offset
            + 30
            + u16_at(data, entry.local_offset + 26)
            + u16_at(data, entry.local_offset + 28);
        if start + entry.compressed > data.len() {
            return Err(malformed());
        }
        let source = &data[start..start + entry.compressed];
        match entry.method {
            0 => Ok(source.to_vec()),
            8 => {
                if entry.size == 0 {
                    return Ok(Vec::new());
                }
                // One spare byte proves the stream holds no more than the declared length.
                let mut output = vec![0u8; entry.size + 1];
                let mut inflater = Decompress::new(false);
                inflater
                    .decompress(source, &mut output, FlushDecompress::Finish)
                    .map_err(|_| ImportError::invalid("Corrupt ZIP resource."))?;
                let written = inflater.total_out() as usize;
                if written != entry.size {
                    return Err(ImportError::invalid("Corrupt ZIP resource."));
                }
                output.truncate(written);
                Ok(output)
            }
            _ => Err(ImportError::invalid(
                "Malformed, unsupported, or unsafe ZIP directory.",
            )),
        }
    }
}

/// Joins a validated slash-separated name one component at a time, so Windows sees `\` separators.
pub(crate) fn join(root: &Path, name: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for component in name.split('/') {
        path.push(component);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::crc32;

    #[test]
    fn crc32_known_answer() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }
}
