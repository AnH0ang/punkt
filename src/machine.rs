//! Everything one run reads: config, repo, variables and state.
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use minijinja::{Environment, Value};
use serde::de::DeserializeOwned;

use crate::cli::Preview;
use crate::config::{Config, KeyFrom, Local};
use crate::context::{self, Facts};
use crate::crypt::{Key, Terminal};
use crate::dirs::{Dirs, STATE};
use crate::repo::Repo;
use crate::state::State;
use crate::template::{self, holds};

pub struct Machine {
    pub dirs: Dirs,
    pub config: Config,
    pub repo: Repo,
    pub env: Environment<'static>,
    pub ctx: Value,
    pub state: State,
    pub keys: Keyring,
    /// What every hook finds in its environment.
    pub hook_env: Vec<(String, String)>,
}

impl Machine {
    pub fn load(dirs: Dirs) -> Result<Self> {
        Self::preview(dirs, &Preview::default())
    }

    /// Load, with the facts and profiles of another machine laid over this one.
    pub fn preview(dirs: Dirs, preview: &Preview) -> Result<Self> {
        let config_file = dirs.config_file();
        ensure!(
            config_file.exists(),
            "{config_file} does not exist: run `punkt init`, or `punkt clone <url>`"
        );
        let config: Config = read_yaml(&config_file)?;
        ensure!(
            config.version == 1,
            "config version {} needs a newer punkt: run `punkt self update`",
            config.version
        );
        check(&config)?;

        let local_file = dirs.local_file();
        // A file that holds only comments is an empty one.
        let mut local = if local_file.exists() {
            read_yaml::<Option<Local>>(&local_file)?.unwrap_or_default()
        } else {
            Local::default()
        };
        if !preview.profile.is_empty() {
            for name in &preview.profile {
                ensure!(
                    config.profiles.contains_key(name),
                    "profile `{name}` is not declared in config.yaml"
                );
            }
            local.profiles.clone_from(&preview.profile);
        }

        let repo = Repo::open(&dirs.repo)?;
        ensure!(
            repo.is_ignored(&Utf8Path::new(STATE).join("state.json"))?,
            "{STATE}/ is not ignored: add `/{STATE}/` to .gitignore"
        );
        let mut facts = Facts::detect(&dirs.home, &dirs.repo);
        for (name, value) in &preview.fact {
            facts.set(name, value)?;
        }
        let vars = context::variables(&config, &local)?;
        let hook_env = context::hook_env(&vars, &local, &facts);
        let ctx = context::build(vars, &config, &local, &facts)?;
        let env = template::environment(&dirs.repo);
        Ok(Self {
            keys: Keyring::new(&config, local, &env, &ctx, &dirs)?,
            hook_env,
            ctx,
            env,
            repo,
            state: State::load(&dirs.state_file())?,
            config,
            dirs,
        })
    }
}

/// The rules that span more than one key of the config.
fn check(config: &Config) -> Result<()> {
    // A file that ended in both suffixes would be claimed twice, and an
    // override that matches neither would never apply.
    let (tmpl, age) = (&config.templates.suffix, &config.encryption.suffix);
    ensure!(
        !tmpl.as_str().ends_with(age.as_str()) && !age.as_str().ends_with(tmpl.as_str()),
        "the template suffix `{}` and the encryption suffix `{}` overlap",
        tmpl.as_str(),
        age.as_str()
    );
    let overrides = config.templates.files.keys().map(|file| (file, tmpl));
    for (file, suffix) in overrides.chain(config.encryption.files.keys().map(|file| (file, age))) {
        ensure!(
            suffix.strip(Utf8Path::new(file)).is_some(),
            "`{file}` does not end in `{}`",
            suffix.as_str()
        );
    }
    let mut names = BTreeSet::new();
    for hook in config.hooks.before.iter().chain(&config.hooks.after) {
        ensure!(
            names.insert(&hook.name),
            "two hooks are named `{}`",
            hook.name
        );
    }
    Ok(())
}

pub fn read_yaml<T: DeserializeOwned>(path: &Utf8Path) -> Result<T> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
    yaml_serde::from_str(&text).with_context(|| format!("parsing {path}"))
}

/// The key sources that apply on this machine, and the key once one of
/// them has answered. A run unlocks at most once.
pub struct Keyring {
    sources: Vec<KeyFrom>,
    dirs: Dirs,
    key: OnceCell<Option<Key>>,
}

impl Keyring {
    fn new(
        config: &Config,
        local: Local,
        env: &Environment,
        ctx: &Value,
        dirs: &Dirs,
    ) -> Result<Self> {
        // `local.yaml` replaces the tracked list; it does not add to it.
        let listed = match local.encryption {
            Some(own) => own.key,
            None => config.encryption.key.clone(),
        };
        let mut sources = Vec::new();
        for source in listed {
            if holds(env, &source.when, ctx)? {
                sources.push(source.from);
            }
        }
        Ok(Self {
            sources,
            dirs: dirs.clone(),
            key: OnceCell::new(),
        })
    }

    /// The key, or `None` when no source can give it right now. The reason
    /// is printed once.
    pub fn key(&self) -> Option<&Key> {
        let unlocked = self.key.get_or_init(|| {
            self.unlock()
                .inspect_err(|err| eprintln!("locked: {err:#}"))
                .ok()
        });
        unlocked.as_ref()
    }

    fn unlock(&self) -> Result<Key> {
        let terminal = std::io::stdin().is_terminal();
        for source in &self.sources {
            let (name, text) = match source {
                KeyFrom::Env(name) => (name, std::env::var(name).ok()),
                KeyFrom::File(path) | KeyFrom::Ssh(path) => {
                    (path, std::fs::read_to_string(self.dirs.anchor(path)).ok())
                }
                // Both may open a prompt of their own, so they wait for a terminal.
                KeyFrom::Op(_) | KeyFrom::Command(_) if !terminal => continue,
                KeyFrom::Op(reference) => (reference, output("op", &["read", reference])),
                KeyFrom::Command(command) => (command, output("sh", &["-c", command])),
            };
            if let Some(text) = text {
                return Key::parse(&text, name, Terminal);
            }
        }
        bail!("no key source answered")
    }

    /// Whether a repo path is one of the key files, which are never secrets
    /// themselves even when they carry the suffix.
    pub fn holds_file(&self, file: &Utf8Path) -> bool {
        self.sources.iter().any(|source| match source {
            KeyFrom::File(path) | KeyFrom::Ssh(path) => {
                self.dirs.anchor(path) == self.dirs.repo.join(file)
            }
            _ => false,
        })
    }

    /// Where the key files are, for `doctor`.
    pub fn files(&self) -> impl Iterator<Item = Utf8PathBuf> {
        self.sources.iter().filter_map(|source| match source {
            KeyFrom::File(path) | KeyFrom::Ssh(path) => Some(self.dirs.anchor(path)),
            _ => None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

/// What a command prints, with the terminal left attached for its prompts.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let done = Command::new(program)
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .ok()?;
    done.status
        .success()
        .then(|| String::from_utf8_lossy(&done.stdout).into_owned())
}
