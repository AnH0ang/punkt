//! What punkt remembers between runs. Deleting the file loses nothing.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};

use crate::config::Mode;
use crate::files::write_atomic;

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Hook name -> fingerprint of its last successful run.
    pub hooks: BTreeMap<String, String>,
    /// Rendered output -> hash of what punkt wrote there.
    pub outputs: BTreeMap<Utf8PathBuf, String>,
    /// Copy target -> hash of what punkt wrote there.
    pub copies: BTreeMap<Utf8PathBuf, String>,
    /// Symlinks punkt created.
    pub links: BTreeSet<Utf8PathBuf>,
    /// Decrypted output -> both sides as punkt last saw them.
    pub secrets: BTreeMap<Utf8PathBuf, Sealed>,
    /// The key's public half, kept from the last unlock. Not secret.
    pub public_key: Option<String>,
}

/// Hashes of an encrypted file and of its plaintext, taken together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub cipher: String,
    pub plain: String,
}

impl State {
    /// A missing file is an empty state.
    pub fn load(path: &Utf8Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("parsing {path}")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {path}")),
        }
    }

    /// Writes only what changed, so a run that did nothing touches nothing.
    pub fn save(&self, path: &Utf8Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)? + "\n";
        match std::fs::read_to_string(path) {
            Ok(on_disk) if on_disk == text => return Ok(()),
            Err(_) if *self == Self::default() => return Ok(()),
            _ => {}
        }
        write_atomic(path, text.as_bytes(), Mode(0o600))
    }

    /// Stop tracking a path, whatever kind it was.
    pub fn forget(&mut self, path: &Utf8Path) {
        self.outputs.remove(path);
        self.copies.remove(path);
        self.links.remove(path);
        self.secrets.remove(path);
    }
}
