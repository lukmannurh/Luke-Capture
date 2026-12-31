//! Pembaruan aplikasi dari GitHub Releases `lukmannurh/Luke-Capture`.
//!
//! Tanpa crate HTTP/JSON/hash tambahan: jaringan memakai WinHTTP dari
//! crate `windows` yang sudah ada, JSON rilis diparse seperlunya, dan
//! SHA-256 diimplementasikan murni di file ini. Berkas unduhan WAJIB
//! lolos verifikasi SHA-256 terhadap aset `SHA256SUMS*` sebelum
//! dieksekusi; hash tidak cocok = berkas dihapus dan tidak dijalankan.

use crate::config::{Language, UpdateChannel};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

/// Bahasa pesan error/status pembaruan (RC7 Tahap 4, master 1.3).
/// Di-set dari `config.language` sebelum cek pembaruan; default ID.
/// Atomik sederhana: hanya memilih string, tanpa sinkronisasi lain.
static UI_ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_ui_language(language: Language) {
    UI_ENGLISH.store(language == Language::En, AtomicOrdering::Relaxed);
}

fn pick(id: &'static str, en: &'static str) -> &'static str {
    if UI_ENGLISH.load(AtomicOrdering::Relaxed) {
        en
    } else {
        id
    }
}
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub const RELEASES_REPO: &str = "lukmannurh/Luke-Capture";
/// Cap for the releases JSON response (20 releases with notes).
const MAX_RELEASES_JSON_BYTES: u64 = 8 * 1024 * 1024;
/// Cap for SHA256SUMS: a handful of hash lines, never megabytes.
const MAX_SHA256SUMS_BYTES: u64 = 64 * 1024;
pub const USER_AGENT: &str = concat!("LukeCapture/", env!("CARGO_PKG_VERSION"));

#[derive(Debug)]
pub enum UpdateError {
    /// Jaringan gagal / tidak ada internet / DNS / TLS.
    Network(String),
    /// GitHub membatasi permintaan (HTTP 403/429 rate limit).
    RateLimited(String),
    /// Respons tidak sesuai harapan (JSON/aset tidak ditemukan).
    Unexpected(String),
    /// HTTP 404 dari GitHub. Untuk `releases/latest` kanal stable ini
    /// berarti belum ada rilis stabil (semua masih pre-release) dan
    /// ditangani tenang oleh `check_for_update`; untuk unduhan aset
    /// tetap error biasa.
    NotFound(String),
    /// SHA-256 unduhan tidak cocok; berkas tidak dieksekusi.
    HashMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    Io(std::io::Error),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(message) => write!(
                f,
                "{} ({message})",
                pick(
                    "Tidak dapat menghubungi GitHub untuk cek pembaruan. Periksa koneksi internet lalu coba lagi.",
                    "Could not reach GitHub to check for updates. Check your internet connection and try again.",
                )
            ),
            Self::RateLimited(message) => write!(
                f,
                "{} ({message})",
                pick(
                    "GitHub membatasi jumlah permintaan (rate limit). Tunggu beberapa menit lalu coba lagi.",
                    "GitHub is rate-limiting requests. Wait a few minutes and try again.",
                )
            ),
            Self::Unexpected(message) => {
                write!(
                    f,
                    "{}: {message}",
                    pick(
                        "Respons pembaruan tidak dikenali",
                        "Unrecognized update response",
                    )
                )
            }
            Self::NotFound(message) => write!(f, "{message}"),
            Self::HashMismatch {
                file,
                expected,
                actual,
            } => write!(
                f,
                "{} {file}: {} {expected}, {} {actual}. {}",
                pick(
                    "Verifikasi SHA-256 gagal untuk",
                    "SHA-256 verification failed for"
                ),
                pick("diharapkan", "expected"),
                pick("didapat", "got"),
                pick(
                    "Berkas dihapus dan TIDAK dijalankan.",
                    "The file was deleted and NOT run.",
                )
            ),
            Self::Io(error) => write!(
                f,
                "{}: {error}",
                pick(
                    "Kesalahan berkas saat pembaruan",
                    "File error during update"
                )
            ),
        }
    }
}

impl std::error::Error for UpdateError {}
impl From<std::io::Error> for UpdateError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Versi semver sederhana: `2.0.0`, `v2.0.0-rc.5`, dan `v2.0.0-rc5`
/// (gaya tag rilis Luke Capture) semuanya dipahami; `rc5` == `rc.5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Identifier prerelease ternormalisasi, mis. ["rc", "5"].
    pub prerelease: Vec<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches(['v', 'V']);
        let (core, prerelease) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let core = core.split('+').next()?;
        let mut parts = core.split('.');
        let major: u64 = parts.next()?.parse().ok()?;
        let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
        let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let mut identifiers = Vec::new();
        if let Some(pre) = prerelease {
            let pre = pre.split('+').next()?;
            for identifier in pre.split('.') {
                if identifier.is_empty() {
                    return None;
                }
                // "rc5" -> ["rc", "5"] agar sama dengan "rc.5" dan
                // rc10 > rc2 secara numerik, bukan leksikografis.
                let split = identifier
                    .find(|ch: char| ch.is_ascii_digit())
                    .unwrap_or(identifier.len());
                let (alpha, numeric) = identifier.split_at(split);
                if !alpha.is_empty() {
                    identifiers.push(alpha.to_ascii_lowercase());
                }
                if !numeric.is_empty() {
                    if !numeric.chars().all(|ch| ch.is_ascii_digit()) {
                        return None;
                    }
                    identifiers.push(numeric.trim_start_matches('0').to_string());
                    if let Some(last) = identifiers.last_mut()
                        && last.is_empty()
                    {
                        *last = "0".to_string();
                    }
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease: identifiers,
        })
    }

    pub fn current() -> Self {
        // Versi Cargo selalu semver; fallback 0.0.0 + log lebih aman
        // daripada panic di jalur pembaruan (RC7 Tahap 4: tanpa
        // unwrap/expect produksi).
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|| {
            crate::logging::log("versi Cargo tidak terparse; fallback 0.0.0");
            Self {
                major: 0,
                minor: 0,
                patch: 0,
                prerelease: Vec::new(),
            }
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    // Rilis stabil lebih baru dari prerelease versi sama.
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => {
                        for (left, right) in self.prerelease.iter().zip(&other.prerelease) {
                            let order = match (left.parse::<u64>(), right.parse::<u64>()) {
                                (Ok(a), Ok(b)) => a.cmp(&b),
                                // Identifier numerik < alfanumerik (semver).
                                (Ok(_), Err(_)) => Ordering::Less,
                                (Err(_), Ok(_)) => Ordering::Greater,
                                (Err(_), Err(_)) => left.cmp(right),
                            };
                            if order != Ordering::Equal {
                                return order;
                            }
                        }
                        self.prerelease.len().cmp(&other.prerelease.len())
                    }
                },
            )
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    pub fn asset(&self, predicate: impl Fn(&str) -> bool) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|asset| predicate(&asset.name))
    }

    /// The one asset with an expected name for this release version.
    /// A duplicate name is ambiguous and yields None instead of the
    /// first match; an asset for another version never matches.
    fn unique_named_asset(&self, expected: &[String]) -> Option<&ReleaseAsset> {
        let mut found: Option<&ReleaseAsset> = None;
        for asset in &self.assets {
            if expected.iter().any(|name| name == &asset.name) {
                if found.is_some() {
                    return None;
                }
                found = Some(asset);
            }
        }
        found
    }

    fn version_variants(&self) -> Vec<String> {
        let tag = self.tag.trim_start_matches(['v', 'V']).to_string();
        let mut variants = vec![tag.clone()];
        // Tag style rc15 and Cargo style rc.15 name the same release.
        if let Some(at) = tag.rfind("-rc") {
            let (head, tail) = tag.split_at(at + 3);
            let tail = tail.strip_prefix('.').unwrap_or(tail);
            variants.push(format!("{head}.{tail}"));
            variants.push(format!("{head}{tail}"));
        }
        variants.sort();
        variants.dedup();
        variants
    }

    pub fn checksums_asset(&self) -> Option<&ReleaseAsset> {
        let expected: Vec<String> = self
            .version_variants()
            .iter()
            .map(|version| format!("SHA256SUMS-v{version}.txt"))
            .collect();
        self.unique_named_asset(&expected)
    }

    pub fn setup_asset(&self) -> Option<&ReleaseAsset> {
        let expected: Vec<String> = self
            .version_variants()
            .iter()
            .map(|version| format!("LukeCapture-v{version}-windows-x64-setup.exe"))
            .collect();
        self.unique_named_asset(&expected)
    }

    /// Exe portable tunggal: `LukeCapture-v<versi>-windows-x64.exe`.
    pub fn portable_asset(&self) -> Option<&ReleaseAsset> {
        let expected: Vec<String> = self
            .version_variants()
            .iter()
            .map(|version| format!("LukeCapture-v{version}-windows-x64.exe"))
            .collect();
        self.unique_named_asset(&expected)
    }

    pub fn msi_asset(&self) -> Option<&ReleaseAsset> {
        let expected: Vec<String> = self
            .version_variants()
            .iter()
            .map(|version| format!("LukeCapture-v{version}-windows-x64.msi"))
            .collect();
        self.unique_named_asset(&expected)
    }
}

/// Minimal structural JSON parser for the GitHub Releases response.
/// The old substring scan could be fooled by a `tag_name` mentioned
/// inside release notes; this parser only reads real object fields.
/// Depth is capped so a hostile body cannot exhaust the stack.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number,
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_bool(&self) -> bool {
        matches!(self, Json::Bool(true))
    }

    fn as_array(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn literal(&mut self, word: &str) -> Option<()> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Some(())
        } else {
            None
        }
    }

    fn string(&mut self) -> Option<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = *self.bytes.get(self.pos)?;
            self.pos += 1;
            match byte {
                b'"' => return Some(out),
                b'\\' => {
                    let escape = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xD800..0xDC00).contains(&first) {
                                // High surrogate: a low one must follow.
                                if self.bytes.get(self.pos) == Some(&b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let second = self.hex4()?;
                                    let combined = 0x10000
                                        + (((first - 0xD800) as u32) << 10)
                                        + (second as u32).wrapping_sub(0xDC00);
                                    out.push(char::from_u32(combined)?);
                                } else {
                                    return None;
                                }
                            } else {
                                out.push(char::from_u32(first as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Copy the full UTF-8 sequence for this byte.
                    let start = self.pos - 1;
                    let width = utf8_width(byte)?;
                    let end = start + width;
                    let text = std::str::from_utf8(self.bytes.get(start..end)?).ok()?;
                    out.push_str(text);
                    self.pos = end;
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u16> {
        let text = std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?).ok()?;
        let value = u16::from_str_radix(text, 16).ok()?;
        self.pos += 4;
        Some(value)
    }

    fn number(&mut self) -> Option<Json> {
        self.skip_ws();
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(|byte| {
            byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E')
        }) {
            self.pos += 1;
        }
        if self.pos == start {
            None
        } else {
            Some(Json::Number)
        }
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                let mut fields = Vec::new();
                if self.expect(b'}').is_some() {
                    return Some(Json::Object(fields));
                }
                loop {
                    let key = self.string()?;
                    self.expect(b':')?;
                    let value = self.value(depth + 1)?;
                    fields.push((key, value));
                    if self.expect(b'}').is_some() {
                        return Some(Json::Object(fields));
                    }
                    self.expect(b',')?;
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.expect(b']').is_some() {
                    return Some(Json::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.expect(b']').is_some() {
                        return Some(Json::Array(items));
                    }
                    self.expect(b',')?;
                }
            }
            b'"' => self.string().map(Json::String),
            b't' => self.literal("true").map(|()| Json::Bool(true)),
            b'f' => self.literal("false").map(|()| Json::Bool(false)),
            b'n' => self.literal("null").map(|()| Json::Null),
            _ => self.number(),
        }
    }
}

fn utf8_width(first: u8) -> Option<usize> {
    match first {
        0x00..=0x7F => Some(1),
        0xC2..=0xDF => Some(2),
        0xE0..=0xEF => Some(3),
        0xF0..=0xF4 => Some(4),
        _ => None,
    }
}

/// Parse the GitHub Releases API response (one `/latest` object or a
/// `/releases` array). Drafts are skipped; a `tag_name` inside a
/// release-notes string is data, never a release.
pub fn parse_releases(json: &str) -> Vec<Release> {
    let mut parser = JsonParser::new(json);
    let Some(root) = parser.value(0) else {
        return Vec::new();
    };
    let objects: Vec<&Json> = match &root {
        Json::Array(items) => items.iter().collect(),
        Json::Object(_) => vec![&root],
        _ => return Vec::new(),
    };
    let mut releases = Vec::new();
    for object in objects {
        if object.get("draft").is_some_and(Json::as_bool) {
            continue;
        }
        let Some(tag) = object.get("tag_name").and_then(Json::as_str) else {
            continue;
        };
        let Some(version) = Version::parse(tag) else {
            continue;
        };
        let assets = object
            .get("assets")
            .map(Json::as_array)
            .unwrap_or(&[])
            .iter()
            .filter_map(|asset| {
                Some(ReleaseAsset {
                    name: asset.get("name")?.as_str()?.to_string(),
                    download_url: asset.get("browser_download_url")?.as_str()?.to_string(),
                })
            })
            .collect();
        releases.push(Release {
            tag: tag.to_string(),
            version,
            prerelease: object.get("prerelease").is_some_and(Json::as_bool),
            assets,
        });
    }
    releases
}

/// The initial download URL from release JSON must be an HTTPS
/// GitHub release-download URL for this repository. Redirects are
/// validated separately per hop.
pub fn validate_download_url(url: &str) -> Result<(), UpdateError> {
    let rejected = || {
        UpdateError::Unexpected(format!(
            "{}: {url}",
            pick(
                "URL unduhan ditolak (bukan unduhan rilis GitHub resmi)",
                "download URL rejected (not an official GitHub release download)",
            )
        ))
    };
    let (host, path) = split_https_url(url).ok_or_else(rejected)?;
    let expected_prefix = format!("/repos/{RELEASES_REPO}/");
    let download_prefix = format!("/{RELEASES_REPO}/releases/download/");
    if (host == "github.com" && path.starts_with(&download_prefix))
        || (host == "api.github.com" && path.starts_with(&expected_prefix))
    {
        Ok(())
    } else {
        Err(rejected())
    }
}

/// Pilih rilis terbaru yang cocok dengan kanal dan lebih baru dari versi
/// berjalan. Kanal stable tidak pernah menawarkan prerelease.
pub fn select_update(
    releases: &[Release],
    channel: UpdateChannel,
    current: &Version,
) -> Option<Release> {
    releases
        .iter()
        .filter(|release| match channel {
            UpdateChannel::Stable => !release.prerelease && !release.version.is_prerelease(),
            UpdateChannel::PreRelease => true,
        })
        .filter(|release| &release.version > current)
        .max_by(|a, b| a.version.cmp(&b.version))
        .cloned()
}

fn releases_url(channel: UpdateChannel) -> String {
    match channel {
        UpdateChannel::Stable => {
            format!("https://api.github.com/repos/{RELEASES_REPO}/releases/latest")
        }
        UpdateChannel::PreRelease => {
            format!("https://api.github.com/repos/{RELEASES_REPO}/releases?per_page=20")
        }
    }
}

/// Status tenang kanal stable saat GitHub `releases/latest`
/// mengembalikan 404 karena seluruh rilis masih pre-release (RC7
/// Tahap 1, audit 1.2). Ini bukan error koneksi dan tidak boleh
/// tampil sebagai galat merah di UI / exit non-zero di CLI.
pub const NO_STABLE_RELEASE_MESSAGE: &str =
    "Belum ada rilis stabil. Gunakan kanal Pre-release untuk pembaruan RC.";
pub const NO_STABLE_RELEASE_MESSAGE_EN: &str =
    "No stable release yet. Use the Pre-release channel for RC updates.";

/// Pesan 404 kanal stable mengikuti bahasa antarmuka (master 1.3).
pub fn no_stable_release_message() -> &'static str {
    pick(NO_STABLE_RELEASE_MESSAGE, NO_STABLE_RELEASE_MESSAGE_EN)
}

/// Hasil cek pembaruan yang membedakan "belum ada rilis stabil"
/// dari "sudah versi terbaru" dan dari error sungguhan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    /// Sudah versi terbaru pada kanal itu.
    UpToDate,
    /// Ada rilis lebih baru pada kanal itu.
    Available(Release),
    /// Kanal stable, tetapi belum ada satu pun rilis stabil (404).
    NoStableRelease,
}

impl UpdateCheck {
    /// Pesan status siap tampil untuk `NoStableRelease`, selain itu
    /// `None` (pemanggil menyusun pesan versi/kanalnya sendiri).
    pub fn calm_status(&self) -> Option<&'static str> {
        match self {
            Self::NoStableRelease => Some(NO_STABLE_RELEASE_MESSAGE),
            Self::UpToDate | Self::Available(_) => None,
        }
    }
}

/// Petakan error HTTP saat cek pembaruan: 404 HANYA tenang pada
/// kanal stable (`releases/latest`); 404 kanal pre-release dan
/// error lain tetap error. Logika murni, diuji unit test.
fn map_check_error(channel: UpdateChannel, error: UpdateError) -> Result<UpdateCheck, UpdateError> {
    match (channel, error) {
        (UpdateChannel::Stable, UpdateError::NotFound(_)) => Ok(UpdateCheck::NoStableRelease),
        (_, error) => Err(error),
    }
}

/// Cek pembaruan pada kanal terpilih.
pub fn check_for_update(channel: UpdateChannel) -> Result<UpdateCheck, UpdateError> {
    let body = match http_get_capped(
        &releases_url(channel),
        "application/vnd.github+json",
        MAX_RELEASES_JSON_BYTES,
    ) {
        Ok(body) => body,
        Err(error) => return map_check_error(channel, error),
    };
    let text = String::from_utf8_lossy(&body);
    let releases = parse_releases(&text);
    if releases.is_empty() {
        return Err(UpdateError::Unexpected(
            pick(
                "daftar rilis GitHub kosong atau tidak terbaca",
                "the GitHub release list is empty or unreadable",
            )
            .to_string(),
        ));
    }
    Ok(
        match select_update(&releases, channel, &Version::current()) {
            Some(release) => UpdateCheck::Available(release),
            None => UpdateCheck::UpToDate,
        },
    )
}

/// Parse berkas SHA256SUMS (`<hash>  <nama>` per baris).
pub fn parse_sha256sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            if hash.len() == 64 && hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
                Some((name.to_string(), hash.to_ascii_lowercase()))
            } else {
                None
            }
        })
        .collect()
}

pub fn expected_hash(sums: &[(String, String)], file_name: &str) -> Option<String> {
    sums.iter()
        .find(|(name, _)| name == file_name)
        .map(|(_, hash)| hash.clone())
}

/// Batas keras ukuran setup pembaruan. Streaming berhenti di batas ini.
pub const MAX_UPDATE_SETUP_BYTES: u64 = 128 * 1024 * 1024;

/// Hash a file without loading it whole. Reads 64 KiB at a time.
pub fn sha256_file_hex(path: &Path) -> Result<String, UpdateError> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > MAX_UPDATE_SETUP_BYTES {
            return Err(UpdateError::Unexpected(
                pick(
                    "Berkas pembaruan melebihi batas 128 MB dan tidak diproses.",
                    "The update file exceeds the 128 MB limit and was not processed.",
                )
                .to_string(),
            ));
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish_hex())
}

/// True bila teks berbentuk SHA-256 heksadesimal 64 karakter.
pub fn is_sha256_hex(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn verify_sha256(path: &Path, expected: &str) -> Result<String, UpdateError> {
    if !is_sha256_hex(expected) {
        return Err(UpdateError::Unexpected(
            pick(
                "Hash SHA-256 pembaruan tidak valid; berkas tidak dijalankan.",
                "The update SHA-256 is not valid; the file was not run.",
            )
            .to_string(),
        ));
    }
    let actual = sha256_file_hex(path)?;
    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(actual)
    } else {
        Err(UpdateError::HashMismatch {
            file: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            expected: expected.trim().to_ascii_lowercase(),
            actual,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Terpasang lewat Inno Setup (ada uninstaller di folder exe).
    Installer,
    /// Installed through the MSI package.
    Msi,
    /// Exe portable tunggal.
    Portable,
}

pub fn detect_install_kind(exe_path: &Path) -> InstallKind {
    if let Some(dir) = exe_path.parent()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        // Inno writes uninsNNN.exe plus a matching uninsNNN.dat.
        // Any other program's uninstaller in the same folder (a
        // portable exe dropped next to one) is not proof of an
        // Inno install of this app.
        let names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase())
            .collect();
        let inno = names.iter().any(|name| {
            name.strip_prefix("unins")
                .and_then(|rest| rest.strip_suffix(".exe"))
                .is_some_and(|digits| {
                    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                })
                && names.contains(&name.replace(".exe", ".dat"))
        });
        if inno {
            return InstallKind::Installer;
        }
    }
    if msi_install_folder().is_some_and(|folder| {
        exe_path
            .parent()
            .is_some_and(|parent| same_folder(parent, &folder))
    }) {
        return InstallKind::Msi;
    }
    InstallKind::Portable
}

fn same_folder(left: &Path, right: &Path) -> bool {
    let normalise = |path: &Path| {
        path.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    };
    normalise(left) == normalise(right)
        || std::fs::canonicalize(left).ok() == std::fs::canonicalize(right).ok()
            && std::fs::canonicalize(left).is_ok()
}

/// Install folder recorded by the MSI package, when present.
#[cfg(windows)]
fn msi_install_folder() -> Option<PathBuf> {
    registry_string_value("Software\\LukeCapture", "InstallFolder").map(PathBuf::from)
}

#[cfg(not(windows))]
fn msi_install_folder() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn registry_string_value(key: &str, name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;
    let key_wide: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let name_wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: buffers are sized in bytes as the API expects and stay
    // alive for the synchronous call; the value is NUL-terminated.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_wide.as_ptr()),
            PCWSTR(name_wide.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if status.0 != 0 {
        return None;
    }
    let units = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..units]);
    let text = text.trim_end_matches('\0').trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

/// A fresh, uniquely named update directory. create_dir (not
/// create_dir_all) on a name nobody can predict means a pre-planted
/// junction/symlink at a predictable path is never followed.
fn create_unique_update_dir() -> Result<PathBuf, UpdateError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "LukeCapture-update-{}-{unique}",
            std::process::id()
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(UpdateError::Io(error)),
        }
    }
    Err(UpdateError::Unexpected(
        pick(
            "tidak dapat membuat folder unduhan pembaruan",
            "could not create the update download folder",
        )
        .to_string(),
    ))
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Copy with create_new + fsync, refusing to follow a symlink at the
/// destination. Returns the SHA-256 of the copy.
fn copy_new_file_verified(source: &Path, destination: &Path) -> Result<String, UpdateError> {
    use std::io::{Read, Write};
    if is_symlink(destination) {
        let _ = std::fs::remove_file(destination);
    }
    let mut input = std::fs::File::open(source)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
    }
    output.sync_all()?;
    drop(output);
    sha256_file_hex(destination)
}

/// Unduh SHA256SUMS + aset yang cocok, verifikasi SHA-256, lalu terapkan.
///
/// Installer: helper salinan exe di %TEMP% menjalankan setup senyap
/// (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS`)
/// setelah proses ini keluar, lalu membuka aplikasi lagi.
/// Portable: helper menukar exe lama (`.old`) dengan yang baru (`.new`)
/// setelah proses ini keluar, lalu membuka aplikasi lagi.
/// Pemanggil WAJIB keluar segera setelah fungsi ini sukses.
pub fn download_and_apply(release: &Release) -> Result<InstallKind, UpdateError> {
    // Never trust the caller: only a strictly newer release applies.
    if release.version <= Version::current() {
        return Err(UpdateError::Unexpected(format!(
            "{} {} ({} {})",
            pick("rilis", "release"),
            release.tag,
            pick(
                "tidak lebih baru dari versi berjalan",
                "is not newer than the running version"
            ),
            Version::current()
        )));
    }
    let exe = std::env::current_exe()?;
    let kind = detect_install_kind(&exe);
    if kind == InstallKind::Msi {
        // A portable swap would bypass MSI bookkeeping and leave two
        // uninstall entries. MSI installs update through the MSI.
        return Err(UpdateError::Unexpected(
            pick(
                "Instalasi MSI terdeteksi. Unduh berkas .msi rilis terbaru dan pasang untuk memperbarui; penukaran portable tidak dipakai untuk instalasi MSI.",
                "MSI installation detected. Download the latest .msi release file and install it to update; the portable swap is not used for MSI installations.",
            )
            .to_string(),
        ));
    }
    let asset = match kind {
        InstallKind::Installer => release.setup_asset(),
        InstallKind::Portable => release.portable_asset(),
        InstallKind::Msi => None,
    }
    .ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "{} {} {} {}",
            pick("aset", "asset"),
            match kind {
                InstallKind::Installer => "setup.exe",
                _ => "portable .exe",
            },
            pick("tidak ada pada rilis", "is missing from release"),
            release.tag
        ))
    })?;
    let sums_asset = release.checksums_asset().ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "{} {}; {}",
            pick(
                "aset SHA256SUMS tidak ada pada rilis",
                "the SHA256SUMS asset is missing from release",
            ),
            release.tag,
            pick(
                "pembaruan dibatalkan demi keamanan",
                "update cancelled for safety",
            )
        ))
    })?;
    validate_download_url(&asset.download_url)?;
    validate_download_url(&sums_asset.download_url)?;

    let sums_body = http_get_capped(
        &sums_asset.download_url,
        "application/octet-stream",
        MAX_SHA256SUMS_BYTES,
    )?;
    let sums = parse_sha256sums(&String::from_utf8_lossy(&sums_body));
    let expected = expected_hash(&sums, &asset.name).ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "{} {} {} {}; {}",
            pick("SHA256SUMS rilis", "SHA256SUMS for release"),
            release.tag,
            pick("tidak memuat hash untuk", "does not contain a hash for"),
            asset.name,
            pick("pembaruan dibatalkan", "update cancelled")
        ))
    })?;

    // RC10: sanitasi nama aset (anti path traversal dari JSON).
    let safe_name = sanitize_asset_name(&asset.name).ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "{}: {}",
            pick("nama aset tidak aman", "unsafe asset name"),
            asset.name
        ))
    })?;
    let dir = create_unique_update_dir()?;
    let downloaded = dir.join(&safe_name);
    // Stream to a create_new file under the size cap: the setup is
    // never held whole in RAM and a planted symlink is not followed.
    let download_result = (|| -> Result<(), UpdateError> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&downloaded)?;
        http_download_to_file(
            &asset.download_url,
            "application/octet-stream",
            &mut file,
            MAX_UPDATE_SETUP_BYTES,
        )?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = download_result {
        let _ = std::fs::remove_file(&downloaded);
        let _ = std::fs::remove_dir(&dir);
        return Err(error);
    }
    if let Err(error) = verify_sha256(&downloaded, &expected) {
        // Hash tidak cocok: hapus dan jangan pernah eksekusi.
        let _ = std::fs::remove_file(&downloaded);
        let _ = std::fs::remove_dir(&dir);
        return Err(error);
    }
    crate::logging::log(&format!("update verified {} sha256={expected}", asset.name));

    // Helper adalah salinan exe berjalan di %TEMP% agar CloseApplications
    // / penukaran portable tidak membunuh proses yang menerapkan update.
    cleanup_stale_update_helper();
    let helper = unique_update_helper_path();
    let helper_hash = copy_new_file_verified(&exe, &helper)?;
    if helper_hash != sha256_file_hex(&exe)? {
        let _ = std::fs::remove_file(&helper);
        return Err(UpdateError::Unexpected(
            pick(
                "salinan helper pembaruan tidak cocok dengan aplikasi; dibatalkan",
                "the update helper copy does not match the application; cancelled",
            )
            .to_string(),
        ));
    }
    let mut command = std::process::Command::new(&helper);
    match kind {
        InstallKind::Installer => {
            command
                .arg("--update-helper")
                .arg(&downloaded)
                .arg(&exe)
                .arg(&expected);
        }
        InstallKind::Portable => {
            let staged = exe.with_extension("exe.new");
            if staged.exists() && !is_symlink(&staged) {
                let _ = std::fs::remove_file(&staged);
            }
            let staged_hash = copy_new_file_verified(&downloaded, &staged)?;
            if !staged_hash.eq_ignore_ascii_case(&expected) {
                let _ = std::fs::remove_file(&staged);
                return Err(UpdateError::HashMismatch {
                    file: safe_name.clone(),
                    expected: expected.clone(),
                    actual: staged_hash,
                });
            }
            command
                .arg("--portable-swap")
                .arg(&staged)
                .arg(&exe)
                .arg(&expected);
        }
        InstallKind::Msi => {
            return Err(UpdateError::Unexpected(
                pick(
                    "instalasi MSI tidak memakai penukaran portable",
                    "MSI installations do not use the portable swap",
                )
                .to_string(),
            ));
        }
    }
    command.spawn()?;
    Ok(kind)
}

fn unique_update_helper_path() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "LukeCapture-updater-{}-{unique}.exe",
        std::process::id()
    ))
}

/// Clean up helper copies left by finished updates. Only files with
/// our helper naming, older than an hour, and not symlinks are
/// removed, so a concurrent update's fresh helper is never deleted
/// from under it. The running exe is never touched.
pub fn cleanup_stale_update_helper() {
    let current = std::env::current_exe().ok();
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name == "LukeCapture-updater.exe"
            || (name.starts_with("LukeCapture-updater-") && name.ends_with(".exe"));
        if !ours {
            continue;
        }
        let path = entry.path();
        if current.as_ref() == Some(&path) || is_symlink(&path) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(3600));
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Validasi satu path argumen helper (RC9 M4): wajib absolut,
/// berekstensi .exe (atau .exe.new untuk berkas staged portable),
/// bukan folder, folder induknya ada, dan berkasnya ada. Path
/// relatif / ekstensi lain / lokasi tidak valid ditolak sebelum
/// apa pun dieksekusi atau ditukar.
fn validate_helper_exe_path(
    path: &Path,
    label_id: &'static str,
    label_en: &'static str,
    allow_exe_new: bool,
) -> Result<(), String> {
    let label = pick(label_id, label_en);
    let invalid = |reason: &'static str| {
        format!(
            "{} {}: {} ({})",
            pick("Path", "Path"),
            label,
            reason,
            path.display()
        )
    };
    if !path.is_absolute() {
        return Err(invalid(pick("harus absolut", "must be absolute")));
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let extension_ok = name.ends_with(".exe") || (allow_exe_new && name.ends_with(".exe.new"));
    if !extension_ok {
        return Err(invalid(pick("harus berkas .exe", "must be an .exe file")));
    }
    match path.parent() {
        Some(parent) if parent.is_dir() => {}
        _ => {
            return Err(invalid(pick(
                "folder lokasinya tidak ada",
                "its folder does not exist",
            )));
        }
    }
    if !path.is_file() {
        return Err(invalid(pick(
            "berkasnya tidak ada",
            "the file does not exist",
        )));
    }
    Ok(())
}

fn reject_symlink(
    path: &Path,
    label_id: &'static str,
    label_en: &'static str,
) -> Result<(), String> {
    if is_symlink(path) {
        return Err(format!(
            "{} {}: {} ({})",
            pick("Path", "Path"),
            pick(label_id, label_en),
            pick("tidak boleh berupa symlink", "must not be a symlink"),
            path.display()
        ));
    }
    Ok(())
}

/// RC10: nama aset hanya nama berkas polos yang aman.
pub fn sanitize_asset_name(name: &str) -> Option<String> {
    let file_name = Path::new(name).file_name()?.to_string_lossy().into_owned();
    if file_name.is_empty()
        || file_name.contains("..")
        || !file_name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        return None;
    }
    Some(file_name)
}

/// Validasi pasangan argumen --update-helper (setup + aplikasi).
pub fn validate_update_helper_paths(setup: &Path, app_exe: &Path) -> Result<(), String> {
    validate_helper_exe_path(setup, "setup pembaruan", "update setup", false)?;
    reject_symlink(setup, "setup pembaruan", "update setup")?;
    // Setup must sit in a LukeCapture-update* folder directly under
    // the temp directory (unique per download; the legacy fixed name
    // is still accepted), and that folder must not be a symlink.
    let temp = std::env::temp_dir();
    let inside = setup.parent().is_some_and(|parent| {
        let name_ok = parent
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .is_some_and(|name| {
                name == "LukeCapture-update" || name.starts_with("LukeCapture-update-")
            });
        let parent_ok = parent
            .parent()
            .is_some_and(|grandparent| same_folder(grandparent, &temp));
        name_ok && parent_ok && !is_symlink(parent)
    });
    if !inside {
        return Err(pick(
            "Setup pembaruan harus berada di folder unduhan pembaruan resmi.",
            "The update setup must be in the official update download folder.",
        )
        .to_string());
    }
    validate_helper_exe_path(app_exe, "aplikasi", "application", false)?;
    if setup == app_exe {
        return Err(pick(
            "Path setup dan aplikasi tidak boleh sama.",
            "Setup and application paths must differ.",
        )
        .to_string());
    }
    Ok(())
}

/// Validasi pasangan argumen --portable-swap (exe baru staged
/// .exe.new/.exe + aplikasi). Keduanya wajib satu folder: swap
/// adalah rename di folder yang sama, bukan pindah lintas folder.
pub fn validate_portable_swap_paths(staged_new: &Path, app_exe: &Path) -> Result<(), String> {
    validate_helper_exe_path(staged_new, "exe baru", "new exe", true)?;
    reject_symlink(staged_new, "exe baru", "new exe")?;
    validate_helper_exe_path(app_exe, "aplikasi", "application", false)?;
    if staged_new == app_exe {
        return Err(pick(
            "Path exe baru dan aplikasi tidak boleh sama.",
            "New exe and application paths must differ.",
        )
        .to_string());
    }
    if staged_new.parent() != app_exe.parent() {
        return Err(pick(
            "Exe baru harus berada di folder yang sama dengan aplikasi.",
            "The new exe must be in the same folder as the application.",
        )
        .to_string());
    }
    Ok(())
}

/// Mode helper installer: jalankan setup senyap, tunggu selesai, buka lagi.
/// RC12: hash SHA-256 wajib. Helper tanpa hash = ditolak sebelum setup
/// dijalankan, sehingga berkas yang disisipkan ke folder unduhan tidak
/// bisa dieksekusi.
pub fn run_update_helper_with_hash(
    setup: &Path,
    app_exe: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    if !is_sha256_hex(expected_sha256) {
        return Err(pick(
            "--update-helper membutuhkan hash SHA-256 setup yang valid (64 digit heksadesimal).",
            "--update-helper requires a valid setup SHA-256 (64 hexadecimal digits).",
        )
        .to_string());
    }
    // Validate first. A setup path that fails validation is not
    // ours to delete: the error path must never remove an arbitrary
    // file the caller pointed at.
    validate_update_helper_paths(setup, app_exe)?;
    let result = run_update_helper_inner(setup, app_exe, expected_sha256);
    if let Err(error) = &result {
        crate::logging::log(&format!("update-helper gagal: {error}"));
        let _ = std::fs::remove_file(setup);
    }
    result
}

fn run_update_helper_inner(
    setup: &Path,
    app_exe: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    verify_sha256(setup, expected_sha256).map_err(|error| error.to_string())?;
    // Beri proses utama waktu keluar agar AppMutex/CloseApplications
    // tidak bentrok dengan aplikasi yang masih menutup.
    std::thread::sleep(std::time::Duration::from_millis(800));
    let status = std::process::Command::new(setup)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
        ])
        .status()
        .map_err(|error| {
            format!(
                "{}: {error}",
                pick(
                    "setup pembaruan tidak dapat dijalankan",
                    "the update setup could not be run",
                )
            )
        })?;
    if !status.success() {
        return Err(format!(
            "{} {}",
            pick(
                "setup pembaruan gagal dengan kode",
                "update setup failed with code",
            ),
            status.code().unwrap_or(-1)
        ));
    }
    std::process::Command::new(app_exe)
        .spawn()
        .map_err(|error| {
            format!(
                "{}: {error}",
                pick(
                    "aplikasi tidak dapat dibuka lagi",
                    "the application could not be reopened",
                )
            )
        })?;
    // RC9 M4: setup unduhan di %TEMP%\LukeCapture-update dan
    // helper lama dibersihkan setelah sukses (best-effort;
    // helper berjalan dibersihkan start aplikasi berikutnya).
    let _ = std::fs::remove_file(setup);
    cleanup_stale_update_helper();
    Ok(())
}

/// Mode helper portable: tukar `.new` menjadi exe utama, simpan `.old`
/// selama penukaran, lalu buka lagi. `.old` dibersihkan start berikutnya
/// atau langsung bila sudah tidak terkunci.
pub fn run_portable_swap(
    staged_new: &Path,
    app_exe: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    if !is_sha256_hex(expected_sha256) {
        return Err(pick(
            "--portable-swap membutuhkan hash SHA-256 exe baru yang valid (64 digit heksadesimal).",
            "--portable-swap requires a valid new-exe SHA-256 (64 hexadecimal digits).",
        )
        .to_string());
    }
    validate_portable_swap_paths(staged_new, app_exe)?;
    // The staged file is verified here, in the helper, immediately
    // before the swap: replacing it after the download check fails.
    verify_sha256(staged_new, expected_sha256).map_err(|error| error.to_string())?;
    let old = app_exe.with_extension("exe.old");
    // A pre-existing .old is the user's backup, not ours to delete:
    // move it aside under a unique name.
    if old.exists() || is_symlink(&old) {
        if is_symlink(&old) {
            let _ = std::fs::remove_file(&old);
        } else {
            let backup = app_exe.with_extension(format!(
                "exe.old-{}",
                crate::utils::timestamp_stem("%Y%m%d-%H%M%S")
            ));
            let _ = std::fs::rename(&old, &backup);
        }
    }
    let mut last_error = String::new();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        match std::fs::rename(app_exe, &old) {
            Ok(()) => {
                // Re-verify after the old exe is parked: the staged
                // bytes that get installed are the verified bytes.
                let verified =
                    verify_sha256(staged_new, expected_sha256).map_err(|error| error.to_string());
                if let Err(error) = verified {
                    let _ = std::fs::rename(&old, app_exe);
                    return Err(error);
                }
                match std::fs::rename(staged_new, app_exe) {
                    Ok(()) => match std::process::Command::new(app_exe).spawn() {
                        Ok(_) => {
                            let _ = std::fs::remove_file(&old);
                            cleanup_stale_update_helper();
                            return Ok(());
                        }
                        Err(error) => {
                            // Roll back: park the broken new exe and
                            // restore the old one, then reopen it.
                            let failed = app_exe.with_extension(format!(
                                "exe.failed-{}",
                                crate::utils::timestamp_stem("%Y%m%d-%H%M%S")
                            ));
                            let _ = std::fs::rename(app_exe, &failed);
                            let _ = std::fs::rename(&old, app_exe);
                            let _ = std::process::Command::new(app_exe).spawn();
                            return Err(format!(
                                "{}: {error}; {}",
                                pick(
                                    "aplikasi baru tidak dapat dibuka",
                                    "the new application could not be opened",
                                ),
                                pick("versi lama dipulihkan", "the previous version was restored",)
                            ));
                        }
                    },
                    Err(error) => {
                        // Pulihkan exe lama; jangan tinggalkan folder tanpa exe.
                        let _ = std::fs::rename(&old, app_exe);
                        return Err(format!(
                            "{}: {error}",
                            pick("penukaran portable gagal", "portable swap failed")
                        ));
                    }
                }
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(format!(
        "{}: {last_error}",
        pick(
            "exe lama masih terkunci setelah 10 detik",
            "the old exe is still locked after 10 seconds",
        )
    ))
}

/// Target path inside a Run registry value, quoted or unquoted.
/// An unquoted path with spaces ends at its `.exe`, not at the
/// first space.
pub fn run_value_target(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    let lower = value.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(at) = lower[search_from..].find(".exe") {
        let end = search_from + at + 4;
        if end == value.len() || value[end..].starts_with([' ', '\t']) {
            return Some(value[..end].to_string());
        }
        search_from = end;
    }
    value.split_whitespace().next().map(str::to_string)
}

/// True when a Run\LukeCapture value belongs to this installation:
/// it points at this exe, or at a LukeCapture.exe that no longer
/// exists. A value pointing at another existing program (or a
/// missing program with another name) is left alone.
pub fn run_value_should_remove(
    value: &str,
    app_exe: &Path,
    target_exists: impl Fn(&Path) -> bool,
) -> bool {
    let Some(target) = run_value_target(value) else {
        return false;
    };
    // A Run value always holds a Windows path, so parse it with
    // Windows separators explicitly: Path::file_name on a non-
    // Windows host treats '\' as a filename character and the
    // whole "C:\dummy\LukeCapture.exe" becomes the file name.
    let normalise = |path: &str| {
        path.trim_end_matches(['\\', '/'])
            .replace('\\', "/")
            .to_ascii_lowercase()
    };
    if normalise(&target) == normalise(&app_exe.to_string_lossy()) {
        return true;
    }
    let file_name = target.rsplit(['\\', '/']).next().unwrap_or(&target);
    let is_our_name = file_name.eq_ignore_ascii_case("LukeCapture.exe");
    is_our_name && !target_exists(Path::new(&target))
}

/// Remove HKCU Run\LukeCapture only when it belongs to this
/// installation. Used by the MSI uninstall custom action, which
/// cannot express the ownership check in WiX alone.
#[cfg(windows)]
pub fn remove_owned_run_value(app_exe: &Path) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;
    let Some(value) = registry_string_value(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        "LukeCapture",
    ) else {
        return Ok(());
    };
    if !run_value_should_remove(&value, app_exe, |path| path.exists()) {
        crate::logging::log(&format!(
            "Run\\LukeCapture kept: points at another program ({value})"
        ));
        return Ok(());
    }
    let key_wide: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        .encode_utf16()
        .chain([0])
        .collect();
    let name_wide: Vec<u16> = "LukeCapture".encode_utf16().chain([0]).collect();
    // SAFETY: HKCU key and value names are NUL-terminated UTF-16
    // buffers alive for the synchronous calls; the key is closed.
    unsafe {
        let mut key = windows::Win32::System::Registry::HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_wide.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        );
        if status.0 != 0 {
            return Err(format!("RegOpenKeyExW Run failed: {}", status.0));
        }
        let status = RegDeleteValueW(key, PCWSTR(name_wide.as_ptr()));
        let _ = RegCloseKey(key);
        if status.0 == 0 || status.0 == 2 {
            Ok(())
        } else {
            Err(format!("RegDeleteValueW LukeCapture failed: {}", status.0))
        }
    }
}

#[cfg(not(windows))]
pub fn remove_owned_run_value(_app_exe: &Path) -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------- HTTP
//
// RC6 (error 0x80070057 di Windows 10 LTSC asli, lolos di Wine):
// 1. Header WinHttpSendRequest sebelumnya dikirim sebagai slice UTF-16
//    TERMASUK null terminator, sehingga dwHeadersLength menghitung
//    karakter NUL di tengah header. WinHTTP asli menolaknya dengan
//    ERROR_INVALID_PARAMETER (87 / 0x80070057); Wine menoleransi.
//    Sekarang header dikirim tanpa NUL, panjang persis.
// 2. Mode proxy dicoba berurutan AUTOMATIC -> DEFAULT -> NO_PROXY bila
//    langkah WinHTTP gagal dengan invalid-parameter / WinHttpOpen null
//    (sebagian build LTSC/konfigurasi proxy menolak AUTOMATIC_PROXY).
// 3. Setiap kegagalan mencatat NAMA langkah API + kode error ke log dan
//    pesan error, bukan sekadar "tidak dapat menghubungi GitHub".
// 4. Redirect ditangani manual (policy NEVER): setiap hop wajib HTTPS
//    dan host-nya masuk allowlist GitHub, jadi tidak ada downgrade
//    https->http dan tidak ada redirect ke host asing.

/// Mode proxy WinHTTP beserta nilai `WINHTTP_ACCESS_TYPE_*`-nya.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMode {
    Automatic,
    Default,
    NoProxy,
}

impl ProxyMode {
    /// Urutan fallback wajib RC6.
    pub const FALLBACK_ORDER: [ProxyMode; 3] =
        [ProxyMode::Automatic, ProxyMode::Default, ProxyMode::NoProxy];

    pub fn access_type(self) -> u32 {
        match self {
            // WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
            Self::Automatic => 4,
            // WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
            Self::Default => 0,
            // WINHTTP_ACCESS_TYPE_NO_PROXY
            Self::NoProxy => 1,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Automatic => "AUTOMATIC_PROXY",
            Self::Default => "DEFAULT_PROXY",
            Self::NoProxy => "NO_PROXY",
        }
    }
}

/// Kegagalan satu langkah API WinHTTP, siap dicatat ke log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinHttpFailure {
    pub step: &'static str,
    pub proxy: ProxyMode,
    pub hresult: Option<u32>,
    pub win32_code: Option<u32>,
    pub message: String,
}

impl WinHttpFailure {
    pub fn is_invalid_parameter(&self) -> bool {
        self.win32_code == Some(87) || self.hresult == Some(0x8007_0057)
    }
}

impl std::fmt::Display for WinHttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} [proxy={}]",
            self.step,
            pick("gagal", "failed"),
            self.proxy.name()
        )?;
        if let Some(hresult) = self.hresult {
            write!(f, " (0x{hresult:08X})")?;
        } else if let Some(code) = self.win32_code {
            write!(f, " (Win32 error {code})")?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

/// Keputusan fallback murni (diuji unit test): coba mode proxy
/// berikutnya hanya untuk invalid-parameter (87/0x80070057) atau
/// WinHttpOpen yang mengembalikan null, dan hanya bila masih ada mode
/// berikutnya. Kegagalan jaringan biasa tidak diulang tiga kali.
pub fn should_try_next_proxy(failure: &WinHttpFailure, attempt_index: usize) -> bool {
    attempt_index + 1 < ProxyMode::FALLBACK_ORDER.len()
        && (failure.is_invalid_parameter() || failure.step == "WinHttpOpen")
}

/// Header request. GitHub API mewajibkan User-Agent. String ini TIDAK
/// boleh mengandung NUL: panjang slice UTF-16-nya diteruskan persis
/// sebagai dwHeadersLength ke WinHttpSendRequest.
pub fn build_request_headers(accept: &str) -> String {
    format!("User-Agent: {USER_AGENT}\r\nAccept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28\r\n")
}

/// Host yang boleh dituju redirect unduhan GitHub Releases.
pub fn redirect_host_allowed(host: &str) -> bool {
    // Exact hosts only. A wildcard over *.githubusercontent.com
    // would also trust user-content subdomains GitHub serves for
    // unrelated purposes.
    let host = host.to_ascii_lowercase();
    matches!(
        host.as_str(),
        "api.github.com"
            | "github.com"
            | "codeload.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    )
}

/// Validasi satu hop redirect: wajib HTTPS absolut (atau path absolut
/// pada host yang sama) dan host masuk allowlist. Downgrade ke http
/// dan host asing ditolak.
pub fn validate_redirect_url(current_url: &str, location: &str) -> Result<String, UpdateError> {
    let location = location.trim();
    if let Some(path) = location.strip_prefix('/') {
        let (host, _) = split_https_url(current_url).ok_or_else(|| {
            UpdateError::Unexpected(format!(
                "{}: {current_url}",
                pick("URL tidak valid", "invalid URL")
            ))
        })?;
        return Ok(format!("https://{host}/{path}"));
    }
    let (host, _) = split_https_url(location).ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "{}: {location}",
            pick(
                "redirect ditolak (bukan HTTPS valid)",
                "redirect rejected (not valid HTTPS)",
            )
        ))
    })?;
    if !redirect_host_allowed(&host) {
        return Err(UpdateError::Unexpected(format!(
            "{}: {host}",
            pick(
                "redirect ditolak ke host tidak dikenal",
                "redirect rejected to an unknown host",
            )
        )));
    }
    Ok(location.to_string())
}

/// Versi numerik x.x.x.x untuk MSI/VS_FIXEDFILEINFO: 2.0.0-rc.6 ->
/// "2.0.0.6", 2.0.0 -> "2.0.0.0".
pub fn numeric_version() -> String {
    numeric_version_of(env!("CARGO_PKG_VERSION"))
}

pub fn numeric_version_of(version: &str) -> String {
    let parsed = Version::parse(version);
    match parsed {
        Some(version) => {
            let rc = version
                .prerelease
                .iter()
                .find_map(|part| part.parse::<u64>().ok())
                .unwrap_or(0);
            format!(
                "{}.{}.{}.{}",
                version.major, version.minor, version.patch, rc
            )
        }
        None => "0.0.0.0".to_string(),
    }
}

/// Where a response body goes. Reset runs before a proxy retry so a
/// partial body never mixes with the next attempt.
#[cfg(windows)]
trait HttpSink {
    fn reset(&mut self) -> std::io::Result<()>;
    fn write_chunk(&mut self, chunk: &[u8]) -> std::io::Result<()>;
}

#[cfg(windows)]
impl HttpSink for Vec<u8> {
    fn reset(&mut self) -> std::io::Result<()> {
        self.clear();
        Ok(())
    }
    fn write_chunk(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        self.extend_from_slice(chunk);
        Ok(())
    }
}

#[cfg(windows)]
impl HttpSink for std::fs::File {
    fn reset(&mut self) -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom};
        self.set_len(0)?;
        self.seek(SeekFrom::Start(0))?;
        Ok(())
    }
    fn write_chunk(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        self.write_all(chunk)
    }
}

#[cfg(windows)]
fn http_get_capped(url: &str, accept: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
    let mut body = Vec::new();
    http_follow(url, accept, max_bytes, &mut body)?;
    Ok(body)
}

#[cfg(not(windows))]
fn http_get_capped(_url: &str, _accept: &str, _max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
    Err(UpdateError::Network(
        pick(
            "cek pembaruan hanya tersedia pada build Windows",
            "update checks are only available on Windows builds",
        )
        .to_string(),
    ))
}

/// Stream a download straight to `file` under a hard byte cap. The
/// body is never held whole in memory.
#[cfg(windows)]
fn http_download_to_file(
    url: &str,
    accept: &str,
    file: &mut std::fs::File,
    max_bytes: u64,
) -> Result<u64, UpdateError> {
    http_follow(url, accept, max_bytes, file)
}

#[cfg(not(windows))]
fn http_download_to_file(
    _url: &str,
    _accept: &str,
    _file: &mut std::fs::File,
    _max_bytes: u64,
) -> Result<u64, UpdateError> {
    Err(UpdateError::Network(
        pick(
            "cek pembaruan hanya tersedia pada build Windows",
            "update checks are only available on Windows builds",
        )
        .to_string(),
    ))
}

#[cfg(windows)]
fn http_follow(
    url: &str,
    accept: &str,
    max_bytes: u64,
    sink: &mut dyn HttpSink,
) -> Result<u64, UpdateError> {
    // The initial URL is allowlisted too, not only redirect hops.
    validate_download_url(url)?;
    let mut current_url = url.to_string();
    // Maksimal 5 hop redirect manual, masing-masing divalidasi.
    for _hop in 0..=5 {
        let mut last_failure: Option<WinHttpFailure> = None;
        let mut response = None;
        for (attempt, proxy) in ProxyMode::FALLBACK_ORDER.iter().enumerate() {
            sink.reset()?;
            match http_get_once(&current_url, accept, *proxy, max_bytes, sink) {
                Ok(result) => {
                    response = Some(result);
                    break;
                }
                Err(failure) => {
                    crate::logging::log(&format!("updater {failure}"));
                    let retry = should_try_next_proxy(&failure, attempt);
                    last_failure = Some(failure);
                    if !retry {
                        break;
                    }
                    crate::logging::log(&format!(
                        "updater mencoba fallback proxy {}",
                        ProxyMode::FALLBACK_ORDER[attempt + 1].name()
                    ));
                }
            }
        }
        let (status, location, written) = match response {
            Some(result) => result,
            None => {
                return Err(UpdateError::Network(
                    last_failure
                        .map(|failure| failure.to_string())
                        .unwrap_or_else(|| {
                            pick("WinHttpOpen gagal", "WinHttpOpen failed").to_string()
                        }),
                ));
            }
        };
        let (host, _) = split_https_url(&current_url).unwrap_or_default();
        match status {
            200 => return Ok(written),
            301 | 302 | 303 | 307 | 308 => {
                let location = location.ok_or_else(|| {
                    UpdateError::Unexpected(format!(
                        "HTTP {status} {} {host} {}",
                        pick("dari", "from"),
                        pick("tanpa header Location", "without a Location header")
                    ))
                })?;
                current_url = validate_redirect_url(&current_url, &location)?;
            }
            403 | 429 => {
                return Err(UpdateError::RateLimited(format!(
                    "HTTP {status} {} {host}",
                    pick("dari", "from")
                )));
            }
            404 => {
                return Err(UpdateError::NotFound(format!(
                    "HTTP 404 {} {host}: {}",
                    pick("dari", "from"),
                    pick("rilis/aset tidak ditemukan", "release/asset not found")
                )));
            }
            _ => {
                return Err(UpdateError::Network(format!(
                    "HTTP {status} {} {host}",
                    pick("dari", "from")
                )));
            }
        }
    }
    Err(UpdateError::Unexpected(
        pick(
            "terlalu banyak redirect dari GitHub (maksimal 5)",
            "too many redirects from GitHub (maximum 5)",
        )
        .to_string(),
    ))
}

#[cfg(windows)]
fn http_get_once(
    url: &str,
    accept: &str,
    proxy: ProxyMode,
    max_bytes: u64,
    sink: &mut dyn HttpSink,
) -> Result<(u32, Option<String>, u64), WinHttpFailure> {
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::PCWSTR;

    let failure = |step: &'static str, error: windows::core::Error| {
        let hresult = error.code().0 as u32;
        WinHttpFailure {
            step,
            proxy,
            hresult: Some(hresult),
            win32_code: if hresult & 0xFFFF_0000 == 0x8007_0000 {
                Some(hresult & 0xFFFF)
            } else {
                None
            },
            message: error.message(),
        }
    };
    let null_failure = |step: &'static str| {
        // SAFETY: GetLastError hanya membaca kode error thread ini.
        let code = unsafe { GetLastError() }.0;
        WinHttpFailure {
            step,
            proxy,
            hresult: None,
            win32_code: Some(code),
            message: String::new(),
        }
    };

    let (host, path) = split_https_url(url).ok_or_else(|| WinHttpFailure {
        step: "split_https_url",
        proxy,
        hresult: None,
        win32_code: None,
        message: format!("{}: {url}", pick("URL tidak valid", "invalid URL")),
    })?;
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let agent = wide(USER_AGENT);
    let host_w = wide(&host);
    let path_w = wide(&path);
    let verb = wide("GET");
    // TANPA null terminator: panjang slice = dwHeadersLength persis.
    // Null di dalam header ditolak WinHTTP asli (0x80070057).
    let headers: Vec<u16> = build_request_headers(accept).encode_utf16().collect();

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle berasal dari WinHTTP dan hanya ditutup sekali.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    // SAFETY: semua string UTF-16 null-terminated hidup selama panggilan;
    // handle dibungkus RAII dan tidak dipakai setelah ditutup.
    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE(proxy.access_type()),
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(null_failure("WinHttpOpen"));
        }
        // Resolve 10s, connect 15s, send 15s, receive 60s (unduhan setup).
        if let Err(error) = WinHttpSetTimeouts(session.0, 10_000, 15_000, 15_000, 60_000) {
            crate::logging::log(&format!("updater {}", failure("WinHttpSetTimeouts", error)));
        }
        let connect = Handle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return Err(null_failure("WinHttpConnect"));
        }
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            core::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(null_failure("WinHttpOpenRequest"));
        }
        // Redirect manual + tervalidasi; jangan biarkan WinHTTP mengikuti
        // redirect sendiri (termasuk potensi downgrade https->http).
        let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        if let Err(error) = WinHttpSetOption(
            Some(request.0 as *const core::ffi::c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&never),
        ) {
            crate::logging::log(&format!(
                "updater {}",
                failure("WinHttpSetOption(REDIRECT_POLICY)", error)
            ));
        }
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|error| failure("WinHttpSendRequest", error))?;
        WinHttpReceiveResponse(request.0, core::ptr::null_mut())
            .map_err(|error| failure("WinHttpReceiveResponse", error))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut index: u32 = 0;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut core::ffi::c_void),
            &mut status_len,
            &mut index,
        )
        .map_err(|error| failure("WinHttpQueryHeaders(STATUS_CODE)", error))?;

        let location = if matches!(status, 301 | 302 | 303 | 307 | 308) {
            query_location_header(request.0)
                .map_err(|error| failure("WinHttpQueryHeaders(LOCATION)", error))?
        } else {
            None
        };

        // Only a 200 body reaches the sink. Redirect and error
        // bodies are dropped with the connection, so a streamed
        // download file never contains a redirect page.
        let mut written: u64 = 0;
        if status == 200 {
            let mut buffer = [0u8; 16_384];
            loop {
                let mut read: u32 = 0;
                WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr() as *mut core::ffi::c_void,
                    buffer.len() as u32,
                    &mut read,
                )
                .map_err(|error| failure("WinHttpReadData", error))?;
                if read == 0 {
                    break;
                }
                written += read as u64;
                if written > max_bytes {
                    return Err(WinHttpFailure {
                        step: "WinHttpReadData",
                        proxy,
                        hresult: None,
                        win32_code: None,
                        message: format!(
                            "{} ({} MB)",
                            pick(
                                "unduhan melebihi batas ukuran; dibatalkan",
                                "download exceeds the size limit; cancelled",
                            ),
                            max_bytes / (1024 * 1024)
                        ),
                    });
                }
                sink.write_chunk(&buffer[..read as usize])
                    .map_err(|error| WinHttpFailure {
                        step: "HttpSink",
                        proxy,
                        hresult: None,
                        win32_code: None,
                        message: error.to_string(),
                    })?;
            }
        }
        Ok((status, location, written))
    }
}

#[cfg(windows)]
fn query_location_header(
    request: *mut core::ffi::c_void,
) -> Result<Option<String>, windows::core::Error> {
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::PCWSTR;
    // SAFETY: pola dua panggilan standar WinHttpQueryHeaders; buffer
    // dialokasikan sebesar ukuran yang dilaporkan panggilan pertama.
    unsafe {
        let mut len: u32 = 0;
        let mut index: u32 = 0;
        let _ = WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            None,
            &mut len,
            &mut index,
        );
        if len == 0 {
            return Ok(None);
        }
        let mut buffer = vec![0u16; (len as usize).div_ceil(2)];
        let mut index: u32 = 0;
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            &mut len,
            &mut index,
        )?;
        let units = (len as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..units]);
        Ok(Some(text.trim_end_matches('\0').to_string()))
    }
}

fn split_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let rest = rest.split('#').next()?;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    // Hostname murni untuk WinHttpConnect: tanpa userinfo, tanpa spasi,
    // port hanya boleh 443 eksplisit (dibuang, port HTTPS default).
    let host = match authority.rsplit_once(':') {
        Some((host, "443")) => host,
        Some(_) => return None,
        None => authority,
    };
    if host.is_empty()
        || host.contains('@')
        || host.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    Some((host.to_string(), path.to_string()))
}

// -------------------------------------------------------------- SHA-256

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256. Data is compressed block by block, so a 128 MB
/// setup never has to fit in memory at once.
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffered: 0,
            total: 0,
        }
    }

    /// Add bytes to the digest. Memory stays flat: one 64-byte block.
    pub fn update(&mut self, data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        self.absorb(data);
    }

    fn absorb(&mut self, mut data: &[u8]) {
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    /// Finish the digest and return lowercase hex.
    pub fn finish_hex(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        let pad_len = if self.buffered < 56 {
            64 - self.buffered
        } else {
            128 - self.buffered
        };
        let mut tail = [0u8; 128];
        tail[0] = 0x80;
        tail[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());
        self.absorb(&tail[..pad_len]);
        self.state
            .iter()
            .map(|word| format!("{word:08x}"))
            .collect()
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (index, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.state[0],
            self.state[1],
            self.state[2],
            self.state[3],
            self.state[4],
            self.state[5],
            self.state[6],
            self.state[7],
        );
        for index in 0..64 {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(w[index]);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finish_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn semver_parser_accepts_tag_and_cargo_styles() {
        assert_eq!(version("v2.0.0-rc5"), version("2.0.0-rc.5"));
        assert_eq!(version("v2.0.0"), version("2.0.0"));
        assert!(Version::parse("bukan-versi").is_none());
        assert!(Version::parse("2.0.0-").is_none());
        assert!(Version::parse("2.0.0.1").is_none());
    }

    #[test]
    fn semver_ordering_prerelease_before_stable() {
        assert!(version("2.0.0-rc.4") < version("2.0.0-rc.5"));
        assert!(version("2.0.0-rc9") < version("2.0.0-rc10"));
        assert!(version("2.0.0-rc.99") < version("2.0.0"));
        assert!(version("2.0.0") < version("2.0.1-rc.1"));
        assert!(version("1.9.9") < version("2.0.0-rc.1"));
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_verifier_accepts_match_and_rejects_mismatch() {
        let path = std::env::temp_dir().join(format!(
            "luke-capture-updater-test-{}.bin",
            std::process::id()
        ));
        std::fs::write(&path, b"abc").unwrap();
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(verify_sha256(&path, good).unwrap(), good);
        let error = verify_sha256(&path, &"0".repeat(64)).unwrap_err();
        assert!(matches!(error, UpdateError::HashMismatch { .. }));
        assert!(error.to_string().contains("TIDAK dijalankan"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sha256sums_parsing_and_lookup() {
        let sums = parse_sha256sums(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA  LukeCapture-v2.0.0-rc5-windows-x64-setup.exe\n\
             bukan baris valid\n\
             bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *LukeCapture-v2.0.0-rc5-windows-x64.exe\n",
        );
        assert_eq!(sums.len(), 2);
        assert_eq!(
            expected_hash(&sums, "LukeCapture-v2.0.0-rc5-windows-x64-setup.exe").unwrap(),
            "a".repeat(64)
        );
        assert!(expected_hash(&sums, "tidak-ada.exe").is_none());
    }

    const SAMPLE_JSON: &str = r#"[
      {"tag_name":"v2.0.0-rc6","name":"RC6","draft":false,"prerelease":true,
       "assets":[
         {"name":"LukeCapture-v2.0.0-rc6-windows-x64-setup.exe","browser_download_url":"https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc6/LukeCapture-v2.0.0-rc6-windows-x64-setup.exe"},
         {"name":"LukeCapture-v2.0.0-rc6-windows-x64.exe","browser_download_url":"https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc6/LukeCapture-v2.0.0-rc6-windows-x64.exe"},
         {"name":"SHA256SUMS-v2.0.0-rc6.txt","browser_download_url":"https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc6/SHA256SUMS-v2.0.0-rc6.txt"}]},
      {"tag_name":"v2.0.0","name":"Stable","draft":false,"prerelease":false,"assets":[]},
      {"tag_name":"v9.9.9","name":"Draft","draft":true,"prerelease":false,"assets":[]}
    ]"#;

    #[test]
    fn github_release_json_parsing_and_asset_selection() {
        let releases = parse_releases(SAMPLE_JSON);
        assert_eq!(releases.len(), 2, "draft harus dilewati");
        let rc6 = &releases[0];
        assert!(rc6.prerelease);
        assert_eq!(rc6.assets.len(), 3);
        assert!(rc6.setup_asset().unwrap().name.ends_with("-setup.exe"));
        assert_eq!(
            rc6.portable_asset().unwrap().name,
            "LukeCapture-v2.0.0-rc6-windows-x64.exe"
        );
        assert!(rc6.checksums_asset().is_some());
    }

    #[test]
    fn channel_filtering_stable_never_offers_prerelease() {
        let releases = parse_releases(SAMPLE_JSON);
        let current = version("2.0.0-rc.5");
        // Kanal pre-release: 2.0.0 stabil adalah yang terbaru.
        assert_eq!(
            select_update(&releases, UpdateChannel::PreRelease, &current)
                .unwrap()
                .tag,
            "v2.0.0"
        );
        // Kanal stable dari rc5: hanya 2.0.0, bukan rc6.
        assert_eq!(
            select_update(&releases, UpdateChannel::Stable, &current)
                .unwrap()
                .tag,
            "v2.0.0"
        );
        // Sudah terbaru: tidak ada tawaran.
        assert!(select_update(&releases, UpdateChannel::Stable, &version("2.0.0")).is_none());
        assert!(select_update(&releases, UpdateChannel::PreRelease, &version("2.0.0")).is_none());
    }

    #[test]
    fn https_url_split_rejects_plain_http_and_userinfo() {
        assert_eq!(
            split_https_url("https://api.github.com/repos/x/y/releases?per_page=20").unwrap(),
            (
                "api.github.com".to_string(),
                "/repos/x/y/releases?per_page=20".to_string()
            )
        );
        assert!(split_https_url("http://api.github.com/").is_none());
        assert!(split_https_url("https://user@api.github.com/").is_none());
        assert_eq!(
            split_https_url("https://api.github.com:443/repos")
                .unwrap()
                .0,
            "api.github.com"
        );
        assert!(split_https_url("https://api.github.com:8443/repos").is_none());
    }

    #[test]
    fn winhttp_proxy_fallback_order_and_decision() {
        assert_eq!(
            ProxyMode::FALLBACK_ORDER,
            [ProxyMode::Automatic, ProxyMode::Default, ProxyMode::NoProxy]
        );
        assert_eq!(ProxyMode::Automatic.access_type(), 4);
        assert_eq!(ProxyMode::Default.access_type(), 0);
        assert_eq!(ProxyMode::NoProxy.access_type(), 1);
        let invalid = WinHttpFailure {
            step: "WinHttpSendRequest",
            proxy: ProxyMode::Automatic,
            hresult: Some(0x8007_0057),
            win32_code: Some(87),
            message: "The parameter is incorrect.".to_string(),
        };
        assert!(invalid.is_invalid_parameter());
        assert!(should_try_next_proxy(&invalid, 0));
        assert!(should_try_next_proxy(&invalid, 1));
        assert!(!should_try_next_proxy(&invalid, 2), "tidak ada mode ke-4");
        assert!(invalid.to_string().contains("WinHttpSendRequest"));
        assert!(invalid.to_string().contains("0x80070057"));
        assert!(invalid.to_string().contains("AUTOMATIC_PROXY"));
        // Kegagalan jaringan biasa tidak diulang ke semua mode proxy.
        let network = WinHttpFailure {
            step: "WinHttpReceiveResponse",
            proxy: ProxyMode::Automatic,
            hresult: Some(0x8007_2EE7),
            win32_code: Some(12007),
            message: String::new(),
        };
        assert!(!should_try_next_proxy(&network, 0));
        // WinHttpOpen null selalu layak fallback.
        let open_null = WinHttpFailure {
            step: "WinHttpOpen",
            proxy: ProxyMode::Automatic,
            hresult: None,
            win32_code: Some(87),
            message: String::new(),
        };
        assert!(should_try_next_proxy(&open_null, 0));
    }

    #[test]
    fn request_headers_have_user_agent_and_no_nul() {
        let headers = build_request_headers("application/vnd.github+json");
        assert!(headers.contains(&format!("User-Agent: {USER_AGENT}")));
        assert!(headers.contains("Accept: application/vnd.github+json"));
        assert!(!headers.contains('\0'), "NUL di header = 0x80070057");
        assert!(headers.ends_with("\r\n"));
    }

    #[test]
    fn redirect_validation_https_and_github_hosts_only() {
        let current =
            "https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc6/x.exe";
        assert!(
            validate_redirect_url(
                current,
                "https://objects.githubusercontent.com/github-production-release-asset/x"
            )
            .is_ok()
        );
        assert!(validate_redirect_url(current, "/lukmannurh/Luke-Capture/releases").is_ok());
        // Downgrade http dan host asing ditolak.
        assert!(validate_redirect_url(current, "http://objects.githubusercontent.com/x").is_err());
        assert!(validate_redirect_url(current, "https://evil.example.com/x").is_err());
        assert!(validate_redirect_url(current, "https://github.com.evil.com/x").is_err());
        assert!(redirect_host_allowed(
            "release-assets.githubusercontent.com"
        ));
        assert!(!redirect_host_allowed("notgithubusercontent.com"));
    }

    #[test]
    fn stable_404_is_calm_no_stable_release_not_error() {
        // RC7 1.2: releases/latest 404 pada kanal stable (semua rilis
        // masih pre-release) -> status tenang persis kalimat spesifikasi.
        let mapped = map_check_error(
            UpdateChannel::Stable,
            UpdateError::NotFound(
                "HTTP 404 dari api.github.com: rilis/aset tidak ditemukan".to_string(),
            ),
        )
        .unwrap();
        assert_eq!(mapped, UpdateCheck::NoStableRelease);
        assert_eq!(
            mapped.calm_status(),
            Some("Belum ada rilis stabil. Gunakan kanal Pre-release untuk pembaruan RC.")
        );
        assert_eq!(
            NO_STABLE_RELEASE_MESSAGE,
            "Belum ada rilis stabil. Gunakan kanal Pre-release untuk pembaruan RC."
        );
        // 404 kanal pre-release tetap error; error jaringan kanal
        // stable juga tetap error (tidak ditelan jadi tenang).
        assert!(matches!(
            map_check_error(
                UpdateChannel::PreRelease,
                UpdateError::NotFound("HTTP 404".to_string())
            ),
            Err(UpdateError::NotFound(_))
        ));
        assert!(matches!(
            map_check_error(
                UpdateChannel::Stable,
                UpdateError::Network("DNS gagal".to_string())
            ),
            Err(UpdateError::Network(_))
        ));
        assert_eq!(UpdateCheck::UpToDate.calm_status(), None);
    }

    #[test]
    fn numeric_version_for_msi_and_fileinfo() {
        assert_eq!(numeric_version_of("2.0.0-rc.6"), "2.0.0.6");
        assert_eq!(numeric_version_of("v2.0.0-rc6"), "2.0.0.6");
        assert_eq!(numeric_version_of("2.0.0"), "2.0.0.0");
        assert_eq!(
            numeric_version(),
            numeric_version_of(env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn helper_path_validation_rejects_bad_paths() {
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-helper-validation-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // RC10: setup wajib di folder unduhan pembaruan resmi.
        let update_dir =
            std::env::temp_dir().join(format!("LukeCapture-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&update_dir).unwrap();
        let setup = update_dir.join("LukeCapture-setup.exe");
        let app = dir.join("LukeCapture.exe");
        let staged = dir.join("LukeCapture.exe.new");
        for path in [&setup, &app, &staged] {
            std::fs::write(path, b"MZ").unwrap();
        }
        assert!(validate_update_helper_paths(&setup, &app).is_ok());
        assert!(validate_portable_swap_paths(&staged, &app).is_ok());
        // Relatif, ekstensi salah, tidak ada, sama, lintas folder.
        assert!(validate_update_helper_paths(Path::new("setup.exe"), &app).is_err());
        let text_file = dir.join("setup.txt");
        std::fs::write(&text_file, b"x").unwrap();
        assert!(validate_update_helper_paths(&text_file, &app).is_err());
        assert!(validate_update_helper_paths(&dir.join("hilang.exe"), &app).is_err());
        assert!(validate_update_helper_paths(&app, &app).is_err());
        assert!(validate_portable_swap_paths(&setup, &app).is_err());
        // Setup di luar folder unduhan resmi ditolak.
        let outside = dir.join("outside-setup.exe");
        std::fs::write(&outside, b"MZ").unwrap();
        assert!(validate_update_helper_paths(&outside, &app).is_err());
        let other_dir = std::env::temp_dir();
        assert!(
            validate_portable_swap_paths(&other_dir.join("LukeCapture.exe.new"), &app).is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&update_dir);
    }
}

#[cfg(test)]
mod rc10_updater_tests {
    use super::*;
    #[test]
    fn sanitize_asset_traversal() {
        assert_eq!(
            sanitize_asset_name("../../evil.exe").as_deref(),
            Some("evil.exe")
        );
        assert_eq!(sanitize_asset_name(".."), None);
        assert_eq!(
            sanitize_asset_name("LukeCapture-v2.0.0-rc10-windows-x64-setup.exe").as_deref(),
            Some("LukeCapture-v2.0.0-rc10-windows-x64-setup.exe")
        );
    }
    #[test]
    fn setup_asset_hanya_x64() {
        let release = Release {
            tag: "v2.0.0-rc10".to_string(),
            version: Version::parse("2.0.0-rc10").unwrap(),
            prerelease: true,
            assets: vec![
                ReleaseAsset {
                    name: "LukeCapture-v2.0.0-rc10-windows-arm64-setup.exe".to_string(),
                    download_url: "https://github.com/x".to_string(),
                },
                ReleaseAsset {
                    name: "LukeCapture-v2.0.0-rc10-windows-x64-setup.exe".to_string(),
                    download_url: "https://github.com/y".to_string(),
                },
            ],
        };
        assert!(release.setup_asset().unwrap().name.contains("x64"));
    }
}

#[cfg(test)]
mod rc12_hash_tests {
    use super::*;

    #[test]
    fn sha256_vektor_baku() {
        // Vektor NIST untuk "abc" dan string kosong.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn sha256_bertahap_sama_dengan_sekaligus() {
        let data: Vec<u8> = (0..1000u32).map(|value| (value % 251) as u8).collect();
        let sekali = sha256_hex(&data);
        for ukuran in [1usize, 7, 63, 64, 65, 127, 999] {
            let mut hasher = Sha256::new();
            for chunk in data.chunks(ukuran) {
                hasher.update(chunk);
            }
            assert_eq!(hasher.finish_hex(), sekali, "potongan {ukuran} byte");
        }
    }

    #[test]
    fn batas_blok_tujuhpuluh_dua_menit() {
        // Panjang 55, 56, 64 byte menguji dua cabang padding.
        for len in [0usize, 1, 55, 56, 63, 64, 65, 119, 120] {
            let data = vec![0x61u8; len];
            let mut hasher = Sha256::new();
            hasher.update(&data);
            assert_eq!(hasher.finish_hex(), sha256_hex(&data), "panjang {len}");
        }
    }

    #[test]
    fn hash_wajib_64_heksadesimal() {
        assert!(is_sha256_hex(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
        assert!(!is_sha256_hex(""));
        assert!(!is_sha256_hex("abc"));
        assert!(!is_sha256_hex(
            "zzz816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
    }

    #[test]
    fn verify_menolak_hash_tidak_valid_tanpa_membaca_banyak() {
        let dir = std::env::temp_dir().join("lc-rc12-verify-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("setup.exe");
        std::fs::write(&path, b"bukan-installer").unwrap();
        let err = verify_sha256(&path, "bukan-hash").unwrap_err();
        assert!(matches!(err, UpdateError::Unexpected(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_berkas_nyata_cocok() {
        let dir = std::env::temp_dir().join("lc-rc12-verify-ok");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("setup.exe");
        std::fs::write(&path, b"abc").unwrap();
        let ok = verify_sha256(
            &path,
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
        )
        .unwrap();
        assert_eq!(
            ok,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_menolak_tanpa_hash() {
        let dir = std::env::temp_dir().join("lc-rc12-helper-nohash");
        let _ = std::fs::create_dir_all(&dir);
        let setup = dir.join("setup.exe");
        let app = dir.join("app.exe");
        std::fs::write(&setup, b"x").unwrap();
        std::fs::write(&app, b"x").unwrap();
        let err = run_update_helper_with_hash(&setup, &app, "").unwrap_err();
        assert!(err.contains("SHA-256"), "pesan: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod audit_updater_tests {
    use super::*;

    #[test]
    fn release_notes_tag_name_is_not_a_release() {
        let json = r#"[{"tag_name":"v2.0.0-rc15","name":"RC15","draft":false,"prerelease":true,
          "body":"see \"tag_name\": \"v9.9.9\" in the notes",
          "assets":[{"name":"LukeCapture-v2.0.0-rc15-windows-x64.exe",
                      "browser_download_url":"https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc15/LukeCapture-v2.0.0-rc15-windows-x64.exe"}]}]"#;
        let releases = parse_releases(json);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag, "v2.0.0-rc15");
        assert!(releases[0].portable_asset().is_some());
        assert!(parse_releases("not json").is_empty());
        assert!(parse_releases(&"[".repeat(200)).is_empty());
    }

    #[test]
    fn asset_names_must_match_version_and_be_unique() {
        let mut release = Release {
            tag: "v2.0.0-rc15".to_string(),
            version: Version::parse("2.0.0-rc15").unwrap(),
            prerelease: true,
            assets: vec![
                ReleaseAsset {
                    name: "LukeCapture-v2.0.0-rc14-windows-x64-setup.exe".to_string(),
                    download_url: "https://github.com/x".to_string(),
                },
                ReleaseAsset {
                    name: "SHA256SUMS-v2.0.0-rc14.txt".to_string(),
                    download_url: "https://github.com/y".to_string(),
                },
            ],
        };
        assert!(release.setup_asset().is_none());
        assert!(release.checksums_asset().is_none());
        release.assets.push(ReleaseAsset {
            name: "LukeCapture-v2.0.0-rc15-windows-x64-setup.exe".to_string(),
            download_url: "https://github.com/a".to_string(),
        });
        assert!(release.setup_asset().is_some());
        release.assets.push(ReleaseAsset {
            name: "LukeCapture-v2.0.0-rc15-windows-x64-setup.exe".to_string(),
            download_url: "https://github.com/b".to_string(),
        });
        assert!(
            release.setup_asset().is_none(),
            "duplicate asset is ambiguous"
        );
    }

    #[test]
    fn initial_download_url_allowlist() {
        assert!(
            validate_download_url(
                "https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc15/x.exe"
            )
            .is_ok()
        );
        assert!(
            validate_download_url(
                "https://api.github.com/repos/lukmannurh/Luke-Capture/releases?per_page=20"
            )
            .is_ok()
        );
        for bad in [
            "https://evil.example.com/lukmannurh/Luke-Capture/releases/download/v1/x.exe",
            "https://github.com/other/repo/releases/download/v1/x.exe",
            "http://github.com/lukmannurh/Luke-Capture/releases/download/v1/x.exe",
            "https://objects.githubusercontent.com/x.exe",
        ] {
            assert!(validate_download_url(bad).is_err(), "{bad}");
        }
        assert!(!redirect_host_allowed("raw.githubusercontent.com"));
        assert!(!redirect_host_allowed("user-images.githubusercontent.com"));
    }

    #[test]
    fn run_value_ownership() {
        let app = Path::new(r"C:\Users\u\AppData\Local\Programs\LukeCapture\LukeCapture.exe");
        assert_eq!(
            run_value_target(r"C:\Program Files\Luke Capture\LukeCapture.exe --tray").as_deref(),
            Some(r"C:\Program Files\Luke Capture\LukeCapture.exe")
        );
        assert!(run_value_should_remove(
            &format!("\"{}\" --tray", app.display()),
            app,
            |_| true
        ));
        assert!(run_value_should_remove(
            r#""C:\dummy\LukeCapture.exe" --tray"#,
            app,
            |_| false
        ));
        assert!(!run_value_should_remove(
            r"C:\Windows\System32\notepad.exe",
            app,
            |_| true
        ));
        assert!(!run_value_should_remove(r"C:\Other\Other.exe", app, |_| {
            false
        }));
    }

    #[test]
    fn detect_install_kind_requires_inno_dat_pair() {
        let dir =
            std::env::temp_dir().join(format!("luke-capture-kind-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("LukeCapture.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(dir.join("unins000.exe"), b"MZ").unwrap();
        assert_eq!(detect_install_kind(&exe), InstallKind::Portable);
        std::fs::write(dir.join("unins000.dat"), b"dat").unwrap();
        assert_eq!(detect_install_kind(&exe), InstallKind::Installer);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
