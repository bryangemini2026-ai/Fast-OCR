//! Production policy. Editable files and feedback cannot grant authority.
use super::{Kind, RuleConfig, RuleEngine, RuleError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::Path,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

const BASELINE: &str = include_str!("../../../config/gauge_rules.yaml");
static POLICY: LazyLock<Option<RuleEngine>> =
    LazyLock::new(|| RuleEngine::from_yaml_str(BASELINE).ok());

/// Limit protected gauges to the corresponding table in the shipped, compiled YAML.
/// Applies even to manual overrides and subsequently approved site rules.
pub fn gauge_allowed(kind: Kind, boxed: bool, explicit: bool, gauge: &str) -> bool {
    if gauge.trim().is_empty() {
        return false;
    }
    if gauge.trim() == "3차원" {
        return true;
    }
    if !boxed && !explicit && !matches!(kind, Kind::Thread | Kind::GdtFrame) {
        return true;
    }
    let Some(policy) = POLICY.as_ref() else {
        return false;
    };
    if let Some(rule) = policy.kind_rules.iter().find(|r| r.kind == kind) {
        return rule.gauge == gauge.trim();
    }
    let table = if boxed {
        &policy.boxed_tolerance_rules
    } else {
        &policy.explicit_tolerance_rules
    };
    table.iter().any(|r| r.gauge == gauge.trim())
}

/// Restrict automatic gauge assignment: `"줄자"` is only permitted automatically on
/// untoleranced, non-boxed Length/Diameter dimensions when tolerance is `>= 2.0` (or
/// an explicit `large_nominal_mm` rule without an applied tolerance half-width).
pub fn auto_gauge_allowed(
    kind: Kind,
    boxed: bool,
    explicit: bool,
    applied_tolerance_plus_minus: Option<f64>,
    gauge: &str,
) -> bool {
    let trimmed = gauge.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "3차원" {
        return true;
    }
    if trimmed == "줄자" {
        if boxed || explicit || !matches!(kind, Kind::Length | Kind::Diameter) {
            return false;
        }
        return !applied_tolerance_plus_minus.is_some_and(|hw| hw + 1e-9 < 2.0);
    }
    gauge_allowed(kind, boxed, explicit, trimmed)
}

/// Operator manual gauge override policy: `"3차원"` and `"줄자"` are freely selectable
/// on any dimension; other gauges follow the shipped protected-dimension policy.
pub fn manual_gauge_allowed(kind: Kind, boxed: bool, explicit: bool, gauge: &str) -> bool {
    let trimmed = gauge.trim();
    if trimmed.is_empty() {
        return false;
    }
    if matches!(trimmed, "3차원" | "줄자") {
        return true;
    }
    gauge_allowed(kind, boxed, explicit, trimmed)
}

fn digest(yaml: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(yaml.replace("\r\n", "\n").as_bytes())
    )
}

#[derive(Serialize, Deserialize)]
struct Approval {
    reviewer: String,
    reason: String,
    unix_ms: u64,
    previous: String,
    approved: String,
}

fn approved(
    yaml: &str,
    lookup: impl FnOnce(&str) -> Option<Approval>,
) -> Result<RuleEngine, RuleError> {
    let engine = RuleEngine::from_yaml_str(yaml)?;
    let hash = digest(yaml);
    if hash == digest(BASELINE)
        || lookup(&hash).is_some_and(|a| {
            a.approved == hash && !a.reviewer.trim().is_empty() && !a.reason.trim().is_empty()
        })
    {
        Ok(engine)
    } else {
        Err(RuleError::Quality(
            "미승인 규칙입니다. 이 PC에서 품질 담당자가 검토하고 승인해야 합니다.".into(),
        ))
    }
}

impl RuleEngine {
    /// Validate and check approval on the same bytes that will drive recognition.
    pub fn from_approved_file(path: impl AsRef<Path>) -> Result<Self, RuleError> {
        approved(&Self::read_yaml(path.as_ref())?, platform::lookup)
    }
}

pub fn reviewer() -> Result<String, RuleError> {
    platform::reviewer().ok_or_else(|| {
        RuleError::Quality(
            "Windows 로컬 FastOCR-Quality 그룹의 품질 담당자만 승인할 수 있습니다.".into(),
        )
    })
}

/// The original text is retained for change review and a stale-file check.
pub fn review_text(path: &Path) -> Result<String, RuleError> {
    RuleEngine::read_yaml(path)
}

pub fn approve_rules(
    path: &Path,
    previous: &str,
    draft: &RuleConfig,
    reason: &str,
) -> Result<(), RuleError> {
    commit(path, previous, draft, reason, reviewer()?, platform::record)
}

fn commit(
    path: &Path,
    previous: &str,
    draft: &RuleConfig,
    reason: &str,
    reviewer: String,
    record: impl FnOnce(&Approval) -> Result<(), RuleError>,
) -> Result<(), RuleError> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 256 || reason.chars().any(char::is_control) {
        return Err(RuleError::Quality(
            "승인 사유를 한 줄로 입력하세요 (1~256자).".into(),
        ));
    }
    let yaml = draft.to_yaml_string()?;
    if yaml.len() as u64 > super::MAX_YAML_BYTES
        || RuleEngine::from_yaml_str(&yaml)?.to_config()
            != RuleEngine::from_config(draft)?.to_config()
    {
        return Err(RuleError::Quality(
            "저장할 규칙이 검토한 내용과 다릅니다.".into(),
        ));
    }
    let approval = Approval {
        reviewer,
        reason: reason.into(),
        previous: digest(previous),
        approved: digest(&yaml),
        unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    };
    let staging = path.with_extension("yaml.approving");
    let mut f = fs::File::create_new(&staging)?;
    let result = (|| {
        f.write_all(yaml.as_bytes())?;
        f.sync_all()?;
        drop(f);
        if RuleEngine::read_yaml(path)? != previous {
            return Err(RuleError::Quality(
                "검토 중 파일이 변경되었습니다. 다시 불러오세요.".into(),
            ));
        }
        // Approval is for this exact content. Publication only happens after durable authorization.
        record(&approval)?;
        fs::rename(&staging, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub(super) fn reviewer() -> Option<String> {
        None
    }
    pub(super) fn lookup(_: &str) -> Option<Approval> {
        None
    }
    pub(super) fn record(_: &Approval) -> Result<(), RuleError> {
        Err(RuleError::Quality("Windows 전용 승인 기능입니다.".into()))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows::{
        Win32::{
            Security::{
                CheckTokenMembership, LookupAccountNameW, PSID, SECURITY_MAX_SID_SIZE,
                SID_NAME_USE, SidTypeAlias,
            },
            System::{
                Registry::{
                    HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
                },
                WindowsProgramming::{GetComputerNameW, GetUserNameW},
            },
        },
        core::{BOOL, HSTRING, PCWSTR, PWSTR, w},
    };

    const KEY: PCWSTR = w!("SOFTWARE\\FastOCR\\Quality");

    pub(super) fn reviewer() -> Option<String> {
        let mut name = [0u16; 257];
        let mut n = name.len() as u32;
        // SAFETY: all buffer sizes below are passed in UTF-16 units, except the aligned SID (bytes).
        unsafe {
            GetComputerNameW(Some(PWSTR(name.as_mut_ptr())), &mut n).ok()?;
            let pc = String::from_utf16(&name[..n as usize]).ok()?;
            let account = HSTRING::from(format!(r"{pc}\FastOCR-Quality"));
            let mut domain = [0u16; 257];
            let mut len = domain.len() as u32;
            let mut sid_bytes = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
            let sid = PSID(sid_bytes.as_mut_ptr().cast());
            let mut bytes = SECURITY_MAX_SID_SIZE;
            let mut ty = SID_NAME_USE::default();
            LookupAccountNameW(
                PCWSTR::null(),
                &account,
                Some(sid),
                &mut bytes,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut len,
                &mut ty,
            )
            .ok()?;
            let mut member = BOOL::default();
            CheckTokenMembership(None, sid, &mut member).ok()?;
            if ty != SidTypeAlias
                || !member.as_bool()
                || !String::from_utf16(&domain[..len as usize])
                    .ok()?
                    .trim_end_matches('\0')
                    .eq_ignore_ascii_case(&pc)
            {
                return None;
            }
            n = name.len() as u32;
            GetUserNameW(Some(PWSTR(name.as_mut_ptr())), &mut n).ok()?;
            String::from_utf16(&name[..n.saturating_sub(1) as usize])
                .ok()
                .filter(|s| !s.is_empty())
        }
    }

    pub(super) fn lookup(hash: &str) -> Option<Approval> {
        let mut buf = [0u16; 4096];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: bounded output buffer; require a UTF-16 REG_SZ value with a terminator.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                KEY,
                &HSTRING::from(hash),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
        }
        let end = buf.iter().position(|&c| c == 0)?;
        serde_json::from_str(&String::from_utf16(&buf[..end]).ok()?).ok()
    }

    pub(super) fn record(a: &Approval) -> Result<(), RuleError> {
        let json = serde_json::to_string(a).map_err(|e| RuleError::Quality(e.to_string()))?;
        let value: Vec<u16> = json.encode_utf16().chain([0]).collect();
        // SAFETY: the NUL-terminated data and name live through this synchronous write.
        unsafe {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                KEY,
                &HSTRING::from(&a.approved),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                (value.len() * 2) as u32,
            )
            .ok()
            .map_err(|e| {
                RuleError::Quality(format!(
                    "PC 승인 기록 저장 실패. 품질 그룹의 레지스트리 권한을 확인하세요. {e}"
                ))
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unapproved_yaml_and_receipt_for_another_revision_are_rejected() {
        let modified = BASELINE.replace("default_plus_minus: 0.5", "default_plus_minus: 0.7");
        assert!(approved(BASELINE, |_| None).is_ok());
        assert!(approved(&modified, |_| None).is_err());
        assert!(
            approved(&modified, |_| Some(Approval {
                reviewer: "QA".into(),
                reason: "test".into(),
                unix_ms: 1,
                previous: digest(BASELINE),
                approved: digest(BASELINE)
            }))
            .is_err()
        );
    }

    #[test]
    fn only_reviewed_content_with_recorded_reason_is_published() {
        let path = std::env::temp_dir().join(format!("fastocr-qa-{}.yaml", std::process::id()));
        fs::write(&path, BASELINE).unwrap();
        let mut cfg = RuleEngine::from_yaml_str(BASELINE).unwrap().to_config();
        cfg.general_tolerance.default_plus_minus = 0.7;
        let actor = "QA";
        assert!(commit(&path, BASELINE, &cfg, " ", actor.into(), |_| panic!()).is_err());
        assert!(commit(&path, "stale", &cfg, "review", actor.into(), |_| panic!()).is_err());
        assert!(
            commit(&path, BASELINE, &cfg, "review", actor.into(), |_| Err(
                RuleError::Quality("denied".into())
            ))
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), BASELINE);
        let mut receipt = None;
        commit(&path, BASELINE, &cfg, "review", actor.into(), |a| {
            receipt = Some(serde_json::to_string(a).unwrap());
            Ok(())
        })
        .unwrap();
        let yaml = fs::read_to_string(&path).unwrap();
        let a: Approval = serde_json::from_str(&receipt.unwrap()).unwrap();
        assert_eq!(a.previous, digest(BASELINE));
        assert_eq!(a.reviewer, actor);
        assert_eq!(a.reason, "review");
        assert_eq!(approved(&yaml, |_| Some(a)).unwrap().to_config(), cfg);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn operating_system_gate_rejects_unprivileged_writes() {
        if reviewer().is_ok() {
            return;
        }
        let cfg = RuleEngine::from_yaml_str(BASELINE).unwrap().to_config();
        assert!(matches!(
            approve_rules(Path::new("missing.yaml"), BASELINE, &cfg, "review"),
            Err(RuleError::Quality(_))
        ));
    }
}
