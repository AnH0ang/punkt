//! Execute a plan. The only module that changes the machine.
use std::io::IsTerminal;
use std::os::unix::fs::symlink;
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::dirs::Dirs;
use crate::files::{hash, write_atomic};
use crate::machine::{Keyring, Machine};
use crate::plan::{Action, Status, Step};
use crate::state::{Sealed, State};

/// What to do when something punkt did not write is in the way.
#[derive(Debug, Clone, Copy)]
pub enum Conflicts {
    Skip,
    Adopt,
    Backup,
}

pub fn apply(steps: Vec<Step>, m: &mut Machine, conflicts: Conflicts) -> Result<()> {
    let terminal = std::io::stdin().is_terminal();
    for step in steps {
        match step.status {
            Status::Ok => {
                // A link that was already in place is punkt's from now on.
                if let Action::Link { target, .. } = step.action {
                    m.state.links.insert(target);
                }
                continue;
            }
            Status::Conflict | Status::Unsealed if !clear(&step.action, conflicts, &m.dirs)? => {
                eprintln!("{}, skipped: {}", step.status, step.action);
                continue;
            }
            // A secret without a key waits. Everything else goes on.
            _ if step.decrypts() && m.keys.key().is_none() => {
                eprintln!("locked, skipped: {}", step.action);
                continue;
            }
            // `sudo` may ask for a password, and nobody is there to answer.
            _ if matches!(step.action, Action::Copy { sudo: true, .. }) && !terminal => {
                eprintln!("no terminal, skipped: {}", step.action);
                continue;
            }
            _ => {}
        }
        println!("{}", step.action);
        perform(step.action, &m.dirs, &mut m.state, &m.keys, &m.hook_env)?;
    }
    Ok(())
}

/// Move what is in the way, as the flag says. `false` means it stays.
fn clear(action: &Action, conflicts: Conflicts, dirs: &Dirs) -> Result<bool> {
    let Some(target) = action.target() else {
        return Ok(false);
    };
    match (conflicts, action) {
        (Conflicts::Adopt, Action::Link { source, .. } | Action::Copy { source, .. }) => {
            ensure!(
                target.is_file() && !target.is_symlink(),
                "--adopt takes files: move {target} yourself"
            );
            std::fs::rename(target, source)?;
        }
        (Conflicts::Backup, _) => {
            let backup = dirs.state.join("backup").join(target.strip_prefix("/")?);
            std::fs::create_dir_all(backup.parent().context("a backup has a parent")?)?;
            std::fs::rename(target, &backup)?;
            println!("backup {target} -> {backup}");
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn perform(
    action: Action,
    dirs: &Dirs,
    state: &mut State,
    keys: &Keyring,
    hook_env: &[(String, String)],
) -> Result<()> {
    match action {
        Action::Decrypt { source, path, mode } => {
            let key = keys
                .key()
                .context("a secret is only performed with a key")?;
            let cipher = std::fs::read(&source)?;
            let plain = key
                .open(&cipher)
                .with_context(|| format!("the key does not open {source}"))?;
            // Without a record, the file on disk may hold edits. It stays,
            // and from now on it reads as unsealed.
            if state.secrets.contains_key(&path) || !path.exists() {
                write_atomic(&path, &plain, mode)?;
            }
            let seen = Sealed {
                cipher: hash(&cipher),
                plain: hash(&plain),
            };
            state.secrets.insert(path, seen);
            state.public_key = Some(key.public.clone());
        }
        Action::Render {
            path,
            content,
            mode,
        } => {
            write_atomic(&path, content.as_bytes(), mode)?;
            state.outputs.insert(path, hash(content));
        }
        Action::Link { source, target } => {
            std::fs::create_dir_all(target.parent().context("a link has a parent")?)?;
            // Only a link punkt made for another source is still here.
            if target.is_symlink() {
                std::fs::remove_file(&target)?;
            }
            symlink(&source, &target)?;
            state.forget(&target);
            state.links.insert(target);
        }
        Action::Copy {
            source,
            target,
            mode,
            sudo,
        } => {
            let bytes = std::fs::read(&source)?;
            if sudo {
                let done = Command::new("sudo")
                    .args(["install", "-m", &format!("{:o}", mode.0)])
                    .args([&source, &target])
                    .status()?;
                ensure!(done.success(), "could not copy {source} to {target}");
            } else {
                write_atomic(&target, &bytes, mode)?;
            }
            state.forget(&target);
            state.copies.insert(target, hash(bytes));
        }
        Action::Remove { path } => {
            std::fs::remove_file(&path)?;
            state.forget(&path);
        }
        Action::Forget { path } => state.forget(&path),
        Action::Run {
            hook,
            command,
            fingerprint,
        } => {
            let done = Command::new("sh")
                .args(["-c", &command])
                .current_dir(&dirs.repo)
                .envs(hook_env.iter().map(|(name, value)| (name, value)))
                .status()?;
            ensure!(done.success(), "hook `{hook}` failed and stays due");
            state.hooks.insert(hook, fingerprint);
        }
    }
    Ok(())
}
