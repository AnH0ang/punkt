//! Home, repo and state locations.
use anyhow::Result;
use camino::Utf8PathBuf;
use etcetera::base_strategy::{BaseStrategy, Xdg};

/// The state directory, relative to the repo.
pub const STATE: &str = "punkt/state";

/// What the installer script writes for `punkt self update`, relative to
/// the repo. It names this machine's install, so it is not for git.
pub const RECEIPT: &str = "punkt/punkt-receipt.json";

#[derive(Debug, Clone)]
pub struct Dirs {
    pub home: Utf8PathBuf,
    pub repo: Utf8PathBuf,
    pub state: Utf8PathBuf,
}

impl Dirs {
    /// The repo is the XDG config directory, on macOS too. State lives
    /// inside it, in a directory git ignores.
    pub fn locate() -> Result<Self> {
        let xdg = Xdg::new()?;
        // Rebuilt from its components, which drops etcetera's trailing slash.
        let utf8 = |path: std::path::PathBuf| {
            Utf8PathBuf::from_path_buf(path)
                .map(|path| path.components().collect::<Utf8PathBuf>())
                .map_err(|p| anyhow::anyhow!("non-UTF-8 path {}", p.display()))
        };
        let repo = utf8(xdg.config_dir())?;
        Ok(Self {
            home: utf8(xdg.home_dir().to_path_buf())?,
            state: repo.join(STATE),
            repo,
        })
    }

    pub fn state_file(&self) -> Utf8PathBuf {
        self.state.join("state.json")
    }

    pub fn config_file(&self) -> Utf8PathBuf {
        self.repo.join("punkt/config.yaml")
    }

    pub fn local_file(&self) -> Utf8PathBuf {
        self.repo.join("punkt/local.yaml")
    }

    /// `~/` is home, anything relative is in the repo.
    pub fn anchor(&self, path: &str) -> Utf8PathBuf {
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None if path == "~" => self.home.clone(),
            None => self.repo.join(path),
        }
    }
}
