//! `BooksCore/EPUBPublication.swift`, the `publication.json` receipt.
//!
//! The Mac writes it with a default `JSONEncoder()`: compact, keys in declaration order (synthesized
//! `Codable`), `nil` optionals omitted (`encodeIfPresent`), and `/` escaped as `\/`. The model has no
//! dates or floating-point numbers, so there are no date/number strategies to match.
//! [`EpubPublication::to_json`] reproduces that encoding; decoding accepts either slash form and
//! ignores unknown keys, as `JSONDecoder` does.

use std::io;

use serde::{Deserialize, Serialize};

/// An imported edition. Paths are validated package-relative names, never external URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubPublication {
    pub id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub package_path: String,
    pub resources: Vec<EpubResource>,
    pub spine: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_path: Option<String>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_progression: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toc: Option<Vec<EpubNavigationLink>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landmarks: Option<Vec<EpubNavigationLink>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_list: Option<Vec<EpubNavigationLink>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubResource {
    pub id: String,
    pub path: String,
    pub media_type: String,
}

/// Readium-compatible local navigation link; href may include a fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubNavigationLink {
    pub href: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<EpubNavigationLink>>,
}

impl EpubPublication {
    /// Bytes as the Mac's `JSONEncoder().encode(publication)` writes them.
    pub fn to_json(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, SwiftFormatter);
        self.serialize(&mut serializer)
            .expect("serializing strings and arrays to memory cannot fail");
        out
    }

    pub fn from_json(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes)
    }
}

/// Compact output with Foundation's default forward-slash escaping.
struct SwiftFormatter;

impl serde_json::ser::Formatter for SwiftFormatter {
    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut rest = fragment;
        while let Some(index) = rest.find('/') {
            writer.write_all(&rest.as_bytes()[..index])?;
            writer.write_all(br"\/")?;
            rest = &rest[index + 1..];
        }
        writer.write_all(rest.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_foundation_and_round_trips() {
        let publication = EpubPublication {
            id: "ab".into(),
            title: "T".into(),
            authors: vec![],
            package_path: "OEBPS/book.opf".into(),
            resources: vec![EpubResource {
                id: "c".into(),
                path: "OEBPS/c.xhtml".into(),
                media_type: "application/xhtml+xml".into(),
            }],
            spine: vec!["OEBPS/c.xhtml".into()],
            cover_path: None,
            warnings: vec![],
            layout: Some("reflowable".into()),
            languages: None,
            reading_progression: None,
            toc: Some(vec![EpubNavigationLink {
                href: "OEBPS/c.xhtml#x".into(),
                title: "C \"1\"".into(),
                children: None,
            }]),
            landmarks: None,
            page_list: None,
        };
        let text = String::from_utf8(publication.to_json()).unwrap();
        assert_eq!(
            text,
            r#"{"id":"ab","title":"T","authors":[],"packagePath":"OEBPS\/book.opf","resources":[{"id":"c","path":"OEBPS\/c.xhtml","mediaType":"application\/xhtml+xml"}],"spine":["OEBPS\/c.xhtml"],"warnings":[],"layout":"reflowable","toc":[{"href":"OEBPS\/c.xhtml#x","title":"C \"1\""}]}"#
        );
        assert_eq!(
            EpubPublication::from_json(text.as_bytes()).unwrap(),
            publication
        );
        let with_nulls = r#"{"id":"ab","title":"T","authors":[],"packagePath":"p","resources":[],"spine":[],"coverPath":null,"warnings":[],"future":1}"#;
        assert_eq!(
            EpubPublication::from_json(with_nulls.as_bytes())
                .unwrap()
                .cover_path,
            None
        );
    }
}
