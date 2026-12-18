//! Runtime TrueType font loading without embedding or committing font binaries.
use std::{
    env,
    fs::File,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use ab_glyph::FontVec;

use crate::RenderError;

const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

pub fn system_malgun_path() -> PathBuf {
    match env::var_os("WINDIR") {
        Some(windir) if !windir.is_empty() => {
            PathBuf::from(windir).join("Fonts").join("malgun.ttf")
        }
        _ => PathBuf::from(r"C:\Windows\Fonts\malgun.ttf"),
    }
}

pub fn read_font_bytes(path: impl AsRef<Path>) -> Result<Vec<u8>, RenderError> {
    let path = path.as_ref();
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(RenderError::FontNotFound(path.to_path_buf()));
        }
        Err(err) => return Err(err.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err(RenderError::FontTooLarge(MAX_FONT_BYTES));
    }
    Ok(bytes)
}

pub fn read_system_malgun_bytes() -> Result<Vec<u8>, RenderError> {
    read_font_bytes(system_malgun_path())
}

/// Loaded TrueType face ready for overlay badge rasterization.
#[derive(Clone)]
pub struct FontFace {
    font: Arc<FontVec>,
}

impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontFace").finish_non_exhaustive()
    }
}

impl FontFace {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, RenderError> {
        let font = FontVec::try_from_vec(bytes).map_err(|_| RenderError::InvalidFont)?;
        Ok(Self {
            font: Arc::new(font),
        })
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, RenderError> {
        Self::from_bytes(read_font_bytes(path)?)
    }

    pub fn load_system_malgun() -> Result<Self, RenderError> {
        Self::from_bytes(read_system_malgun_bytes()?)
    }

    pub(crate) fn as_font(&self) -> &FontVec {
        &self.font
    }
}
