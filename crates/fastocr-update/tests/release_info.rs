use fastocr_update::UpdateError;
use fastocr_update::release::{
    ReleaseInfo, SemVer, UpdateStatus, evaluate_latest_release, is_update_available,
    parse_version_tag,
};

const FULL_CHANGELOG_ONLY: &str = r###"{
  "tag_name": "v0.2.23",
  "name": "Fast-OCR v0.2.23",
  "body": "**Full Changelog**: https://github.com/bryangemini2026-ai/Fast-OCR/compare/v0.2.22...v0.2.23",
  "html_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/tag/v0.2.23",
  "published_at": "2026-12-20T06:07:59Z",
  "prerelease": false,
  "draft": false,
  "assets": [
    {"name": "fastocr-v0.2.23-windows-x64.zip", "browser_download_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/download/v0.2.23/fastocr-v0.2.23-windows-x64.zip", "size": 10760874},
    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/download/v0.2.23/SHA256SUMS.txt", "size": 99}
  ]
}"###;

const WITH_RELEASE_NOTES: &str = r###"{
  "tag_name": "v0.2.25",
  "name": "Fast-OCR v0.2.25 업데이트 확인",
  "body": "## What's Changed\r\n* feat: 인앱 업데이트 확인 추가 by @owner in https://github.com/bryangemini2026-ai/Fast-OCR/pull/13\r\n* fix: 버그 수정 by @owner in https://github.com/bryangemini2026-ai/Fast-OCR/pull/14\r\n\r\n\r\n**Full Changelog**: https://github.com/bryangemini2026-ai/Fast-OCR/compare/v0.2.24...v0.2.25\r\n",
  "html_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/tag/v0.2.25",
  "published_at": "2026-12-28T01:02:03Z",
  "prerelease": false,
  "draft": false,
  "assets": [
    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/download/v0.2.25/SHA256SUMS.txt", "size": 99},
    {"name": "fastocr-v0.2.25-windows-x64.zip", "browser_download_url": "https://github.com/bryangemini2026-ai/Fast-OCR/releases/download/v0.2.25/fastocr-v0.2.25-windows-x64.zip", "size": 10800000}
  ]
}"###;

#[test]
fn parses_release_tags_with_optional_prefix_and_suffix() {
    assert_eq!(parse_version_tag("v0.2.23"), Some(SemVer::new(0, 2, 23)));
    assert_eq!(parse_version_tag("0.2.23"), Some(SemVer::new(0, 2, 23)));
    assert_eq!(parse_version_tag(" V1.10.0 "), Some(SemVer::new(1, 10, 0)));
    assert_eq!(
        parse_version_tag("v0.2.24-rc.1"),
        Some(SemVer::new(0, 2, 24))
    );
    assert_eq!(
        parse_version_tag("v0.2.24+build.7"),
        Some(SemVer::new(0, 2, 24))
    );

    assert_eq!(parse_version_tag(""), None);
    assert_eq!(parse_version_tag("v"), None);
    assert_eq!(parse_version_tag("v0.2"), None);
    assert_eq!(parse_version_tag("v0.2.x"), None);
    assert_eq!(parse_version_tag("v0.2.3.4"), None);
    assert_eq!(parse_version_tag("latest"), None);
    assert_eq!(parse_version_tag("v-0.2.3"), None);
}

#[test]
fn compares_versions_numerically_not_lexically() {
    assert!(is_update_available("0.2.24", "v0.2.25"));
    assert!(is_update_available("v0.2.24", "0.3.0"));
    assert!(is_update_available("0.9.9", "v0.10.0"));
    assert!(is_update_available("0.2.24", "v1.0.0"));

    assert!(!is_update_available("0.2.24", "v0.2.24"));
    assert!(!is_update_available("0.2.24", "v0.2.23"));
    assert!(!is_update_available("1.0.0", "v0.99.99"));
    // 파싱 불가 입력은 안전하게 "업데이트 없음"으로 처리한다.
    assert!(!is_update_available("dev", "v0.2.25"));
    assert!(!is_update_available("0.2.24", "not-a-version"));
}

#[test]
fn parses_github_latest_release_json_with_full_changelog_only_body() {
    let release = ReleaseInfo::from_github_json(FULL_CHANGELOG_ONLY).unwrap();
    assert_eq!(release.tag, "v0.2.23");
    assert_eq!(release.version, SemVer::new(0, 2, 23));
    assert_eq!(release.display_title(), "Fast-OCR v0.2.23");
    assert!(release.is_installable());
    assert_eq!(release.published_date().as_deref(), Some("2026-12-20"));
    assert_eq!(release.assets.len(), 2);

    let zip = release.windows_zip_asset().expect("windows zip asset");
    assert_eq!(zip.name, "fastocr-v0.2.23-windows-x64.zip");
    assert_eq!(zip.size, 10760874);
    let sums = release.checksum_asset().expect("SHA256SUMS.txt asset");
    assert_eq!(sums.name, "SHA256SUMS.txt");

    // 본문이 Full Changelog 한 줄뿐이면 노트는 비어 있고 링크만 추출된다.
    let notes = release.release_notes();
    assert!(notes.is_empty);
    assert!(notes.lines.is_empty());
    assert_eq!(
        notes.changelog_url.as_deref(),
        Some("https://github.com/bryangemini2026-ai/Fast-OCR/compare/v0.2.22...v0.2.23")
    );
}

#[test]
fn cleans_markdown_release_notes() {
    let release = ReleaseInfo::from_github_json(WITH_RELEASE_NOTES).unwrap();
    assert_eq!(release.version, SemVer::new(0, 2, 25));
    assert_eq!(release.display_title(), "Fast-OCR v0.2.25 업데이트 확인");
    let notes = release.release_notes();
    assert!(!notes.is_empty);
    assert_eq!(
        notes.lines,
        vec![
            "What's Changed".to_owned(),
            "• feat: 인앱 업데이트 확인 추가 by @owner in https://github.com/bryangemini2026-ai/Fast-OCR/pull/13".to_owned(),
            "• fix: 버그 수정 by @owner in https://github.com/bryangemini2026-ai/Fast-OCR/pull/14".to_owned(),
        ]
    );
    assert_eq!(
        notes.changelog_url.as_deref(),
        Some("https://github.com/bryangemini2026-ai/Fast-OCR/compare/v0.2.24...v0.2.25")
    );
}

#[test]
fn handles_empty_body_and_fallback_title() {
    let json = r#"{
        "tag_name": "v0.3.0",
        "name": null,
        "body": null,
        "published_at": null,
        "prerelease": false,
        "draft": false
    }"#;
    let release = ReleaseInfo::from_github_json(json).unwrap();
    assert_eq!(release.display_title(), "MetroMark AI v0.3.0");
    assert_eq!(
        release.html_url,
        "https://github.com/bryangemini2026-ai/Fast-OCR/releases/tag/v0.3.0"
    );
    assert_eq!(release.published_date(), None);
    let notes = release.release_notes();
    assert!(notes.is_empty);
    assert_eq!(notes.changelog_url, None);
    assert!(release.windows_zip_asset().is_none());
    assert!(release.checksum_asset().is_none());
}

#[test]
fn rejects_malformed_release_metadata() {
    assert!(matches!(
        ReleaseInfo::from_github_json("not json"),
        Err(UpdateError::InvalidReleaseMetadata(_))
    ));
    assert!(matches!(
        ReleaseInfo::from_github_json("[]"),
        Err(UpdateError::InvalidReleaseMetadata(_))
    ));
    assert!(matches!(
        ReleaseInfo::from_github_json(r#"{"name": "no tag"}"#),
        Err(UpdateError::InvalidReleaseMetadata(_))
    ));
    assert!(matches!(
        ReleaseInfo::from_github_json(r#"{"tag_name": "nightly"}"#),
        Err(UpdateError::InvalidReleaseMetadata(_))
    ));
}

#[test]
fn selects_windows_zip_from_assets_even_with_unrelated_zips() {
    let json = r#"{
        "tag_name": "v0.4.0",
        "name": "Fast-OCR v0.4.0",
        "assets": [
            {"name": "fastocr-v0.4.0-linux-x64.zip", "browser_download_url": "https://example.invalid/linux.zip", "size": 1},
            {"name": "fastocr-v0.4.0-windows-x64.zip", "browser_download_url": "https://example.invalid/windows.zip", "size": 2}
        ]
    }"#;
    let release = ReleaseInfo::from_github_json(json).unwrap();
    assert_eq!(
        release.windows_zip_asset().unwrap().download_url,
        "https://example.invalid/windows.zip"
    );
}

#[test]
fn online_zip_asset_prefers_online_bundle_and_falls_back_to_default() {
    let dual_json = r#"{
        "tag_name": "v0.4.0",
        "name": "Fast-OCR v0.4.0",
        "assets": [
            {"name": "fastocr-v0.4.0-windows-x64.zip", "browser_download_url": "https://example.invalid/airgap.zip", "size": 1},
            {"name": "fastocr-v0.4.0-windows-x64-online.zip", "browser_download_url": "https://example.invalid/online.zip", "size": 2}
        ]
    }"#;
    let dual = ReleaseInfo::from_github_json(dual_json).unwrap();
    assert_eq!(
        dual.windows_zip_asset().unwrap().name,
        "fastocr-v0.4.0-windows-x64.zip"
    );
    assert_eq!(
        dual.windows_online_zip_asset().unwrap().name,
        "fastocr-v0.4.0-windows-x64-online.zip"
    );

    let legacy_json = r#"{
        "tag_name": "v0.2.32",
        "name": "Fast-OCR v0.2.32",
        "assets": [
            {"name": "fastocr-v0.2.32-windows-x64.zip", "browser_download_url": "https://example.invalid/legacy.zip", "size": 1}
        ]
    }"#;
    let legacy = ReleaseInfo::from_github_json(legacy_json).unwrap();
    assert_eq!(
        legacy.windows_online_zip_asset().unwrap().name,
        "fastocr-v0.2.32-windows-x64.zip"
    );

    let rebranded_json = r#"{
        "tag_name": "v0.2.34",
        "name": "MetroMark AI v0.2.34",
        "assets": [
            {"name": "metromark-ai-v0.2.34-windows-x64.zip", "browser_download_url": "https://example.invalid/mm.zip", "size": 1},
            {"name": "metromark-ai-v0.2.34-windows-x64-online.zip", "browser_download_url": "https://example.invalid/mm-online.zip", "size": 2}
        ]
    }"#;
    let rebranded = ReleaseInfo::from_github_json(rebranded_json).unwrap();
    assert_eq!(
        rebranded.windows_zip_asset().unwrap().name,
        "metromark-ai-v0.2.34-windows-x64.zip"
    );
    assert_eq!(
        rebranded.windows_online_zip_asset().unwrap().name,
        "metromark-ai-v0.2.34-windows-x64-online.zip"
    );
}

#[test]
fn evaluates_update_status_against_current_version() {
    let newer = ReleaseInfo::from_github_json(WITH_RELEASE_NOTES).unwrap();
    let status = evaluate_latest_release("0.2.24", newer.clone());
    assert!(status.is_available());
    assert_eq!(status.available_release().unwrap().tag, "v0.2.25");

    let same = evaluate_latest_release("0.2.25", newer.clone());
    assert_eq!(
        same,
        UpdateStatus::UpToDate {
            current: SemVer::new(0, 2, 25),
            latest: SemVer::new(0, 2, 25),
        }
    );

    let older_current_is_newer = evaluate_latest_release("0.2.26", newer.clone());
    assert_eq!(
        older_current_is_newer,
        UpdateStatus::UpToDate {
            current: SemVer::new(0, 2, 26),
            latest: SemVer::new(0, 2, 25),
        }
    );

    let mut prerelease = newer.clone();
    prerelease.prerelease = true;
    let prerelease_status = evaluate_latest_release("0.2.24", prerelease);
    assert!(!prerelease_status.is_available());

    let mut draft = newer;
    draft.draft = true;
    assert!(!evaluate_latest_release("0.2.24", draft).is_available());

    assert_eq!(
        evaluate_latest_release(
            "unknown",
            ReleaseInfo::from_github_json(FULL_CHANGELOG_ONLY).unwrap()
        ),
        UpdateStatus::Unavailable
    );
    assert_eq!(UpdateStatus::default(), UpdateStatus::Disabled);
    assert!(UpdateStatus::Disabled.available_release().is_none());
}

#[test]
fn published_date_validation() {
    let mut release = ReleaseInfo::from_github_json(FULL_CHANGELOG_ONLY).unwrap();
    release.published_at = "2026-12-20".to_owned();
    assert_eq!(release.published_date().as_deref(), Some("2026-12-20"));
    release.published_at = "2026-12-20 06:07:59".to_owned();
    assert_eq!(release.published_date().as_deref(), Some("2026-12-20"));
    release.published_at = "2026/12/20".to_owned();
    assert_eq!(release.published_date(), None);
    release.published_at = "2026-12-2".to_owned();
    assert_eq!(release.published_date(), None);
}
