//! Command-line argument parsing and portable default discovery for the desktop GUI.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

const DEFAULT_RULES_PATH: &str = "config/gauge_rules.yaml";
const DEFAULT_ASSETS_DIR: &str = "local-assets";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiArgs {
    pub open_path: Option<PathBuf>,
    pub rules_path: PathBuf,
    pub assets_dir: PathBuf,
    pub font_path: Option<PathBuf>,
    pub log_dir: Option<PathBuf>,
    pub show_help: bool,
}

pub fn usage_text() -> &'static str {
    "\
MetroMark AI GUI — 도면 치수 및 계측기 확인/수정 데스크톱 도구 (자동 판정은 참고용)

사용법:
  MetroMark-AI [도면파일 또는 results.json] [옵션]

옵션:
  --open <PATH>     시작 시 열 도면(TIFF/PDF/이미지) 또는 results.json 경로
  --rules <YAML>    계측기 규칙 YAML 경로 (기본값: 실행파일 옆 config/gauge_rules.yaml)
  --assets <DIR>    오프라인 OCR 모델/사전/DLL 디렉터리 (기본값: assets 또는 local-assets)
  --font <TTF>      한글 UI·오버레이용 TrueType 폰트 (기본값: 시스템 malgun.ttf)
  --logs <DIR>      진단 로그 저장 폴더 (기본값: 실행파일 옆 logs)
  -h, --help        도움말 출력"
}

/// Resolve portable config and assets paths relative to the executable folder when present.
pub fn resolve_portable_defaults(exe_dir: Option<&Path>) -> (PathBuf, PathBuf) {
    let rules_path = exe_dir
        .map(|d| d.join(DEFAULT_RULES_PATH))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_RULES_PATH));

    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("assets"));
        candidates.push(dir.join(DEFAULT_ASSETS_DIR));
    }
    candidates.push(PathBuf::from(DEFAULT_ASSETS_DIR));
    candidates.push(PathBuf::from("assets"));

    let assets_dir = candidates
        .into_iter()
        .find(|p| p.is_dir())
        .unwrap_or_else(|| match exe_dir {
            Some(dir) => dir.join("assets"),
            None => PathBuf::from(DEFAULT_ASSETS_DIR),
        });

    (rules_path, assets_dir)
}

pub fn parse_gui_args<I, S>(args: I) -> Result<GuiArgs>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    parse_gui_args_with_exe_dir(args, None)
}

pub fn parse_gui_args_with_exe_dir<I, S>(args: I, exe_dir: Option<&Path>) -> Result<GuiArgs>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let _program = iter.next();

    let mut open_path: Option<PathBuf> = None;
    let mut rules_path: Option<PathBuf> = None;
    let mut assets_dir: Option<PathBuf> = None;
    let mut font_path: Option<PathBuf> = None;
    let mut log_dir: Option<PathBuf> = None;
    let mut show_help = false;

    while let Some(arg) = iter.next() {
        let flag = arg.to_string_lossy().into_owned();
        match flag.as_str() {
            "-h" | "--help" => {
                show_help = true;
            }
            "--open" => {
                if open_path.is_some() {
                    bail!("--open 또는 입력 파일 경로는 하나만 지정할 수 있습니다.");
                }
                open_path = Some(PathBuf::from(next_value(&mut iter, "--open")?));
            }
            "--rules" => {
                if rules_path.is_some() {
                    bail!("--rules 옵션은 한 번만 지정할 수 있습니다.");
                }
                rules_path = Some(PathBuf::from(next_value(&mut iter, "--rules")?));
            }
            "--assets" => {
                if assets_dir.is_some() {
                    bail!("--assets 옵션은 한 번만 지정할 수 있습니다.");
                }
                assets_dir = Some(PathBuf::from(next_value(&mut iter, "--assets")?));
            }
            "--font" => {
                if font_path.is_some() {
                    bail!("--font 옵션은 한 번만 지정할 수 있습니다.");
                }
                font_path = Some(PathBuf::from(next_value(&mut iter, "--font")?));
            }
            "--logs" => {
                if log_dir.is_some() {
                    bail!("--logs 옵션은 한 번만 지정할 수 있습니다.");
                }
                log_dir = Some(PathBuf::from(next_value(&mut iter, "--logs")?));
            }
            other if !other.starts_with('-') => {
                if open_path.is_some() {
                    bail!("열 파일 경로는 하나만 지정할 수 있습니다: '{other}'");
                }
                open_path = Some(PathBuf::from(arg));
            }
            other => bail!("알 수 없는 옵션 '{other}'. `MetroMark-AI --help`를 확인하세요."),
        }
    }

    let (default_rules, default_assets) = resolve_portable_defaults(exe_dir);

    Ok(GuiArgs {
        open_path,
        rules_path: rules_path.unwrap_or(default_rules),
        assets_dir: assets_dir.unwrap_or(default_assets),
        font_path,
        log_dir,
        show_help,
    })
}

fn next_value(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString> {
    let Some(val) = iter.next() else {
        bail!("{flag} 다음에 값이 필요합니다.");
    };
    if val.is_empty() {
        bail!("{flag} 값이 비어 있습니다.");
    }
    Ok(val)
}
