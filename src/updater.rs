//! Pembaruan aplikasi dari GitHub Releases `lukmannurh/Luke-Capture`.
//!
//! Tanpa crate HTTP/JSON/hash tambahan: jaringan memakai WinHTTP dari
//! crate `windows` yang sudah ada, JSON rilis diparse seperlunya, dan
//! SHA-256 diimplementasikan murni di file ini. Berkas unduhan WAJIB
//! lolos verifikasi SHA-256 terhadap aset `SHA256SUMS*` sebelum
//! dieksekusi; hash tidak cocok = berkas dihapus dan tidak dijalankan.

use crate::config::UpdateChannel;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub const RELEASES_REPO: &str = "lukmannurh/Luke-Capture";
#[cfg(windows)]
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
#[cfg(windows)]
const USER_AGENT: &str = concat!("LukeCapture/", env!("CARGO_PKG_VERSION"));

#[derive(Debug)]
pub enum UpdateError {
    /// Jaringan gagal / tidak ada internet / DNS / TLS.
    Network(String),
    /// GitHub membatasi permintaan (HTTP 403/429 rate limit).
    RateLimited(String),
    /// Respons tidak sesuai harapan (JSON/aset tidak ditemukan).
    Unexpected(String),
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
                "Tidak dapat menghubungi GitHub untuk cek pembaruan. Periksa koneksi internet lalu coba lagi. ({message})"
            ),
            Self::RateLimited(message) => write!(
                f,
                "GitHub membatasi jumlah permintaan (rate limit). Tunggu beberapa menit lalu coba lagi. ({message})"
            ),
            Self::Unexpected(message) => {
                write!(f, "Respons pembaruan tidak dikenali: {message}")
            }
            Self::HashMismatch {
                file,
                expected,
                actual,
            } => write!(
                f,
                "Verifikasi SHA-256 gagal untuk {file}: diharapkan {expected}, didapat {actual}. Berkas dihapus dan TIDAK dijalankan."
            ),
            Self::Io(error) => write!(f, "Kesalahan berkas saat pembaruan: {error}"),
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
                    if identifiers.last().is_some_and(|last| last.is_empty()) {
                        *identifiers.last_mut().unwrap() = "0".to_string();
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
        Self::parse(env!("CARGO_PKG_VERSION")).expect("versi Cargo valid")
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

    pub fn checksums_asset(&self) -> Option<&ReleaseAsset> {
        self.asset(|name| name.starts_with("SHA256SUMS"))
    }

    pub fn setup_asset(&self) -> Option<&ReleaseAsset> {
        self.asset(|name| name.ends_with("-setup.exe"))
    }

    /// Exe portable tunggal: `LukeCapture-v<versi>-windows-x64.exe`.
    pub fn portable_asset(&self) -> Option<&ReleaseAsset> {
        self.asset(|name| name.ends_with("-windows-x64.exe") && !name.ends_with("-setup.exe"))
    }
}

/// Ambil nilai string JSON pertama untuk `"key": "..."` di dalam segmen.
fn json_string(segment: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = segment.find(&needle)? + needle.len();
    let rest = segment[start..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut value = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                other => value.push(other),
            },
            ch => value.push(ch),
        }
    }
}

fn json_bool(segment: &str, key: &str) -> bool {
    let needle = format!("\"{key}\"");
    segment
        .find(&needle)
        .and_then(|start| {
            segment[start + needle.len()..]
                .trim_start()
                .strip_prefix(':')
        })
        .is_some_and(|rest| rest.trim_start().starts_with("true"))
}

/// Parse respons GitHub Releases API (satu objek `/latest` atau array
/// `/releases`). Setiap rilis dimulai di `tag_name`-nya; aset rilis itu
/// berada sebelum `tag_name` rilis berikutnya pada urutan field API.
pub fn parse_releases(json: &str) -> Vec<Release> {
    let mut tag_positions = Vec::new();
    let mut search_from = 0;
    while let Some(found) = json[search_from..].find("\"tag_name\"") {
        tag_positions.push(search_from + found);
        search_from += found + "\"tag_name\"".len();
    }
    let mut releases = Vec::new();
    for (index, &start) in tag_positions.iter().enumerate() {
        let end = tag_positions.get(index + 1).copied().unwrap_or(json.len());
        let segment = &json[start..end];
        let Some(tag) = json_string(segment, "tag_name") else {
            continue;
        };
        let Some(version) = Version::parse(&tag) else {
            continue;
        };
        if json_bool(segment, "draft") {
            continue;
        }
        let mut assets = Vec::new();
        let mut asset_from = 0;
        while let Some(found) = segment[asset_from..].find("\"browser_download_url\"") {
            let url_at = asset_from + found;
            // Nama aset adalah field "name" terakhir sebelum URL-nya.
            let before = &segment[..url_at];
            if let Some(name_at) = before.rfind("\"name\"")
                && let Some(name) = json_string(&segment[name_at..], "name")
                && let Some(url) = json_string(&segment[url_at..], "browser_download_url")
            {
                assets.push(ReleaseAsset {
                    name,
                    download_url: url,
                });
            }
            asset_from = url_at + "\"browser_download_url\"".len();
        }
        releases.push(Release {
            tag,
            version,
            prerelease: json_bool(segment, "prerelease"),
            assets,
        });
    }
    releases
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

/// Cek pembaruan. `Ok(None)` = sudah versi terbaru pada kanal itu.
pub fn check_for_update(channel: UpdateChannel) -> Result<Option<Release>, UpdateError> {
    let body = http_get(&releases_url(channel), "application/vnd.github+json")?;
    let text = String::from_utf8_lossy(&body);
    let releases = parse_releases(&text);
    if releases.is_empty() {
        return Err(UpdateError::Unexpected(
            "daftar rilis GitHub kosong atau tidak terbaca".to_string(),
        ));
    }
    Ok(select_update(&releases, channel, &Version::current()))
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

/// Verifikasi wajib: hash berkas harus sama persis dengan SHA256SUMS.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<String, UpdateError> {
    let bytes = std::fs::read(path)?;
    let actual = sha256_hex(&bytes);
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
    /// Exe portable tunggal.
    Portable,
}

pub fn detect_install_kind(exe_path: &Path) -> InstallKind {
    if let Some(dir) = exe_path.parent()
        && let Ok(entries) = std::fs::read_dir(dir)
        && entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("unins") && name.ends_with(".exe")
        })
    {
        return InstallKind::Installer;
    }
    InstallKind::Portable
}

fn update_download_dir() -> PathBuf {
    std::env::temp_dir().join("LukeCapture-update")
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
    let exe = std::env::current_exe()?;
    let kind = detect_install_kind(&exe);
    let asset = match kind {
        InstallKind::Installer => release.setup_asset(),
        InstallKind::Portable => release.portable_asset(),
    }
    .ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "aset {} tidak ada pada rilis {}",
            match kind {
                InstallKind::Installer => "setup.exe",
                InstallKind::Portable => "portable .exe",
            },
            release.tag
        ))
    })?;
    let sums_asset = release.checksums_asset().ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "aset SHA256SUMS tidak ada pada rilis {}; pembaruan dibatalkan demi keamanan",
            release.tag
        ))
    })?;

    let dir = update_download_dir();
    std::fs::create_dir_all(&dir)?;
    let sums_body = http_get(&sums_asset.download_url, "application/octet-stream")?;
    let sums = parse_sha256sums(&String::from_utf8_lossy(&sums_body));
    let expected = expected_hash(&sums, &asset.name).ok_or_else(|| {
        UpdateError::Unexpected(format!(
            "SHA256SUMS rilis {} tidak memuat hash untuk {}; pembaruan dibatalkan",
            release.tag, asset.name
        ))
    })?;

    let downloaded = dir.join(&asset.name);
    let body = http_get(&asset.download_url, "application/octet-stream")?;
    std::fs::write(&downloaded, &body)?;
    if let Err(error) = verify_sha256(&downloaded, &expected) {
        // Hash tidak cocok: hapus dan jangan pernah eksekusi.
        let _ = std::fs::remove_file(&downloaded);
        return Err(error);
    }
    crate::logging::log(&format!("update verified {} sha256={expected}", asset.name));

    // Helper adalah salinan exe berjalan di %TEMP% agar CloseApplications
    // / penukaran portable tidak membunuh proses yang menerapkan update.
    let helper = std::env::temp_dir().join("LukeCapture-updater.exe");
    std::fs::copy(&exe, &helper)?;
    let mut command = std::process::Command::new(&helper);
    match kind {
        InstallKind::Installer => {
            command.arg("--update-helper").arg(&downloaded).arg(&exe);
        }
        InstallKind::Portable => {
            let staged = exe.with_extension("exe.new");
            std::fs::copy(&downloaded, &staged)?;
            command.arg("--portable-swap").arg(&staged).arg(&exe);
        }
    }
    command.spawn()?;
    Ok(kind)
}

/// Mode helper installer: jalankan setup senyap, tunggu selesai, buka lagi.
pub fn run_update_helper(setup: &Path, app_exe: &Path) -> Result<(), String> {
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
        .map_err(|error| format!("setup pembaruan tidak dapat dijalankan: {error}"))?;
    if !status.success() {
        return Err(format!(
            "setup pembaruan gagal dengan kode {}",
            status.code().unwrap_or(-1)
        ));
    }
    std::process::Command::new(app_exe)
        .spawn()
        .map_err(|error| format!("aplikasi tidak dapat dibuka lagi: {error}"))?;
    Ok(())
}

/// Mode helper portable: tukar `.new` menjadi exe utama, simpan `.old`
/// selama penukaran, lalu buka lagi. `.old` dibersihkan start berikutnya
/// atau langsung bila sudah tidak terkunci.
pub fn run_portable_swap(staged_new: &Path, app_exe: &Path) -> Result<(), String> {
    let old = app_exe.with_extension("exe.old");
    let mut last_error = String::new();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = std::fs::remove_file(&old);
        match std::fs::rename(app_exe, &old) {
            Ok(()) => match std::fs::rename(staged_new, app_exe) {
                Ok(()) => {
                    std::process::Command::new(app_exe)
                        .spawn()
                        .map_err(|error| format!("aplikasi tidak dapat dibuka lagi: {error}"))?;
                    let _ = std::fs::remove_file(&old);
                    return Ok(());
                }
                Err(error) => {
                    // Pulihkan exe lama; jangan tinggalkan folder tanpa exe.
                    let _ = std::fs::rename(&old, app_exe);
                    return Err(format!("penukaran portable gagal: {error}"));
                }
            },
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(format!(
        "exe lama masih terkunci setelah 10 detik: {last_error}"
    ))
}

// ---------------------------------------------------------------- HTTP

#[cfg(windows)]
fn http_get(url: &str, accept: &str) -> Result<Vec<u8>, UpdateError> {
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::PCWSTR;

    let (host, path) = split_https_url(url)
        .ok_or_else(|| UpdateError::Unexpected(format!("URL tidak valid: {url}")))?;
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let agent = wide(USER_AGENT);
    let host_w = wide(&host);
    let path_w = wide(&path);
    let verb = wide("GET");
    let headers = wide(&format!(
        "Accept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
    ));

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let session = Handle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(UpdateError::Network("WinHttpOpen gagal".to_string()));
        }
        // Resolve 10s, connect 15s, send 15s, receive 60s (unduhan setup).
        let _ = WinHttpSetTimeouts(session.0, 10_000, 15_000, 15_000, 60_000);
        let connect = Handle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return Err(UpdateError::Network(format!("koneksi ke {host} gagal")));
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
            return Err(UpdateError::Network("WinHttpOpenRequest gagal".to_string()));
        }
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|error| UpdateError::Network(error.to_string()))?;
        WinHttpReceiveResponse(request.0, core::ptr::null_mut())
            .map_err(|error| UpdateError::Network(error.to_string()))?;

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
        .map_err(|error| UpdateError::Network(error.to_string()))?;

        let mut body = Vec::new();
        let mut buffer = [0u8; 16_384];
        loop {
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr() as *mut core::ffi::c_void,
                buffer.len() as u32,
                &mut read,
            )
            .map_err(|error| UpdateError::Network(error.to_string()))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buffer[..read as usize]);
            if body.len() as u64 > MAX_DOWNLOAD_BYTES {
                return Err(UpdateError::Unexpected(
                    "unduhan melebihi batas 128 MB; dibatalkan".to_string(),
                ));
            }
        }

        match status {
            200 => Ok(body),
            403 | 429 => Err(UpdateError::RateLimited(format!(
                "HTTP {status} dari {host}"
            ))),
            404 => Err(UpdateError::Unexpected(format!(
                "HTTP 404 dari {host}: rilis/aset tidak ditemukan"
            ))),
            _ => Err(UpdateError::Network(format!("HTTP {status} dari {host}"))),
        }
    }
}

#[cfg(not(windows))]
fn http_get(_url: &str, _accept: &str) -> Result<Vec<u8>, UpdateError> {
    Err(UpdateError::Network(
        "cek pembaruan hanya tersedia pada build Windows".to_string(),
    ))
}

#[cfg(any(windows, test))]
fn split_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') {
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

pub fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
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
            state[0], state[1], state[2], state[3], state[4], state[5], state[6], state[7],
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
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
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
    }
}
