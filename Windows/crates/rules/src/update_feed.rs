//! The JSON update feed published next to each release (`UpdateFeed.swift`). Stillleaf only reads
//! it to say a newer version exists; the download goes through the browser.

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UpdateFeedError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Unavailable(String),
}

/// An operating-system version (`OperatingSystemVersion`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemVersion {
    pub major: i64,
    pub minor: i64,
    pub patch: i64,
}

impl SystemVersion {
    pub fn new(major: i64, minor: i64, patch: i64) -> Self {
        SystemVersion {
            major,
            minor,
            patch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateFeed {
    pub schema_version: i64,
    pub bundle_identifier: String,
    pub latest: UpdateRelease,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRelease {
    pub version: String,
    pub build: i64,
    pub minimum_system_version: String,
    pub url: String,
    pub sha256: String,
    pub size: Option<i64>,
    pub release_notes_url: Option<String>,
    pub published_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateAvailability {
    UpToDate,
    Available(UpdateRelease),
    RequiresNewerSystem(UpdateRelease),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFeed {
    schema_version: i64,
    bundle_identifier: String,
    latest: RawRelease,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRelease {
    version: String,
    build: i64,
    minimum_system_version: String,
    url: String,
    sha256: String,
    #[serde(default)]
    size: Option<i64>,
    #[serde(rename = "releaseNotesURL", default)]
    release_notes_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
}

impl UpdateFeed {
    pub const SCHEMA_VERSION: i64 = 1;
    /// Feeds are a few hundred bytes; anything far larger is not a feed.
    pub const MAXIMUM_SIZE: usize = 64 * 1024;

    pub fn parse(data: &[u8], bundle_identifier: &str) -> Result<UpdateFeed, UpdateFeedError> {
        let invalid = |message: &str| UpdateFeedError::Invalid(message.to_owned());
        if data.len() > Self::MAXIMUM_SIZE {
            return Err(invalid("The update feed is too large."));
        }
        let raw: RawFeed = serde_json::from_slice(data)
            .map_err(|_| invalid("The update feed could not be read."))?;
        // `URL` fails to decode a string it cannot parse; so does the whole feed.
        let links_parse = Url::parse(&raw.latest.url).is_some()
            && raw
                .latest
                .release_notes_url
                .as_deref()
                .is_none_or(|u| Url::parse(u).is_some());
        if !links_parse {
            return Err(invalid("The update feed could not be read."));
        }
        let feed = UpdateFeed {
            schema_version: raw.schema_version,
            bundle_identifier: raw.bundle_identifier,
            latest: UpdateRelease {
                version: raw.latest.version,
                build: raw.latest.build,
                minimum_system_version: raw.latest.minimum_system_version,
                url: raw.latest.url,
                sha256: raw.latest.sha256,
                size: raw.latest.size,
                release_notes_url: raw.latest.release_notes_url,
                published_at: raw.latest.published_at,
            },
        };
        if feed.schema_version != Self::SCHEMA_VERSION {
            return Err(invalid("The update feed uses an unsupported format."));
        }
        if feed.bundle_identifier != bundle_identifier {
            return Err(invalid("The update feed is for a different app."));
        }
        feed.latest.validate()?;
        Ok(feed)
    }

    /// Build numbers decide; a release that needs a newer system is reported, never offered.
    pub fn availability(&self, current_build: i64, system: SystemVersion) -> UpdateAvailability {
        if self.latest.build <= current_build {
            return UpdateAvailability::UpToDate;
        }
        match self.latest.minimum_system() {
            Some(minimum) if system >= minimum => {
                UpdateAvailability::Available(self.latest.clone())
            }
            _ => UpdateAvailability::RequiresNewerSystem(self.latest.clone()),
        }
    }
}

impl UpdateRelease {
    /// The page to open for this release: its notes when published, otherwise the download.
    pub fn page_url(&self) -> &str {
        self.release_notes_url.as_deref().unwrap_or(&self.url)
    }

    pub fn minimum_system(&self) -> Option<SystemVersion> {
        let parts: Vec<Option<i64>> = self
            .minimum_system_version
            .split('.')
            .map(|p| p.parse::<i64>().ok())
            .collect();
        if !(1..=3).contains(&parts.len()) || !parts.iter().all(|p| p.unwrap_or(-1) >= 0) {
            return None;
        }
        let mut values: Vec<i64> = parts.into_iter().flatten().collect();
        values.extend([0, 0]);
        Some(SystemVersion::new(values[0], values[1], values[2]))
    }

    fn validate(&self) -> Result<(), UpdateFeedError> {
        let invalid = |message: &str| Err(UpdateFeedError::Invalid(message.to_owned()));
        if !(self.build > 0 && is_dotted_version(&self.version)) {
            return invalid("The update feed lists an invalid version.");
        }
        if self.minimum_system().is_none() {
            return invalid("The update feed lists an invalid macOS requirement.");
        }
        if !is_sha256(&self.sha256) {
            return invalid("The update feed lists an invalid checksum.");
        }
        let links = std::iter::once(self.url.as_str()).chain(self.release_notes_url.as_deref());
        for link in links {
            if !Self::is_public_https(link) {
                return invalid("The update feed lists a link that is not a secure web address.");
            }
        }
        Ok(())
    }

    /// An `https` URL with a host and no user or password.
    pub fn is_public_https(url: &str) -> bool {
        Url::parse(url).is_some_and(|u| {
            u.scheme.eq_ignore_ascii_case("https")
                && !u.host.is_empty()
                && u.user.is_none()
                && u.password.is_none()
        })
    }
}

/// ICU's `$` also matches before one final line terminator.
fn without_final_terminator(text: &str) -> &str {
    for terminator in ["\r\n", "\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"] {
        if let Some(stripped) = text.strip_suffix(terminator) {
            return stripped;
        }
    }
    text
}

/// `^\d+\.\d+\.\d+$`.
fn is_dotted_version(text: &str) -> bool {
    let parts: Vec<&str> = without_final_terminator(text).split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric()))
        })
}

/// `^[0-9a-f]{64}$`.
fn is_sha256(text: &str) -> bool {
    let text = without_final_terminator(text);
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Just enough of `URL(string:)` for the feed: RFC 3986 characters only, then scheme, userinfo
/// and host.
struct Url {
    scheme: String,
    user: Option<String>,
    password: Option<String>,
    host: String,
}

impl Url {
    fn parse(text: &str) -> Option<Url> {
        if text.is_empty()
            || !text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c))
        {
            return None;
        }
        let (scheme, rest) = text.split_once(':')?;
        let mut scheme_chars = scheme.chars();
        if !scheme_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            || !scheme_chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        {
            return None;
        }
        let mut url = Url {
            scheme: scheme.to_owned(),
            user: None,
            password: None,
            host: String::new(),
        };
        if let Some(after) = rest.strip_prefix("//") {
            let authority = after.split(['/', '?', '#']).next().unwrap_or("");
            let host_port = match authority.rsplit_once('@') {
                Some((userinfo, host_port)) => {
                    match userinfo.split_once(':') {
                        Some((user, password)) => {
                            url.user = Some(user.to_owned());
                            url.password = Some(password.to_owned());
                        }
                        None => url.user = Some(userinfo.to_owned()),
                    }
                    host_port
                }
                None => authority,
            };
            url.host = if host_port.starts_with('[') {
                host_port
                    .split_inclusive(']')
                    .next()
                    .unwrap_or("")
                    .to_owned()
            } else {
                host_port.split(':').next().unwrap_or("").to_owned()
            };
        }
        Some(url)
    }
}
