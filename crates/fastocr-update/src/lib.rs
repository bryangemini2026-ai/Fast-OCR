//! Offline SHA-256 bundle verification and atomic target installation for air-gapped environments.
//!
//! GitHub Releases 기반 온라인 업데이트 확인·다운로드·적용 코드는 `online-update` feature 아래에만
//! 컴파일된다. 기본(에어갭) 빌드에는 네트워크 호출 코드와 네트워크 크레이트가 포함되지 않는다.
#[cfg(feature = "online-update")]
pub mod online;
pub mod release;

use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use sha2::{Digest, Sha256};
use thiserror::Error;

pub const MANIFEST_FILE: &str = "SHA256SUMS.txt";
pub const PRESERVED_CONFIG_REL: &str = "config/gauge_rules.yaml";
pub const GUI_BIN_REL: &str = "fastocr-gui.exe";
pub const PORTABLE_GUI_BIN_REL: &str = "MetroMark-AI.exe";
pub const LEGACY_PORTABLE_GUI_BIN_REL: &str = "Fast-OCR.exe";
const BACKUP_DIR_PREFIX: &str = ".fastocr-update-backup-";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const HASH_BUFFER_BYTES: usize = 64 * 1024;

static BACKUP_COUNTER: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("missing bundle manifest {0}")]
    MissingManifest(PathBuf),
    #[error("bundle manifest exceeds {0} byte limit")]
    ManifestTooLarge(u64),
    #[error("invalid manifest syntax at line {line}")]
    InvalidManifestLine { line: usize },
    #[error("unsafe path in bundle: {0}")]
    UnsafePath(String),
    #[error("duplicate manifest entry for {0}")]
    DuplicateEntry(String),
    #[error("bundle manifest has no file entries")]
    EmptyManifest,
    #[error("missing payload file listed in manifest: {0}")]
    MissingPayload(String),
    #[error("SHA-256 mismatch for {path}: expected {expected}, actual {actual}")]
    ChecksumMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("unlisted file in bundle directory: {0}")]
    UnlistedBundleFile(String),
    #[error("invalid update target directory: {0}")]
    InvalidTarget(PathBuf),
    #[cfg(feature = "online-update")]
    #[error("invalid online update URL (https required): {0}")]
    InvalidOnlineUrl(String),
    #[cfg(feature = "online-update")]
    #[error("online update HTTP client is intentionally unconfigured in this release")]
    OnlineTransferNotConfigured,
    #[error("invalid GitHub release metadata: {0}")]
    InvalidReleaseMetadata(String),
    #[error("release is missing required asset: {0}")]
    MissingReleaseAsset(String),
    #[cfg(feature = "online-update")]
    #[error("online update transport could not start: {0}")]
    TransportUnavailable(String),
    #[cfg(feature = "online-update")]
    #[error("online update request failed (curl exit {code}): {detail}")]
    TransferFailed { code: i32, detail: String },
    #[cfg(feature = "online-update")]
    #[error("online update request timed out after {0} seconds")]
    TransferTimedOut(u64),
    #[cfg(feature = "online-update")]
    #[error("failed to extract update archive: {0}")]
    ArchiveExtractFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub sha256: String,
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBundle {
    pub root: PathBuf,
    pub entries: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    pub overwrite_config: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub updated_files: Vec<String>,
    pub preserved_configs: Vec<String>,
}

/// Parse and validate `SHA256SUMS.txt` lines (`<64-hex>  <relative/path>`).
pub fn parse_manifest(text: &str) -> Result<Vec<ManifestEntry>, UpdateError> {
    let clean_text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    for (idx, raw_line) in clean_text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.len() < 66 {
            return Err(UpdateError::InvalidManifestLine { line: line_no });
        }
        let (hex_part, rest) = line.split_at(64);
        if !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UpdateError::InvalidManifestLine { line: line_no });
        }
        let path_part = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .ok_or(UpdateError::InvalidManifestLine { line: line_no })?;

        let rel = validate_relative_path(path_part)?;
        if rel == MANIFEST_FILE {
            return Err(UpdateError::UnsafePath(rel));
        }
        if !seen.insert(rel.clone()) {
            return Err(UpdateError::DuplicateEntry(rel));
        }

        entries.push(ManifestEntry {
            sha256: hex_part.to_ascii_lowercase(),
            relative_path: rel,
        });
    }

    if entries.is_empty() {
        return Err(UpdateError::EmptyManifest);
    }
    Ok(entries)
}

/// Compute lowercase hex SHA-256 of a file using streaming reads.
pub fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUFFER_BYTES];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Verify complete manifest coverage and SHA-256 integrity of every payload file inside `bundle_dir`.
pub fn verify_bundle(bundle_dir: impl AsRef<Path>) -> Result<VerifiedBundle, UpdateError> {
    let root = bundle_dir.as_ref();
    let manifest_path = root.join(MANIFEST_FILE);
    let manifest_meta = match fs::symlink_metadata(&manifest_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(UpdateError::MissingManifest(manifest_path));
        }
        Err(err) => return Err(err.into()),
    };
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(UpdateError::UnsafePath(MANIFEST_FILE.to_owned()));
    }

    let mut manifest_bytes = Vec::new();
    File::open(&manifest_path)?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut manifest_bytes)?;
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(UpdateError::ManifestTooLarge(MAX_MANIFEST_BYTES));
    }
    let manifest_text = String::from_utf8(manifest_bytes)
        .map_err(|_| UpdateError::InvalidManifestLine { line: 1 })?;
    let entries = parse_manifest(&manifest_text)?;

    let mut listed: HashSet<&str> = HashSet::with_capacity(entries.len());
    for entry in &entries {
        listed.insert(&entry.relative_path);
    }

    let disk_files = collect_bundle_files(root)?;
    for rel in &disk_files {
        if !listed.contains(rel.as_str()) {
            return Err(UpdateError::UnlistedBundleFile(rel.clone()));
        }
    }

    for entry in &entries {
        let full_path = join_relative(root, &entry.relative_path);
        let meta = match fs::symlink_metadata(&full_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(UpdateError::MissingPayload(entry.relative_path.clone()));
            }
            Err(err) => return Err(err.into()),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(UpdateError::UnsafePath(entry.relative_path.clone()));
        }
        let actual = sha256_file(&full_path)?;
        if actual != entry.sha256 {
            return Err(UpdateError::ChecksumMismatch {
                path: entry.relative_path.clone(),
                expected: entry.sha256.clone(),
                actual,
            });
        }
    }

    Ok(VerifiedBundle {
        root: root.to_path_buf(),
        entries,
    })
}

/// Remove leftover `.fastocr-update-backup-*` directories from prior in-place Windows exe updates.
pub fn cleanup_stale_backups(target_dir: &Path) {
    let Ok(entries) = fs::read_dir(target_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with(BACKUP_DIR_PREFIX) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Verify an offline update bundle and transactionally apply it to `target_dir`.
pub fn apply_offline_bundle(
    bundle_dir: impl AsRef<Path>,
    target_dir: impl AsRef<Path>,
    options: &ApplyOptions,
) -> Result<ApplyReport, UpdateError> {
    let verified = verify_bundle(bundle_dir)?;
    let target = target_dir.as_ref();

    let canonical_bundle = verified.root.canonicalize()?;
    if target.exists() {
        let meta = fs::symlink_metadata(target)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(UpdateError::InvalidTarget(target.to_path_buf()));
        }
        if target.canonicalize()? == canonical_bundle {
            return Err(UpdateError::InvalidTarget(target.to_path_buf()));
        }
    }

    let portable_gui_present = join_relative(target, PORTABLE_GUI_BIN_REL).is_file();
    let legacy_portable_gui_present = join_relative(target, LEGACY_PORTABLE_GUI_BIN_REL).is_file();
    let standard_gui_present = join_relative(target, GUI_BIN_REL).is_file();
    let any_portable_gui = portable_gui_present || legacy_portable_gui_present;

    let mut tx = InstallTx::begin(target)?;
    let mut updated_files = Vec::with_capacity(verified.entries.len());
    let mut preserved_configs = Vec::new();

    for entry in &verified.entries {
        let src = join_relative(&verified.root, &entry.relative_path);
        if entry.relative_path == PRESERVED_CONFIG_REL
            && !options.overwrite_config
            && join_relative(target, &entry.relative_path).exists()
        {
            let sidecar_rel = format!("{PRESERVED_CONFIG_REL}.new");
            let sidecar_dst = join_relative(target, &sidecar_rel);
            tx.install_file(&src, &sidecar_dst)?;
            preserved_configs.push(entry.relative_path.clone());
            updated_files.push(sidecar_rel);
        } else if entry.relative_path == GUI_BIN_REL && any_portable_gui {
            if portable_gui_present {
                let portable_dst = join_relative(target, PORTABLE_GUI_BIN_REL);
                tx.install_file(&src, &portable_dst)?;
                updated_files.push(PORTABLE_GUI_BIN_REL.to_owned());
            }
            if legacy_portable_gui_present {
                let legacy_dst = join_relative(target, LEGACY_PORTABLE_GUI_BIN_REL);
                tx.install_file(&src, &legacy_dst)?;
                updated_files.push(LEGACY_PORTABLE_GUI_BIN_REL.to_owned());
            }
            if standard_gui_present {
                let dst = join_relative(target, &entry.relative_path);
                tx.install_file(&src, &dst)?;
                updated_files.push(entry.relative_path.clone());
            }
        } else {
            let dst = join_relative(target, &entry.relative_path);
            tx.install_file(&src, &dst)?;
            updated_files.push(entry.relative_path.clone());
        }
    }

    tx.commit();
    Ok(ApplyReport {
        updated_files,
        preserved_configs,
    })
}

struct InstallTx {
    target_root: PathBuf,
    backup_root: PathBuf,
    backed_up: Vec<(PathBuf, PathBuf)>,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    committed: bool,
}

impl InstallTx {
    fn begin(target_root: &Path) -> Result<Self, UpdateError> {
        let mut created_dirs = Vec::new();
        ensure_dir_tracked(target_root, &mut created_dirs)?;
        cleanup_stale_backups(target_root);
        let n = BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let backup_root =
            target_root.join(format!("{BACKUP_DIR_PREFIX}{}-{n}", std::process::id()));
        if backup_root.exists() {
            fs::remove_dir_all(&backup_root)?;
        }
        fs::create_dir_all(&backup_root)?;

        Ok(Self {
            target_root: target_root.to_path_buf(),
            backup_root,
            backed_up: Vec::new(),
            created_files: Vec::new(),
            created_dirs,
            committed: false,
        })
    }

    fn install_file(&mut self, src: &Path, dst: &Path) -> Result<(), UpdateError> {
        if let Some(parent) = dst.parent() {
            ensure_dir_tracked(parent, &mut self.created_dirs)?;
        }
        if dst.exists() {
            let meta = fs::symlink_metadata(dst)?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(UpdateError::UnsafePath(dst.display().to_string()));
            }
            let backup_file = self
                .backup_root
                .join(format!("{}.bak", self.backed_up.len()));
            // Rename moves even a running Windows .exe out of the way cleanly before writing the update.
            fs::rename(dst, &backup_file)?;
            self.backed_up.push((backup_file, dst.to_path_buf()));
        } else {
            self.created_files.push(dst.to_path_buf());
        }
        fs::copy(src, dst)?;
        Ok(())
    }

    fn commit(mut self) {
        self.committed = true;
        for (backup_file, _) in &self.backed_up {
            let _ = fs::remove_file(backup_file);
        }
        let _ = fs::remove_dir(&self.backup_root);
        let _ = &self.target_root;
    }
}

impl Drop for InstallTx {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for file in self.created_files.iter().rev() {
            let _ = fs::remove_file(file);
        }
        for (backup_file, original_dst) in self.backed_up.iter().rev() {
            let _ = fs::remove_file(original_dst);
            let _ = fs::rename(backup_file, original_dst);
        }
        let _ = fs::remove_dir_all(&self.backup_root);
        for dir in self.created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn ensure_dir_tracked(dir: &Path, created_dirs: &mut Vec<PathBuf>) -> Result<(), UpdateError> {
    if dir.exists() {
        let meta = fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(UpdateError::InvalidTarget(dir.to_path_buf()));
        }
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cursor = Some(dir);
    while let Some(path) = cursor {
        if path.exists() {
            break;
        }
        missing.push(path.to_path_buf());
        cursor = path.parent();
    }
    for path in missing.into_iter().rev() {
        fs::create_dir(&path)?;
        created_dirs.push(path);
    }
    Ok(())
}

fn validate_relative_path(raw: &str) -> Result<String, UpdateError> {
    if raw.is_empty()
        || raw.contains('\\')
        || raw.contains(':')
        || raw.starts_with('/')
        || raw.chars().any(char::is_control)
    {
        return Err(UpdateError::UnsafePath(raw.to_owned()));
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(UpdateError::UnsafePath(raw.to_owned()));
    }
    Ok(parts.join("/"))
}

fn join_relative(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in rel.split('/') {
        out.push(part);
    }
    out
}

fn collect_bundle_files(root: &Path) -> Result<Vec<String>, UpdateError> {
    let mut files = Vec::new();
    walk_dir(root, "", &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_dir(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), UpdateError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(UpdateError::UnsafePath(rel));
        }
        if meta.is_dir() {
            walk_dir(&path, &rel, out)?;
        } else if meta.is_file() {
            if rel != MANIFEST_FILE {
                out.push(rel);
            }
        } else {
            return Err(UpdateError::UnsafePath(rel));
        }
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}
