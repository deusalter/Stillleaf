use std::collections::HashSet;

use unicode_normalization::UnicodeNormalization;

use crate::error::{ImportError, Result};

/// Device names the Mac app already refuses in any path component (compared on the text before
/// the first dot, case-insensitively), so books stay portable to Windows.
const RESERVED: [&str; 28] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "COM¹", "COM²",
    "COM³", "LPT¹", "LPT²", "LPT³",
];

/// Windows addition: further names NTFS/Win32 treat as devices. The Mac list above misses them.
const WINDOWS_RESERVED: [&str; 4] = ["COM0", "LPT0", "CONIN$", "CONOUT$"];

/// `EPUBPublicationImporter.safePath`: a package-relative, portable path, returned unchanged.
///
/// Windows additions (extraction writes to NTFS): the `WINDOWS_RESERVED` device names, device
/// names followed by spaces before an extension (`CON .txt`), and components longer than NTFS's
/// 255 UTF-16 units are refused too. Everything the Mac refuses is still refused.
pub fn safe_path(path: &str) -> Result<String> {
    let fail = || ImportError::invalid("Unsafe or nonportable EPUB resource path.");
    if path.is_empty()
        || path.len() > 1024
        || path.starts_with('/')
        || path.contains(['\\', ':', '%', '?', '#', '<', '>', '|', '"', '*'])
        || path.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
    {
        return Err(fail());
    }
    for component in path.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.ends_with('.')
            || component.ends_with(' ')
        {
            return Err(fail());
        }
        // Not all dots (rejected above), so a non-empty dot-separated part exists.
        let stem = component
            .split('.')
            .find(|part| !part.is_empty())
            .unwrap_or("")
            .to_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            return Err(fail());
        }
        // Windows addition.
        let trimmed = stem.trim_end_matches(' ');
        if WINDOWS_RESERVED.contains(&trimmed)
            || RESERVED.contains(&trimmed)
            || component.encode_utf16().count() > 255
        {
            return Err(fail());
        }
    }
    Ok(path.to_owned())
}

/// Foundation's `removingPercentEncoding`: `None` for a malformed escape or non-UTF-8 result.
pub fn remove_percent_encoding(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            let high = bytes.get(i + 1).copied().and_then(hex)?;
            let low = bytes.get(i + 2).copied().and_then(hex)?;
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `NSString.deletingLastPathComponent` for the relative, slash-separated paths used here.
pub(crate) fn deleting_last_path_component(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(index) => &trimmed[..index],
        None => "",
    }
}

/// The alias key: `precomposedStringWithCanonicalMapping.lowercased()`.
pub(crate) fn alias_key(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

fn has_control(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
}

/// `EPUBPublicationImporter.navigationTarget`: resolves `href` against `source` to a manifest path,
/// keeping a raw (still percent-encoded) fragment.
pub(crate) fn navigation_target(
    href: &str,
    source: &str,
    manifest: &HashSet<String>,
) -> Result<String> {
    if href.len() > 8192
        || href.contains(['?', '\\', ':'])
        || href.starts_with('/')
        || has_control(href)
    {
        return Err(ImportError::invalid("Unsafe EPUB navigation target."));
    }
    let (raw_path, fragment) = match href.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (href, None),
    };
    let path = remove_percent_encoding(raw_path)
        .ok_or_else(|| ImportError::invalid("Invalid navigation URL encoding."))?;
    let mut components: Vec<String> = if source.is_empty() {
        Vec::new()
    } else {
        deleting_last_path_component(source)
            .split('/')
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect()
    };
    if path.is_empty() {
        components = source
            .split('/')
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect();
    } else {
        for component in path.split('/') {
            match component {
                ".." => {
                    if components.pop().is_none() {
                        return Err(ImportError::invalid("Navigation escapes the EPUB root."));
                    }
                }
                "." => continue,
                other => components.push(other.to_owned()),
            }
        }
    }
    let normalized = safe_path(&components.join("/"))?;
    if !manifest.contains(&normalized) {
        return Err(ImportError::invalid(
            "Navigation references a missing manifest resource.",
        ));
    }
    if let Some(fragment) = fragment {
        let valid = fragment.len() <= 4096
            && remove_percent_encoding(fragment).is_some_and(|decoded| !has_control(&decoded));
        if !valid {
            return Err(ImportError::invalid("Invalid navigation fragment."));
        }
        return Ok(normalized + "#" + fragment);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_path_matches_the_mac_rules() {
        for good in [
            "OEBPS/chapter.xhtml",
            "mimetype",
            "a b/c.d",
            ".hidden/x",
            "CONSOLE.txt",
            "COM10",
        ] {
            assert!(safe_path(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/abs",
            "a\\b",
            "c:x",
            "a%20b",
            "a?b",
            "a#b",
            "a<b",
            "a*b",
            "a\"b",
            "a|b",
            "a\u{1}b",
            "a//b",
            "./a",
            "a/../b",
            "trail.",
            "trail ",
            "CON",
            "con.xhtml",
            "Nul.txt/a",
            "LPT¹",
            "com3.x",
        ] {
            assert!(safe_path(bad).is_err(), "{bad:?}");
        }
        assert!(safe_path(&"a".repeat(1025)).is_err());
    }

    #[test]
    fn safe_path_adds_windows_device_names() {
        for bad in ["COM0", "lpt0.txt", "CONIN$", "conout$.x", "CON .txt"] {
            assert!(safe_path(bad).is_err(), "{bad:?}");
        }
        assert!(safe_path(&"a".repeat(256)).is_err());
        assert!(safe_path(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn percent_decoding_rejects_malformed_escapes() {
        assert_eq!(remove_percent_encoding("a%20b").as_deref(), Some("a b"));
        assert_eq!(remove_percent_encoding("%C3%A9").as_deref(), Some("é"));
        assert_eq!(remove_percent_encoding("%"), None);
        assert_eq!(remove_percent_encoding("%zz"), None);
        assert_eq!(remove_percent_encoding("%FF"), None);
    }

    #[test]
    fn navigation_targets_resolve_against_their_source() {
        let manifest: HashSet<String> = ["OEBPS/a.xhtml", "OEBPS/text/b.xhtml", "nav.xhtml"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            navigation_target("text/b.xhtml#p%201", "OEBPS/nav.xhtml", &manifest).unwrap(),
            "OEBPS/text/b.xhtml#p%201"
        );
        assert_eq!(
            navigation_target("../a.xhtml", "OEBPS/text/b.xhtml", &manifest).unwrap(),
            "OEBPS/a.xhtml"
        );
        assert_eq!(
            navigation_target("#top", "OEBPS/a.xhtml", &manifest).unwrap(),
            "OEBPS/a.xhtml#top"
        );
        assert_eq!(
            navigation_target("OEBPS/a.xhtml", "", &manifest).unwrap(),
            "OEBPS/a.xhtml"
        );
        assert!(navigation_target("../../x", "OEBPS/a.xhtml", &manifest).is_err());
        assert!(navigation_target("http://x/a", "OEBPS/a.xhtml", &manifest).is_err());
        assert!(navigation_target("missing.xhtml", "OEBPS/a.xhtml", &manifest).is_err());
        assert!(navigation_target("a.xhtml#%", "OEBPS/a.xhtml", &manifest).is_err());
    }
}
