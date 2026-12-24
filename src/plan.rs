//! Turn what a machine holds into a list of steps. Writes nothing.
use std::collections::BTreeSet;
use std::fmt;
use std::os::unix::fs::PermissionsExt;

use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use globset::GlobBuilder;
use minijinja::value::Serde;
use minijinja::{ErrorKind, Value, context};

use crate::config::{Hook, Link, Mode, Secret, Template};
use crate::crypt;
use crate::dirs::Dirs;
use crate::files::hash;
use crate::machine::Machine;
use crate::state::Sealed;
use crate::template::holds;

/// One thing `apply` can do. Every path is absolute.
#[derive(Debug)]
pub enum Action {
    /// Decrypt `source` to `path`. What it holds is not known until `apply` unlocks.
    Decrypt {
        source: Utf8PathBuf,
        path: Utf8PathBuf,
        mode: Mode,
    },
    Render {
        path: Utf8PathBuf,
        content: String,
        mode: Mode,
    },
    Link {
        source: Utf8PathBuf,
        target: Utf8PathBuf,
    },
    Copy {
        source: Utf8PathBuf,
        target: Utf8PathBuf,
        mode: Mode,
        sudo: bool,
    },
    /// Delete something punkt created.
    Remove { path: Utf8PathBuf },
    /// Stop tracking something that is no longer punkt's to delete.
    Forget { path: Utf8PathBuf },
    Run {
        hook: String,
        command: String,
        fingerprint: String,
    },
}

impl Action {
    /// The path this action writes, if it writes one.
    pub fn target(&self) -> Option<&Utf8Path> {
        match self {
            Self::Decrypt { path, .. } | Self::Render { path, .. } => Some(path),
            Self::Link { target, .. } | Self::Copy { target, .. } => Some(target),
            Self::Remove { .. } | Self::Forget { .. } | Self::Run { .. } => None,
        }
    }

    /// Every path this action reads or writes.
    fn paths(&self) -> Vec<&Utf8Path> {
        match self {
            Self::Render { path, .. } | Self::Remove { path } | Self::Forget { path } => {
                vec![path]
            }
            Self::Decrypt { source, path, .. } => vec![source, path],
            Self::Link { source, target } | Self::Copy { source, target, .. } => {
                vec![source, target]
            }
            Self::Run { .. } => vec![],
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decrypt { path, .. } => write!(f, "decrypt {path}"),
            Self::Render { path, .. } => write!(f, "render {path}"),
            Self::Link { source, target } => write!(f, "link   {target} -> {source}"),
            Self::Copy { source, target, .. } => write!(f, "copy   {target} <- {source}"),
            Self::Remove { path } => write!(f, "remove {path}"),
            Self::Forget { path } => write!(f, "forget {path}"),
            Self::Run { hook, .. } => write!(f, "hook   {hook}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Missing,
    Changed,
    Conflict,
    Unsealed,
    Stale,
    Due,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Ok => "ok",
            Self::Missing => "missing",
            Self::Changed => "changed",
            Self::Conflict => "conflict",
            Self::Unsealed => "unsealed",
            Self::Stale => "stale",
            Self::Due => "due",
        })
    }
}

#[derive(Debug)]
pub struct Step {
    pub action: Action,
    pub status: Status,
}

impl Step {
    /// A secret that `apply` still has to decrypt.
    pub fn decrypts(&self) -> bool {
        matches!(self.action, Action::Decrypt { .. })
            && matches!(self.status, Status::Missing | Status::Changed)
    }

    /// Whether a command-line argument names this step: a hook by its name,
    /// anything else by a path it touches or a directory above it.
    /// `git/user.tmpl` also names the step that writes `git/user`.
    pub fn named(&self, arg: &str, dirs: &Dirs) -> bool {
        if let Action::Run { hook, .. } = &self.action {
            return hook == arg;
        }
        let wanted = dirs.anchor(arg);
        self.action.paths().into_iter().any(|path| {
            let suffixed = wanted.as_str().strip_prefix(path.as_str());
            path.starts_with(&wanted) || suffixed.is_some_and(|rest| rest.starts_with('.'))
        })
    }
}

/// The steps in the order `apply` takes them: hooks, secrets, templates,
/// links, removals, hooks.
pub fn plan(m: &Machine) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    for (source, output) in secrets(m) {
        steps.extend(plan_secret(m, source, output)?);
    }
    for template in templates(m, &steps) {
        let render = plan_template(m, &template, &steps)?;
        steps.extend(render);
    }
    let mut links = Vec::new();
    for (pattern, link) in &m.config.links {
        links.extend(plan_link(m, pattern, link, &steps)?);
    }
    // Privileged targets come last, in one batch.
    links.sort_by_key(|step| matches!(step.action, Action::Copy { sudo: true, .. }));
    steps.extend(links);
    unique_targets(&steps)?;
    plan_removals(m, &mut steps);

    let hooks = |hooks: &[Hook]| -> Result<Vec<Step>> {
        let planned = hooks.iter().map(|hook| plan_hook(hook, m, &steps));
        Ok(planned
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    };
    let before = hooks(&m.config.hooks.before)?;
    let after = hooks(&m.config.hooks.after)?;
    Ok(before.into_iter().chain(steps).chain(after).collect())
}

/// Two active entries may not share a target.
pub fn unique_targets(steps: &[Step]) -> Result<()> {
    let mut targets = BTreeSet::new();
    for target in steps.iter().filter_map(|step| step.action.target()) {
        ensure!(targets.insert(target), "two entries write {target}");
    }
    Ok(())
}

/// Secrets are found by suffix in the tracked files, like templates: each
/// `.age` file with the path it decrypts to.
pub fn secrets(m: &Machine) -> impl Iterator<Item = (&Utf8Path, &Utf8Path)> {
    let suffix = &m.config.encryption.suffix;
    m.repo
        .tracked()
        .filter_map(|source| Some((source, suffix.strip(source)?)))
        // A key file kept in the repo is not a secret to decrypt.
        .filter(|(source, _)| !m.keys.holds_file(source))
}

/// Nothing is decrypted here: two hashes say where a secret stands.
pub fn plan_secret(m: &Machine, source: &Utf8Path, output: &Utf8Path) -> Result<Option<Step>> {
    let plain = Secret::default();
    let files = &m.config.encryption.files;
    let options = files.get(source.as_str()).unwrap_or(&plain);
    if !holds(&m.env, &options.when, &m.ctx)? {
        return Ok(None);
    }
    ensure_ignored(m, output)?;
    let file = m.dirs.repo.join(source);
    let cipher = std::fs::read(&file).with_context(|| format!("reading {file}"))?;
    ensure!(
        crypt::is_age(&cipher),
        "{source} ends in `{}` but is not an age file",
        m.config.encryption.suffix.as_str()
    );
    let path = m.dirs.repo.join(output);
    Ok(Some(Step {
        status: secret_status(&hash(&cipher), &path, m.state.secrets.get(&path)),
        action: Action::Decrypt {
            source: file,
            path,
            mode: options.mode.unwrap_or(Mode(0o600)),
        },
    }))
}

/// What the repo holds and what the machine holds, each against what punkt
/// last saw. No key is needed to tell.
fn secret_status(cipher: &str, path: &Utf8Path, last: Option<&Sealed>) -> Status {
    let Ok(on_disk) = std::fs::read(path) else {
        return Status::Missing;
    };
    // Without a record only decrypting can tell, and `apply` compares
    // before it writes.
    let Some(last) = last else {
        return Status::Changed;
    };
    match (cipher == last.cipher, hash(on_disk) == last.plain) {
        (true, true) => Status::Ok,
        (false, true) => Status::Changed,
        (true, false) => Status::Unsealed,
        (false, false) => Status::Conflict,
    }
}

/// An output has to be untracked and ignored, or an apply would dirty the
/// work tree.
fn ensure_ignored(m: &Machine, output: &Utf8Path) -> Result<()> {
    ensure!(
        !m.repo.is_tracked(output),
        "{output} is tracked: run `git rm --cached {output}`"
    );
    ensure!(
        m.repo.is_ignored(output)?,
        "{output} is not ignored: add `/{output}` to .gitignore"
    );
    Ok(())
}

/// Templates are found by suffix in the tracked files. A decrypted file can
/// be a template as well: `x.tmpl.age` -> `x.tmpl` -> `x`.
pub fn templates(m: &Machine, steps: &[Step]) -> Vec<Utf8PathBuf> {
    let decrypted = steps
        .iter()
        .filter(|step| matches!(step.action, Action::Decrypt { .. }))
        .filter_map(|step| step.action.target()?.strip_prefix(&m.dirs.repo).ok());
    let suffix = &m.config.templates.suffix;
    m.repo
        .tracked()
        .chain(decrypted)
        .filter(|file| suffix.strip(file).is_some())
        .map(Utf8Path::to_owned)
        .collect()
}

/// Check a template against git, render it in memory and compare the
/// result with the disk.
pub fn plan_template(m: &Machine, template: &Utf8Path, steps: &[Step]) -> Result<Option<Step>> {
    let plain = Template::default();
    let Some(stem) = m.config.templates.suffix.strip(template) else {
        return Ok(None);
    };
    let files = &m.config.templates.files;
    let options = files.get(template.as_str()).unwrap_or(&plain);
    if !holds(&m.env, &options.when, &m.ctx)? {
        return Ok(None);
    }
    let output = match &options.to {
        Some(to) => Utf8PathBuf::from(m.env.render_str(to, &m.ctx)?),
        None => stem.to_owned(),
    };
    ensure_ignored(m, &output)?;

    let ctx = context! { ..Value::from(Serde(&options.vars)), ..m.ctx.clone() };
    let rendered = m
        .env
        .get_template(template.as_str())
        .and_then(|file| file.render(ctx));
    let content = match rendered {
        Ok(content) => content,
        // While a secret waits for `apply`, a template that reads it cannot
        // render yet. It is planned again once the secret is in place.
        Err(err) if waiting(steps) && err.kind() == ErrorKind::TemplateNotFound => {
            return Ok(None);
        }
        Err(err) => return Err(err.into()),
    };
    let path = m.dirs.repo.join(output);
    let fallback = if options.readonly { 0o444 } else { 0o644 };
    Ok(Some(Step {
        status: written_status(content.as_bytes(), &path, m.state.outputs.get(&path)),
        action: Action::Render {
            path,
            content,
            mode: options.mode.unwrap_or(Mode(fallback)),
        },
    }))
}

/// Whether any secret still waits for `apply` to decrypt it.
fn waiting(steps: &[Step]) -> bool {
    steps.iter().any(Step::decrypts)
}

/// A file punkt writes is punkt's to overwrite only while it still holds
/// what punkt last wrote there.
fn written_status(wanted: &[u8], path: &Utf8Path, last: Option<&String>) -> Status {
    match std::fs::read(path) {
        Err(_) => Status::Missing,
        Ok(on_disk) if on_disk == wanted => Status::Ok,
        Ok(on_disk) if last == Some(&hash(&on_disk)) => Status::Changed,
        Ok(_) => Status::Conflict,
    }
}

/// One entry under `links:` becomes a step per source and target. The
/// source is a plain path, or a glob matched against the tracked files.
pub fn plan_link(m: &Machine, pattern: &str, link: &Link, steps: &[Step]) -> Result<Vec<Step>> {
    if !holds(&m.env, &link.when, &m.ctx)? {
        return Ok(Vec::new());
    }
    let pattern = m.env.render_str(pattern, &m.ctx)?;
    let sources: Vec<Utf8PathBuf> = if pattern.contains(['*', '?', '[', '{']) {
        let glob = GlobBuilder::new(&pattern)
            .literal_separator(true)
            .build()?
            .compile_matcher();
        let matched = m.repo.tracked().filter(|file| glob.is_match(file));
        matched.map(Utf8Path::to_owned).collect()
    } else {
        vec![Utf8PathBuf::from(pattern)]
    };

    let mut planned = Vec::new();
    for source in sources {
        let path = m.dirs.repo.join(&source);
        // A source is tracked, or it is an output that an earlier step writes.
        let output = steps
            .iter()
            .find(|step| step.action.target() == Some(&path));
        match output {
            // A locked secret hides its readers.
            Some(step) if step.decrypts() => continue,
            Some(_) => {}
            None if m.repo.holds(&source) => {}
            None if waiting(steps) => continue,
            None => bail!("link source {source} is not tracked: run `git add {source}`"),
        }
        for to in &link.to {
            let target = resolve(m, to, &source)?;
            // A link inside the repo is an output like any other.
            if let Ok(inside) = target.strip_prefix(&m.dirs.repo) {
                ensure_ignored(m, inside)?;
            }
            planned.push(if link.copy {
                plan_copy(m, link, path.clone(), target, output)?
            } else {
                Step {
                    status: link_status(m, &path, &target),
                    action: Action::Link {
                        source: path.clone(),
                        target,
                    },
                }
            });
        }
    }
    Ok(planned)
}

/// Render `{{ }}`, then anchor the result: `~/` at home, anything relative in the repo.
fn resolve(m: &Machine, to: &str, source: &Utf8Path) -> Result<Utf8PathBuf> {
    let ctx = context! {
        name => source.file_name(),
        stem => source.file_stem(),
        ext => source.extension(),
        ..m.ctx.clone()
    };
    let path = m.env.render_str(to, ctx)?;
    Ok(m.dirs.anchor(&path))
}

/// A symlink that already points at the source is fine, a free path is
/// missing, and a link punkt made for another source is punkt's to move.
fn link_status(m: &Machine, source: &Utf8Path, target: &Utf8Path) -> Status {
    match std::fs::read_link(target) {
        Ok(points_at) if points_at == source.as_std_path() => Status::Ok,
        Ok(_) if m.state.links.contains(target) => Status::Changed,
        Ok(_) => Status::Conflict,
        Err(_) if target.symlink_metadata().is_ok() => Status::Conflict,
        Err(_) => Status::Missing,
    }
}

/// A copy is compared like a rendered output. When its source is one, the
/// content about to be rendered is what counts.
fn plan_copy(
    m: &Machine,
    link: &Link,
    source: Utf8PathBuf,
    target: Utf8PathBuf,
    output: Option<&Step>,
) -> Result<Step> {
    let render = output.and_then(|step| match &step.action {
        Action::Render { content, mode, .. } => Some((content.clone().into_bytes(), *mode)),
        _ => None,
    });
    let (wanted, mode) = if let Some(render) = render {
        render
    } else {
        let bytes = std::fs::read(&source).with_context(|| format!("reading {source}"))?;
        let mode = source.metadata()?.permissions().mode() & 0o7777;
        (bytes, Mode(mode))
    };
    let status = if !target.is_symlink() {
        written_status(&wanted, &target, m.state.copies.get(&target))
    } else if m.state.links.contains(&target) {
        Status::Changed
    } else {
        Status::Conflict
    };
    Ok(Step {
        status,
        action: Action::Copy {
            source,
            target,
            mode: link.mode.unwrap_or(mode),
            sudo: link.sudo,
        },
    })
}

/// Whatever the state file lists and no step declares is stale.
fn plan_removals(m: &Machine, steps: &mut Vec<Step>) {
    // Nothing is pruned while a secret waits: a template left out for now
    // must not have its output removed.
    if waiting(steps) {
        return;
    }
    let declared: BTreeSet<Utf8PathBuf> = steps
        .iter()
        .filter_map(|step| step.action.target().map(Utf8Path::to_owned))
        .collect();
    steps.extend(removals(m, &declared));
}

/// A stale path is removed only while it is still punkt's own: a link that
/// is still a symlink, or an output whose hash still matches. Everything
/// else, stale copies included, is forgotten and left alone.
pub fn removals(m: &Machine, declared: &BTreeSet<Utf8PathBuf>) -> Vec<Step> {
    let state = &m.state;
    let unchanged =
        |path: &Utf8Path, last: &str| std::fs::read(path).is_ok_and(|bytes| hash(bytes) == last);
    let links = state.links.iter().map(|path| (path, path.is_symlink()));
    let outputs = state.outputs.iter();
    let outputs = outputs.map(|(path, last)| (path, unchanged(path, last)));
    // A secret sealed a moment ago is not stale: its encrypted file is on
    // disk and only waits for `git add`.
    let suffix = m.config.encryption.suffix.as_str();
    let fresh = |path: &Utf8Path| {
        path.strip_prefix(&m.dirs.repo).is_ok_and(|output| {
            let source = Utf8PathBuf::from(format!("{output}{suffix}"));
            !m.repo.is_tracked(&source) && m.dirs.repo.join(source).exists()
        })
    };
    let secrets = state.secrets.iter().filter(|(path, _)| !fresh(path));
    let secrets = secrets.map(|(path, last)| (path, unchanged(path, &last.plain)));
    let copies = state.copies.keys().map(|path| (path, false));
    links
        .chain(outputs)
        .chain(secrets)
        .chain(copies)
        .filter(|(path, _)| !declared.contains(*path))
        .map(|(path, ours)| Step {
            status: Status::Stale,
            action: if ours {
                Action::Remove { path: path.clone() }
            } else {
                Action::Forget { path: path.clone() }
            },
        })
        .collect()
}

/// A hook's fingerprint covers its rendered command, the files it watches
/// and, when the command starts with a tracked script, that script.
pub fn plan_hook(hook: &Hook, m: &Machine, steps: &[Step]) -> Result<Option<Step>> {
    if !holds(&m.env, &hook.when, &m.ctx)? {
        return Ok(None);
    }
    let command = m.env.render_str(&hook.run, &m.ctx)?;
    // A hook that runs a tracked script watches that script.
    let script = command
        .split_whitespace()
        .next()
        .filter(|word| m.repo.is_tracked(Utf8Path::new(word)));

    let mut hasher = blake3::Hasher::new();
    hasher.update(command.as_bytes());
    for watched in hook.watch.iter().map(String::as_str).chain(script) {
        let path = m.dirs.repo.join(watched);
        hasher.update(watched.as_bytes());
        match rendered(steps, &path) {
            Some(content) => hasher.update(content.as_bytes()),
            None => hasher.update(&std::fs::read(&path).unwrap_or_default()),
        };
    }
    let fingerprint = hasher.finalize().to_hex().to_string();

    let due = hook.always || m.state.hooks.get(&hook.name) != Some(&fingerprint);
    Ok(Some(Step {
        action: Action::Run {
            hook: hook.name.clone(),
            command,
            fingerprint,
        },
        status: if due { Status::Due } else { Status::Ok },
    }))
}

/// The content a template is about to write to `path`, if any.
pub fn rendered<'a>(steps: &'a [Step], path: &Utf8Path) -> Option<&'a str> {
    steps.iter().find_map(|step| match &step.action {
        Action::Render {
            path: output,
            content,
            ..
        } if output == path => Some(content.as_str()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_file_is_ours_only_while_it_holds_what_we_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8Path::from_path(dir.path()).unwrap().join("output");
        let last = hash("first render");

        assert_eq!(written_status(b"wanted", &path, None), Status::Missing);

        std::fs::write(&path, "wanted").unwrap();
        assert_eq!(written_status(b"wanted", &path, None), Status::Ok);

        std::fs::write(&path, "first render").unwrap();
        assert_eq!(
            written_status(b"wanted", &path, Some(&last)),
            Status::Changed
        );

        std::fs::write(&path, "edited by hand").unwrap();
        assert_eq!(
            written_status(b"wanted", &path, Some(&last)),
            Status::Conflict
        );
        assert_eq!(written_status(b"wanted", &path, None), Status::Conflict);
    }

    #[test]
    fn two_hashes_place_a_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8Path::from_path(dir.path()).unwrap().join("secret");
        let last = Sealed {
            cipher: "sealed".into(),
            plain: hash("plain"),
        };
        assert_eq!(secret_status("sealed", &path, Some(&last)), Status::Missing);

        std::fs::write(&path, "plain").unwrap();
        assert_eq!(secret_status("sealed", &path, None), Status::Changed);
        assert_eq!(secret_status("sealed", &path, Some(&last)), Status::Ok);
        assert_eq!(secret_status("pulled", &path, Some(&last)), Status::Changed);

        std::fs::write(&path, "edited").unwrap();
        assert_eq!(
            secret_status("sealed", &path, Some(&last)),
            Status::Unsealed
        );
        assert_eq!(
            secret_status("pulled", &path, Some(&last)),
            Status::Conflict
        );
    }
}
