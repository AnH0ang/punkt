//! Atomic writes and content hashes.
use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

use anyhow::{Context, Result};
use camino::Utf8Path;

use crate::config::Mode;

/// Write to a temp file next to the target, then rename over it.
pub fn write_atomic(path: &Utf8Path, bytes: &[u8], Mode(mode): Mode) -> Result<()> {
    let dir = path.parent().context("a file has a parent")?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    file.persist(path)?;
    Ok(())
}

pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    blake3::hash(bytes.as_ref()).to_hex().to_string()
}
