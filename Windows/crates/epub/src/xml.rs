//! A small SAX driver over quick-xml that behaves like Foundation's `XMLParser` with
//! `shouldProcessNamespaces = true` and external entities off, plus the three delegates the Mac
//! importer uses: `PackageXML`, `FontEncryptionXML` and `NavigationXML`.

use std::collections::HashMap;

use quick_xml::escape::{resolve_predefined_entity, unescape};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::NsReader;

use crate::publication::EpubNavigationLink;

pub(crate) const OPF_NS: &str = "http://www.idpf.org/2007/opf";
pub(crate) const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
pub(crate) const CONTAINER_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:container";
const XMLENC_NS: &str = "http://www.w3.org/2001/04/xmlenc#";
const OPS_NS: &str = "http://www.idpf.org/2007/ops";
const NCX_NS: &str = "http://www.daisy.org/z3986/2005/ncx/";
const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";

/// One attribute: its qualified name as written (the `XMLParser` dictionary key), its resolved
/// namespace, and its normalized, unescaped value. Namespace declarations are not attributes.
pub(crate) struct Attribute {
    pub qname: String,
    pub local: String,
    pub namespace: Option<String>,
    pub value: String,
}

pub(crate) struct Attributes(Vec<Attribute>);

impl Attributes {
    pub fn get(&self, qname: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|a| a.qname == qname)
            .map(|a| a.value.as_str())
    }
    fn iter(&self) -> impl Iterator<Item = &Attribute> {
        self.0.iter()
    }
}

/// `false` from any callback is `abortParsing()`.
pub(crate) trait Delegate {
    fn start(&mut self, name: &str, namespace: Option<&str>, attributes: &Attributes) -> bool;
    fn end(&mut self, name: &str) -> bool;
    fn characters(&mut self, text: &str) -> bool;
    /// `XMLParser` reports CDATA separately; delegates without a CDATA handler ignore it.
    fn cdata(&mut self, _text: &str) -> bool {
        true
    }
}

/// `XMLParser.parse()`: `true` only for a well-formed document with one root that no delegate aborted.
pub(crate) fn parse(text: &str, delegate: &mut impl Delegate) -> bool {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut reader = NsReader::from_str(text);
    let config = reader.config_mut();
    config.expand_empty_elements = true;
    config.check_end_names = true;
    let mut depth = 0usize;
    let mut seen_root = false;
    loop {
        let (resolved, event) = match reader.read_resolved_event() {
            Ok(value) => value,
            Err(_) => return false,
        };
        let namespace = match resolved {
            ResolveResult::Bound(ns) => std::str::from_utf8(ns.as_ref()).ok().map(str::to_owned),
            _ => None,
        };
        let proceed = match event {
            Event::Start(element) => {
                if depth == 0 && seen_root {
                    return false;
                }
                seen_root = true;
                depth += 1;
                let Some(attributes) = attributes(&reader, &element) else {
                    return false;
                };
                let local = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                delegate.start(&local, namespace.as_deref(), &attributes)
            }
            Event::End(element) => {
                depth = depth.saturating_sub(1);
                let local = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                delegate.end(&local)
            }
            Event::Text(content) => {
                let Ok(content) = content.xml_content() else {
                    return false;
                };
                if depth == 0 {
                    content
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
                } else {
                    delegate.characters(&content)
                }
            }
            Event::CData(content) => {
                let Ok(content) = content.decode() else {
                    return false;
                };
                depth > 0 && delegate.cdata(&content)
            }
            Event::GeneralRef(reference) => {
                if depth == 0 {
                    return false;
                }
                let resolved = match reference.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    Ok(None) => {
                        let Ok(name) = reference.decode() else {
                            return false;
                        };
                        match resolve_predefined_entity(&name) {
                            Some(value) => value.to_owned(),
                            // Undeclared entities are fatal in libxml2 as well.
                            None => return false,
                        }
                    }
                    Err(_) => return false,
                };
                delegate.characters(&resolved)
            }
            Event::Eof => break,
            Event::Empty(_) => return false, // unreachable with expanded empty elements
            Event::Comment(_) | Event::PI(_) | Event::Decl(_) | Event::DocType(_) => true,
        };
        if !proceed {
            return false;
        }
    }
    seen_root && depth == 0
}

fn attributes(reader: &NsReader<&[u8]>, element: &BytesStart) -> Option<Attributes> {
    let mut result = Vec::new();
    for attribute in element.attributes().with_checks(true) {
        let attribute = attribute.ok()?;
        let key = attribute.key;
        let qname = std::str::from_utf8(key.as_ref()).ok()?.to_owned();
        if qname == "xmlns" || qname.starts_with("xmlns:") {
            continue;
        }
        let (resolved, local) = reader.resolve_attribute(key);
        let namespace = match resolved {
            ResolveResult::Bound(ns) => std::str::from_utf8(ns.as_ref()).ok().map(str::to_owned),
            _ => None,
        };
        // Attribute-value normalization: literal line ends and tabs become spaces before references.
        let raw = std::str::from_utf8(&attribute.value)
            .ok()?
            .replace("\r\n", " ")
            .replace(['\r', '\n', '\t'], " ");
        let value = unescape(&raw).ok()?.into_owned();
        result.push(Attribute {
            qname,
            local: String::from_utf8_lossy(local.as_ref()).into_owned(),
            namespace,
            value,
        });
    }
    Some(Attributes(result))
}

/// `PackageXML`: container.xml and OPF metadata, manifest, spine and guide.
#[derive(Default)]
pub(crate) struct PackageXml {
    pub package: Option<String>,
    pub cover_id: Option<String>,
    pub items: Vec<Item>,
    pub spine: Vec<String>,
    pub titles: Vec<String>,
    pub authors: Vec<String>,
    pub root_name: Option<String>,
    pub root_namespace: Option<String>,
    pub root_version: Option<String>,
    pub unique_identifier: Option<String>,
    pub identifier_values: Vec<String>,
    /// Non-unique dc:identifier values; only used to find an Adobe urn:uuid font key.
    pub other_identifier_values: Vec<String>,
    other_identifier: bool,
    other_value: String,
    elements: Vec<String>,
    metadata_namespace: Option<String>,
    pub fixed_layout: bool,
    pub languages: Vec<String>,
    pub reading_progression: Option<String>,
    pub toc_id: Option<String>,
    pub guide: Vec<(String, String)>,
    depth: usize,
    field: Option<String>,
    value: String,
}

pub(crate) struct Item {
    pub id: String,
    pub href: String,
    pub media_type: String,
    pub properties: String,
}

impl Delegate for PackageXml {
    fn start(&mut self, name: &str, namespace: Option<&str>, a: &Attributes) -> bool {
        let owned = |key: &str| a.get(key).map(str::to_owned);
        if self.depth == 0 {
            self.root_name = Some(name.to_owned());
            self.root_namespace = namespace.map(str::to_owned);
            self.root_version = owned("version");
            self.unique_identifier = owned("unique-identifier");
        }
        self.depth += 1;
        if self.depth > 128 || self.field.as_deref() == Some("identifier") {
            return false;
        }
        if self.depth == 2 && name == "metadata" {
            self.metadata_namespace = namespace.map(str::to_owned);
        }
        let parent = self.elements.last().cloned();
        self.elements.push(name.to_owned());
        match name {
            "rootfile" => {
                if a.get("media-type") == Some("application/oebps-package+xml")
                    && self.package.is_none()
                {
                    self.package = owned("full-path");
                }
            }
            "item" => self.items.push(Item {
                id: owned("id").unwrap_or_default(),
                href: owned("href").unwrap_or_default(),
                media_type: owned("media-type").unwrap_or_default(),
                properties: owned("properties").unwrap_or_default(),
            }),
            "spine" => {
                self.reading_progression = owned("page-progression-direction");
                self.toc_id = owned("toc");
            }
            "reference" => {
                if let Some(href) = owned("href") {
                    let title = owned("title").or_else(|| owned("type")).unwrap_or_default();
                    self.guide.push((href, title));
                }
            }
            "itemref" => {
                if a.get("linear") != Some("no") {
                    self.spine.push(owned("idref").unwrap_or_default());
                }
                if a.get("properties")
                    .unwrap_or("")
                    .split(' ')
                    .any(|p| p == "rendition:layout-pre-paginated")
                {
                    self.fixed_layout = true;
                }
            }
            "meta" => {
                if a.get("name") == Some("cover") {
                    self.cover_id = owned("content");
                }
                if a.get("property") == Some("rendition:layout") {
                    self.field = Some("meta".into());
                    self.value.clear();
                }
                if a.get("name") == Some("fixed-layout")
                    && a.get("content").is_some_and(|c| c.to_lowercase() == "true")
                {
                    self.fixed_layout = true;
                }
            }
            "title" | "creator" => {
                self.field = Some(name.to_owned());
                self.value.clear();
            }
            "identifier" => {
                if self.depth == 3
                    && parent.as_deref() == Some("metadata")
                    && self.metadata_namespace.as_deref() == Some(OPF_NS)
                    && namespace == Some(DC_NS)
                {
                    let unique = self.unique_identifier.as_deref().filter(|u| !u.is_empty());
                    if unique.is_some() && a.get("id") == unique {
                        self.field = Some(name.to_owned());
                        self.value.clear();
                    } else if self.other_identifier_values.len() < 32 {
                        self.other_identifier = true;
                        self.other_value.clear();
                    }
                }
            }
            "language" if namespace == Some(DC_NS) => {
                self.field = Some(name.to_owned());
                self.value.clear();
            }
            _ => {}
        }
        true
    }

    fn characters(&mut self, text: &str) -> bool {
        if self.field.is_some() {
            self.value.push_str(text);
        }
        if self.other_identifier && self.other_value.len() < 1024 {
            self.other_value.push_str(text);
        }
        true
    }

    fn cdata(&mut self, text: &str) -> bool {
        self.characters(text)
    }

    fn end(&mut self, name: &str) -> bool {
        self.depth = self.depth.saturating_sub(1);
        self.elements.pop();
        if self.other_identifier && name == "identifier" {
            self.other_identifier_values
                .push(std::mem::take(&mut self.other_value));
            self.other_identifier = false;
        }
        if self.field.as_deref() == Some(name) {
            let field = self.field.take().unwrap_or_default();
            if field == "identifier" {
                self.identifier_values.push(self.value.clone());
            }
            let text = self.value.trim_matches(is_whitespace_or_newline).to_owned();
            if !text.is_empty() {
                match field.as_str() {
                    "title" => self.titles.push(text),
                    "creator" => self.authors.push(text),
                    "language" => self.languages.push(text),
                    "meta" if text == "pre-paginated" => self.fixed_layout = true,
                    _ => {}
                }
            }
        }
        true
    }
}

/// `CharacterSet.whitespacesAndNewlines`: Unicode general category Z*, tab, and newlines.
pub(crate) fn is_whitespace_or_newline(c: char) -> bool {
    c.is_whitespace()
}

/// `FontEncryptionXML`: a deliberately narrow XML Encryption subset, IDPF and Adobe font
/// obfuscation only, never DRM or external transforms.
#[derive(Default)]
pub(crate) struct FontEncryptionXml {
    pub targets: Vec<(String, String)>,
    algorithm: String,
    stack: Vec<String>,
    method: bool,
    reference: bool,
    cipher: bool,
}

pub(crate) const IDPF_ALGORITHM: &str = "http://www.idpf.org/2008/embedding";
pub(crate) const ADOBE_ALGORITHM: &str = "http://ns.adobe.com/pdf/enc#RC";

impl Delegate for FontEncryptionXml {
    fn start(&mut self, name: &str, namespace: Option<&str>, a: &Attributes) -> bool {
        let parent = self.stack.last().map(String::as_str);
        match (self.stack.len(), name, parent) {
            (0, "encryption", None) => {
                if namespace != Some(CONTAINER_NS) {
                    return false;
                }
            }
            (1, "EncryptedData", Some("encryption")) => {
                if namespace != Some(XMLENC_NS) {
                    return false;
                }
                self.method = false;
                self.reference = false;
                self.cipher = false;
                self.algorithm.clear();
            }
            (2, "EncryptionMethod", Some("EncryptedData")) => {
                let Some(value) = a.get("Algorithm") else {
                    return false;
                };
                if namespace != Some(XMLENC_NS)
                    || self.method
                    || !(value == IDPF_ALGORITHM || value == ADOBE_ALGORITHM)
                {
                    return false;
                }
                self.method = true;
                self.algorithm = value.to_owned();
            }
            (2, "CipherData", Some("EncryptedData")) => {
                if namespace != Some(XMLENC_NS) || self.cipher {
                    return false;
                }
                self.cipher = true;
            }
            (3, "CipherReference", Some("CipherData")) => {
                let Some(uri) = a.get("URI") else {
                    return false;
                };
                if namespace != Some(XMLENC_NS)
                    || self.reference
                    || uri.is_empty()
                    || uri.len() > 8192
                {
                    return false;
                }
                // XML Encryption orders EncryptionMethod before CipherData.
                if !self.method {
                    return false;
                }
                self.reference = true;
                self.targets.push((uri.to_owned(), self.algorithm.clone()));
            }
            _ => return false,
        }
        // xml:base would change URI meaning and is intentionally unsupported.
        let allowed: &[&str] = match name {
            "EncryptionMethod" => &["Algorithm"],
            "CipherReference" => &["URI"],
            _ => &[],
        };
        if a.iter()
            .any(|attribute| !allowed.contains(&attribute.qname.as_str()))
        {
            return false;
        }
        self.stack.push(name.to_owned());
        true
    }

    fn characters(&mut self, text: &str) -> bool {
        text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    }

    fn cdata(&mut self, text: &str) -> bool {
        self.characters(text)
    }

    fn end(&mut self, name: &str) -> bool {
        if name == "EncryptedData" && !(self.method && self.reference && self.cipher) {
            return false;
        }
        self.stack.pop();
        true
    }
}

struct NavNode {
    depth: usize,
    href: Option<String>,
    title: String,
    children: Vec<EpubNavigationLink>,
}

/// `NavigationXML`: bounded XML-only extraction of an EPUB 3 nav document or an EPUB 2 NCX.
pub(crate) struct NavigationXml {
    ncx: bool,
    pub sections: HashMap<String, Vec<EpubNavigationLink>>,
    pub valid_root: bool,
    depth: usize,
    section_depth: usize,
    text_depth: Option<usize>,
    count: usize,
    section: Option<String>,
    nodes: Vec<NavNode>,
}

impl NavigationXml {
    pub fn new(ncx: bool) -> Self {
        NavigationXml {
            ncx,
            sections: HashMap::new(),
            valid_root: false,
            depth: 0,
            section_depth: 0,
            text_depth: None,
            count: 0,
            section: None,
            nodes: Vec::new(),
        }
    }
}

impl Delegate for NavigationXml {
    fn start(&mut self, name: &str, namespace: Option<&str>, a: &Attributes) -> bool {
        self.depth += 1;
        if self.depth > 128 {
            return false;
        }
        if self.depth == 1 {
            self.valid_root = if self.ncx {
                name == "ncx" && namespace == Some(NCX_NS)
            } else {
                name == "html" && namespace == Some(XHTML_NS)
            };
        }
        if self.section.is_none() {
            if self.ncx && (name == "navMap" || name == "pageList") {
                self.section = Some(if name == "navMap" { "toc" } else { "page-list" }.to_owned());
                self.section_depth = self.depth;
            } else if !self.ncx && name == "nav" {
                // A prefixed `type` attribute whose prefix is bound to the OPS namespace (`epub:type`).
                let kind = a
                    .iter()
                    .find(|attribute| {
                        attribute.local == "type"
                            && attribute.qname.contains(':')
                            && attribute.namespace.as_deref() == Some(OPS_NS)
                    })
                    .map(|attribute| attribute.value.as_str())
                    .unwrap_or("");
                self.section = kind
                    .split(char::is_whitespace)
                    .filter(|t| !t.is_empty())
                    .find(|t| ["toc", "landmarks", "page-list"].contains(t))
                    .map(str::to_owned);
                self.section_depth = self.depth;
            }
            if let Some(section) = &self.section {
                self.sections.entry(section.clone()).or_default();
            }
        }
        if self.section.is_none() {
            return true;
        }
        if (self.ncx && (name == "navPoint" || name == "pageTarget")) || (!self.ncx && name == "li")
        {
            self.count += 1;
            if self.count > 10000 || self.nodes.len() >= 32 {
                return false;
            }
            self.nodes.push(NavNode {
                depth: self.depth,
                href: None,
                title: String::new(),
                children: Vec::new(),
            });
        }
        let depth = self.depth;
        let Some(node) = self.nodes.last_mut() else {
            return true;
        };
        if !self.ncx && name == "a" {
            node.href = a.get("href").map(str::to_owned);
            self.text_depth = Some(depth);
        }
        if self.ncx && name == "content" {
            node.href = a.get("src").map(str::to_owned);
        }
        if self.ncx && name == "text" {
            self.text_depth = Some(depth);
        }
        true
    }

    fn characters(&mut self, text: &str) -> bool {
        if self.text_depth.is_some() {
            if let Some(node) = self.nodes.last_mut() {
                node.title.push_str(text);
                if node.title.len() > 16384 {
                    return false;
                }
            }
        }
        true
    }

    fn end(&mut self, _name: &str) -> bool {
        if self.text_depth == Some(self.depth) {
            self.text_depth = None;
        }
        if self
            .nodes
            .last()
            .is_some_and(|node| node.depth == self.depth)
        {
            let node = self.nodes.pop().expect("checked above");
            let links = match node.href {
                Some(href) => vec![EpubNavigationLink {
                    href,
                    title: node.title.split_whitespace().collect::<Vec<_>>().join(" "),
                    children: if node.children.is_empty() {
                        None
                    } else {
                        Some(node.children)
                    },
                }],
                None => node.children,
            };
            if let Some(parent) = self.nodes.last_mut() {
                parent.children.extend(links);
            } else if let Some(section) = &self.section {
                self.sections
                    .entry(section.clone())
                    .or_default()
                    .extend(links);
            }
        }
        if self.section_depth == self.depth {
            self.section = None;
        }
        self.depth = self.depth.saturating_sub(1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaced_package_metadata() {
        let opf = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid"> urn:x </dc:identifier><dc:identifier>other</dc:identifier><dc:title> A &amp; B </dc:title><dc:title><![CDATA[Second]]></dc:title><dc:language>en</dc:language><meta name="cover" content="img"/></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml" properties="nav"/></manifest><spine page-progression-direction="rtl"><itemref idref="c"/><itemref idref="x" linear="no"/></spine></package>"#;
        let mut package = PackageXml::default();
        assert!(parse(opf, &mut package));
        assert_eq!(package.root_name.as_deref(), Some("package"));
        assert_eq!(package.root_namespace.as_deref(), Some(OPF_NS));
        assert_eq!(package.titles, ["A & B", "Second"]);
        assert_eq!(package.identifier_values, [" urn:x "]);
        assert_eq!(package.other_identifier_values, ["other"]);
        assert_eq!(package.languages, ["en"]);
        assert_eq!(package.spine, ["c"]);
        assert_eq!(package.cover_id.as_deref(), Some("img"));
        assert_eq!(package.reading_progression.as_deref(), Some("rtl"));
    }

    #[test]
    fn rejects_malformed_documents() {
        for bad in [
            "<a><b></a>",
            "<a/><b/>",
            "<a>&nbsp;</a>",
            "",
            "text<a/>",
            "<a x='1' x='2'/>",
            "<a>",
        ] {
            assert!(!parse(bad, &mut PackageXml::default()), "{bad}");
        }
    }
}
