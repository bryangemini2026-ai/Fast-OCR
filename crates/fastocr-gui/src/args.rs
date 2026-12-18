//! Command-line argument parsing for the desktop review GUI.
use std::{ffi::OsString, path::PathBuf};

use anyhow::{Result, bail};

const DEFAULT_RULES_PATH: &str = "config/gauge_rules.yaml";
const DEFAULT_ASSETS_DIR: &str = "local-assets";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiArgs {
    pub open_path: Option<PathBuf>,
    pub rules_path: PathBuf,
    pub assets_dir: PathBuf,
    pub font_path: Option<PathBuf>,
    pub show_help: bool,
}

pub fn usage_text() -> &'static str {
    "\
Fast-OCR GUI — 도면 치수 및 계측기 확인/수정 데스크톱 도구 (자동 판정은 참고용)

사용법:
  fastocr-gui [옵션]

옵션:
  --open <PATH>     시작 시 열 .tif/.tiff 또는 results.json 경로
  --rules <YAML>    계측기 규칙 YAML 경로 (기본값: config/gauge_rules.yaml)
  --assets <DIR>    오프라인 OCR 모델/사전/DLL 디렉터리 (기본값: local-assets)
  --font <TTF>      한글 UI·오버레이용 TrueType 폰트 (기본값: 시스템 malgun.ttf)
  -h, --help        도움말 출력"
}

pub fn parse_gui_args<I, S>(args: I) -> Result<GuiArgs>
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
    let mut show_help = false;

    while let Some(arg) = iter.next() {
        let flag = arg.to_string_lossy().into_owned();
        match flag.as_str() {
            "-h" | "--help" => {
                show_help = true;
            }
            "--open" => {
                if open_path.is_some() {
                    bail!("--open 옵션은 한 번만 지정할 수 있습니다.");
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
            other => bail!("알 수 없는 옵션 '{other}'. `fastocr-gui --help`를 확인하세요."),
        }
    }

    Ok(GuiArgs {
        open_path,
        rules_path: rules_path.unwrap_or_else(|| PathBuf::from(DEFAULT_RULES_PATH)),
        assets_dir: assets_dir.unwrap_or_else(|| PathBuf::from(DEFAULT_ASSETS_DIR)),
        font_path,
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
