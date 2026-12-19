use std::{
    cmp::Ordering,
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use crate::config::Config;

mod history;
mod install;
pub use history::previous_releases;

pub const REPO: &str = "skuza-oss/vodka";

/// Read the release stamp without executing the configured runtime.
pub(crate) fn installed_build_id(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_RELEASE_MEMBER {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_RELEASE_MEMBER + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    let stamp = history::build_stamp(&bytes).ok()?;
    Some(std::str::from_utf8(stamp).ok()?.trim_end_matches(';').to_owned())
}

/// Where releases are published. GitHub is asked first; the mirror on
/// git.gtahub.st (Forgejo, same release JSON shape) is used when GitHub
/// cannot be reached or its download fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    GitHub,
    Mirror,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::GitHub => "GitHub",
            Source::Mirror => "git.gtahub.st",
        }
    }

    fn api(self) -> &'static str {
        match self {
            Source::GitHub => "https://api.github.com/repos/skuza-oss/vodka/releases",
            Source::Mirror => "https://git.gtahub.st/api/v1/repos/skuza/vodka/releases",
        }
    }

    fn page(self) -> String {
        match self {
            Source::GitHub => format!("https://github.com/{REPO}/releases"),
            Source::Mirror => "https://git.gtahub.st/skuza/vodka/releases".to_owned(),
        }
    }
}
pub const ASSET_NAME: &str = "vodka-win64.zip";
pub const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_RELEASE_ZIP: u64 = 256 * 1024 * 1024;
const MAX_RELEASE_MEMBER: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_name: String,
    pub release_url: String,
    pub notes: String,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub checksums_url: Option<String>,
    /// Which release host this came from ("GitHub" or "git.gtahub.st").
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub stage: String,
    pub message: String,
    pub bytes: u64,
    pub total: Option<u64>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    name: Option<String>,
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: String,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => compare_prerelease(&self.pre, &other.pre),
            })
    }
}

/// Orders two non-empty pre-release strings by SemVer 2.0.0 rule 11.4:
/// dot-separated identifiers are compared left to right, numeric identifiers
/// compare by value (so `beta.2 < beta.10`), numeric identifiers sort below
/// alphanumeric ones, alphanumeric identifiers compare in ASCII order, and
/// when one list is a prefix of the other the shorter list sorts first
/// (`alpha < alpha.1`).
fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = compare_identifier(x, y);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn compare_identifier(a: &str, b: &str) -> Ordering {
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    match (numeric(a), numeric(b)) {
        (true, true) => {
            // Compare by value without parsing, so arbitrarily long numbers
            // cannot overflow. Leading zeros are not valid SemVer, but if a
            // tag has them they are ignored for the value and only break ties,
            // which keeps `Ord` consistent with the derived `Eq`.
            let x = a.trim_start_matches('0');
            let y = b.trim_start_matches('0');
            x.len()
                .cmp(&y.len())
                .then_with(|| x.cmp(y))
                .then_with(|| a.cmp(b))
        }
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.cmp(b),
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // Build metadata (`+...`) carries no precedence in SemVer, so drop it.
    let stripped = stripped.split_once('+').map_or(stripped, |(v, _)| v);
    let (core, pre) = match stripped.split_once('-') {
        Some((c, p)) => (c, p.to_owned()),
        None => (stripped, String::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn parse_checksum(contents: &str, filename: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next().unwrap_or("").trim_start_matches('*');
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && (name.eq_ignore_ascii_case(filename)
                || Path::new(name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(filename)))
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn allowed_update_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| release_source(&url).is_some())
}

fn release_source(url: &Url) -> Option<Source> {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    match url.host_str()? {
        "api.github.com"
        | "github.com"
        | "objects.githubusercontent.com"
        | "release-assets.githubusercontent.com"
        | "uploads.github.com" => Some(Source::GitHub),
        "git.gtahub.st" => Some(Source::Mirror),
        _ => None,
    }
}

// Forgejo redirects each asset to a numbered attachment on lucia.st (#2490).
// This host may serve the requested file, but cannot supply release metadata.
fn mirror_attachment(url: &Url) -> Option<(&str, &str)> {
    let path = url
        .as_str()
        .strip_prefix("https://lucia.st/git/skuza/vodka/")?;
    let (tag, rest) = path.split_once('/')?;
    let (id, name) = rest.split_once('/')?;
    if let Some((base, pre)) = tag.split_once('-') {
        history::stable(base)?;
        let (channel, number) = pre.split_once('.')?;
        if !matches!(channel, "beta" | "rc")
            || number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
    } else {
        history::stable(tag)?;
    }
    (!id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && matches!(name, CHECKSUMS_NAME | ASSET_NAME))
    .then_some((tag, name))
}

fn allowed_response_url(url: &Url) -> bool {
    release_source(url).is_some() || mirror_attachment(url).is_some()
}

fn allowed_redirect(previous: &[Url], next: &Url) -> bool {
    // The first entry is the original request. Keep reqwest's ten-hop limit.
    if previous.len() > 10 {
        return false;
    }
    if let Some(source) = release_source(next) {
        return previous.last().and_then(release_source) == Some(source);
    }
    let ([original], Some((tag, name))) = (previous, mirror_attachment(next)) else {
        return false;
    };
    original.as_str() == format!("{}/download/{tag}/{name}", Source::Mirror.page())
}

fn http_client(timeout: Duration) -> Result<Client> {
    Client::builder()
        .https_only(true)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if allowed_redirect(attempt.previous(), attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Refusing unexpected or excessive release redirect")
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .user_agent(format!("VODKA-Launcher/{CURRENT_VERSION}"))
        .build()
        .context("Creating HTTP client for updater")
}

/// The old launcher can still be running when the new one starts. Retry
/// cleanup on the next launch, without treating arbitrary .old files as ours.
pub fn cleanup_old_launcher() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_backup(&append_suffix(&exe, ".old"));
    }
}

fn cleanup_backup(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_file()
        && meta.len() <= MAX_RELEASE_MEMBER
        && let Ok(bytes) = fs::read(path)
        && history::launcher_backup(&bytes)
    {
        let _ = fs::remove_file(path);
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// The latest release, from GitHub or, when GitHub fails, from the mirror.
pub fn check() -> Result<UpdateInfo> {
    match check_source(Source::GitHub) {
        Ok(info) => Ok(info),
        Err(github) => check_source(Source::Mirror).map_err(|mirror| {
            anyhow!("Could not check for updates. GitHub: {github:#}. git.gtahub.st: {mirror:#}")
        }),
    }
}

fn check_source(source: Source) -> Result<UpdateInfo> {
    history::release(source, None)
}

fn emit_progress(app: &AppHandle, stage: &str, message: impl Into<String>, bytes: u64, total: Option<u64>) {
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: stage.to_owned(),
            message: message.into(),
            bytes,
            total,
        },
    );
}

// Only for idempotent GETs before a response body or file transaction exists.
fn retry_interrupted_get<T, E: std::error::Error + 'static>(
    send: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    retry_interrupted_get_with(send, std::thread::sleep)
}

fn retry_interrupted_get_with<T, E: std::error::Error + 'static>(
    mut send: impl FnMut() -> Result<T, E>,
    wait: impl FnOnce(Duration),
) -> Result<T, E> {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    let error = match send() {
        Ok(response) => return Ok(response),
        Err(error) => error,
    };
    let mut cause: &(dyn std::error::Error + 'static) = &error;
    loop {
        if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && matches!(io.kind(), BrokenPipe | ConnectionAborted | ConnectionReset)
        {
            // Back off once, then leave any further failure to the source fallback.
            wait(Duration::from_millis(250));
            return send();
        }
        let Some(next) = cause.source() else {
            return Err(error);
        };
        cause = next;
    }
}

fn download_verified_zip(
    app: &AppHandle,
    client: &Client,
    info: &UpdateInfo,
    dir: &Path,
) -> Result<NamedTempFile> {
    let asset_url = info
        .asset_url
        .as_deref()
        .context("Release is missing vodka-win64.zip")?;
    ensure!(
        allowed_update_url(asset_url),
        "Refusing download from an unknown host"
    );

    let checksums_url = info
        .checksums_url
        .as_deref()
        .context("Release is missing SHA256SUMS.txt — cannot verify update integrity")?;
    ensure!(
        allowed_update_url(checksums_url),
        "Refusing checksums from an unknown host"
    );

    emit_progress(
        app,
        "checking",
        format!("Fetching checksums for v{}…", info.latest_version),
        0,
        info.asset_size,
    );
    let sums_resp = retry_interrupted_get(|| client.get(checksums_url).send())
        .context("Downloading SHA256SUMS.txt")?;
    ensure!(
        sums_resp.status().is_success(),
        "SHA256SUMS.txt download returned HTTP {}",
        sums_resp.status()
    );
    let sums_text = history::response_text(sums_resp, 64 * 1024).context("Reading SHA256SUMS.txt")?;
    let expected_hash = parse_checksum(&sums_text, ASSET_NAME)
        .with_context(|| format!("SHA256SUMS.txt did not contain a SHA-256 entry for {ASSET_NAME}"))?;

    emit_progress(
        app,
        "downloading",
        format!("Downloading VODKA v{}…", info.latest_version),
        0,
        info.asset_size,
    );
    let mut response = retry_interrupted_get(|| client.get(asset_url).send())
        .context("Downloading vodka-win64.zip")?;
    ensure!(
        response.status().is_success(),
        "Update download returned HTTP {}",
        response.status()
    );
    ensure!(allowed_response_url(response.url()), "Unexpected download host");
    let total = response.content_length().or(info.asset_size);
    if let Some(len) = total {
        ensure!(len <= MAX_RELEASE_ZIP, "Update archive exceeds size limit");
    }

    let mut temp = NamedTempFile::new_in(dir)
        .or_else(|_| NamedTempFile::new())
        .context("Creating temporary download file")?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_emit = Instant::now();
    loop {
        let n = response
            .read(&mut buffer)
            .context("Reading update archive")?;
        if n == 0 {
            break;
        }
        downloaded += n as u64;
        ensure!(
            downloaded <= MAX_RELEASE_ZIP,
            "Update archive exceeded size limit"
        );
        hasher.update(&buffer[..n]);
        temp.write_all(&buffer[..n])
            .context("Writing update archive")?;
        if last_emit.elapsed() >= Duration::from_millis(100) {
            emit_progress(
                app,
                "downloading",
                format!("Downloading VODKA v{}…", info.latest_version),
                downloaded,
                total,
            );
            last_emit = Instant::now();
        }
    }
    if let Some(expected) = info.asset_size {
        ensure!(downloaded == expected, "Release size differs from the published metadata");
    }
    temp.flush().context("Flushing update archive")?;
    temp.as_file_mut().seek(SeekFrom::Start(0))?;

    emit_progress(
        app,
        "verifying",
        "Verifying SHA-256 checksum…",
        downloaded,
        total,
    );
    verify_checksum(hasher, &expected_hash)?;
    Ok(temp)
}

fn verify_checksum(hasher: Sha256, expected_hash: &str) -> Result<()> {
    let actual_hash = format!("{:x}", hasher.finalize());
    ensure!(
        actual_hash.eq_ignore_ascii_case(expected_hash),
        "SHA-256 mismatch for {ASSET_NAME}: expected {expected_hash}, got {actual_hash}"
    );
    Ok(())
}

// Restrict shader-pack extraction to an explicit safe allowlist of current and
// planned plain-text declaration extensions (never a denylist that could miss
// shell-handled formats like .msc/.sct/.msix). shader_inventory also requires
// a nonempty, matching DXIL in the same ZIP.
fn update_shader_name(name: &str) -> bool {
    let Some(ext) = crate::pcsetup::shaders::shader_extension(name) else {
        return false;
    };
    !name.bytes().any(|b| b.is_ascii_uppercase())
        && matches!(
            ext,
            "dxil"
                | "views"
                | "interface"
                | "cbvs"
                | "srvs"
                | "tsrvs"
                | "tuavs"
                | "uavs"
                | "samplers"
                | "roots"
                | "bindings"
                | "meta"
                | "manifest"
                | "json"
                | "toml"
                | "txt"
                | "cfg"
        )
}

/// Relative path allowed to be extracted from a VODKA release archive.
/// Never touches `data/`, `cache/`, runtime DLL folders, `launcher-config.json`, or game files.
fn allowed_release_entry(raw: &str) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return None;
    }
    let path = Path::new(trimmed);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            _ => return None,
        }
    }
    let mut iter = clean.components();
    let first = iter.next()?.as_os_str().to_str()?;
    let second = iter.next();
    match (first, second) {
        (
            "vodka.exe" | "larp.exe" | "vodka-launcher.exe" | "LICENSE" | "README.md"
            | "CHANGELOG.md",
            None,
        ) => Some(clean),
        ("linux", Some(file))
            if iter.next().is_none()
                && matches!(file.as_os_str().to_str()?, "setup.sh" | "run.sh" | "common.sh" | "README.md") =>
        {
            Some(clean)
        }
        ("scripts", Some(file)) if file.as_os_str() == "get-runtimes.ps1" && iter.next().is_none() => Some(clean),
        ("licenses", Some(file)) if iter.next().is_none() && matches!(
            file.as_os_str().to_str()?,
            "Archivo-OFL.txt" | "D3D12MA-LICENSE.txt" | "D3D12MA-NOTICES.txt"
                | "NIS-LICENSE.txt" | "VI-Ultrawide-CREDITS.txt"
        ) => Some(clean),
        ("shader-replace", Some(file)) => {
            let name = file.as_os_str().to_str()?;
            if name == "nvidia-od" {
                let nested = iter.next()?.as_os_str().to_str()?;
                if Path::new(crate::pcsetup::SHADOW_OD).file_name()? != nested {
                    return None;
                }
            } else if !update_shader_name(name) {
                return None;
            }
            iter.next().is_none().then_some(clean)
        }
        _ => None,
    }
}

// Inspect the incoming release, never the running launcher's list: rollback
// and forward updates legitimately have different shader sets. Do not let
// the extraction allowlist silently discard a new kind of declaration.
fn shader_inventory(file: File) -> Result<BTreeSet<PathBuf>> {
    let mut archive = ZipArchive::new(file)?;
    let mut names = BTreeSet::new();
    for i in 0..archive.len() {
        let member = archive.by_index_raw(i)?;
        let name = member.name().replace('\\', "/");
        let name = name.trim_start_matches("./");
        if member.is_dir() || !name.starts_with("shader-replace/") {
            continue;
        }
        let path = allowed_release_entry(name)
            .with_context(|| format!("Unsupported shader file {name}. Extract the complete release manually."))?;
        let rel = path.strip_prefix("shader-replace")?;
        ensure!(member.size() != 0 && name == name.to_ascii_lowercase(), "Invalid shader file {name}");
        names.insert(rel.to_owned());
    }
    ensure!(!names.is_empty(), "Release is missing shader-replace");
    for name in &names {
        let dxil = Path::new(name.file_name().context("Missing shader name")?).with_extension("dxil");
        ensure!(names.contains(&dxil), "Orphaned shader file {}", name.display());
    }
    Ok(names)
}

// As in install::Journal, restoring must not clobber a file that arrived
// during restart. Use a rename on Windows, including on non-NTFS volumes.
fn restore_shader(saved: &Path, dest: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};
        // SAFETY: both nul-terminated path strings live until the call returns.
        unsafe { MoveFileW(&HSTRING::from(saved.as_os_str()), &HSTRING::from(dest.as_os_str())) }?;
    }
    #[cfg(not(windows))]
    fs::hard_link(saved, dest)?;
    Ok(())
}

// The installation journal has already retired known release files. Move
// remaining pack-shaped files from other versions/forks out of the search
// path, including a no-longer-shipped -Od variant. Keep unknown user files
// recoverable. Failure here or in restart also rolls back the outer journal.
fn restart_with_clean_pack(
    root: &Path,
    incoming: &BTreeSet<PathBuf>,
    restart: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let dir = root.join("shader-replace");
    let mut stale = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let rel = PathBuf::from(entry.file_name());
        let lower = rel.to_string_lossy().to_ascii_lowercase();
        if !incoming.contains(Path::new(&lower))
            && (crate::pcsetup::release_shader_name(&lower)
                || rel.to_str().is_some_and(update_shader_name)
                || lower == ".shader-pack-version")
            && entry.file_type()?.is_file()
        {
            stale.push(rel);
        }
    }
    let od = Path::new(crate::pcsetup::SHADOW_OD);
    if !incoming.contains(od) {
        let parent = dir.join("nvidia-od");
        if parent.try_exists()? {
            let meta = fs::symlink_metadata(&parent)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0, "Linked nvidia-od directory");
            }
            ensure!(meta.is_dir(), "Invalid nvidia-od directory");
            if dir.join(od).try_exists()? && fs::symlink_metadata(dir.join(od))?.is_file() {
                stale.push(od.to_owned());
            }
        }
    }
    if stale.is_empty() {
        return restart();
    }
    let backup = tempfile::Builder::new().prefix("vodka-previous-shaders-").tempdir_in(root)?;
    if stale.iter().any(|p| p == od) {
        fs::create_dir(backup.path().join("nvidia-od"))?;
    }
    let mut moved = Vec::new();
    let result = (|| {
        for rel in &stale {
            fs::rename(dir.join(rel), backup.path().join(rel))
                .with_context(|| format!("Moving stale shader {}", rel.display()))?;
            moved.push(rel);
        }
        restart()
    })();
    if let Err(error) = result {
        let mut failed = false;
        for rel in moved.into_iter().rev() {
            let saved = backup.path().join(rel);
            // Never overwrite an intervening file during recovery.
            if restore_shader(&saved, &dir.join(rel)).is_err() {
                failed = true;
            }
        }
        if failed {
            bail!("{error:#}. Previous shaders retained in {}", backup.keep().display());
        }
        return Err(error);
    }
    let _ = backup.keep();
    Ok(())
}

#[cfg(test)]
fn apply_archive(archive_file: File, install_dir: &Path) -> Result<(Option<Vec<u8>>, bool)> {
    let package = install::unpack(archive_file, None)?;
    install::apply(package, install_dir, None, |_| Ok(()))
}

// Claim either shutdown or the file transaction under one lock. A separate
// "busy" flag checked only by CloseRequested would race a finishing download.
// The UI thread never waits while the installer is modifying/restoring files.
#[derive(Default)]
struct CloseGate(std::sync::Mutex<bool>);

impl CloseGate {
    fn busy(&self) -> bool {
        matches!(self.0.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    fn begin_close(&self) -> bool {
        match self.0.try_lock() {
            Ok(mut closing) => {
                *closing = true;
                true
            }
            Err(std::sync::TryLockError::WouldBlock) => false,
            Err(std::sync::TryLockError::Poisoned(_)) => true,
        }
    }

    fn begin_install(&self) -> Result<std::sync::MutexGuard<'_, bool>> {
        let closing = self.0.try_lock().map_err(|_| anyhow!("Another update is in progress"))?;
        ensure!(!*closing, "VODKA is closing");
        Ok(closing)
    }
}

static CLOSE_GATE: CloseGate = CloseGate(std::sync::Mutex::new(false));

pub(crate) fn begin_file_transaction() -> Result<std::sync::MutexGuard<'static, bool>> {
    CLOSE_GATE.begin_install()
}

pub fn busy() -> bool {
    CLOSE_GATE.busy()
}

pub fn begin_close() -> bool {
    CLOSE_GATE.begin_close()
}

// Forward validation and portable relaunch adapted from pLexiiCoGrapher's #1394.
struct UpdateTarget<'a> {
    base: &'a Path,
    current: &'a Path,
    selected: &'a Path,
    rollback: bool,
}

impl UpdateTarget<'_> {
    fn root(&self) -> Result<PathBuf> {
        let dir = if self.rollback {
            install::rollback_root(self.base, self.current, self.selected)?
        } else {
            let exe = if self.selected.as_os_str().is_empty() {
                self.current
            } else {
                ensure!(
                    self.selected.file_name().is_some_and(|name| {
                        name.eq_ignore_ascii_case("vodka.exe") || name.eq_ignore_ascii_case("larp.exe")
                    }),
                    "Select the VODKA executable (vodka.exe)"
                );
                crate::config::validate_path("larpExe", self.selected)?;
                self.selected
            };
            exe.parent()
                .filter(|dir| dir.is_absolute() && dir.is_dir())
                .context("Could not determine VODKA install directory")?
                .to_owned()
        };
        Ok(dir.canonicalize()?)
    }

    fn apply(
        &self,
        original_root: &Path,
        package: install::Package,
        launch: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        // Recheck the runner and any saved rollback selection after download.
        // A junction may now resolve to a different, equally valid install.
        ensure!(
            self.root()? == original_root,
            "Could not determine VODKA install directory"
        );
        // A different user's portable launcher can share either directory.
        // Hold both locks through replacement, restart and any rollback.
        let _installation = crate::instance::lock_install_pair(original_root, self.current)?;
        install::apply(package, original_root, Some(self.current), |_| {
            // The journal replaces this exact executable too. Relaunch it so
            // portable paths and renamed launchers retain their .old cleanup.
            // Only its bootstrap may migrate legacy settings.
            launch(self.current)
        })?;
        Ok(())
    }
}

/// Try the other host once, running the entire verification path again.
/// Keep the selected tag even if a newer release appears during download.
fn download_with_fallback<T>(
    info: UpdateInfo,
    mut download: impl FnMut(&UpdateInfo) -> Result<T>,
) -> Result<(UpdateInfo, T)> {
    match download(&info) {
        Ok(package) => Ok((info, package)),
        // GitHub answered the check but the download failed: take the same
        // version from the mirror, verified against the mirror's checksums.
        Err(github) if info.source == Source::GitHub.name() => {
            let mirror = history::release(Source::Mirror, Some(&format!("v{}", info.latest_version))).map_err(|e| {
                anyhow!("Download from GitHub failed ({github:#}); the mirror could not be reached either ({e:#})")
            })?;
            ensure!(
                mirror.latest_version == info.latest_version,
                "Download from GitHub failed ({github:#}); the mirror does not have v{} yet",
                info.latest_version
            );
            let package = download(&mirror)
                .with_context(|| format!("GitHub download failed ({github:#}), then mirror download failed"))?;
            Ok((mirror, package))
        }
        // A rate-limited GitHub API can still leave release downloads
        // available. Use GitHub's checksums and discard the mirror's size.
        Err(mirror) if info.source == Source::Mirror.name() => {
            let page = Source::GitHub.page();
            let tag = format!("v{}", info.latest_version);
            let github = UpdateInfo {
                asset_url: Some(format!("{page}/download/{tag}/{ASSET_NAME}")),
                asset_size: None,
                checksums_url: Some(format!("{page}/download/{tag}/{CHECKSUMS_NAME}")),
                release_url: format!("{page}/tag/{tag}"),
                source: Source::GitHub.name().to_owned(),
                ..info
            };
            let package = download(&github)
                .with_context(|| format!("git.gtahub.st download failed ({mirror:#}), then GitHub download failed"))?;
            Ok((github, package))
        }
        Err(error) => Err(error),
    }
}

/// Resolve the selected tag again. Only the official release hosts determine what to install.
pub fn install_and_restart(app: &AppHandle, base: &Path, core_exe: &Path, version: Option<&str>) -> Result<UpdateInfo> {
    let info = match version {
        Some(tag) => history::rollback(tag)?,
        None => check()?,
    };
    if version.is_none() && !info.update_available {
        bail!("VODKA v{} is already up to date", info.current_version);
    }

    let current_exe = std::env::current_exe().context("Locating current launcher executable")?;
    let target = UpdateTarget {
        base,
        current: &current_exe,
        selected: core_exe,
        rollback: version.is_some(),
    };
    let install_dir = target.root()?;

    let client = http_client(Duration::from_secs(300))?;
    let download = |info: &UpdateInfo| -> Result<(install::Package, BTreeSet<PathBuf>)> {
        let temp = download_verified_zip(app, &client, info, &install_dir)?;
        let shaders = shader_inventory(temp.reopen()?)?;
        let archive = temp.reopen().context("Reopening downloaded update archive")?;
        Ok((install::unpack(archive, version)?, shaders))
    };
    let (info, (package, shaders)) = download_with_fallback(info, download)?;

    let transaction = begin_file_transaction()?;
    emit_progress(
        app,
        "installing",
        format!("Installing VODKA v{}…", info.latest_version),
        0,
        None,
    );
    crate::save_import::before_update(base, &info.latest_version)
        .context("Backing up saves before installing the update")?;
    target.apply(&install_dir, package, |exe| {
        emit_progress(
            app,
            "restarting",
            format!("Installed v{} - restarting VODKA...", info.latest_version),
            0,
            None,
        );
        restart_with_clean_pack(&install_dir, &shaders, || crate::instance::restart(app, exe))
    })?;
    drop(transaction);
    app.exit(0);
    Ok(info)
}

#[cfg(test)]
mod tests {
    fn mirror_release() -> UpdateInfo {
        let page = Source::Mirror.page();
        UpdateInfo {
            current_version: "0.7.6".into(),
            latest_version: "0.7.7".into(),
            update_available: true,
            release_name: "v0.7.7".into(),
            release_url: format!("{page}/tag/v0.7.7"),
            notes: "notes".into(),
            asset_url: Some(format!("{page}/download/v0.7.7/{ASSET_NAME}")),
            asset_size: Some(1234),
            checksums_url: Some(format!("{page}/download/v0.7.7/{CHECKSUMS_NAME}")),
            source: Source::Mirror.name().into(),
        }
    }

    #[test]
    fn mirror_timeout_retries_same_tag_with_github_checksums() {
        let mut attempts = Vec::new();
        let (info, ()) = download_with_fallback(mirror_release(), |info| {
            attempts.push(info.source.clone());
            if attempts.len() == 1 {
                return Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
            }
            let base = "https://github.com/skuza-oss/vodka/releases/download/v0.7.7";
            assert_eq!(info.asset_url, Some(format!("{base}/{ASSET_NAME}")));
            assert_eq!(info.checksums_url, Some(format!("{base}/{CHECKSUMS_NAME}")));
            assert!(allowed_update_url(info.asset_url.as_deref().unwrap()));
            assert!(allowed_update_url(info.checksums_url.as_deref().unwrap()));
            assert_eq!(info.asset_size, None);
            Ok(())
        })
        .unwrap();
        assert_eq!(attempts, ["git.gtahub.st", "GitHub"]);
        assert_eq!(info.source, "GitHub");
        assert_eq!(info.release_url, "https://github.com/skuza-oss/vodka/releases/tag/v0.7.7");
        assert_eq!(info.latest_version, "0.7.7");
        assert_eq!(info.notes, "notes");
    }

    #[test]
    fn github_fallback_rejects_checksum_mismatch() {
        let mut attempts = 0;
        let error = download_with_fallback(mirror_release(), |info| {
            attempts += 1;
            if info.source == Source::Mirror.name() {
                bail!("mirror archive timed out");
            }
            let sums = format!("{:x}  {ASSET_NAME}", Sha256::digest(b"github archive"));
            let expected = parse_checksum(&sums, ASSET_NAME).unwrap();
            verify_checksum(Sha256::new_with_prefix(b"mirror archive"), &expected)
        })
        .unwrap_err();
        assert_eq!(attempts, 2);
        let message = format!("{error:#}");
        assert!(message.contains("mirror archive timed out"));
        assert!(message.contains("SHA-256 mismatch"));
    }

    #[test]
    fn retry_only_broken_download_connections_once() {
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [
            (ErrorKind::ConnectionReset, 2),
            (ErrorKind::ConnectionAborted, 2),
            (ErrorKind::BrokenPipe, 2),
            (ErrorKind::TimedOut, 1),
            (ErrorKind::PermissionDenied, 1),
            (ErrorKind::ConnectionRefused, 1),
            (ErrorKind::UnexpectedEof, 1),
            (ErrorKind::InvalidData, 1),
        ] {
            let mut calls = 0;
            let mut waits = Vec::new();
            let result = retry_interrupted_get_with(
                || {
                    calls += 1;
                    Err::<(), _>(Error::from(kind))
                },
                |delay| waits.push(delay),
            );
            assert_eq!(result.unwrap_err().kind(), kind);
            assert_eq!(calls, expected);
            assert_eq!(waits, vec![Duration::from_millis(250); expected - 1]);
        }
    }

    #[test]
    fn interrupted_get_returns_the_second_result_without_retrying_again() {
        use std::io::{Error, ErrorKind};
        for second in [Ok(42), Err(ErrorKind::BrokenPipe)] {
            let mut attempts = [Err(ErrorKind::ConnectionReset), second].into_iter();
            let result = retry_interrupted_get_with(
                || attempts.next().unwrap().map_err(Error::from),
                |_| {},
            );
            assert_eq!(result.map_err(|e| e.kind()), second);
            assert_eq!(attempts.len(), 0);
        }
        // HTTP errors arrive as responses. Status and body handling stay outside the retry.
        for status in [200, 403, 503] {
            let response = retry_interrupted_get_with(
                || Ok::<_, Error>(status),
                |_| panic!("unexpected backoff"),
            );
            assert_eq!(response.unwrap(), status);
        }
    }

    #[test]
    fn retry_finds_a_broken_connection_below_wrapping_errors() {
        // reqwest reports a reset as its own error with the io::Error further down the
        // source chain (reqwest -> hyper -> io), so only walking the chain finds it.
        #[derive(Debug)]
        struct Wrapped(Box<dyn std::error::Error + 'static>);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("error sending request")
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(self.0.as_ref())
            }
        }
        use std::io::{Error, ErrorKind};
        let nested = |kind| Wrapped(Box::new(Wrapped(Box::new(Error::from(kind)))));
        for (kind, expected) in [(ErrorKind::ConnectionReset, 2), (ErrorKind::TimedOut, 1)] {
            let mut calls = 0;
            let result = retry_interrupted_get(|| {
                calls += 1;
                Err::<(), _>(nested(kind))
            });
            assert!(result.is_err());
            assert_eq!(calls, expected, "{kind:?}");
        }
    }

    #[test]
    fn cleanup_leaves_unrelated_backups_and_runners_untouched() {
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("vodka-launcher.exe.old");
        let runner = b"MZ...VODKA-BUILD-ID:123456789abc-20261212000000;";
        for data in [b"manual backup".as_slice(), runner.as_slice()] {
            fs::write(&old, data).unwrap();
            cleanup_backup(&old);
            assert_eq!(fs::read(&old).unwrap(), data);
        }
        fs::write(&old, [runner.as_slice(), b"launcher-config.json"].concat()).unwrap();
        cleanup_backup(&old);
        assert!(!old.exists());
    }

    #[test]
    fn closing_during_a_download_prevents_late_installation() {
        let gate = CloseGate::default();
        assert!(gate.begin_close());
        assert!(gate.begin_install().is_err());
    }

    #[test]
    fn non_latching_busy_check_leaves_updates_available_after_cancelled_close() {
        let gate = CloseGate::default();
        assert!(!gate.busy());
        // Simulates CloseRequested checking busy() before JS vetoes and flush fails:
        // subsequent file transactions (update/save import) must still succeed.
        let guard = gate.begin_install().unwrap();
        assert!(gate.busy());
        drop(guard);
        assert!(!gate.busy());
        assert!(gate.begin_close());
    }

    #[test]
    fn close_is_blocked_through_install_and_restore_but_released_on_error() {
        let gate = CloseGate::default();
        let failed = (|| -> Result<()> {
            let _guard = gate.begin_install()?;
            assert!(!gate.begin_close());
            assert!(gate.begin_install().is_err());
            assert!(!gate.begin_close());
            bail!("install failure")
        })();
        assert!(failed.is_err());
        assert!(gate.begin_close());
    }

    #[test]
    fn portable_zip_only_updates_known_linux_helpers() {
        for name in ["setup.sh", "run.sh", "common.sh", "README.md"] {
            assert!(super::allowed_release_entry(&format!("linux/{name}")).is_some());
        }
        for path in ["linux/build.sh", "linux/local.env", "linux/run.sh/extra", "linux/../run.sh"] {
            assert!(super::allowed_release_entry(path).is_none());
        }
    }

    #[test]
    fn release_allowlist_accepts_only_named_licenses_in_the_licenses_folder() {
        for name in ["Archivo-OFL.txt", "NIS-LICENSE.txt"] {
            assert!(allowed_release_entry(&format!("licenses/{name}")).is_some());
            assert!(allowed_release_entry(&format!("licenses/{name}.bak")).is_none());
            assert!(allowed_release_entry(&format!("licenses/extra/{name}")).is_none());
            assert!(allowed_release_entry(name).is_none());
        }
        assert!(allowed_release_entry("licenses/unknown.txt").is_none());
    }

    #[test]
    fn release_allowlist_excludes_win32_aliases() {
        for path in [
            "vodka.exe.",
            "vodka-launcher.exe ",
            "scripts/get-runtimes.ps1:stream",
            "scripts./get-runtimes.ps1",
            "scripts/get-runtimes.ps1.",
            "scripts/NUL",
            "licenses/CONOUT$",
            "scripts/COM1.txt",
            "scripts/.. /vodka.exe",
            "shader-replace/0123456789abcdef.pixel.dxil ",
            "shader-replace/LPT9.dxil",
            "shader-replace/0123456789abcdef.pixel.dxil::$DATA",
            "shader-replace/nvidia-od./191ecaed66eea3b1.compute.dxil",
        ] {
            assert!(allowed_release_entry(path).is_none(), "{path:?}");
        }
        assert!(allowed_release_entry(r".\scripts\get-runtimes.ps1").is_some());
    }

    use super::*;
    use zip::write::SimpleFileOptions;

    fn update_package() -> install::Package {
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in ["vodka.exe", "vodka-launcher.exe"] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"replacement").unwrap();
        }
        install::unpack(zip.finish().unwrap(), None).unwrap()
    }

    #[test]
    fn update_target_rejects_invalid_or_changed_runners_before_writes() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let current = base.join("launcher.exe");
        let runner = base.join("vodka.exe");
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(&current, b"launcher").unwrap();
        fs::write(&runner, b"original").unwrap();
        fs::write(other.join("game.exe"), b"unrelated").unwrap();
        let target = UpdateTarget { base, current: &current, selected: &runner, rollback: false };
        for path in [
            other.clone(),
            other.join("game.exe"),
            other.join("larp.exe"),
            "vodka.exe".into(),
        ] {
            assert!(UpdateTarget { selected: &path, ..target }.root().is_err());
        }
        let root = target.root().unwrap();
        assert_eq!(root, base.canonicalize().unwrap());
        // A valid runner in a different directory cannot authorize the original destination.
        let changed = other.join("vodka.exe");
        fs::write(&changed, b"other").unwrap();
        let redirected = UpdateTarget { selected: &changed, ..target };
        assert!(redirected.apply(&root, update_package(), |_| panic!()).is_err());
        // Even an unchanged directory loses rollback authorization if the
        // saved external selection disappears while downloading.
        let config = base.join("launcher-config.json");
        let saved = serde_json::json!({"paths": {"larpExe": changed}});
        fs::write(&config, saved.to_string()).unwrap();
        let rollback = UpdateTarget { rollback: true, ..redirected };
        let external = rollback.root().unwrap();
        fs::remove_file(&config).unwrap();
        assert!(rollback.apply(&external, update_package(), |_| panic!()).is_err());
        assert_eq!(fs::read(&changed).unwrap(), b"other");
        assert_eq!(fs::read(&runner).unwrap(), b"original");
        fs::remove_file(&runner).unwrap();
        assert!(target.apply(&root, update_package(), |_| panic!()).is_err());
        assert!(!runner.exists());
        fs::create_dir(&runner).unwrap();
        assert!(target.root().is_err());
        assert_eq!(fs::read(&current).unwrap(), b"launcher");
        assert!(!base.join("vodka-launcher.exe").exists());
    }

    #[test]
    fn shared_install_cannot_be_replaced_while_either_directory_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let current = base.join("launcher.exe");
        let runtime = base.join("runtime");
        fs::create_dir(&runtime).unwrap();
        let core = runtime.join("vodka.exe");
        fs::write(&current, b"launcher").unwrap();
        fs::write(&core, b"core").unwrap();
        let target = UpdateTarget { base, current: &current, selected: &core, rollback: false };
        let root = target.root().unwrap();
        for busy in [base, runtime.as_path()] {
            let _playing = crate::instance::lock_install(busy).unwrap();
            let error = target.apply(&root, update_package(), |_| panic!("restarted")).unwrap_err();
            assert!(error.to_string().contains("already in use"));
            assert_eq!(fs::read(&current).unwrap(), b"launcher");
            assert_eq!(fs::read(&core).unwrap(), b"core");
        }
        target.apply(&root, update_package(), |_| {
            assert!(crate::instance::lock_install(base).is_err());
            assert!(crate::instance::lock_install(&runtime).is_err());
            Ok(())
        }).unwrap();
        assert!(crate::instance::lock_install(&runtime).is_ok());
    }

    #[test]
    fn update_target_empty_selection_keeps_renamed_launcher_on_update_and_rollback() {
        for rollback in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path();
            let current = base.join("renamed.exe");
            fs::write(&current, b"launcher").unwrap();
            if rollback {
                fs::write(base.join("vodka.exe"), b"original").unwrap();
            }
            let target = UpdateTarget { base, current: &current, selected: Path::new(""), rollback };
            let root = target.root().unwrap();
            target.apply(&root, update_package(), |exe| {
                assert_eq!(exe, current);
                assert_eq!(fs::read(append_suffix(exe, ".old")).unwrap(), b"launcher");
                assert_eq!(fs::read(exe).unwrap(), b"replacement");
                Ok(())
            }).unwrap();
            assert_eq!(fs::read(base.join("vodka.exe")).unwrap(), b"replacement");
            assert_eq!(fs::read(base.join("vodka-launcher.exe")).unwrap(), b"replacement");
            assert!(!base.join("launcher-config.json").exists());
        }
    }

    #[test]
    fn update_target_portable_restart_leaves_legacy_config_to_bootstrap() {
        for saved in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path();
            let current = base.join("portable.exe");
            let config = base.join("launcher-config.json");
            let runner = base.join("separate/larp.exe");
            let core = runner.with_file_name("vodka.exe");
            let launcher = runner.with_file_name("vodka-launcher.exe");
            fs::create_dir(base.join("separate")).unwrap();
            fs::write(&runner, b"legacy").unwrap();
            fs::write(&current, b"portable").unwrap();
            fs::write(&launcher, b"old launcher").unwrap();
            let mut before = b"\xef\xbb\xbf".to_vec();
            serde_json::to_writer(&mut before, &serde_json::json!({
                "paths": {"larpExe": runner}, "futureSetting": true
            })).unwrap();
            if saved {
                fs::write(&config, &before).unwrap();
            }
            let unchanged = || {
                if saved {
                    assert_eq!(fs::read(&config).unwrap(), before);
                } else {
                    assert!(!config.try_exists().unwrap());
                }
            };
            let target = UpdateTarget { base, current: &current, selected: &runner, rollback: false };
            let root = target.root().unwrap();
            let restart = |exe: &Path| {
                assert_eq!(exe, current);
                assert_eq!(fs::read(exe).unwrap(), b"replacement");
                assert_eq!(fs::read(&core).unwrap(), b"replacement");
                unchanged();
                bail!("synthetic launch failure")
            };
            let error = target.apply(&root, update_package(), restart).unwrap_err();
            assert_eq!(error.to_string(), "synthetic launch failure");
            unchanged();
            assert!(!core.exists());
            assert_eq!(fs::read(&runner).unwrap(), b"legacy");
            assert_eq!(fs::read(&current).unwrap(), b"portable");
            assert_eq!(fs::read(&launcher).unwrap(), b"old launcher");
            assert!(!append_suffix(&current, ".old").exists());
            target.apply(&root, update_package(), |exe| {
                assert_eq!(exe, current);
                Ok(())
            }).unwrap();
            unchanged();
        }
    }

    #[test]
    fn semver_ordering_handles_v_prefix_and_prereleases() {
        assert!(is_newer("0.1.1", "0.2.0"));
        assert!(is_newer("0.1.1", "v0.2.0"));
        assert!(is_newer("0.2.9", "0.2.10"));
        assert!(is_newer("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer("0.2.0", "not-a-version"));
    }

    #[test]
    fn prerelease_numbers_compare_by_value() {
        assert!(is_newer("0.6.0-beta.2", "0.6.0-beta.10"));
        assert!(!is_newer("0.6.0-beta.10", "0.6.0-beta.2"));
        assert!(is_newer("0.6.0-rc.9", "0.6.0-rc.11"));
        assert!(is_newer("1.0.0-1", "1.0.0-2"));
        assert!(is_newer("1.0.0-9", "1.0.0-10"));
        assert!(!is_newer("0.6.0-beta.10", "0.6.0-beta.10"));
        // Longer than u64 can hold: still compared by value, no overflow.
        assert!(is_newer(
            "1.0.0-alpha.99999999999999999999998",
            "1.0.0-alpha.99999999999999999999999"
        ));
    }

    #[test]
    fn prerelease_ordering_follows_semver_spec_example() {
        // The precedence chain from SemVer 2.0.0, section 11.4.
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for (i, older) in chain.iter().enumerate() {
            for newer in &chain[i + 1..] {
                assert!(
                    is_newer(older, newer),
                    "{newer} should be newer than {older}"
                );
                assert!(
                    !is_newer(newer, older),
                    "{older} should not be newer than {newer}"
                );
            }
        }
    }

    #[test]
    fn build_metadata_is_ignored_for_ordering() {
        assert!(!is_newer("0.6.0", "0.6.0+build.5"));
        assert!(!is_newer("0.6.0+build.5", "0.6.0"));
        assert!(is_newer("0.6.0-beta.2+abc", "0.6.0-beta.10+abc"));
        assert!(is_newer("0.5.5+win64", "v0.6.0"));
    }

    #[test]
    fn parses_sha256sums_lines() {
        let hash = "6d8e088e9e26c112fccf49f4655b974637f537947412da59fe8942ec71a720ae";
        let text = format!("# release sums\n{hash}  vodka-win64.zip\n");
        assert_eq!(parse_checksum(&text, ASSET_NAME).as_deref(), Some(hash));
        let star = format!("{} *dist/vodka-win64.zip\n", hash.to_uppercase());
        assert_eq!(parse_checksum(&star, ASSET_NAME).as_deref(), Some(hash));
        assert_eq!(parse_checksum("badhash  vodka-win64.zip", ASSET_NAME), None);
    }

    #[test]
    fn incomplete_release_does_not_touch_installed_files() {
        for (core, launcher) in [
            (None, Some("launcher")),
            (Some(""), Some("launcher")),
            (Some("new"), Some("")),
            (Some("new"), None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("vodka.exe");
            let readme = dir.path().join("README.md");
            fs::write(&exe, b"installed").unwrap();
            fs::write(&readme, b"original").unwrap();
            let zip = tempfile::tempfile().unwrap();
            let mut writer = zip::ZipWriter::new(zip);
            let options = SimpleFileOptions::default();
            writer.start_file("README.md", options).unwrap();
            writer.write_all(b"update").unwrap();
            if let Some(bytes) = launcher {
                writer.start_file("vodka-launcher.exe", options).unwrap();
                writer.write_all(bytes.as_bytes()).unwrap();
            }
            if let Some(bytes) = core {
                writer.start_file("vodka.exe", options).unwrap();
                writer.write_all(bytes.as_bytes()).unwrap();
            }
            assert!(apply_archive(writer.finish().unwrap(), dir.path()).is_err());
            assert_eq!(fs::read(&exe).unwrap(), b"installed");
            assert_eq!(fs::read(&readme).unwrap(), b"original");
        }
    }

    #[test]
    fn corrupt_late_zip_member_leaves_the_installed_release_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let core = dir.path().join("vodka.exe");
        fs::write(&core, b"installed").unwrap();
        let mut writer = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for name in [
            "vodka.exe",
            "vodka-launcher.exe",
            "scripts/get-runtimes.ps1",
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(b"complete").unwrap();
        }
        let mut zip = ZipArchive::new(writer.finish().unwrap()).unwrap();
        let offset = zip.by_index(2).unwrap().data_start();
        let mut file = zip.into_inner();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(b"partial").unwrap();
        let err = apply_archive(file, dir.path()).unwrap_err();
        assert!(err.to_string().contains("get-runtimes.ps1"));
        assert_eq!(fs::read(core).unwrap(), b"installed");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn legacy_core_archive_still_installs() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        writer.start_file("larp.exe", SimpleFileOptions::default()).unwrap();
        writer.write_all(b"legacy").unwrap();
        let (launcher, migrated) = apply_archive(writer.finish().unwrap(), dir.path()).unwrap();
        assert!(launcher.is_none() && !migrated);
        assert_eq!(fs::read(dir.path().join("larp.exe")).unwrap(), b"legacy");
    }

    #[test]
    fn incoming_inventory_rejects_orphaned_empty_and_unsupported_shader_members() {
        let inventory = |names: &[&str], bytes: &[u8]| {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for name in names {
                zip.start_file(format!("shader-replace/{name}"), SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes).unwrap();
            }
            shader_inventory(zip.finish().unwrap())
        };
        let shader = "191ecaed66eea3b1.compute.dxil";
        let sidecar = "191ecaed66eea3b1.compute.views";
        let od = crate::pcsetup::SHADOW_OD;
        assert!(inventory(&[], b"").is_err());
        assert!(inventory(&[shader], b"").is_err());
        assert!(inventory(&[sidecar], b"view").is_err());
        assert!(inventory(&[od], b"guard").is_err());
        assert!(inventory(&[shader, "191ecaed66eea3b1.compute.new"], b"data").is_err());
        let future = "191ecaed66eea3b1.compute.samplers";
        assert!(inventory(&[future], b"data").is_err());
        assert!(inventory(&[shader, "191ecaed66eea3b1.pixel.meta"], b"data").is_err());
        assert_eq!(inventory(&[shader, future], b"data").unwrap().len(), 2);
        assert_eq!(inventory(&[od, sidecar, shader], b"data").unwrap().len(), 3);
    }

    #[test]
    fn future_sidecars_keep_the_strict_audit_and_reject_unsafe_names() {
        assert!(!crate::pcsetup::release_shader_name("0123456789abcdef.compute.meta"));
        for ext in [
            "bak", "tmp", "old", "new", "exe", "dll", "bat", "cmd", "lnk", "vbs", "scr",
            "com", "msi", "pif", "reg", "sh", "py", "js", "ps1", "hlsl", "dxil.bak",
            "a", "abcdefghijklm", "meta2", "Meta", "meta ", "meta::$DATA", "méta",
        ] {
            let path = format!("shader-replace/0123456789abcdef.compute.{ext}");
            assert!(allowed_release_entry(&path).is_none(), "{path}");
        }
        for name in [
            "0123456789ABCDEF.compute.meta", "0123456789abcdef.unknown.meta",
            "custom.compute.meta", "../0123456789abcdef.compute.meta",
            "nvidia-od/0123456789abcdef.compute.meta",
        ] {
            assert!(allowed_release_entry(&format!("shader-replace/{name}")).is_none(), "{name}");
        }
    }

    #[test]
    fn future_sidecars_install_roll_back_and_retire_with_the_incoming_pack() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let current = root.join("vodka-launcher.exe");
        fs::write(&current, b"launcher").unwrap();
        let shader = "shader-replace/0123456789abcdef.compute.dxil";
        let sidecar = "shader-replace/0123456789abcdef.compute.meta";
        let apply = |include: bool, fail: bool| {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for name in ["vodka-launcher.exe", "vodka.exe", shader]
                .into_iter()
                .chain(include.then_some(sidecar))
            {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(name.as_bytes()).unwrap();
            }
            let file = zip.finish().unwrap();
            let inventory = shader_inventory(file.try_clone().unwrap()).unwrap();
            let package = install::unpack(file, None).unwrap();
            install::apply(package, root, Some(&current), |_| {
                restart_with_clean_pack(root, &inventory, || {
                    assert_eq!(root.join(sidecar).exists(), include);
                    ensure!(!fail, "restart failed");
                    Ok(())
                })
            })
        };
        assert!(apply(true, true).unwrap_err().to_string().contains("restart failed"));
        assert!(!root.join(sidecar).exists());
        apply(true, false).unwrap();
        assert_eq!(fs::read(root.join(sidecar)).unwrap(), sidecar.as_bytes());
        fs::remove_file(append_suffix(&current, ".old")).unwrap();
        assert!(apply(false, true).unwrap_err().to_string().contains("restart failed"));
        assert_eq!(fs::read(root.join(sidecar)).unwrap(), sidecar.as_bytes());
        apply(false, false).unwrap();
        assert!(!root.join(sidecar).exists());
        assert!(root.join(shader).is_file());
    }

    #[test]
    fn restart_failure_restores_mixed_pack_then_retry_quarantines_only_stale_members() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("shader-replace");
        fs::create_dir_all(dir.join("nvidia-od")).unwrap();
        let stale = [
            "0123456789abcdef.pixel.dxil",
            "0123456789abcdef.pixel.views",
            "2dc364df5d3278b8.compute.srvs",
            crate::pcsetup::SHADOW_OD,
            ".shader-pack-version",
        ];
        let current = root.join("vodka-launcher.exe");
        let new = "2dc364df5d3278b8.compute.dxil";
        for name in stale.into_iter().chain([new, "custom.dxil", "notes.txt"]) {
            fs::write(dir.join(name), name).unwrap();
        }
        fs::write(&current, b"original launcher").unwrap();
        fs::write(root.join("vodka.exe"), b"original core").unwrap();
        let attempt = |fail: bool| {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            for name in ["vodka-launcher.exe", "vodka.exe", &format!("shader-replace/{new}")] {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"new").unwrap();
            }
            let file = zip.finish().unwrap();
            let inventory = shader_inventory(file.try_clone().unwrap()).unwrap();
            let package = install::unpack(file, None).unwrap();
            install::apply(package, root, Some(&current), |_| {
                restart_with_clean_pack(root, &inventory, || {
                    assert_eq!(fs::read(dir.join(new))?, b"new");
                    assert!(stale.iter().all(|name| !dir.join(name).exists()));
                    ensure!(!fail, "restart failed");
                    Ok(())
                })
            })
        };
        assert!(attempt(true).unwrap_err().to_string().contains("restart failed"));
        for name in stale.into_iter().chain([new]) {
            assert_eq!(fs::read(dir.join(name)).unwrap(), name.as_bytes());
        }
        assert_eq!(fs::read(root.join("vodka.exe")).unwrap(), b"original core");
        attempt(false).unwrap();
        assert!(stale.iter().all(|name| !dir.join(name).exists()));
        for name in ["custom.dxil", "notes.txt"] {
            assert_eq!(fs::read(dir.join(name)).unwrap(), name.as_bytes());
        }
        let backup = fs::read_dir(root).unwrap().flatten().find(|e| {
            e.file_name().to_string_lossy().starts_with("vodka-previous-shaders-")
        }).unwrap();
        assert_eq!(fs::read(backup.path().join(stale[0])).unwrap(), stale[0].as_bytes());
    }

    #[test]
    fn promoted_sidecars_install_restore_on_failure_and_retire_on_downgrade() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let stem = "shader-replace/2dc364df5d3278b8.compute";
        let sidecars = ["cbvs", "srvs", "tsrvs", "tuavs"].map(|ext| format!("{stem}.{ext}"));
        let package = |promoted: bool| {
            let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
            let mut add = |name: &str| {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(name.as_bytes()).unwrap();
            };
            add("vodka.exe");
            add("vodka-launcher.exe");
            add(&format!("{stem}.dxil"));
            if promoted {
                for name in &sidecars {
                    assert!(allowed_release_entry(name).is_some());
                    assert!(allowed_release_entry(&format!("{name}.bak")).is_none());
                    add(name);
                }
            }
            install::unpack(zip.finish().unwrap(), None).unwrap()
        };
        install::apply(package(true), root, None, |_| Ok(())).unwrap();
        for name in &sidecars {
            assert_eq!(fs::read(root.join(name)).unwrap(), name.as_bytes());
        }
        let current = root.join("vodka-launcher.exe");
        fs::write(&current, b"running launcher").unwrap();
        let failed = install::apply(package(false), root, Some(&current), |_| {
            assert!(sidecars.iter().all(|name| !root.join(name).exists()));
            anyhow::bail!("restart failed")
        });
        assert!(failed.unwrap_err().to_string().contains("restart failed"));
        for name in &sidecars {
            assert_eq!(fs::read(root.join(name)).unwrap(), name.as_bytes());
        }
        install::apply(package(false), root, None, |_| Ok(())).unwrap();
        assert!(sidecars.iter().all(|name| !root.join(name).exists()));
        assert!(root.join(format!("{stem}.dxil")).is_file());
    }

    #[test]
    fn archive_extraction_updates_release_files_and_preserves_user_data() {
        let dir = tempfile::tempdir().unwrap();
        let shaders = dir.path().join("shader-replace");
        fs::create_dir(&shaders).unwrap();
        let retired = ["adc5c689b0552cc2.mesh.dxil", "adc5c689b0552cc2.mesh.views", "adc5c689b0552cc2.mesh.interface"];
        let custom = ["notes.txt", "custom.dxil", "0123456789abcdef.pixel.dxil.bak", "not-a-valid-hash.pixel.dxil"];
        for name in retired.into_iter().chain(custom) {
            fs::write(shaders.join(name), b"old").unwrap();
        }
        let data_dir = dir.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let save_file = data_dir.join("settings.ini");
        fs::write(&save_file, b"heat_haze=off\n").unwrap();

        let zip_path = dir.path().join("release.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("vodka.exe", opts).unwrap();
            zw.write_all(b"NEW-VODKA-CORE").unwrap();
            zw.start_file("vodka-launcher.exe", opts).unwrap();
            zw.write_all(b"NEW-LAUNCHER").unwrap();
            zw.start_file("shader-replace/0123456789abcdef.pixel.dxil", opts)
                .unwrap();
            zw.write_all(b"SHADER").unwrap();
            // Disallowed entries (traversal and user data) must be ignored.
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"NOPE").unwrap();
            zw.start_file("data/settings.ini", opts).unwrap();
            zw.write_all(b"OVERWRITE").unwrap();
            zw.finish().unwrap();
        }

        let (launcher, installed_vodka) =
            apply_archive(File::open(&zip_path).unwrap(), dir.path()).unwrap();
        assert!(installed_vodka);
        assert_eq!(launcher.as_deref(), Some(b"NEW-LAUNCHER".as_slice()));
        assert_eq!(fs::read(dir.path().join("vodka.exe")).unwrap(), b"NEW-VODKA-CORE");
        assert_eq!(
            fs::read(dir.path().join("shader-replace/0123456789abcdef.pixel.dxil")).unwrap(),
            b"SHADER"
        );
        // User data untouched!
        for name in custom {
            assert_eq!(fs::read(shaders.join(name)).unwrap(), b"old", "{name}");
        }
        for name in retired {
            assert!(!shaders.join(name).exists(), "{name}");
        }
        assert_eq!(fs::read(&save_file).unwrap(), b"heat_haze=off\n");
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
    }

    #[test]
    fn allowed_github_hosts_rejects_untrusted_urls() {
        assert!(allowed_update_url(
            "https://github.com/skuza-oss/vodka/releases/download/v0.2.0/vodka-win64.zip"
        ));
        assert!(allowed_update_url(
            "https://objects.githubusercontent.com/abc/vodka-win64.zip"
        ));
        assert!(!allowed_update_url("http://github.com/skuza-oss/vodka"));
        assert!(allowed_update_url(
            "https://git.gtahub.st/attachments/0b5a598c-ceb8-453a-b96b-795148bcf850"
        ));
        assert!(!allowed_update_url("https://git.gtahub.st.evil.example/x.zip"));
        assert!(!allowed_update_url("https://evil.example.com/vodka-win64.zip"));
    }

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn forgejo_redirects_only_to_the_requested_release_attachment() {
        for (tag, id, name) in [
            ("v0.7.7", "16108", CHECKSUMS_NAME),
            ("v0.7.7", "16105", ASSET_NAME),
            ("v0.7.6", "14986", CHECKSUMS_NAME),
        ] {
            let original = url(&format!(
                "https://git.gtahub.st/skuza/vodka/releases/download/{tag}/{name}"
            ));
            let attachment = url(&format!(
                "https://lucia.st/git/skuza/vodka/{tag}/{id}/{name}"
            ));
            assert!(allowed_update_url(original.as_str()));
            assert!(!allowed_update_url(attachment.as_str()));
            assert!(allowed_redirect(&[original], &attachment));
            assert!(allowed_response_url(&attachment));
        }
    }

    #[test]
    fn mirror_prerelease_redirects_require_exact_packager_tags() {
        for tag in ["v1.2.3-beta.2", "v1.2.3-rc.10"] {
            let original = url(&format!("{}/download/{tag}/{ASSET_NAME}", Source::Mirror.page()));
            let next = url(&format!("https://lucia.st/git/skuza/vodka/{tag}/1/{ASSET_NAME}"));
            assert!(allowed_redirect(&[original], &next));
        }
        for tag in [
            "1.2.3-beta.1", "v1.2.3-alpha.1", "v1.2.3-beta", "v1.2.3-rc.",
            "v1.2.3-rc.1.2", "v1.2.3-beta.1+meta", "v1.2.3-rc.-1",
        ] {
            let next = url(&format!("https://lucia.st/git/skuza/vodka/{tag}/1/{ASSET_NAME}"));
            assert!(!allowed_response_url(&next), "{tag}");
        }
    }

    #[test]
    fn mirror_redirect_cannot_switch_host_release_or_file() {
        let previous = [url(
            "https://git.gtahub.st/skuza/vodka/releases/download/v0.7.7/SHA256SUMS.txt",
        )];
        for target in [
            "http://lucia.st/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://lucia.st.evil.example/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://lucia.st@evil.example/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://user:pass@lucia.st/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://lucia.st:8443/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://lucia.st/git/other/vodka/v0.7.7/16108/SHA256SUMS.txt",
            "https://lucia.st/git/skuza/vodka/v0.7.7/bad/SHA256SUMS.txt",
            "https://lucia.st/git/skuza/vodka/v0.7.7//SHA256SUMS.txt",
            "https://lucia.st/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt/extra",
            "https://lucia.st/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt?other",
        ] {
            let next = url(target);
            assert!(!allowed_redirect(&previous, &next), "{target}");
            assert!(!allowed_response_url(&next), "{target}");
        }
        for target in [
            "https://lucia.st/git/skuza/vodka/v0.7.6/14986/SHA256SUMS.txt",
            "https://lucia.st/git/skuza/vodka/v0.7.7/16105/vodka-win64.zip",
            "https://github.com/skuza-oss/vodka/releases/download/v0.7.7/SHA256SUMS.txt",
        ] {
            assert!(!allowed_redirect(&previous, &url(target)), "{target}");
        }
    }

    #[test]
    fn mirror_attachment_is_terminal_and_cannot_serve_metadata_or_github() {
        let attachment = url("https://lucia.st/git/skuza/vodka/v0.7.7/16108/SHA256SUMS.txt");
        for original in [
            "https://git.gtahub.st/api/v1/repos/skuza/vodka/releases/latest",
            "https://github.com/skuza-oss/vodka/releases/download/v0.7.7/SHA256SUMS.txt",
        ] {
            assert!(!allowed_redirect(&[url(original)], &attachment));
        }
        let mirror =
            url("https://git.gtahub.st/skuza/vodka/releases/download/v0.7.7/SHA256SUMS.txt");
        assert!(!allowed_redirect(&[mirror.clone(), attachment], &mirror));
    }

    #[test]
    fn github_redirects_check_each_hop_and_stop_at_ten() {
        let github =
            url("https://github.com/skuza-oss/vodka/releases/download/v0.7.7/vodka-win64.zip");
        let cdn = url("https://release-assets.githubusercontent.com/asset?sig=test");
        assert!(allowed_redirect(std::slice::from_ref(&github), &cdn));
        assert!(allowed_redirect(&vec![github.clone(); 10], &cdn));
        assert!(!allowed_redirect(&vec![github.clone(); 11], &cdn));
        let previous = [github, cdn];
        for target in [
            "http://objects.githubusercontent.com/asset",
            "https://objects.githubusercontent.com.evil.example/asset",
            "https://user:pass@github.com/asset",
            "https://evil.example/asset",
        ] {
            assert!(!allowed_redirect(&previous, &url(target)), "{target}");
        }
        assert!(allowed_redirect(
            &previous,
            &url("https://objects.githubusercontent.com/asset")
        ));
    }

    /// Network: `cargo test -- --ignored mirror_release_is_usable`.
    #[test]
    #[ignore]
    fn mirror_release_is_usable() {
        let info = check_source(Source::Mirror).expect("mirror answers");
        assert_eq!(info.source, "git.gtahub.st");
        assert!(info.asset_url.as_deref().is_some_and(allowed_update_url));
        assert!(info.checksums_url.as_deref().is_some_and(allowed_update_url));
        println!("mirror latest v{} {:?}", info.latest_version, info.asset_url);

        let client = http_client(Duration::from_secs(20)).unwrap();
        let sums = client.get(info.checksums_url.unwrap()).send().unwrap();
        assert!(sums.status().is_success());
        let text = history::response_text(sums, 64 * 1024).unwrap();
        assert!(parse_checksum(&text, ASSET_NAME).is_some());
        let zip = client.head(info.asset_url.unwrap()).send().unwrap();
        assert!(zip.status().is_success());
        assert!(allowed_response_url(zip.url()));
    }
}
