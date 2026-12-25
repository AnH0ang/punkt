//! The commands that are more than a filter over the plan.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use dialoguer::{Password, Select};
use notify_debouncer_full::new_debouncer;
use notify_debouncer_full::notify::RecursiveMode;
use similar::TextDiff;

use crate::apply::{Conflicts, apply};
use crate::cli::Preview;
use crate::config::{Config, Mode};
use crate::context;
use crate::crypt::{self, Key, Terminal};
use crate::dirs::{Dirs, INSTALLER_FILES, STATE};
use crate::files::{hash, write_atomic};
use crate::machine::{Machine, read_local, read_yaml};
use crate::plan::{self, Action, Status, Step, plan};
use crate::repo::{self, Repo};
use crate::state::Sealed;

/// Load, plan, keep the steps the caller wants, apply, save the state.
pub fn converge(dirs: &Dirs, keep: impl Fn(&Step) -> bool, conflicts: Conflicts) -> Result<()> {
    converged(dirs, &keep, conflicts).map(|_| ())
}

fn converged(dirs: &Dirs, keep: &impl Fn(&Step) -> bool, conflicts: Conflicts) -> Result<Machine> {
    let mut machine = Machine::load(dirs.clone())?;
    let result = run(&mut machine, keep, conflicts);
    // Saved even after a failure, so finished steps are not repeated.
    machine.state.save(&dirs.state_file())?;
    result.map(|()| machine)
}

fn run(m: &mut Machine, keep: &impl Fn(&Step) -> bool, conflicts: Conflicts) -> Result<()> {
    let planned = |m: &Machine| -> Result<Vec<Step>> {
        let mut steps = plan(m)?;
        steps.retain(keep);
        Ok(steps)
    };
    let mut steps = planned(m)?;
    // `before` hooks and secrets lead the plan. When a secret is due, run
    // that part alone and plan the rest again: a decrypted file can be a
    // template, an include or something a hook watches.
    if steps.iter().any(Step::decrypts) {
        let secret = |step: &Step| matches!(step.action, Action::Decrypt { .. });
        let early = steps.iter().rposition(secret).map_or(0, |last| last + 1);
        steps.truncate(early);
        apply(steps, m, conflicts)?;
        steps = planned(m)?;
        steps.drain(..early);
    }
    apply(steps, m, conflicts)
}

/// `apply --dry-run`: the steps an apply would take, and nothing else.
pub fn dry_run(dirs: &Dirs, keep: impl Fn(&Step) -> bool) -> Result<()> {
    let steps = plan(&Machine::load(dirs.clone())?)?;
    for step in steps.iter().filter(|step| keep(step)) {
        if step.status != Status::Ok {
            println!("{:9}{}", step.status, step.action);
        }
    }
    Ok(())
}

/// A name that matches nothing would look like an apply with nothing to do.
pub fn check_names(dirs: &Dirs, names: &[String]) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let steps = plan(&Machine::load(dirs.clone())?)?;
    for name in names {
        ensure!(
            steps.iter().any(|step| step.named(name, dirs)),
            "nothing in the plan is named `{name}`: give a hook name, or a path from the repo root"
        );
    }
    Ok(())
}

/// The content `apply` would write, against what is on disk.
pub fn diff(dirs: Dirs, paths: &[String], preview: &Preview) -> Result<()> {
    let m = Machine::preview(dirs, preview)?;
    for step in plan(&m)? {
        let wanted = paths.is_empty() || paths.iter().any(|path| step.named(path, &m.dirs));
        if step.status == Status::Ok || !wanted {
            continue;
        }
        let (path, content, label) = match &step.action {
            Action::Render { path, content, .. } => (path, content.clone(), "rendered"),
            Action::Decrypt { source, path, .. } => {
                let Some(key) = m.keys.key() else {
                    eprintln!("locked, skipped: {}", step.action);
                    continue;
                };
                let plain = key
                    .open(&std::fs::read(source)?)
                    .with_context(|| format!("the key does not open {source}"))?;
                let plain = String::from_utf8_lossy(&plain).into_owned();
                (path, plain, "decrypted")
            }
            Action::Copy { source, target, .. } => {
                let Ok(content) = std::fs::read_to_string(source) else {
                    continue;
                };
                (target, content, source.as_str())
            }
            _ => continue,
        };
        let on_disk = std::fs::read_to_string(path).unwrap_or_default();
        let diff = TextDiff::from_lines(&on_disk, &content);
        print!("{}", diff.unified_diff().header(path.as_str(), label));
    }
    Ok(())
}

/// `punkt run <hook>`: run one hook now, due or not.
pub fn run_hook(dirs: &Dirs, name: &str) -> Result<()> {
    let mut m = Machine::load(dirs.clone())?;
    let hooks = &m.config.hooks;
    ensure!(
        hooks
            .before
            .iter()
            .chain(&hooks.after)
            .any(|hook| hook.name == name),
        "no hook is named `{name}`"
    );
    let named = |step: &Step| matches!(&step.action, Action::Run { hook, .. } if hook == name);
    let step = plan(&m)?
        .into_iter()
        .find(named)
        .with_context(|| format!("hook `{name}` does not apply on this machine"))?;
    let due = Step {
        status: Status::Due,
        ..step
    };
    let result = apply(vec![due], &mut m, Conflicts::Skip);
    m.state.save(&dirs.state_file())?;
    result
}

/// Converge again after every save. No hooks, no secrets, no sudo, no prompts.
pub fn watch(dirs: &Dirs) -> Result<()> {
    let quiet = |step: &Step| {
        !matches!(
            step.action,
            Action::Run { .. } | Action::Decrypt { .. } | Action::Copy { sudo: true, .. }
        )
    };
    let (tx, rx) = mpsc::channel();
    let mut debouncer = new_debouncer(Duration::from_millis(200), None, tx)?;
    debouncer.watch(dirs.repo.as_std_path(), RecursiveMode::Recursive)?;
    println!("watching {}", dirs.repo);
    // Events name real paths, and the repo may sit behind a symlink.
    let state = dirs.repo.canonicalize()?.join(STATE);
    let mut announced = BTreeSet::new();
    for saved in rx {
        // punkt's own bookkeeping is not a change.
        let ours = |path: &PathBuf| path.starts_with(&state) || path.starts_with(&dirs.state);
        if saved.is_ok_and(|events| events.iter().flat_map(|event| &event.paths).all(ours)) {
            continue;
        }
        // An error is reported and the last good output stays.
        match converged(dirs, &quiet, Conflicts::Skip).and_then(|m| plan(&m)) {
            Ok(steps) => announce(&steps, &mut announced),
            Err(err) => eprintln!("{err:#}"),
        }
    }
    Ok(())
}

/// Hooks do not run in watch mode. One that became due is listed, once.
fn announce(steps: &[Step], announced: &mut BTreeSet<String>) {
    let due: BTreeSet<&String> = steps
        .iter()
        .filter(|step| step.status == Status::Due)
        .filter_map(|step| match &step.action {
            Action::Run { hook, .. } => Some(hook),
            _ => None,
        })
        .collect();
    announced.retain(|hook| due.contains(hook));
    for hook in due {
        if announced.insert(hook.clone()) {
            println!("due, runs on the next apply: hook {hook}");
        }
    }
}

/// Bring the repo to `~/.config`, whatever is there already, and settle the
/// machine's profile. `false` means the repo does not use punkt yet.
pub fn clone(url: &str, dirs: &Dirs, profile: Option<&str>, git_hooks: bool) -> Result<bool> {
    let dir = &dirs.repo;
    if dir.join(".git").exists() {
        let origin = Repo::open(dir)?.origin_url().unwrap_or_default();
        ensure!(
            same_remote(&origin, url),
            "{dir} is already a repo, with origin `{origin}`"
        );
    } else if dir
        .read_dir()
        .is_ok_and(|mut entries| entries.next().is_some())
    {
        repo::clone_into_existing(url, dir)?;
    } else {
        repo::clone(url, dir)?;
    }

    let config_file = dirs.config_file();
    if !config_file.exists() {
        println!("this repo has no punkt/config.yaml: run `punkt init`");
        return Ok(false);
    }
    let config: Config = read_yaml(&config_file)?;
    match profile {
        Some(name) => select_profile(dirs, &config, name)?,
        // Nothing to choose, or a machine that has chosen before.
        None if config.profiles.is_empty() || read_local(dirs)?.profile.is_some() => {}
        None => {
            let names: Vec<&String> = config.profiles.keys().collect();
            ensure!(
                std::io::stdin().is_terminal(),
                "the repo declares profiles and there is no terminal to ask on: \
                 run the clone again with `--profile <NAME>`, one of {}",
                context::profile_names(&config)
            );
            let chosen = Select::new()
                .with_prompt("Profile for this machine")
                .items(&names)
                .default(0)
                .interact()?;
            select_profile(dirs, &config, names[chosen])?;
        }
    }
    if git_hooks {
        install_git_hooks(&Repo::open(dir)?)?;
    }
    Ok(true)
}

/// Two spellings of one remote: with or without `.git` or a trailing
/// slash, or two paths to the same directory.
fn same_remote(a: &str, b: &str) -> bool {
    let bare = |url: &str| {
        let url = url.trim_end_matches('/');
        url.strip_suffix(".git").unwrap_or(url).to_owned()
    };
    let real = |url: &str| std::fs::canonicalize(url).ok();
    bare(a) == bare(b) || real(a).is_some_and(|a| Some(a) == real(b))
}

const GIT_HOOKS: [(&str, &str); 2] = [
    ("post-merge", "#!/bin/sh\nexec punkt apply\n"),
    (
        "post-rewrite",
        "#!/bin/sh\nif [ \"$1\" = rebase ]; then exec punkt apply; fi\n",
    ),
];

/// Hooks that already exist are left as they are.
pub fn install_git_hooks(repo: &Repo) -> Result<()> {
    for (name, script) in GIT_HOOKS {
        let path = repo.hooks_dir().join(name);
        match std::fs::read_to_string(&path) {
            Ok(installed) if installed == script => {}
            Ok(_) => eprintln!("{path} exists, left as it is: add `punkt apply` to it"),
            Err(_) => write_atomic(&path, script.as_bytes(), Mode(0o755))?,
        }
    }
    Ok(())
}

/// The git hooks that are still exactly what punkt installed.
fn own_git_hooks(repo: &Repo) -> Vec<Utf8PathBuf> {
    let installed = |(name, script): (&str, &str)| {
        let path = repo.hooks_dir().join(name);
        std::fs::read_to_string(&path)
            .is_ok_and(|text| text == script)
            .then_some(path)
    };
    GIT_HOOKS.into_iter().filter_map(installed).collect()
}

/// Add punkt to a repo that does not use it yet. It changes tracked files,
/// so it shows them as a diff and leaves the commit to the user.
pub fn init(dirs: &Dirs, git_hooks: bool) -> Result<()> {
    let Ok(repo) = Repo::open(&dirs.repo) else {
        bail!(
            "{0} is not a git work tree: run `git init {0}` first",
            dirs.repo
        );
    };
    let config_file = dirs.config_file();
    if config_file.exists() {
        println!("{config_file} exists: nothing to do");
        return Ok(());
    }

    let config = starter_config(&existing_links(dirs, &repo));
    yaml_serde::from_str::<Config>(&config).context("the starter config does not parse")?;
    let ignore_file = dirs.repo.join(".gitignore");
    let ignore = std::fs::read_to_string(&ignore_file).unwrap_or_default();
    let mut ignored = ignore.clone();
    let mut private = vec![
        ("punkt/local.yaml", "/punkt/local.yaml".to_owned()),
        ("punkt/state/state.json", "/punkt/state/".to_owned()),
    ];
    private.extend(INSTALLER_FILES.map(|path| (path, format!("/{path}"))));
    for (path, line) in private {
        if !repo.is_ignored(Utf8Path::new(path))? {
            if !ignored.is_empty() && !ignored.ends_with('\n') {
                ignored.push('\n');
            }
            ignored.push_str(&line);
            ignored.push('\n');
        }
    }
    show_diff("punkt/config.yaml", "", &config);
    show_diff(".gitignore", &ignore, &ignored);

    write_atomic(&config_file, config.as_bytes(), Mode(0o644))?;
    if !dirs.local_file().exists() {
        write_atomic(&dirs.local_file(), LOCAL.as_bytes(), Mode(0o644))?;
    }
    if ignored != ignore {
        write_atomic(&ignore_file, ignored.as_bytes(), Mode(0o644))?;
    }
    if git_hooks {
        install_git_hooks(&repo)?;
    }
    // Whitelist rules, such as `/*` with negations, hide new files from git.
    if Repo::open(&dirs.repo)?.is_ignored(Utf8Path::new("punkt/config.yaml"))? {
        println!("punkt/config.yaml is ignored: add a negation for it to .gitignore");
    }
    println!("review the changes, then `git add punkt/config.yaml .gitignore`");
    Ok(())
}

/// The starter `local.yaml`: the starter config declares no profiles, so
/// there is none to choose yet.
const LOCAL: &str = "# What this machine chooses. Never tracked.\n# profile: work\n";

/// Symlinks at the top of the home directory that already point into the
/// repo: source -> targets, as `links:` wants them.
fn existing_links(dirs: &Dirs, repo: &Repo) -> BTreeMap<String, Vec<String>> {
    let mut links: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Ok(entries) = dirs.home.read_dir_utf8() else {
        return links;
    };
    for entry in entries.flatten() {
        let Ok(points_at) = entry.path().read_link_utf8() else {
            continue;
        };
        let Ok(source) = points_at.strip_prefix(&dirs.repo) else {
            continue;
        };
        if !source.as_str().is_empty() && repo.holds(source) {
            let target = format!("~/{}", entry.file_name());
            links.entry(source.to_string()).or_default().push(target);
        }
    }
    for targets in links.values_mut() {
        targets.sort();
    }
    links
}

fn starter_config(links: &BTreeMap<String, Vec<String>>) -> String {
    let mut found = String::new();
    if !links.is_empty() {
        found.push_str(
            "# Found at the top of your home directory, already pointing here.\nlinks:\n",
        );
        for (source, targets) in links {
            let targets: Vec<String> = targets.iter().map(|target| scalar(target)).collect();
            let targets = match targets.as_slice() {
                [one] => one.clone(),
                many => format!("[{}]", many.join(", ")),
            };
            found.push_str("  ");
            found.push_str(&scalar(source));
            found.push_str(": ");
            found.push_str(&targets);
            found.push('\n');
        }
        found.push('\n');
    }
    format!(
        r#"# punkt: ~/.config is the repo, and this file lists the exceptions.
version: 1

# Values for templates, for path strings and for `when:` in this file.
# vars:
#   email: me@example.com

# A profile is a named overlay of vars. Once any is declared, every machine
# uses exactly one: `punkt clone` asks for it, `punkt profile use` changes it.
# profiles:
#   home: {{}}
#   work:
#     vars:
#       email: me@work.example

{found}# Repo path -> where it must also appear.
# links:
#   ssh: ~/.ssh                                # a whole directory
#   shell/profile: [~/.profile, ~/.zprofile]   # one source, two targets
#   bin/*: ~/.local/bin/{{{{ name }}}}             # glob with a templated target
#   ssh/sshd_config:                           # long form
#     to: /etc/ssh/sshd_config
#     copy: true
#     sudo: true
#     when: os == "macos"

# A tracked *.tmpl renders next to itself without any entry.
# templates:
#   files:
#     git/user.tmpl:
#       mode: "0600"

# A tracked *.age decrypts next to itself without any entry.
# encryption:
#   key:
#     - file: ~/.local/share/punkt/key

# Commands around an apply, in the order written.
# hooks:
#   after:
#     - name: brew-bundle
#       run: brew bundle install --file=homebrew/Brewfile
#       watch: homebrew/Brewfile
"#
    )
}

/// A string as YAML: plain where that is safe, quoted everywhere else.
fn scalar(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./~- ".contains(c);
    let edges = !text.starts_with([' ', '-']) && !text.ends_with(' ');
    // Words and numbers that YAML would not read as a string.
    let word = ["true", "false", "yes", "no", "on", "off", "null", "~"]
        .contains(&text.to_ascii_lowercase().as_str());
    let number = text.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    if !text.is_empty() && edges && !word && !number && text.chars().all(plain) {
        text.to_owned()
    } else {
        serde_json::Value::from(text).to_string()
    }
}

fn show_diff(label: &str, old: &str, new: &str) {
    let diff = TextDiff::from_lines(old, new);
    print!("{}", diff.unified_diff().header(label, label));
}

/// Move a file from outside into the repo, add its link entry and link it
/// back to where it was.
pub fn adopt(dirs: &Dirs, path: &Utf8Path, repo_path: Option<&Utf8Path>) -> Result<()> {
    let mut m = Machine::load(dirs.clone())?;
    let path = camino::absolute_utf8(path)?;
    ensure!(path.symlink_metadata().is_ok(), "{path} does not exist");
    ensure!(!path.is_symlink(), "{path} is a symlink, not a file");
    ensure!(
        !path.starts_with(&dirs.repo),
        "{path} is in the repo already"
    );
    let name = path.file_name().context("a file has a name")?;
    let source = match repo_path {
        Some(given) => given.to_owned(),
        None => Utf8PathBuf::from(name.trim_start_matches('.')),
    };
    let inside = source
        .components()
        .all(|part| matches!(part, camino::Utf8Component::Normal(_)));
    ensure!(
        inside && !source.as_str().is_empty(),
        "`{source}` is not a path inside the repo"
    );
    let moved = dirs.repo.join(&source);
    ensure!(!moved.exists(), "{moved} exists already");
    ensure!(
        !m.config.links.contains_key(source.as_str()),
        "links: has an entry for {source} already"
    );
    let to = match path.strip_prefix(&dirs.home) {
        Ok(rest) => format!("~/{rest}"),
        Err(_) => path.to_string(),
    };

    // The entry is added as text, which keeps every comment. Parsing the
    // result says whether it landed where it should.
    let config_file = dirs.config_file();
    let old = std::fs::read_to_string(&config_file)?;
    let new = add_link(&old, source.as_str(), &to);
    let landed = yaml_serde::from_str::<Config>(&new).is_ok_and(|config| {
        config
            .links
            .get(source.as_str())
            .is_some_and(|link| link.to == [to.as_str()])
    });
    ensure!(
        landed,
        "could not add the entry to {config_file}: add `{}: {}` under links: yourself",
        scalar(source.as_str()),
        scalar(&to)
    );
    show_diff("punkt/config.yaml", &old, &new);

    std::fs::create_dir_all(moved.parent().context("a file has a parent")?)?;
    std::fs::rename(&path, &moved).with_context(|| format!("moving {path} to {moved}"))?;
    write_atomic(&config_file, new.as_bytes(), Mode(0o644))?;
    let link = Step {
        status: Status::Missing,
        action: Action::Link {
            source: moved,
            target: path,
        },
    };
    let result = apply(vec![link], &mut m, Conflicts::Skip);
    m.state.save(&dirs.state_file())?;
    result?;
    println!("track it with `git add {source} punkt/config.yaml`");
    Ok(())
}

/// Put `source: to` at the end of the `links:` block, or start the block.
fn add_link(config: &str, source: &str, to: &str) -> String {
    let entry = format!("{}: {}", scalar(source), scalar(to));
    let mut lines: Vec<String> = config.lines().map(str::to_owned).collect();
    let Some(start) = lines.iter().position(|line| line.trim_end() == "links:") else {
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        lines.extend([String::new(), "links:".to_owned(), format!("  {entry}")]);
        return lines.join("\n") + "\n";
    };
    // The block ends where the next top-level key starts.
    let top_level = |line: &String| line.starts_with(|c: char| !c.is_whitespace() && c != '#');
    let rest = lines[start + 1..].iter();
    let end = rest
        .clone()
        .position(top_level)
        .map_or(lines.len(), |next| start + 1 + next);
    let block = &lines[start + 1..end];
    let entries = |line: &&String| line.starts_with([' ', '\t']) && !line.trim().is_empty();
    let indent = block
        .iter()
        .find(|line| entries(line) && !line.trim_start().starts_with('#'))
        .map_or("  ", |line| &line[..line.len() - line.trim_start().len()])
        .to_owned();
    let last = block.iter().rposition(|line| entries(&line));
    let at = last.map_or(start + 1, |last| start + 2 + last);
    lines.insert(at, format!("{indent}{entry}"));
    lines.join("\n") + "\n"
}

/// The declared profiles, with a mark on the one this machine uses.
pub fn profiles(dirs: &Dirs) -> Result<()> {
    let config: Config = read_yaml(&dirs.config_file())?;
    let local = read_local(dirs)?;
    for name in config.profiles.keys() {
        let mark = if local.profile.as_ref() == Some(name) {
            '*'
        } else {
            ' '
        };
        println!("{mark} {name}");
    }
    Ok(())
}

/// `punkt profile use <name>`: make it the machine's one profile.
pub fn use_profile(dirs: &Dirs, name: &str) -> Result<()> {
    select_profile(dirs, &read_yaml(&dirs.config_file())?, name)
}

fn select_profile(dirs: &Dirs, config: &Config, name: &str) -> Result<()> {
    context::declared(config, name)?;
    // local.yaml is short and never committed, so it is rewritten whole.
    let local_file = dirs.local_file();
    let mut local = if local_file.exists() {
        read_yaml::<Option<yaml_serde::Mapping>>(&local_file)?.unwrap_or_default()
    } else {
        yaml_serde::Mapping::new()
    };
    // punkt 0.1 kept a list here, which no longer loads.
    local.remove("profiles");
    local.insert("profile".into(), name.into());
    write_atomic(
        &local_file,
        yaml_serde::to_string(&local)?.as_bytes(),
        Mode(0o644),
    )
}

/// Remove every link, output and git hook punkt created.
pub fn unlink(dirs: &Dirs, dry_run: bool) -> Result<()> {
    let mut m = Machine::load(dirs.clone())?;
    let steps = plan::removals(&m, &BTreeSet::new());
    let git_hooks = own_git_hooks(&m.repo);
    if dry_run {
        for step in &steps {
            println!("{:9}{}", step.status, step.action);
        }
        for hook in git_hooks {
            println!("{:9}remove {hook}", Status::Stale);
        }
        return Ok(());
    }
    let result = apply(steps, &mut m, Conflicts::Skip);
    m.state.save(&dirs.state_file())?;
    result?;
    for hook in git_hooks {
        println!("remove {hook}");
        std::fs::remove_file(hook)?;
    }
    Ok(())
}

/// Collects problems where every other command stops at the first.
#[derive(Default)]
struct Report {
    checked: usize,
    problems: usize,
}

impl Report {
    fn check<T>(&mut self, what: impl Display, result: Result<T>) -> Option<T> {
        self.checked += 1;
        result
            .inspect_err(|err| self.problem(&what, format!("{err:#}")))
            .ok()
    }

    fn problem(&mut self, what: impl Display, why: impl Display) {
        self.problems += 1;
        println!("problem  {what}: {why}");
    }
}

/// Run the plan's checks entry by entry and report all failures.
pub fn doctor(dirs: &Dirs) -> Result<()> {
    let mut report = Report::default();
    let loaded = Machine::load(dirs.clone());
    let Some(m) = report.check("setup", loaded) else {
        bail!("the setup has to load before anything else can be checked");
    };

    let mut steps = Vec::new();
    for (source, output) in plan::secrets(&m) {
        let step = report.check(source, plan::plan_secret(&m, source, output));
        steps.extend(step.flatten());
    }
    for template in plan::templates(&m, &steps) {
        let step = report.check(&template, plan::plan_template(&m, &template, &steps));
        steps.extend(step.flatten());
    }
    for (pattern, link) in &m.config.links {
        let planned = report.check(pattern, plan::plan_link(&m, pattern, link, &steps));
        steps.extend(planned.unwrap_or_default());
    }
    report.check("targets", plan::unique_targets(&steps));

    // A link is broken when what it points at is gone.
    for step in &steps {
        if let Action::Link { source, target } = &step.action
            && !source.exists()
        {
            report.problem(target, format!("points at {source}, which does not exist"));
        }
    }
    let hooks = &m.config.hooks;
    for hook in hooks.before.iter().chain(&hooks.after) {
        let name = format!("hook {}", hook.name);
        report.check(&name, plan::plan_hook(hook, &m, &steps));
        // A watched file that does not exist hashes as empty, so a typo
        // would never make the hook due.
        for watched in &hook.watch {
            let path = dirs.repo.join(watched);
            if plan::rendered(&steps, &path).is_none() && !path.exists() {
                report.problem(&name, format!("watches {watched}, which does not exist"));
            }
        }
    }

    let sealed = |step: &&Step| matches!(step.action, Action::Decrypt { .. });
    if steps.iter().any(|step| sealed(&step)) {
        report.checked += 1;
        if m.keys.is_empty() {
            report.problem(
                "key",
                "the repo holds secrets, and encryption.key lists no source",
            );
        } else if let Some(missing) = m.keys.files().find(|file| !file.exists()) {
            report.problem("key", format!("{missing} does not exist"));
        } else if let Some(key) = m.keys.key() {
            for step in steps.iter().filter(sealed) {
                if let Action::Decrypt { source, .. } = &step.action
                    && !std::fs::read(source).is_ok_and(|cipher| key.opens(&cipher))
                {
                    report.problem(source, "the key does not open it");
                }
            }
        } else {
            report.problem("key", "no key source answered");
        }
    }
    for (name, _) in GIT_HOOKS {
        if !m.repo.hooks_dir().join(name).exists() {
            println!("note     git hook {name} is not installed: a pull will not apply by itself");
        }
    }
    for path in INSTALLER_FILES {
        if dirs.repo.join(path).exists() && !m.repo.is_ignored(Utf8Path::new(path))? {
            println!("note     {path} belongs to this machine: add `/{path}` to .gitignore");
        }
    }

    ensure!(
        report.problems == 0,
        "{} of {} checks found a problem",
        report.problems,
        report.checked
    );
    println!("ok       {} checks, no problems", report.checked);
    Ok(())
}

/// Encrypt new and edited secrets. `paths` name plaintext files; with none,
/// every unsealed secret is taken.
pub fn seal(dirs: &Dirs, paths: &[Utf8PathBuf]) -> Result<()> {
    let mut m = Machine::load(dirs.clone())?;
    let suffix = m.config.encryption.suffix.clone();
    let outputs: Vec<Utf8PathBuf> = if paths.is_empty() {
        let unsealed = |step: Step| (step.status == Status::Unsealed).then_some(step.action);
        let edited = plan(&m)?.into_iter().filter_map(unsealed);
        edited
            .filter_map(|action| action.target().map(ToOwned::to_owned))
            .collect()
    } else {
        paths.iter().map(|path| dirs.repo.join(path)).collect()
    };
    if outputs.is_empty() {
        return Ok(());
    }

    let public = public_key(&mut m)?;
    for path in outputs {
        let output = path
            .strip_prefix(&dirs.repo)
            .context("a secret lives in the repo")?;
        let source = Utf8PathBuf::from(format!("{output}{}", suffix.as_str()));
        let plain = std::fs::read(&path).with_context(|| format!("reading {path}"))?;
        // age output is random: sealing what is already sealed would only
        // dirty the work tree.
        let last = m.state.secrets.get(&path);
        let sealed = last.is_some_and(|last| last.plain == hash(&plain));
        if sealed && m.repo.is_tracked(&source) {
            continue;
        }
        let cipher = crypt::seal(&public, &plain)?;
        write_atomic(&dirs.repo.join(&source), cipher.as_bytes(), Mode(0o644))?;
        println!("sealed {source}");

        if m.repo.is_tracked(output) {
            println!(
                "{output} is tracked in plaintext: run `git rm --cached {output}`; history keeps it"
            );
        } else if !m.repo.is_ignored(output)? {
            println!("add `/{output}` to .gitignore");
        }
        if m.repo.is_ignored(&source)? {
            println!("add `!/{source}` to .gitignore");
        }
        let seen = Sealed {
            cipher: hash(&cipher),
            plain: hash(&plain),
        };
        m.state.secrets.insert(path, seen);
    }
    m.state.save(&dirs.state_file())
}

/// The public half: from the state, or from one unlock that also checks the
/// key against a secret the repo already holds.
fn public_key(m: &mut Machine) -> Result<String> {
    if let Some(public) = &m.state.public_key {
        return Ok(public.clone());
    }
    let key = m
        .keys
        .key()
        .context("sealing needs the key once on each machine")?;
    if let Some((existing, _)) = plan::secrets(m).next() {
        let cipher = std::fs::read(m.dirs.repo.join(existing))?;
        ensure!(
            key.opens(&cipher),
            "this key does not open {existing}: it is not the key this repo is sealed with"
        );
    }
    m.state.public_key = Some(key.public.clone());
    Ok(key.public.clone())
}

/// Re-encrypt every secret from the old key to the current one. `-` reads
/// the old key from standard input.
pub fn rekey(dirs: &Dirs, old_key: &Utf8Path) -> Result<()> {
    let mut m = Machine::load(dirs.clone())?;
    let text = if old_key == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    } else {
        std::fs::read_to_string(old_key).with_context(|| format!("reading {old_key}"))?
    };
    let old = Key::parse(&text, "--old-key", Terminal)?;
    let new = m.keys.key().context("rekey needs the new key")?;
    let secrets: Vec<(Utf8PathBuf, Utf8PathBuf)> = plan::secrets(&m)
        .map(|(source, output)| (source.to_owned(), output.to_owned()))
        .collect();
    for (source, output) in secrets {
        let file = dirs.repo.join(&source);
        let plain = old
            .open(&std::fs::read(&file)?)
            .with_context(|| format!("the old key does not open {source}"))?;
        let cipher = crypt::seal(&new.public, &plain)?;
        write_atomic(&file, cipher.as_bytes(), Mode(0o644))?;
        println!("rekeyed {source}");
        // Where this machine holds the plaintext, the record follows.
        if let Some(last) = m.state.secrets.get_mut(&dirs.repo.join(output)) {
            last.cipher = hash(&cipher);
        }
    }
    m.state.public_key = Some(new.public.clone());
    m.state.save(&dirs.state_file())
}

/// Print a new key to stdout and its public half to stderr.
pub fn keygen(passphrase: bool) -> Result<()> {
    let (key, public) = crypt::generate();
    eprintln!("public key: {public}");
    if passphrase {
        let chosen = Password::new()
            .with_prompt("Passphrase")
            .with_confirmation("Repeat the passphrase", "the two differ")
            .interact()?;
        print!("{}", crypt::wrap(&key, chosen)?);
    } else {
        println!("{key}");
    }
    Ok(())
}

/// Hook and profile names for the completion scripts. A machine without a
/// config still gets a script, just without names.
pub fn names(dirs: &Dirs) -> (Vec<String>, Vec<String>) {
    let Ok(config) = read_yaml::<Config>(&dirs.config_file()) else {
        return (Vec::new(), Vec::new());
    };
    let hooks = config.hooks.before.iter().chain(&config.hooks.after);
    (
        hooks.map(|hook| hook.name.clone()).collect(),
        config.profiles.into_keys().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_joins_the_links_block_and_comments_stay() {
        let config =
            "version: 1\nlinks:\n    ssh: ~/.ssh   # keys\n    # more to come\n\nhooks: {}\n";
        assert_eq!(
            add_link(config, "shell/hushlogin", "~/.hushlogin"),
            "version: 1\nlinks:\n    ssh: ~/.ssh   # keys\n    # more to come\n    shell/hushlogin: ~/.hushlogin\n\nhooks: {}\n"
        );
    }

    #[test]
    fn a_config_without_links_gets_the_block() {
        assert_eq!(
            add_link("version: 1\n# links:\n", "a b", "~/My Files/a b"),
            "version: 1\n# links:\n\nlinks:\n  a b: ~/My Files/a b\n"
        );
    }

    #[test]
    fn scalars_are_quoted_only_when_yaml_needs_it() {
        assert_eq!(scalar("~/.ssh"), "~/.ssh");
        assert_eq!(scalar("bin/hello world"), "bin/hello world");
        assert_eq!(scalar("true"), "\"true\"");
        assert_eq!(scalar("ssh"), "ssh");
        assert_eq!(scalar("0600"), "\"0600\"");
        assert_eq!(scalar("a: b"), "\"a: b\"");
        assert_eq!(scalar("{{ x }}/y"), "\"{{ x }}/y\"");
    }
}
