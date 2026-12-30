//! GitHub Releases 메타데이터 파싱, 버전 비교, 릴리스 노트 정리 (순수 로직, feature 비의존).
//!
//! 이 모듈은 네트워크 호출을 전혀 하지 않으므로 기본(에어갭) 빌드에서도 컴파일된다.
//! 실제 GitHub API 호출·다운로드·적용은 `online-update` feature 아래의 [`crate::online`] 모듈에만 있다.
use std::fmt;

use crate::UpdateError;

/// 업데이트를 확인하는 GitHub 저장소 소유자.
pub const GITHUB_OWNER: &str = "bryangemini2026-ai";
/// 업데이트를 확인하는 GitHub 저장소 이름.
pub const GITHUB_REPO: &str = "Fast-OCR";
/// GitHub Releases 최신 릴리스 API 엔드포인트(공개 저장소, 토큰 불필요).
pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/bryangemini2026-ai/Fast-OCR/releases/latest";
/// 사람이 직접 방문하는 GitHub Releases 페이지.
pub const GITHUB_RELEASES_PAGE_URL: &str =
    "https://github.com/bryangemini2026-ai/Fast-OCR/releases";
/// 릴리스에 첨부되는 SHA-256 매니페스트 에셋 이름.
pub const SHA256SUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

/// `major.minor.patch` 형식의 애플리케이션/릴리스 버전.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// `v` 접두사와 `-rc.1` / `+build` 같은 접미사를 허용해 앞의 세 숫자만 읽는다.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
        if stripped.is_empty() {
            return None;
        }
        let core = stripped.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next()?)?;
        let minor = parse_numeric_part(parts.next()?)?;
        let patch = parse_numeric_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// `v0.2.23` / `0.2.23` 같은 태그 또는 버전 문자열을 [`SemVer`]로 변환한다.
pub fn parse_version_tag(tag: &str) -> Option<SemVer> {
    SemVer::parse(tag)
}

/// `latest_tag`가 `current`보다 새로운 버전인지 판정한다. 파싱할 수 없으면 안전하게 `false`.
pub fn is_update_available(current: &str, latest_tag: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(latest_tag)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// GitHub Release 에셋 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

/// GitHub Releases API 응답에서 필요한 필드만 추린 릴리스 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: SemVer,
    pub title: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseInfo {
    /// `/releases/latest` JSON 응답을 [`ReleaseInfo`]로 파싱한다.
    pub fn from_github_json(json: &str) -> Result<Self, UpdateError> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|err| UpdateError::InvalidReleaseMetadata(format!("JSON 파싱 실패: {err}")))?;
        let obj = value.as_object().ok_or_else(|| {
            UpdateError::InvalidReleaseMetadata("최상위 응답이 JSON 객체가 아닙니다".to_owned())
        })?;

        let tag = obj
            .get("tag_name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                UpdateError::InvalidReleaseMetadata("tag_name 필드가 없습니다".to_owned())
            })?
            .to_owned();
        let version = parse_version_tag(&tag).ok_or_else(|| {
            UpdateError::InvalidReleaseMetadata(format!(
                "버전 태그 형식을 해석할 수 없습니다: {tag}"
            ))
        })?;

        let title = obj
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let body = obj
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let html_url = obj
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{GITHUB_RELEASES_PAGE_URL}/tag/{tag}"));
        let published_at = obj
            .get("published_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let prerelease = obj
            .get("prerelease")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let draft = obj
            .get("draft")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let assets = obj
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let asset = item.as_object()?;
                        let name = asset.get("name")?.as_str()?.trim().to_owned();
                        let download_url = asset.get("browser_download_url")?.as_str()?.to_owned();
                        if name.is_empty() || download_url.is_empty() {
                            return None;
                        }
                        let size = asset
                            .get("size")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0);
                        Some(ReleaseAsset {
                            name,
                            download_url,
                            size,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            tag,
            version,
            title,
            body,
            html_url,
            published_at,
            prerelease,
            draft,
            assets,
        })
    }

    /// 팝업 제목으로 쓸 이름. GitHub 릴리스 이름이 비어 있으면 태그로 대체한다.
    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            format!("MetroMark AI {}", self.tag)
        } else {
            self.title.trim().to_owned()
        }
    }

    /// 실제 사용자에게 배포할 수 있는 정식 릴리스인지(초안/사전 릴리스 아님).
    pub fn is_installable(&self) -> bool {
        !self.draft && !self.prerelease
    }

    /// `published_at`(ISO-8601)에서 `YYYY-MM-DD` 날짜 부분만 뽑는다.
    pub fn published_date(&self) -> Option<String> {
        let date = self.published_at.trim().split(['T', ' ']).next()?;
        let bytes = date.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let digits_ok = date
            .bytes()
            .enumerate()
            .all(|(idx, b)| idx == 4 || idx == 7 || b.is_ascii_digit());
        if !digits_ok {
            return None;
        }
        Some(date.to_owned())
    }

    /// Windows x64 배포 ZIP 에셋을 찾는다. `metromark-ai-v{버전}-windows-x64.zip`(구 `fastocr-v*`)을 우선한다.
    pub fn windows_zip_asset(&self) -> Option<&ReleaseAsset> {
        let preferred = format!("metromark-ai-v{}-windows-x64.zip", self.version);
        let legacy = format!("fastocr-v{}-windows-x64.zip", self.version);
        self.assets
            .iter()
            .find(|asset| asset.name == preferred || asset.name == legacy)
            .or_else(|| {
                self.assets.iter().find(|asset| {
                    let lower = asset.name.to_ascii_lowercase();
                    lower.ends_with(".zip")
                        && lower.contains("windows")
                        && !lower.contains("online")
                })
            })
            .or_else(|| {
                self.assets.iter().find(|asset| {
                    let lower = asset.name.to_ascii_lowercase();
                    lower.ends_with(".zip") && lower.contains("windows")
                })
            })
    }

    /// 온라인 업데이트 기능이 컴파일된 배포 ZIP(`metromark-ai-v{버전}-windows-x64-online.zip` / 구 `fastocr-v*`)을 우선 찾고,
    /// 구버전 릴리스처럼 전용 ZIP이 없으면 기본 Windows ZIP으로 폴백한다.
    pub fn windows_online_zip_asset(&self) -> Option<&ReleaseAsset> {
        let preferred = format!("metromark-ai-v{}-windows-x64-online.zip", self.version);
        let legacy = format!("fastocr-v{}-windows-x64-online.zip", self.version);
        self.assets
            .iter()
            .find(|asset| asset.name == preferred || asset.name == legacy)
            .or_else(|| {
                self.assets.iter().find(|asset| {
                    let lower = asset.name.to_ascii_lowercase();
                    lower.ends_with(".zip") && lower.contains("windows") && lower.contains("online")
                })
            })
            .or_else(|| self.windows_zip_asset())
    }

    /// `SHA256SUMS.txt` 매니페스트 에셋을 찾는다.
    pub fn checksum_asset(&self) -> Option<&ReleaseAsset> {
        self.assets
            .iter()
            .find(|asset| asset.name == SHA256SUMS_ASSET_NAME)
    }

    /// 팝업에 표시할 릴리스 노트를 정리한다.
    pub fn release_notes(&self) -> ReleaseNotes {
        let mut lines: Vec<String> = Vec::new();
        let mut changelog_url: Option<String> = None;

        for raw in self.body.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                if lines.last().is_some_and(|line| !line.is_empty()) {
                    lines.push(String::new());
                }
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("**full changelog**") || lower.starts_with("full changelog") {
                if changelog_url.is_none() {
                    changelog_url = extract_first_https_url(trimmed);
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('#') {
                let heading = rest.trim_start_matches('#').trim();
                if !heading.is_empty() {
                    lines.push(heading.to_owned());
                }
                continue;
            }
            if let Some(rest) = trimmed
                .strip_prefix("* ")
                .or_else(|| trimmed.strip_prefix("- "))
            {
                lines.push(format!("• {}", rest.trim()));
                continue;
            }
            lines.push(trimmed.to_owned());
        }

        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }

        ReleaseNotes {
            is_empty: lines.is_empty(),
            lines,
            changelog_url,
        }
    }
}

fn extract_first_https_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.starts_with("https://"))
        .map(|token| token.trim_end_matches([')', '.', ',', '>']).to_owned())
}

/// 정리된 릴리스 노트(팝업 표시용).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReleaseNotes {
    /// 화면에 한 줄씩 표시할 텍스트. 빈 문자열은 문단 구분이다.
    pub lines: Vec<String>,
    /// `**Full Changelog**: <URL>`에서 뽑은 비교 링크.
    pub changelog_url: Option<String>,
    /// 보여 줄 내용이 전혀 없는지.
    pub is_empty: bool,
}

/// 인앱 업데이트 확인 상태. UI(우측 상단 버전/배지, 팝업)가 이 타입을 그대로 그린다.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    /// 온라인 업데이트 feature가 컴파일되지 않은 기본(에어갭) 빌드.
    #[default]
    Disabled,
    /// 온라인 확인 가능 빌드지만 아직 확인하지 않음.
    Idle,
    /// GitHub Releases 확인 중.
    Checking,
    /// 최신 상태(또는 최신 릴리스가 더 오래된 상태).
    UpToDate { current: SemVer, latest: SemVer },
    /// 새 버전 사용 가능.
    Available(Box<ReleaseInfo>),
    /// 오프라인·타임아웃·Rate limit·파싱 실패 등으로 확인하지 못함(조용히 무시).
    Unavailable,
}

impl UpdateStatus {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available(_))
    }

    pub fn available_release(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Available(release) => Some(release),
            _ => None,
        }
    }
}

/// 최신 릴리스 정보와 현재 버전을 비교해 UI 상태를 결정한다.
///
/// `/releases/latest`는 GitHub가 이미 초안·사전 릴리스를 제외하고 돌려주지만,
/// 응답이 그런 릴리스라면 업데이트로 제안하지 않는다.
pub fn evaluate_latest_release(current_version: &str, release: ReleaseInfo) -> UpdateStatus {
    let Some(current) = parse_version_tag(current_version) else {
        return UpdateStatus::Unavailable;
    };
    if !release.is_installable() {
        return UpdateStatus::UpToDate {
            current,
            latest: current,
        };
    }
    if release.version > current {
        UpdateStatus::Available(Box::new(release))
    } else {
        UpdateStatus::UpToDate {
            current,
            latest: release.version,
        }
    }
}
