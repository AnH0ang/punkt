//! Everything punkt asks of git, through gitoxide.
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use gix::bstr::{BStr, ByteSlice};
use gix::remote::Direction;
use gix::worktree::stack::state::ignore::Source;

pub struct Repo {
    git: gix::Repository,
    index: gix::worktree::Index,
}

impl Repo {
    pub fn open(root: &Utf8Path) -> Result<Self> {
        let git = gix::open(root).with_context(|| format!("{root} is not a git work tree"))?;
        let index = git.index_or_empty()?;
        Ok(Self { git, index })
    }

    /// What `git ls-files` prints.
    pub fn tracked(&self) -> impl Iterator<Item = &Utf8Path> {
        self.index
            .entries()
            .iter()
            .filter_map(|entry| entry.path(&self.index).to_str().ok())
            .map(Utf8Path::new)
    }

    pub fn is_tracked(&self, path: &Utf8Path) -> bool {
        self.index.entry_by_path(BStr::new(path.as_str())).is_some()
    }

    /// Whether `path` is a tracked file, or a directory that holds one.
    pub fn holds(&self, path: &Utf8Path) -> bool {
        self.is_tracked(path) || self.tracked().any(|file| file.starts_with(path))
    }

    /// What `git check-ignore` answers.
    pub fn is_ignored(&self, path: &Utf8Path) -> Result<bool> {
        let mut excludes =
            self.git
                .excludes(&self.index, None, Source::WorktreeThenIdMappingIfNotSkipped)?;
        Ok(excludes.at_path(path.as_str(), None)?.is_excluded())
    }

    /// What `git remote get-url origin` prints.
    pub fn origin_url(&self) -> Option<String> {
        let remote = self.git.find_default_remote(Direction::Fetch)?.ok()?;
        Some(remote.url(Direction::Fetch)?.to_bstring().to_string())
    }

    pub fn hooks_dir(&self) -> Utf8PathBuf {
        Utf8PathBuf::from_path_buf(self.git.git_dir().join("hooks"))
            .expect("the repo path is UTF-8")
    }
}

/// What `git clone <url> <dir>` does, into an empty or missing directory.
pub fn clone(url: &str, dir: &Utf8Path) -> Result<()> {
    let interrupt = AtomicBool::new(false);
    let (mut checkout, _) = gix::prepare_clone(url, dir.as_std_path())?
        .fetch_then_checkout(gix::progress::Discard, &interrupt)?;
    checkout.main_worktree(gix::progress::Discard, &interrupt)?;
    Ok(())
}

/// Clone next to existing files: check out into a scratch directory inside
/// `dir`, then move in `.git` and every file that is not there yet.
pub fn clone_into_existing(url: &str, dir: &Utf8Path) -> Result<()> {
    let scratch = tempfile::tempdir_in(dir)?;
    let scratch_path = Utf8Path::from_path(scratch.path()).context("non-UTF-8 path")?;
    let checkout = scratch_path.join("checkout");
    clone(url, &checkout)?;
    let files: Vec<Utf8PathBuf> = Repo::open(&checkout)?
        .tracked()
        .map(Utf8Path::to_owned)
        .collect();
    std::fs::rename(checkout.join(".git"), dir.join(".git"))?;
    for file in files {
        let target = dir.join(&file);
        if !target.exists() {
            std::fs::create_dir_all(target.parent().expect("a file has a parent"))?;
            std::fs::rename(checkout.join(&file), target)?;
        }
    }
    Ok(())
}
