use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use fastocr_update::{
    ApplyOptions, MANIFEST_FILE, UpdateError, apply_offline_bundle, parse_manifest, sha256_file,
    verify_bundle,
};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fresh_temp_dir(label: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("fastocr-update-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_sample_bundle(bundle_dir: &Path) {
    fs::create_dir_all(bundle_dir.join("config")).unwrap();
    fs::write(bundle_dir.join("fastocr.exe"), b"binary-v2").unwrap();
    fs::write(bundle_dir.join("README.md"), b"# Fast-OCR v0.1.0\n").unwrap();
    fs::write(
        bundle_dir.join("config/gauge_rules.yaml"),
        b"version: 1\n# default template\n",
    )
    .unwrap();

    let files = ["README.md", "config/gauge_rules.yaml", "fastocr.exe"];
    let mut manifest = String::new();
    for rel in files {
        let hash = sha256_file(&bundle_dir.join(rel)).unwrap();
        manifest.push_str(&format!("{hash}  {rel}\n"));
    }
    fs::write(bundle_dir.join(MANIFEST_FILE), manifest).unwrap();
}

#[test]
fn verifies_and_applies_valid_bundle_and_preserves_custom_yaml() {
    let dir = fresh_temp_dir("apply");
    let bundle = dir.join("bundle");
    let target = dir.join("install");
    write_sample_bundle(&bundle);

    let verified = verify_bundle(&bundle).unwrap();
    assert_eq!(verified.entries.len(), 3);

    // Fresh install writes everything including default gauge_rules.yaml.
    let first = apply_offline_bundle(&bundle, &target, &ApplyOptions::default()).unwrap();
    assert_eq!(first.updated_files.len(), 3);
    assert!(first.preserved_configs.is_empty());
    assert_eq!(fs::read(target.join("fastocr.exe")).unwrap(), b"binary-v2");

    // Customize factory YAML and re-apply: preserves YAML and writes .new template.
    fs::write(
        target.join("config/gauge_rules.yaml"),
        b"version: 1\n# CUSTOM FACTORY RULES\n",
    )
    .unwrap();
    let second = apply_offline_bundle(&bundle, &target, &ApplyOptions::default()).unwrap();
    assert_eq!(second.preserved_configs, vec!["config/gauge_rules.yaml"]);
    assert!(target.join("config/gauge_rules.yaml.new").exists());
    let preserved = fs::read_to_string(target.join("config/gauge_rules.yaml")).unwrap();
    assert!(preserved.contains("CUSTOM FACTORY RULES"));

    // Explicit overwrite_config = true replaces the YAML.
    let third = apply_offline_bundle(
        &bundle,
        &target,
        &ApplyOptions {
            overwrite_config: true,
        },
    )
    .unwrap();
    assert!(third.preserved_configs.is_empty());
    let replaced = fs::read_to_string(target.join("config/gauge_rules.yaml")).unwrap();
    assert!(replaced.contains("default template"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tampered_and_unlisted_bundles_fail_without_touching_target() {
    let dir = fresh_temp_dir("tamper");
    let bundle = dir.join("bundle");
    let target = dir.join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("fastocr.exe"), b"existing-v1").unwrap();
    write_sample_bundle(&bundle);

    // Flip 1 byte in payload -> ChecksumMismatch, existing install untouched.
    fs::write(bundle.join("fastocr.exe"), b"binary-vX").unwrap();
    let err = apply_offline_bundle(&bundle, &target, &ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, UpdateError::ChecksumMismatch { .. }));
    assert_eq!(
        fs::read(target.join("fastocr.exe")).unwrap(),
        b"existing-v1"
    );

    // Restore valid file and add unlisted extra DLL -> UnlistedBundleFile.
    write_sample_bundle(&bundle);
    fs::write(bundle.join("evil.dll"), b"unlisted").unwrap();
    let err = verify_bundle(&bundle).unwrap_err();
    assert!(matches!(err, UpdateError::UnlistedBundleFile(ref p) if p == "evil.dll"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_unsafe_and_malformed_manifests() {
    let hash = "a".repeat(64);
    assert!(matches!(
        parse_manifest(""),
        Err(UpdateError::EmptyManifest)
    ));
    assert!(matches!(
        parse_manifest(&format!("{hash}  ../escape.txt")),
        Err(UpdateError::UnsafePath(_))
    ));
    assert!(matches!(
        parse_manifest(&format!("{hash}  C:/Windows/win.ini")),
        Err(UpdateError::UnsafePath(_))
    ));
    assert!(matches!(
        parse_manifest(&format!("{hash}  SHA256SUMS.txt")),
        Err(UpdateError::UnsafePath(_))
    ));
    assert!(matches!(
        parse_manifest(&format!("{hash}  a.txt\n{hash}  a.txt")),
        Err(UpdateError::DuplicateEntry(_))
    ));
    assert!(matches!(
        parse_manifest("not-a-hash  a.txt"),
        Err(UpdateError::InvalidManifestLine { line: 1 })
    ));
}

#[cfg(feature = "online-update")]
#[test]
fn online_update_feature_validates_https_only() {
    use fastocr_update::online::{check_online_update, validate_https_url};

    let req = validate_https_url("https://example.invalid/fastocr/SHA256SUMS.txt").unwrap();
    assert!(matches!(
        check_online_update(&req),
        Err(UpdateError::OnlineTransferNotConfigured)
    ));
    assert!(matches!(
        validate_https_url("http://example.invalid/SHA256SUMS.txt"),
        Err(UpdateError::InvalidOnlineUrl(_))
    ));
    assert!(matches!(
        validate_https_url("file:///C:/temp/SHA256SUMS.txt"),
        Err(UpdateError::InvalidOnlineUrl(_))
    ));
}

#[test]
fn portable_install_updates_fast_ocr_exe_in_place_and_cleans_stale_backups() {
    let dir = fresh_temp_dir("portable");
    let bundle = dir.join("bundle");
    let target = dir.join("portable");
    fs::create_dir_all(bundle.join("config")).unwrap();
    fs::create_dir_all(target.join("config")).unwrap();

    fs::write(bundle.join("fastocr.exe"), b"cli-new").unwrap();
    fs::write(bundle.join("fastocr-gui.exe"), b"gui-new").unwrap();
    fs::write(
        bundle.join("config/gauge_rules.yaml"),
        b"version: 1\n# new template\n",
    )
    .unwrap();
    let files = ["config/gauge_rules.yaml", "fastocr-gui.exe", "fastocr.exe"];
    let mut manifest = String::new();
    for rel in files {
        let hash = sha256_file(&bundle.join(rel)).unwrap();
        manifest.push_str(&format!("{hash}  {rel}\n"));
    }
    fs::write(bundle.join(MANIFEST_FILE), manifest).unwrap();

    // MetroMark-AI.exe portable layout replaces executable in-place and removes stale backups.
    fs::write(target.join("MetroMark-AI.exe"), b"gui-old").unwrap();
    fs::write(target.join("fastocr.exe"), b"cli-old").unwrap();
    fs::write(
        target.join("config/gauge_rules.yaml"),
        b"version: 1\n# site rules\n",
    )
    .unwrap();
    let stale = target.join(".fastocr-update-backup-999999-0");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("0.bak"), b"stale").unwrap();

    let report = apply_offline_bundle(&bundle, &target, &ApplyOptions::default()).unwrap();
    assert_eq!(
        fs::read(target.join("MetroMark-AI.exe")).unwrap(),
        b"gui-new"
    );
    assert_eq!(fs::read(target.join("fastocr.exe")).unwrap(), b"cli-new");
    assert!(!target.join("fastocr-gui.exe").exists());
    assert!(!stale.exists());
    assert!(report.updated_files.iter().any(|p| p == "MetroMark-AI.exe"));
    assert_eq!(report.preserved_configs, vec!["config/gauge_rules.yaml"]);
    assert!(
        fs::read_to_string(target.join("config/gauge_rules.yaml"))
            .unwrap()
            .contains("# site rules")
    );
    assert!(target.join("config/gauge_rules.yaml.new").exists());

    // Legacy Fast-OCR.exe portable installs remain upgradable too.
    let legacy = dir.join("legacy_portable");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("Fast-OCR.exe"), b"gui-legacy").unwrap();
    let legacy_report = apply_offline_bundle(&bundle, &legacy, &ApplyOptions::default()).unwrap();
    assert_eq!(fs::read(legacy.join("Fast-OCR.exe")).unwrap(), b"gui-new");
    assert!(
        legacy_report
            .updated_files
            .iter()
            .any(|p| p == "Fast-OCR.exe")
    );

    let _ = fs::remove_dir_all(&dir);
}
