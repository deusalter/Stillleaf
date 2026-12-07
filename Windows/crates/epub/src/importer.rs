//! `EPUBPublicationImporter.swift`: validate an EPUB, stage it privately, and commit
//! `<root>/<edition>/{original.epub, resources/, publication.json}` with one directory rename.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::error::{ImportError, Result};
use crate::paths::{
    deleting_last_path_component, navigation_target, remove_percent_encoding, safe_path,
};
use crate::publication::{EpubNavigationLink, EpubPublication, EpubResource};
use crate::xml::{
    self, FontEncryptionXml, NavigationXml, PackageXml, ADOBE_ALGORITHM, CONTAINER_NS,
    IDPF_ALGORITHM, OPF_NS,
};
use crate::zip::{join, preflight_zip, PortableZipExtractor};

/// Import bounds, identical to the Mac's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub compressed_bytes: usize,
    pub expanded_bytes: usize,
    pub resource_bytes: usize,
    pub entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            compressed_bytes: 128 * 1024 * 1024,
            expanded_bytes: 256 * 1024 * 1024,
            resource_bytes: 32 * 1024 * 1024,
            entries: 10000,
        }
    }
}

/// FairPlay rights files that mark an Apple Books Store purchase. Such books are never imported.
pub const RIGHTS_FILES: [&str; 2] = ["META-INF/sinf.xml", "META-INF/rights.xml"];

/// The single warning every receipt carries.
pub const PUBLICATION_WARNING: &str = "Publication content is untrusted; the reader must sanitize scripts and deny external requests.";

const FONT_TYPES: [&str; 17] = [
    "font/otf",
    "font/ttf",
    "font/woff",
    "font/woff2",
    "font/sfnt",
    "font/opentype",
    "font/truetype",
    "application/vnd.ms-opentype",
    "application/font-sfnt",
    "application/font-woff",
    "application/x-font-ttf",
    "application/x-font-otf",
    "application/x-font-opentype",
    "application/x-font-truetype",
    "application/x-font-woff",
    "application/font-ttf",
    "application/font-otf",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStatus {
    /// A new edition was committed.
    Imported,
    /// The same bytes were already imported; the existing, re-verified edition is returned.
    Duplicate,
}

/// `EPUBPublicationImportResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOutcome {
    pub status: ImportStatus,
    /// Lowercase hex SHA-256 of the original EPUB bytes; also `publication.id`.
    pub edition_id: String,
    pub publication: EpubPublication,
    pub directory: PathBuf,
}

impl ImportOutcome {
    pub fn already_imported(&self) -> bool {
        self.status == ImportStatus::Duplicate
    }
}

/// `EPUBLibraryRecovery`.
#[derive(Debug)]
pub struct LibraryRecovery {
    pub publications: Vec<ImportOutcome>,
    /// At most 20 messages, each at most 512 characters; omitted failures remain counted.
    pub warnings: Vec<String>,
    pub failed_count: usize,
}

static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

/// Imports `source` into `library_root` with the default limits, serialized process-wide.
pub fn import_epub(source: &Path, library_root: &Path) -> Result<ImportOutcome> {
    let _guard = GLOBAL_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    EpubPublicationImporter::new(library_root).import_unlocked(source)
}

/// Reads one managed edition back, re-verifying it exactly as a duplicate import or startup load does.
pub fn read_publication(library_root: &Path, edition_id: &str) -> Result<EpubPublication> {
    let _guard = GLOBAL_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    EpubPublicationImporter::new(library_root)
        .load_publication(edition_id)
        .map(|outcome| outcome.publication)
}

/// A managed edition directory name: 64 lowercase hex digits.
pub fn is_edition_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Uses the ported portable ZIP reader; extraction never follows archive-controlled links.
/// A private lock serializes staging and duplicate resolution for this instance.
pub struct EpubPublicationImporter {
    root: PathBuf,
    limits: Limits,
    lock: Mutex<()>,
}

/// Removes the staging directory however the import ends.
struct Stage(PathBuf);

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl EpubPublicationImporter {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_limits(directory, Limits::default())
    }

    pub fn with_limits(directory: impl Into<PathBuf>, limits: Limits) -> Self {
        EpubPublicationImporter {
            root: directory.into(),
            limits,
            lock: Mutex::new(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether an unpacked Apple Books folder is a protected store purchase; `None` for anything
    /// that is not a folder.
    pub fn is_protected_bundle(path: &Path) -> Option<bool> {
        if !fs::metadata(path).ok()?.is_dir() {
            return None;
        }
        Some(RIGHTS_FILES.iter().any(|file| join(path, file).exists()))
    }

    pub fn import_publication(&self, source: &Path) -> Result<ImportOutcome> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.import_unlocked(source)
    }

    fn import_unlocked(&self, source: &Path) -> Result<ImportOutcome> {
        let size_error =
            || ImportError::invalid("Choose a regular EPUB within the import size limit.");
        let kind = fs::symlink_metadata(source)?;
        if kind.file_type().is_symlink() {
            return Err(size_error());
        }
        fs::create_dir_all(&self.root)?;
        let stage = Stage(
            self.root
                .join(format!(".import-{}", uuid::Uuid::new_v4().hyphenated())),
        );
        fs::create_dir(&stage.0)?;
        if kind.is_dir() {
            // Packing Apple Books folders needs the Mac's zip tool; this is the Mac's non-macOS branch.
            return Err(ImportError::invalid(
                "Choose an .epub file. Unpacked book folders can be imported on a Mac.",
            ));
        }
        if !kind.is_file() || kind.len() == 0 || kind.len() > self.limits.compressed_bytes as u64 {
            return Err(size_error());
        }
        // Stream to a bounded private copy, preventing source mutations from changing the validated archive.
        let original_path = stage.0.join("original.epub");
        let mut bytes = Vec::with_capacity(kind.len() as usize);
        let mut hash = Sha256::new();
        {
            let mut input = File::open(source)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&original_path)?;
            let mut buffer = vec![0u8; 65536];
            loop {
                let read = input.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                if bytes.len() + read > self.limits.compressed_bytes {
                    return Err(ImportError::invalid("EPUB exceeds compressed size limit."));
                }
                hash.update(&buffer[..read]);
                output.write_all(&buffer[..read])?;
                bytes.extend_from_slice(&buffer[..read]);
            }
            output.sync_all()?;
        }
        let id = hex::encode(hash.finalize());
        let destination = self.root.join(&id);
        if fs::symlink_metadata(&destination).is_ok() {
            let existing = self.load_receipt(&destination)?;
            if existing.id != id {
                return Err(ImportError::invalid(
                    "Existing imported edition is inconsistent.",
                ));
            }
            return Ok(ImportOutcome {
                status: ImportStatus::Duplicate,
                edition_id: id,
                publication: existing,
                directory: destination,
            });
        }
        let content = stage.0.join("resources");
        fs::create_dir(&content)?;
        // Validation and extraction read the private copy's bytes, never the caller's file again.
        preflight_zip(&bytes, &self.limits)?;
        let paths =
            PortableZipExtractor::new(self.limits.clone()).extract_bytes(&bytes, &content)?;
        drop(bytes);
        // Apple Books Store purchases carry FairPlay rights files. They are never decrypted or imported.
        if RIGHTS_FILES.iter().any(|file| paths.contains(*file)) {
            return Err(ImportError::invalid(
                "This book is protected by Apple Books, so it can only be read in Apple Books.",
            ));
        }
        if !(paths.contains("mimetype")
            && fs::read(content.join("mimetype"))? == b"application/epub+zip")
        {
            return Err(ImportError::invalid("Missing EPUB mimetype."));
        }
        let container = parse_package(&join(&content, "META-INF/container.xml"))?;
        let package = match (
            &container.root_name,
            &container.root_namespace,
            &container.package,
        ) {
            (Some(name), Some(ns), Some(package)) if name == "container" && ns == CONTAINER_NS => {
                package.clone()
            }
            _ => return Err(ImportError::invalid("EPUB container has no package.")),
        };
        let package_path = safe_path(&package)?;
        if !paths.contains(&package_path) {
            return Err(ImportError::invalid("Package document is missing."));
        }
        let opf = parse_package(&join(&content, &package_path))?;
        if opf.root_name.as_deref() != Some("package")
            || opf.root_namespace.as_deref() != Some(OPF_NS)
            || !matches!(opf.root_version.as_deref(), Some("2.0") | Some("3.0"))
        {
            return Err(ImportError::invalid(
                "Invalid EPUB package root, namespace, or version.",
            ));
        }
        let base = deleting_last_path_component(&package_path);
        let mut resources: Vec<EpubResource> = Vec::new();
        let mut by_id: HashMap<String, EpubResource> = HashMap::new();
        for item in &opf.items {
            let decoded = remove_percent_encoding(&item.href).unwrap_or_default();
            let path = safe_path(&if base.is_empty() {
                decoded
            } else {
                format!("{base}/{decoded}")
            })?;
            if !paths.contains(&path) || item.id.is_empty() || by_id.contains_key(&item.id) {
                return Err(ImportError::invalid(
                    "Manifest references missing or duplicate resources.",
                ));
            }
            let resource = EpubResource {
                id: item.id.clone(),
                path,
                media_type: item.media_type.clone(),
            };
            resources.push(resource.clone());
            by_id.insert(item.id.clone(), resource);
        }
        let metadata_ok = opf.titles.len() <= 16
            && opf.authors.len() <= 100
            && opf.titles.iter().all(|t| t.len() <= 4096)
            && opf.authors.iter().all(|a| a.len() <= 4096)
            && resources.len() <= self.limits.entries
            && valid_languages(&opf.languages)
            && opf
                .reading_progression
                .as_deref()
                .is_none_or(valid_progression);
        if !metadata_ok {
            return Err(ImportError::invalid("Publication metadata exceeds limits."));
        }
        let spine = opf
            .spine
            .iter()
            .map(|reference| match by_id.get(reference) {
                Some(resource)
                    if resource.media_type == "application/xhtml+xml"
                        || resource.media_type == "text/html" =>
                {
                    Ok(resource.path.clone())
                }
                _ => Err(ImportError::invalid(
                    "Invalid or unsupported reading-order resource.",
                )),
            })
            .collect::<Result<Vec<_>>>()?;
        if spine.is_empty() {
            return Err(ImportError::invalid("EPUB has no readable spine."));
        }
        // The first `cover-image` item wins outright (even with an unusable type); otherwise EPUB 2's meta.
        let cover_id = opf
            .items
            .iter()
            .find(|item| item.properties.split(' ').any(|p| p == "cover-image"))
            .map(|item| item.id.clone())
            .or_else(|| opf.cover_id.clone());
        let cover = cover_id
            .and_then(|id| by_id.get(&id))
            .filter(|resource| {
                ["image/jpeg", "image/png", "image/gif", "image/webp"]
                    .contains(&resource.media_type.as_str())
            })
            .map(|resource| resource.path.clone());
        let manifest_paths: HashSet<String> = resources.iter().map(|r| r.path.clone()).collect();
        let mut navigation: HashMap<String, Vec<EpubNavigationLink>> = HashMap::new();
        if let Some(nav_item) = opf.items.iter().find(|item| {
            item.properties
                .split(char::is_whitespace)
                .any(|p| p == "nav")
        }) {
            let nav = &by_id[&nav_item.id];
            navigation = parse_navigation(
                &join(&content, &nav.path),
                &nav.path,
                &manifest_paths,
                false,
            )?;
        } else if let Some(ncx) = opf
            .toc_id
            .as_ref()
            .and_then(|id| by_id.get(id))
            .filter(|r| r.media_type == "application/x-dtbncx+xml")
        {
            navigation =
                parse_navigation(&join(&content, &ncx.path), &ncx.path, &manifest_paths, true)?;
        }
        if !navigation.contains_key("landmarks") && !opf.guide.is_empty() {
            if opf.guide.len() > 10000 || opf.guide.iter().any(|(_, title)| title.len() > 16384) {
                return Err(ImportError::invalid("Guide navigation exceeds limits."));
            }
            let landmarks = opf
                .guide
                .iter()
                .map(|(href, title)| {
                    let href = navigation_target(href, &package_path, &manifest_paths)?;
                    Ok(EpubNavigationLink {
                        href,
                        title: title.clone(),
                        children: None,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            navigation.insert("landmarks".into(), landmarks);
        }
        if paths.contains("META-INF/encryption.xml") {
            self.deobfuscate_fonts(&content, &opf, &resources)?;
        }
        let publication = EpubPublication {
            id: id.clone(),
            title: opf
                .titles
                .first()
                .cloned()
                .unwrap_or_else(|| "Untitled".into()),
            authors: opf.authors.clone(),
            package_path,
            resources,
            spine,
            cover_path: cover,
            warnings: vec![PUBLICATION_WARNING.into()],
            layout: Some(
                if opf.fixed_layout {
                    "pre-paginated"
                } else {
                    "reflowable"
                }
                .into(),
            ),
            languages: if opf.languages.is_empty() {
                None
            } else {
                Some(opf.languages.clone())
            },
            reading_progression: opf.reading_progression.clone(),
            toc: navigation.remove("toc"),
            landmarks: navigation.remove("landmarks"),
            page_list: navigation.remove("page-list"),
        };
        write_atomically(&stage.0.join("publication.json"), &publication.to_json())?;
        rename_with_retry(&stage.0, &destination)?;
        Ok(ImportOutcome {
            status: ImportStatus::Imported,
            edition_id: id,
            publication,
            directory: destination,
        })
    }

    /// Validates and returns one committed edition.
    pub fn load_publication(&self, edition_id: &str) -> Result<ImportOutcome> {
        if !is_edition_id(edition_id) {
            return Err(ImportError::invalid("Invalid managed edition identifier."));
        }
        let directory = self.root.join(edition_id);
        let publication = self.load_receipt(&directory)?;
        Ok(ImportOutcome {
            status: ImportStatus::Duplicate,
            edition_id: edition_id.to_owned(),
            publication,
            directory,
        })
    }

    /// Loads committed receipts only, sorted by edition. Hidden staging directories are never entries.
    pub fn load_library(&self) -> Result<Vec<ImportOutcome>> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut result = Vec::new();
        for (id, directory) in self.edition_directories()? {
            let kind = fs::symlink_metadata(&directory)?;
            if !kind.is_dir() || kind.file_type().is_symlink() {
                return Err(ImportError::invalid(
                    "Invalid managed publication directory.",
                ));
            }
            let publication = self.load_receipt(&directory)?;
            result.push(ImportOutcome {
                status: ImportStatus::Duplicate,
                edition_id: id,
                publication,
                directory,
            });
        }
        Ok(result)
    }

    /// Startup recovery isolates damage to each edition. Root enumeration errors still fail.
    pub fn recover_library(&self) -> Result<LibraryRecovery> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut recovery = LibraryRecovery {
            publications: Vec::new(),
            warnings: Vec::new(),
            failed_count: 0,
        };
        for (id, directory) in self.edition_directories()? {
            match self.load_receipt(&directory) {
                Ok(publication) => recovery.publications.push(ImportOutcome {
                    status: ImportStatus::Duplicate,
                    edition_id: id,
                    publication,
                    directory,
                }),
                Err(error) => {
                    recovery.failed_count += 1;
                    if recovery.warnings.len() < 20 {
                        let message = format!("Edition {}: {}", &id[..12], error);
                        recovery.warnings.push(message.chars().take(512).collect());
                    }
                }
            }
        }
        Ok(recovery)
    }

    fn edition_directories(&self) -> Result<Vec<(String, PathBuf)>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_edition_id(&name) {
                entries.push((name, entry.path()));
            }
        }
        entries.sort();
        Ok(entries)
    }

    fn load_receipt(&self, directory: &Path) -> Result<EpubPublication> {
        fn regular(path: &Path, maximum: usize) -> Result<()> {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || metadata.len() > maximum as u64
            {
                return Err(ImportError::invalid(
                    "Missing or unsafe managed publication file.",
                ));
            }
            Ok(())
        }
        let directory_kind = fs::symlink_metadata(directory)?;
        if !directory_kind.is_dir() || directory_kind.file_type().is_symlink() {
            return Err(ImportError::invalid(
                "Unsafe managed publication directory.",
            ));
        }
        let receipt = directory.join("publication.json");
        regular(&receipt, 4 * 1024 * 1024)?;
        let original_path = directory.join("original.epub");
        regular(&original_path, self.limits.compressed_bytes)?;
        let publication = EpubPublication::from_json(&fs::read(&receipt)?)?;
        let name = directory
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let receipt_ok = publication.id == name
            && !publication.spine.is_empty()
            && publication.resources.len() <= self.limits.entries
            && publication.title.len() <= 4096
            && publication.authors.len() <= 100
            && publication.authors.iter().all(|a| a.len() <= 4096)
            && publication.warnings.len() <= 100
            && valid_languages(publication.languages.as_deref().unwrap_or(&[]))
            && publication
                .reading_progression
                .as_deref()
                .is_none_or(valid_progression);
        if !receipt_ok {
            return Err(ImportError::invalid("Invalid publication receipt."));
        }
        let mut original = File::open(&original_path)?;
        let mut hash = Sha256::new();
        let mut byte_count = 0usize;
        let mut buffer = vec![0u8; 65536];
        loop {
            let read = original.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            byte_count += read;
            if byte_count > self.limits.compressed_bytes {
                return Err(ImportError::invalid(
                    "Managed original exceeds verification limit.",
                ));
            }
            hash.update(&buffer[..read]);
        }
        if hex::encode(hash.finalize()) != publication.id {
            return Err(ImportError::invalid(
                "Managed original is corrupted; the existing edition was preserved.",
            ));
        }
        let resource_root = directory.join("resources");
        let root_kind = fs::symlink_metadata(&resource_root)?;
        if !root_kind.is_dir() || root_kind.file_type().is_symlink() {
            return Err(ImportError::invalid("Unsafe resource directory."));
        }
        for name in std::iter::once(&publication.package_path)
            .chain(publication.resources.iter().map(|r| &r.path))
        {
            safe_path(name)?;
            let mut path = resource_root.clone();
            for component in name.split('/') {
                path.push(component);
                if fs::symlink_metadata(&path)?.file_type().is_symlink() {
                    return Err(ImportError::invalid("Managed resource contains a symlink."));
                }
            }
            regular(&path, self.limits.resource_bytes)?;
        }
        let paths: HashSet<String> = publication
            .resources
            .iter()
            .map(|r| r.path.clone())
            .collect();
        if !publication.spine.iter().all(|s| paths.contains(s))
            || publication
                .cover_path
                .as_ref()
                .is_some_and(|c| !paths.contains(c))
        {
            return Err(ImportError::invalid(
                "Invalid publication receipt references.",
            ));
        }
        fn check_links(
            links: &[EpubNavigationLink],
            depth: usize,
            count: &mut usize,
            paths: &HashSet<String>,
        ) -> Result<()> {
            if depth > 32 {
                return Err(ImportError::invalid("Navigation nesting exceeds limits."));
            }
            for link in links {
                *count += 1;
                let valid = *count <= 10000
                    && link.title.len() <= 16384
                    && navigation_target(&link.href, "", paths)? == link.href;
                if !valid {
                    return Err(ImportError::invalid("Invalid saved navigation link."));
                }
                check_links(
                    link.children.as_deref().unwrap_or(&[]),
                    depth + 1,
                    count,
                    paths,
                )?;
            }
            Ok(())
        }
        let all: Vec<EpubNavigationLink> = [
            &publication.toc,
            &publication.landmarks,
            &publication.page_list,
        ]
        .into_iter()
        .flat_map(|links| links.clone().unwrap_or_default())
        .collect();
        check_links(&all, 0, &mut 0, &paths)?;
        Ok(publication)
    }

    fn deobfuscate_fonts(
        &self,
        content: &Path,
        package: &PackageXml,
        resources: &[EpubResource],
    ) -> Result<()> {
        let unsupported = || {
            ImportError::invalid("Unsupported encryption or missing unique publication identifier.")
        };
        let data = fs::read(join(content, "META-INF/encryption.xml"))?;
        let text = bounded_xml_text(&data)
            .ok_or_else(|| ImportError::invalid("Invalid bounded font-obfuscation XML."))?;
        let mut encryption = FontEncryptionXml::default();
        if !xml::parse(text, &mut encryption)
            || encryption.targets.is_empty()
            || encryption.targets.len() > self.limits.entries
        {
            return Err(unsupported());
        }
        // IDPF keys are the SHA-1 of the unique identifier; Adobe keys are the 16 bytes of the book's urn:uuid.
        let mut idpf_key: Option<Vec<u8>> = None;
        let mut adobe_key: Option<Vec<u8>> = None;
        if encryption
            .targets
            .iter()
            .any(|(_, algorithm)| algorithm == IDPF_ALGORITHM)
        {
            let [identifier] = package.identifier_values.as_slice() else {
                return Err(unsupported());
            };
            let normalized: String = identifier
                .chars()
                .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                .collect();
            if normalized.is_empty() || normalized.len() > 16384 {
                return Err(ImportError::invalid("Invalid font-obfuscation identifier."));
            }
            idpf_key = Some(Sha1::digest(normalized.as_bytes()).to_vec());
        }
        if encryption
            .targets
            .iter()
            .any(|(_, algorithm)| algorithm == ADOBE_ALGORITHM)
        {
            let identifiers: Vec<String> = package
                .identifier_values
                .iter()
                .chain(&package.other_identifier_values)
                .cloned()
                .collect();
            let key = adobe_font_key(&identifiers).ok_or_else(|| {
                ImportError::invalid(
                    "Adobe font obfuscation needs a urn:uuid publication identifier.",
                )
            })?;
            adobe_key = Some(key.to_vec());
        }
        let mut targets: Vec<(String, bool)> = Vec::new();
        let mut seen = HashSet::new();
        for (uri, algorithm) in &encryption.targets {
            let invalid_uri = || ImportError::invalid("Invalid obfuscated font URI.");
            if uri.contains('?') || uri.contains('#') {
                return Err(invalid_uri());
            }
            let decoded = remove_percent_encoding(uri).ok_or_else(invalid_uri)?;
            let path = safe_path(&decoded)?;
            let matches: Vec<&EpubResource> = resources.iter().filter(|r| r.path == path).collect();
            let unique_font = matches.len() == 1
                && FONT_TYPES.contains(&matches[0].media_type.to_lowercase().as_str());
            if !seen.insert(path.clone()) || !unique_font {
                return Err(ImportError::invalid(
                    "Obfuscation must reference a unique manifest font resource.",
                ));
            }
            targets.push((path, algorithm == ADOBE_ALGORITHM));
        }
        // Only staged extracted bytes change. The archived original and its SHA-256 identity remain intact.
        for (path, adobe) in targets {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(join(content, &path))?;
            let key = if adobe {
                adobe_key.as_ref()
            } else {
                idpf_key.as_ref()
            }
            .expect("a key is derived for every algorithm present");
            let length = if adobe { 1024 } else { 1040 };
            let mut prefix = Vec::with_capacity(length);
            (&mut file).take(length as u64).read_to_end(&mut prefix)?;
            for (index, byte) in prefix.iter_mut().enumerate() {
                *byte ^= key[index % key.len()];
            }
            // A wrong Adobe key yields noise; leave such a font as it was and let the reader fall back.
            if adobe && !looks_like_font(&prefix) {
                continue;
            }
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&prefix)?;
        }
        Ok(())
    }
}

fn valid_progression(value: &str) -> bool {
    matches!(value, "ltr" | "rtl" | "default")
}

fn valid_languages(languages: &[String]) -> bool {
    languages.len() <= 100
        && languages.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 128
                && !l.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
        })
}

/// One plain DOCTYPE, as in most EPUB 2 NCX files and EPUB 3 XHTML, is allowed. An internal subset,
/// where entity declarations live, is not, and external entities are never resolved.
pub fn bounded_xml_text(data: &[u8]) -> Option<&str> {
    if data.len() > 2 * 1024 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let upper = text.to_uppercase();
    if upper.contains("<!ENTITY") {
        return None;
    }
    let parts: Vec<&str> = upper.split("<!DOCTYPE").collect();
    if parts.len() > 2 {
        return None;
    }
    if parts.len() == 2 {
        let end = parts[1].find('>')?;
        if parts[1][..end].contains('[') {
            return None;
        }
    }
    Some(text)
}

/// Adobe's legacy scheme XORs the first 1024 bytes with the 16 bytes of a uuid identifier.
pub fn adobe_font_key(identifiers: &[String]) -> Option<[u8; 16]> {
    for identifier in identifiers {
        let mut value = identifier
            .trim_matches(xml::is_whitespace_or_newline)
            .to_lowercase();
        if let Some(rest) = value.strip_prefix("urn:uuid:") {
            value = rest.to_owned();
        }
        let hex_digits: String = value.chars().filter(|&c| c != '-').collect();
        if hex_digits.chars().count() != 32 || !hex_digits.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let mut key = [0u8; 16];
        hex::decode_to_slice(&hex_digits, &mut key).ok()?;
        return Some(key);
    }
    None
}

/// Whether bytes start with an sfnt, OpenType, TrueType collection or WOFF signature.
pub fn looks_like_font(prefix: &[u8]) -> bool {
    if prefix.len() < 4 {
        return false;
    }
    let signature = &prefix[..4];
    signature == [0x00, 0x01, 0x00, 0x00]
        || [b"OTTO", b"true", b"typ1", b"ttcf", b"wOFF", b"wOF2"]
            .iter()
            .any(|s| signature == *s)
}

fn parse_package(path: &Path) -> Result<PackageXml> {
    let data = fs::read(path)?;
    let text = bounded_xml_text(&data).ok_or_else(|| {
        ImportError::invalid("XML metadata must be bounded UTF-8 without DTD subsets or entities.")
    })?;
    let mut package = PackageXml::default();
    if !xml::parse(text, &mut package) {
        return Err(ImportError::invalid("Invalid EPUB XML metadata."));
    }
    Ok(package)
}

fn parse_navigation(
    path: &Path,
    source_path: &str,
    manifest: &HashSet<String>,
    ncx: bool,
) -> Result<HashMap<String, Vec<EpubNavigationLink>>> {
    let data = fs::read(path)?;
    let text = bounded_xml_text(&data).ok_or_else(|| {
        ImportError::invalid(
            "Navigation XML must be bounded UTF-8 without DTD subsets or entities.",
        )
    })?;
    let mut delegate = NavigationXml::new(ncx);
    if !xml::parse(text, &mut delegate) || !delegate.valid_root {
        return Err(ImportError::invalid("Invalid EPUB navigation XML."));
    }
    fn resolve(
        links: Vec<EpubNavigationLink>,
        depth: usize,
        count: &mut usize,
        source: &str,
        manifest: &HashSet<String>,
    ) -> Result<Vec<EpubNavigationLink>> {
        if depth > 32 {
            return Err(ImportError::invalid("Navigation nesting exceeds limits."));
        }
        links
            .into_iter()
            .map(|link| {
                *count += 1;
                if *count > 10000 || link.title.len() > 16384 {
                    return Err(ImportError::invalid("Navigation exceeds limits."));
                }
                let href = navigation_target(&link.href, source, manifest)?;
                let children = match link.children {
                    Some(children) => Some(resolve(children, depth + 1, count, source, manifest)?),
                    None => None,
                };
                Ok(EpubNavigationLink {
                    href,
                    title: link.title,
                    children,
                })
            })
            .collect()
    }
    let mut count = 0;
    let mut result = HashMap::new();
    for key in ["toc", "landmarks", "page-list"] {
        if let Some(links) = delegate.sections.remove(key) {
            result.insert(
                key.to_owned(),
                resolve(links, 0, &mut count, source_path, manifest)?,
            );
        }
    }
    Ok(result)
}

/// `Data.write(to:options: .atomic)`: a sibling temporary file renamed over the target.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension("json.tmp");
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&temporary, path)?;
    Ok(())
}

/// `FileManager.moveItem`: never replaces an existing edition. Windows can briefly deny a directory
/// rename while a scanner holds a handle inside it, so a denied rename is retried a few times.
fn rename_with_retry(from: &Path, to: &Path) -> Result<()> {
    let mut attempt = 0;
    loop {
        if fs::symlink_metadata(to).is_ok() {
            return Err(ImportError::invalid(
                "Existing imported edition is inconsistent.",
            ));
        }
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 5 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50 * attempt));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_xml_allows_one_plain_doctype_only() {
        assert!(bounded_xml_text(b"<!DOCTYPE html><html/>").is_some());
        assert!(bounded_xml_text(b"<!DOCTYPE html [<!ELEMENT x ANY>]><html/>").is_none());
        assert!(bounded_xml_text(b"<!doctype a><!DOCTYPE b><a/>").is_none());
        assert!(bounded_xml_text(b"<!entity x 'y'><a/>").is_none());
        assert!(bounded_xml_text(&[0xff, 0xfe]).is_none());
    }

    #[test]
    fn adobe_keys_come_from_uuid_identifiers() {
        let ids = vec![
            "isbn:123".to_string(),
            " urn:uuid:0123ABCD-0000-0000-0000-00000000FFee ".to_string(),
        ];
        let key = adobe_font_key(&ids).unwrap();
        assert_eq!(key[..4], [0x01, 0x23, 0xab, 0xcd]);
        assert_eq!(key[14..], [0xff, 0xee]);
        assert!(adobe_font_key(&["urn:uuid:xyz".into()]).is_none());
        assert!(
            looks_like_font(b"OTTO..")
                && looks_like_font(&[0, 1, 0, 0])
                && !looks_like_font(b"OTT")
        );
    }
}
