//! Opt-in online update helpers compiled ONLY when `--features online-update` is enabled.
//!
//! - GitHub Releases 최신 릴리스 API(`/releases/latest`) 조회
//! - 배포 ZIP + `SHA256SUMS.txt` 다운로드 및 SHA-256 검증
//! - 압축 해제 → 기존 오프라인 번들 검증/적용 로직([`crate::apply_offline_bundle`])으로 설치 폴더 반영
//! - 릴리스 페이지를 기본 브라우저로 열기
//!
//! 네트워크 전송은 추가 HTTP/TLS 크레이트 없이 OS 기본 `curl`(Windows는 `curl.exe`)을 이용하므로
//! `reqwest`/`ureq`/`hyper`/`rustls`/`native-tls`/`webbrowser` 같은 크레이트가 의존성 트리에 들어오지 않는다.
use std::{
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    ApplyOptions, ApplyReport, MANIFEST_FILE, UpdateError, apply_offline_bundle, parse_manifest,
    release::{GITHUB_LATEST_RELEASE_API, ReleaseInfo, SemVer},
    sha256_file, verify_bundle,
};

/// GitHub API가 요구하는 User-Agent 헤더 값.
pub const GITHUB_API_USER_AGENT: &str = concat!("MetroMark-AI/", env!("CARGO_PKG_VERSION"));
/// 업데이트 확인(API 조회) 기본 제한 시간.
pub const DEFAULT_CHECK_TIMEOUT: Duration = Duration::from_secs(8);
/// SHA256SUMS.txt 같은 작은 텍스트 자산 다운로드 제한 시간.
pub const DEFAULT_ASSET_TIMEOUT: Duration = Duration::from_secs(30);
/// 배포 ZIP 다운로드 제한 시간.
pub const DEFAULT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(240);
/// 압축 해제 제한 시간.
const DEFAULT_EXTRACT_TIMEOUT: Duration = Duration::from_secs(120);
const STDERR_EXCERPT_CHARS: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlineUpdateRequest {
    pub manifest_url: String,
}

/// Validate an HTTPS update manifest endpoint before any network client could ever be invoked.
pub fn validate_https_url(url: &str) -> Result<OnlineUpdateRequest, UpdateError> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(UpdateError::InvalidOnlineUrl(url.to_owned()));
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.chars().any(char::is_control)
    {
        return Err(UpdateError::InvalidOnlineUrl(url.to_owned()));
    }
    Ok(OnlineUpdateRequest {
        manifest_url: trimmed.to_owned(),
    })
}

/// Online network transfer requires explicit deployment transport integration.
pub fn check_online_update(_request: &OnlineUpdateRequest) -> Result<(), UpdateError> {
    Err(UpdateError::OnlineTransferNotConfigured)
}

/// 다운로드 및 검증을 마친 배포 ZIP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedReleaseZip {
    pub version: SemVer,
    pub zip_path: PathBuf,
    pub zip_sha256: String,
}

/// 온라인 업데이트 적용 결과(다운로드 → SHA-256 검증 → 압축 해제 → 번들 검증 → 설치 폴더 반영).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateApplyReport {
    pub version: SemVer,
    pub staging_dir: PathBuf,
    pub zip_path: PathBuf,
    pub zip_sha256: String,
    pub bundle_dir: PathBuf,
    pub applied: ApplyReport,
}

/// GitHub Releases API의 `/releases/latest`에서 최신 릴리스 정보를 가져온다. 토큰은 쓰지 않는다.
pub fn fetch_latest_release() -> Result<ReleaseInfo, UpdateError> {
    fetch_latest_release_with_timeout(DEFAULT_CHECK_TIMEOUT)
}

/// 제한 시간을 지정해 최신 릴리스 정보를 가져온다.
pub fn fetch_latest_release_with_timeout(timeout: Duration) -> Result<ReleaseInfo, UpdateError> {
    let body = http_get_text(GITHUB_LATEST_RELEASE_API, timeout)?;
    ReleaseInfo::from_github_json(&body)
}

/// HTTPS URL의 본문을 텍스트로 내려받는다.
pub fn http_get_text(url: &str, timeout: Duration) -> Result<String, UpdateError> {
    validate_https_url(url)?;
    let args = github_curl_args(url, timeout, None);
    let bytes = run_curl(&args, timeout.saturating_add(Duration::from_secs(3)))?;
    String::from_utf8(bytes).map_err(|err| UpdateError::TransferFailed {
        code: 0,
        detail: format!("응답이 UTF-8이 아닙니다: {err}"),
    })
}

/// HTTPS URL을 파일로 내려받는다.
pub fn download_url_to_file(url: &str, dest: &Path, timeout: Duration) -> Result<(), UpdateError> {
    validate_https_url(url)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        fs::remove_file(dest)?;
    }
    let args = github_curl_args(url, timeout, Some(dest));
    run_curl(&args, timeout.saturating_add(Duration::from_secs(5)))?;
    let meta = fs::metadata(dest)?;
    if meta.len() == 0 {
        return Err(UpdateError::TransferFailed {
            code: 0,
            detail: format!("빈 응답을 받았습니다: {}", dest.display()),
        });
    }
    Ok(())
}

/// 릴리스의 `SHA256SUMS.txt`를 먼저 받아 파싱하고, 배포 ZIP을 받아 매니페스트의 SHA-256과 대조한다.
pub fn download_verified_release_zip(
    release: &ReleaseInfo,
    dest_dir: &Path,
) -> Result<VerifiedReleaseZip, UpdateError> {
    let zip_asset = release.windows_online_zip_asset().ok_or_else(|| {
        UpdateError::MissingReleaseAsset("metromark-ai-vX.Y.Z-windows-x64-online.zip".to_owned())
    })?;
    let checksum_asset = release
        .checksum_asset()
        .ok_or_else(|| UpdateError::MissingReleaseAsset(MANIFEST_FILE.to_owned()))?;

    fs::create_dir_all(dest_dir)?;
    let manifest_path = dest_dir.join(MANIFEST_FILE);
    download_url_to_file(
        &checksum_asset.download_url,
        &manifest_path,
        DEFAULT_ASSET_TIMEOUT,
    )?;
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|err| {
        UpdateError::InvalidReleaseMetadata(format!("{MANIFEST_FILE} 읽기 실패: {err}"))
    })?;
    let entries = parse_manifest(&manifest_text)?;
    let expected = entries
        .iter()
        .find(|entry| entry.relative_path == zip_asset.name)
        .ok_or_else(|| UpdateError::MissingReleaseAsset(zip_asset.name.clone()))?;

    let zip_path = dest_dir.join(&zip_asset.name);
    download_url_to_file(&zip_asset.download_url, &zip_path, DEFAULT_DOWNLOAD_TIMEOUT)?;
    let actual = sha256_file(&zip_path)?;
    if actual != expected.sha256 {
        return Err(UpdateError::ChecksumMismatch {
            path: zip_asset.name.clone(),
            expected: expected.sha256.clone(),
            actual,
        });
    }

    Ok(VerifiedReleaseZip {
        version: release.version,
        zip_path,
        zip_sha256: actual,
    })
}

/// ZIP 압축을 `dest_dir`에 푼다. Windows는 기본 내장 PowerShell `Expand-Archive`를 사용한다.
pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dest_dir)?;
    #[cfg(windows)]
    let (mut command, label) = {
        let script = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            ps_single_quote(&zip_path.to_string_lossy()),
            ps_single_quote(&dest_dir.to_string_lossy())
        );
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ]);
        (cmd, "PowerShell Expand-Archive")
    };
    #[cfg(not(windows))]
    let (mut command, label) = {
        let mut cmd = Command::new("unzip");
        cmd.arg("-q")
            .arg("-o")
            .arg(zip_path)
            .arg("-d")
            .arg(dest_dir);
        (cmd, "unzip")
    };

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command
        .spawn()
        .map_err(|err| UpdateError::ArchiveExtractFailed(format!("{label} 실행 실패: {err}")))?;
    let status = wait_child_with_timeout(child, DEFAULT_EXTRACT_TIMEOUT)?;
    match status {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(UpdateError::ArchiveExtractFailed(format!(
            "{label} 종료 코드 {status}"
        ))),
        None => Err(UpdateError::ArchiveExtractFailed(format!(
            "{label} 시간 초과({}초)",
            DEFAULT_EXTRACT_TIMEOUT.as_secs()
        ))),
    }
}

/// 압축을 푼 폴더에서 `SHA256SUMS.txt`가 있는 번들 루트를 찾는다(루트 또는 한 단계 하위 폴더).
pub fn find_extracted_bundle_dir(extract_dir: &Path) -> Option<PathBuf> {
    if extract_dir.join(MANIFEST_FILE).is_file() {
        return Some(extract_dir.to_path_buf());
    }
    let entries = fs::read_dir(extract_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join(MANIFEST_FILE).is_file() {
            return Some(path);
        }
    }
    None
}

/// 최신 릴리스의 배포 ZIP을 받아 SHA-256 검증 후 `target_dir`에 적용한다.
///
/// `progress`는 단계별 안내 문구를 UI로 전달하는 콜백이다.
pub fn download_and_apply_release(
    release: &ReleaseInfo,
    staging_root: &Path,
    target_dir: &Path,
    progress: &mut dyn FnMut(&str),
) -> Result<UpdateApplyReport, UpdateError> {
    progress("SHA256SUMS.txt · 배포 ZIP 내려받는 중...");
    let staging_dir = staging_root.join(format!("v{}", release.version));
    if staging_dir.exists() {
        fs::remove_dir_all(&staging_dir)?;
    }
    let verified = download_verified_release_zip(release, &staging_dir)?;

    progress("ZIP 압축 해제 중...");
    let extract_dir = staging_dir.join("extracted");
    extract_zip(&verified.zip_path, &extract_dir)?;
    let bundle_dir = find_extracted_bundle_dir(&extract_dir)
        .ok_or_else(|| UpdateError::MissingManifest(extract_dir.clone()))?;

    progress("업데이트 번들 SHA-256 검증 중...");
    verify_bundle(&bundle_dir)?;

    progress("설치 폴더에 적용 중...");
    let applied = apply_offline_bundle(&bundle_dir, target_dir, &ApplyOptions::default())?;

    progress("업데이트 적용 완료");
    Ok(UpdateApplyReport {
        version: release.version,
        staging_dir,
        zip_path: verified.zip_path,
        zip_sha256: verified.zip_sha256,
        bundle_dir,
        applied,
    })
}

/// 릴리스 페이지 같은 HTTPS URL을 기본 브라우저로 연다(사용자가 버튼을 눌렀을 때만 호출).
pub fn open_url_in_browser(url: &str) -> Result<(), UpdateError> {
    validate_https_url(url)?;
    if url
        .chars()
        .any(|c| matches!(c, '"' | '\'' | '&' | '|' | '<' | '>' | '^' | '`'))
    {
        return Err(UpdateError::InvalidOnlineUrl(url.to_owned()));
    }

    let mut command = if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        cmd.arg(url);
        cmd
    } else {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(url);
        cmd
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map_err(|err| UpdateError::TransportUnavailable(err.to_string()))?;
    Ok(())
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn curl_program() -> &'static str {
    if cfg!(windows) { "curl.exe" } else { "curl" }
}

fn github_curl_args(url: &str, timeout: Duration, output: Option<&Path>) -> Vec<OsString> {
    let max_time = timeout.as_secs().max(1).to_string();
    let connect_timeout = timeout.as_secs().clamp(1, 5).to_string();
    let mut args: Vec<OsString> = vec![
        "-sS".into(),
        "--fail".into(),
        "--location".into(),
        "--max-time".into(),
        max_time.into(),
        "--connect-timeout".into(),
        connect_timeout.into(),
        "--user-agent".into(),
        GITHUB_API_USER_AGENT.into(),
        "-H".into(),
        "Accept: application/vnd.github+json".into(),
        "-H".into(),
        "X-GitHub-Api-Version: 2022-11-28".into(),
    ];
    if let Some(path) = output {
        args.push("-o".into());
        args.push(path.as_os_str().to_os_string());
    }
    args.push("--".into());
    args.push(url.into());
    args
}

fn build_curl_command(args: &[OsString]) -> Command {
    let mut command = Command::new(curl_program());
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn run_curl(args: &[OsString], timeout: Duration) -> Result<Vec<u8>, UpdateError> {
    let mut child = build_curl_command(args)
        .spawn()
        .map_err(|err| UpdateError::TransportUnavailable(err.to_string()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_handle = thread::spawn(move || read_all(stdout));
    let stderr_handle = thread::spawn(move || read_all(stderr));

    let status = wait_child_with_timeout(child, timeout)?;
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let stderr_text = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();

    match status {
        None => Err(UpdateError::TransferTimedOut(timeout.as_secs().max(1))),
        Some(status) if status.success() => Ok(stdout_bytes),
        Some(status) => Err(UpdateError::TransferFailed {
            code: status.code().unwrap_or(-1),
            detail: stderr_excerpt(&stderr_text),
        }),
    }
}

fn read_all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut buf);
    }
    buf
}

fn stderr_excerpt(text: &str) -> String {
    let excerpt: String = text.chars().take(STDERR_EXCERPT_CHARS).collect();
    if excerpt.is_empty() {
        "표준 오류 메시지 없음".to_owned()
    } else {
        excerpt
    }
}

fn wait_child_with_timeout(
    mut child: Child,
    timeout: Duration,
) -> Result<Option<ExitStatus>, UpdateError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(status)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                return Err(UpdateError::TransportUnavailable(err.to_string()));
            }
        }
    }
}

#[cfg(any(windows, test))]
fn ps_single_quote(raw: &str) -> String {
    raw.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_to_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn curl_fetch_args_include_required_headers_and_timeout() {
        let args = args_to_strings(&github_curl_args(
            "https://api.github.com/repos/o/r/releases/latest",
            Duration::from_secs(8),
            None,
        ));
        assert!(args.contains(&"--fail".to_owned()));
        assert!(args.contains(&"--location".to_owned()));
        assert!(args.contains(&"--max-time".to_owned()));
        assert!(args.contains(&"8".to_owned()));
        assert!(args.contains(&"--user-agent".to_owned()));
        assert!(args.contains(&GITHUB_API_USER_AGENT.to_owned()));
        assert!(args.contains(&"Accept: application/vnd.github+json".to_owned()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://api.github.com/repos/o/r/releases/latest")
        );
        assert!(args.iter().any(|a| a == "--"));
    }

    #[test]
    fn curl_download_args_append_output_path_before_url() {
        let dest = Path::new("/tmp/out.zip");
        let args = args_to_strings(&github_curl_args(
            "https://github.com/o/r/releases/download/v1.0.0/a.zip",
            Duration::from_secs(30),
            Some(dest),
        ));
        let out_pos = args.iter().position(|a| a == "-o").unwrap();
        assert_eq!(args[out_pos + 1], "/tmp/out.zip");
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://github.com/o/r/releases/download/v1.0.0/a.zip")
        );
    }

    #[test]
    fn powershell_single_quote_escapes_apostrophes() {
        assert_eq!(ps_single_quote("C:\\it's\\a.zip"), "C:\\it''s\\a.zip");
    }

    #[test]
    fn find_extracted_bundle_dir_handles_nested_folder() {
        let root = std::env::temp_dir().join(format!(
            "fastocr-update-online-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let nested = root.join("fastocr-v9.9.9-windows-x64");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(find_extracted_bundle_dir(&root), None);
        fs::write(nested.join(MANIFEST_FILE), "abc  fastocr.exe\n").unwrap();
        assert_eq!(find_extracted_bundle_dir(&root), Some(nested));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "GitHub API 네트워크 접근이 필요합니다 (수동 검증용)"]
    fn live_fetch_latest_release_parses() {
        let release = fetch_latest_release().expect("GitHub Releases API 조회 실패");
        assert!(release.version >= SemVer::new(0, 2, 23));
        assert!(release.is_installable());
        assert!(release.windows_zip_asset().is_some());
        assert!(release.checksum_asset().is_some());
    }
}
