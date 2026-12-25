//! Every test gets its own HOME with a small dotfiles repo at ~/.config.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin_cmd;
use tempfile::TempDir;

const CONFIG: &str = r#"version: 1

vars:
  email: me@example.com

profiles:
  home: {}
  work:
    vars:
      email: me@work.example

links:
  shell/profile: [~/.profile, ~/.zprofile]
  bin/*: ~/.local/bin/{{ name }}

templates:
  files:
    git/user.tmpl:
      mode: "0600"

hooks:
  after:
    - name: brew-bundle
      run: echo bundle >> ~/hooks.log
      watch: homebrew/Brewfile
"#;

const IGNORE: &str = "/git/user\n/punkt/local.yaml\n/punkt/state/\n";

struct Home(TempDir);

impl Home {
    /// A home directory with nothing in it.
    fn empty() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn new() -> Self {
        let home = Self::empty();
        home.write(".gitignore", IGNORE);
        home.write("git/user.tmpl", "[user]\n\temail = {{ email }}\n");
        home.write("shell/profile", "export EDITOR=nvim\n");
        home.write("bin/hello", "#!/bin/sh\necho hello\n");
        home.write("homebrew/Brewfile", "brew \"fish\"\n");
        home.write("punkt/config.yaml", CONFIG);
        // Ignored, so a clone of this repo has to choose for itself.
        home.write("punkt/local.yaml", "profile: home\n");
        // Fixtures may use the git binary. punkt itself never does.
        home.git(&["init", "--quiet", "--initial-branch", "main"]);
        home.commit("fixture");
        home
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn repo(&self) -> PathBuf {
        self.path().join(".config")
    }

    /// Write a file in the repo.
    fn write(&self, file: &str, content: &str) {
        let path = self.repo().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// Read a file in the repo.
    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repo().join(file)).unwrap()
    }

    fn mode(&self, file: &str) -> u32 {
        let metadata = std::fs::metadata(self.repo().join(file)).unwrap();
        metadata.permissions().mode() & 0o7777
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args([
                "-c",
                "user.name=punkt",
                "-c",
                "user.email=punkt@example.com",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("HOME", self.path())
            .env("PATH", path_with_punkt())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let text =
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {text}");
        self.shorten(&text)
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "--message", message]);
    }

    fn command(&self, args: &[&str]) -> assert_cmd::Command {
        let mut command = cargo_bin_cmd!("punkt");
        command
            .args(args)
            .env("HOME", self.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("PUNKT_KEY");
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run punkt in this home and return what it printed, with the temp path shortened to `~`.
    fn punkt(&self, args: &[&str]) -> String {
        let output = self.output(args);
        let text =
            String::from_utf8(output.stdout).unwrap() + &String::from_utf8_lossy(&output.stderr);
        self.shorten(&text)
    }

    /// Like `punkt`, for a run that has to succeed.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.output(args);
        let text = self.punkt_text(&output);
        assert!(output.status.success(), "punkt {args:?}: {text}");
        text
    }

    /// Like `punkt`, for a run that has to fail.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.output(args);
        let text = self.punkt_text(&output);
        assert!(!output.status.success(), "punkt {args:?}: {text}");
        text
    }

    fn punkt_text(&self, output: &Output) -> String {
        let text =
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        self.shorten(&text)
    }

    fn shorten(&self, text: &str) -> String {
        text.replace(self.path().to_str().unwrap(), "~")
    }

    /// A second machine: an empty home that clones this one's repo.
    fn cloned(&self) -> Self {
        let other = Self::empty();
        other.ok(&["clone", "--profile", "home", self.repo().to_str().unwrap()]);
        other
    }

    /// Set up encryption with a fresh key in `~/key`, outside the repo.
    fn with_key(&self) -> String {
        let key = String::from_utf8(self.output(&["keygen"]).stdout).unwrap();
        std::fs::write(self.path().join("key"), &key).unwrap();
        let config = self.read("punkt/config.yaml");
        self.write(
            "punkt/config.yaml",
            &format!("{config}\nencryption:\n  key:\n    - file: ~/key\n"),
        );
        key
    }
}

/// git runs its hooks with this PATH, so `punkt` resolves to the test binary.
fn path_with_punkt() -> String {
    let binary = assert_cmd::cargo::cargo_bin!("punkt");
    let dir = binary.parent().unwrap().to_str().unwrap();
    format!("{dir}:{}", std::env::var("PATH").unwrap())
}

#[test]
fn apply_converges_and_leaves_git_clean() {
    let home = Home::new();
    insta::assert_snapshot!("fresh", home.punkt(&["status"]));
    // No command is the status.
    assert_eq!(home.punkt(&[]), home.punkt(&["status"]));

    insta::assert_snapshot!("first_apply", home.ok(&["apply"]));
    insta::assert_snapshot!("applied", home.punkt(&["status"]));
    assert_eq!(home.git(&["status", "--porcelain"]), "");
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@example.com\n");
    assert_eq!(home.mode("git/user"), 0o600);
    let linked = std::fs::read_link(home.path().join(".local/bin/hello")).unwrap();
    assert_eq!(linked, home.repo().join("bin/hello"));

    // A second apply changes nothing and runs no hooks.
    assert_eq!(home.ok(&["apply"]), "");
    let log = std::fs::read_to_string(home.path().join("hooks.log")).unwrap();
    assert_eq!(log, "bundle\n");
}

#[test]
fn a_profile_changes_the_render_and_diff_shows_it() {
    let home = Home::new();
    home.ok(&["apply"]);
    insta::assert_snapshot!("profiles", home.ok(&["profile"]));

    // Another machine's result, without changing this one.
    insta::assert_snapshot!("preview", home.ok(&["diff", "--profile", "work"]));
    assert_eq!(home.ok(&["diff"]), "");

    home.ok(&["profile", "use", "work"]);
    assert_eq!(home.read("punkt/local.yaml"), "profile: work\n");
    insta::assert_snapshot!("profiles_work", home.ok(&["profile"]));
    insta::assert_snapshot!("diff", home.ok(&["diff"]));
    home.ok(&["apply"]);
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@work.example\n");

    // `local.yaml` wins over the profile.
    home.write(
        "punkt/local.yaml",
        "profile: work\nvars:\n  email: me@client.example\n",
    );
    home.ok(&["apply"]);
    assert_eq!(
        home.read("git/user"),
        "[user]\n\temail = me@client.example\n"
    );
    insta::assert_snapshot!(
        "undeclared_profile",
        home.fails(&["profile", "use", "wrok"])
    );
    // Switching keeps the other keys, and takes exactly one name.
    home.ok(&["profile", "use", "home"]);
    assert_eq!(
        home.read("punkt/local.yaml"),
        "profile: home\nvars:\n  email: me@client.example\n"
    );
    home.fails(&["profile", "use"]);
    home.fails(&["profile", "use", "home", "work"]);
}

#[test]
fn a_machine_always_has_one_profile() {
    let home = Home::new();
    // A machine that has not chosen does nothing until it has.
    home.write("punkt/local.yaml", "# nothing yet\n");
    insta::assert_snapshot!("no_profile", home.fails(&["apply"]));
    assert!(!home.repo().join("git/user").exists());
    insta::assert_snapshot!("profiles_none", home.ok(&["profile"]));
    // A preview names its own.
    home.ok(&["status", "--profile", "work"]);

    // The list punkt 0.1 wrote is replaced, not kept beside the new key.
    home.write("punkt/local.yaml", "profiles: [work]\n");
    home.fails(&["apply"]);
    home.ok(&["profile", "use", "work"]);
    assert_eq!(home.read("punkt/local.yaml"), "profile: work\n");
    home.ok(&["apply"]);

    // A repo without profiles has nothing to choose.
    let plain = CONFIG.replace(
        "profiles:\n  home: {}\n  work:\n    vars:\n      email: me@work.example\n",
        "",
    );
    home.write("punkt/config.yaml", &plain);
    insta::assert_snapshot!("profile_not_declared", home.fails(&["apply"]));
    home.write("punkt/local.yaml", "");
    home.ok(&["apply"]);
}

#[test]
fn an_edited_output_is_a_conflict_until_backed_up() {
    let home = Home::new();
    home.ok(&["apply"]);
    home.write("git/user", "[user]\n\temail = edited@example.com\n");
    insta::assert_snapshot!("conflict_status", home.punkt(&["status"]));
    insta::assert_snapshot!("conflict_skipped", home.ok(&["apply"]));
    assert_eq!(
        home.read("git/user"),
        "[user]\n\temail = edited@example.com\n"
    );

    insta::assert_snapshot!("conflict_backup", home.ok(&["apply", "--backup"]));
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@example.com\n");
    let backup = home.repo().join("punkt/state/backup");
    let kept = backup.join(home.repo().join("git/user").strip_prefix("/").unwrap());
    assert_eq!(
        std::fs::read_to_string(kept).unwrap(),
        "[user]\n\temail = edited@example.com\n"
    );
    assert_eq!(home.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_changed_template_updates_its_own_output() {
    let home = Home::new();
    home.ok(&["apply"]);
    home.write(
        "git/user.tmpl",
        "[user]\n\temail = {{ email }}\n\tname = An\n",
    );
    insta::assert_snapshot!("changed", home.punkt(&["status"]));
    home.ok(&["apply"]);
    assert_eq!(
        home.read("git/user"),
        "[user]\n\temail = me@example.com\n\tname = An\n"
    );

    // An error keeps the last good output.
    home.write("git/user.tmpl", "{% if %}\n");
    let broken = home.fails(&["apply"]);
    assert!(broken.contains("git/user.tmpl"), "{broken}");
    assert!(home.read("git/user").contains("name = An"));

    // An undefined name is an error, never an empty string.
    home.write("git/user.tmpl", "{{ emial }}\n");
    let undefined = home.fails(&["apply"]);
    assert!(undefined.contains("undefined"), "{undefined}");
}

#[test]
fn a_watched_file_makes_its_hook_due() {
    let home = Home::new();
    home.ok(&["apply"]);
    assert_eq!(home.ok(&["apply", "--dry-run"]), "");

    home.write("homebrew/Brewfile", "brew \"fish\"\nbrew \"git\"\n");
    insta::assert_snapshot!("hook_due", home.ok(&["apply", "--dry-run"]));
    let log = || std::fs::read_to_string(home.path().join("hooks.log")).unwrap();
    assert_eq!(log(), "bundle\n");

    // `--no-hooks` leaves it due, and a plain apply runs it once.
    assert_eq!(home.ok(&["apply", "--no-hooks"]), "");
    home.ok(&["apply"]);
    home.ok(&["apply"]);
    assert_eq!(log(), "bundle\nbundle\n");

    // `run` does not ask whether it is due.
    insta::assert_snapshot!("run", home.ok(&["run", "brew-bundle"]));
    assert_eq!(log(), "bundle\nbundle\nbundle\n");
    insta::assert_snapshot!("run_unknown", home.fails(&["run", "brew"]));
}

#[test]
fn a_hook_watches_a_rendered_output_and_sees_the_variables() {
    let home = Home::new();
    let config = CONFIG.replace(
        "run: echo bundle >> ~/hooks.log\n      watch: homebrew/Brewfile",
        "run: echo \"$PUNKT_VAR_EMAIL $PUNKT_PROFILE\" >> ~/hooks.log\n      watch: git/user",
    );
    home.write("punkt/config.yaml", &config);
    home.ok(&["apply"]);
    home.ok(&["apply"]);
    home.ok(&["profile", "use", "work"]);
    // The template renders something new, and the hook runs in the same apply.
    home.ok(&["apply"]);
    home.ok(&["apply"]);
    let log = std::fs::read_to_string(home.path().join("hooks.log")).unwrap();
    assert_eq!(log, "me@example.com home\nme@work.example work\n");
}

#[test]
fn a_failed_hook_stops_the_apply_and_stays_due() {
    let home = Home::new();
    home.write(
        "punkt/config.yaml",
        &CONFIG.replace("echo bundle >> ~/hooks.log", "exit 3"),
    );
    insta::assert_snapshot!("hook_failed", home.fails(&["apply"]));
    assert!(
        home.punkt(&["status"])
            .contains("due      hook   brew-bundle")
    );
    // What was done before the failure is not repeated.
    assert!(home.punkt(&["status"]).contains("ok       render"));
}

#[test]
fn a_removed_link_is_pruned() {
    let home = Home::new();
    home.ok(&["apply"]);
    let config = CONFIG.replace("  shell/profile: [~/.profile, ~/.zprofile]\n", "");
    home.write(
        "punkt/config.yaml",
        &config.replace("mode: \"0600\"", "when: false"),
    );
    insta::assert_snapshot!("stale", home.punkt(&["status"]));
    insta::assert_snapshot!("pruned", home.ok(&["apply"]));
    assert!(!home.path().join(".profile").exists());
    assert!(!home.repo().join("git/user").exists());
    assert!(home.path().join(".local/bin/hello").exists());
    assert_eq!(home.ok(&["apply"]), "");
}

#[test]
fn a_file_in_the_way_is_a_conflict_until_adopted() {
    let home = Home::new();
    std::fs::write(home.path().join(".profile"), "export EDITOR=vi\n").unwrap();
    let applied = home.ok(&["apply"]);
    assert!(
        applied.contains("conflict, skipped: link   ~/.profile"),
        "{applied}"
    );
    assert!(home.path().join(".zprofile").is_symlink());

    // The machine's file moves into the repo, where git shows the difference.
    home.ok(&["apply", "--adopt"]);
    assert!(home.path().join(".profile").is_symlink());
    assert_eq!(home.read("shell/profile"), "export EDITOR=vi\n");
    assert_eq!(home.git(&["status", "--porcelain"]), " M shell/profile\n");
}

#[test]
fn a_copy_is_a_real_file_and_drift_is_reported() {
    let home = Home::new();
    let config = CONFIG.replace(
        "  shell/profile: [~/.profile, ~/.zprofile]\n",
        "  shell/profile:\n    to: ~/.profile\n    copy: true\n    mode: \"0640\"\n  git/user: ~/.gituser\n",
    );
    home.write("punkt/config.yaml", &config);
    insta::assert_snapshot!("copy", home.ok(&["apply"]));
    let copy = home.path().join(".profile");
    assert!(!copy.is_symlink());
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        "export EDITOR=nvim\n"
    );
    assert_eq!(
        std::fs::metadata(&copy).unwrap().permissions().mode() & 0o7777,
        0o640
    );
    // A rendered output is a valid link source.
    assert!(home.path().join(".gituser").is_symlink());

    // The source moves on: punkt's own copy follows.
    home.write("shell/profile", "export EDITOR=hx\n");
    assert!(
        home.punkt(&["status"])
            .contains("changed  copy   ~/.profile")
    );
    home.ok(&["apply"]);
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        "export EDITOR=hx\n"
    );

    // The target moves on: a conflict, and the copy stays.
    std::fs::write(&copy, "export EDITOR=vi\n").unwrap();
    assert!(
        home.punkt(&["status"])
            .contains("conflict copy   ~/.profile")
    );
    home.ok(&["apply"]);
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        "export EDITOR=vi\n"
    );
}

#[test]
fn apply_takes_names_that_narrow_it() {
    let home = Home::new();
    insta::assert_snapshot!("narrowed", home.ok(&["apply", "git/user.tmpl"]));
    assert!(!home.path().join(".profile").exists());
    insta::assert_snapshot!("narrowed_hook", home.ok(&["apply", "brew-bundle"]));
    insta::assert_snapshot!("narrowed_nothing", home.fails(&["apply", "git/usr"]));
}

#[test]
fn state_has_to_be_ignored() {
    let home = Home::new();
    home.write(".gitignore", "/git/user\n/punkt/local.yaml\n");
    insta::assert_snapshot!("state_not_ignored", home.fails(&["apply"]));
    assert!(!home.repo().join("punkt/state").exists());
}

#[test]
fn an_output_has_to_be_ignored_and_untracked() {
    let home = Home::new();
    home.write(".gitignore", "/punkt/local.yaml\n/punkt/state/\n");
    insta::assert_snapshot!("output_not_ignored", home.fails(&["apply"]));
    assert!(!home.repo().join("git/user").exists());

    home.write("git/user", "committed by mistake\n");
    home.commit("oops");
    insta::assert_snapshot!("output_tracked", home.fails(&["apply"]));
}

#[test]
fn an_unknown_key_is_an_error() {
    let home = Home::new();
    home.write("punkt/config.yaml", &CONFIG.replace("links:", "linkz:"));
    insta::assert_snapshot!("unknown_key", home.fails(&["status"]));

    home.write("punkt/config.yaml", &CONFIG.replace("\"0600\"", "\"0999\""));
    insta::assert_snapshot!("bad_mode", home.fails(&["status"]));

    let typo = CONFIG.replace("watch: homebrew/Brewfile", "when: profile.wrok");
    home.write("punkt/config.yaml", &typo);
    insta::assert_snapshot!("undefined_in_when", home.fails(&["status"]));

    let shared = CONFIG.replace("~/.zprofile", "~/.local/bin/hello");
    home.write("punkt/config.yaml", &shared);
    insta::assert_snapshot!("shared_target", home.fails(&["status"]));

    let untracked = CONFIG.replace("shell/profile:", "shell/profil:");
    home.write("punkt/config.yaml", &untracked);
    insta::assert_snapshot!("untracked_source", home.fails(&["status"]));

    home.write(
        "punkt/config.yaml",
        &CONFIG.replace("version: 1", "version: 2"),
    );
    insta::assert_snapshot!("newer_version", home.fails(&["status"]));
}

#[test]
fn facts_and_the_profile_can_be_previewed() {
    let home = Home::new();
    home.write("git/user.tmpl", "{{ os }} {{ arch }} {{ profile.work }}\n");
    let config = CONFIG.replace(
        "  bin/*: ~/.local/bin/{{ name }}\n",
        "  bin/*:\n    to: ~/.local/bin/{{ stem }}\n    when: os == \"linux\"\n",
    );
    home.write("punkt/config.yaml", &config);
    let here = home.punkt(&["status"]);
    let there = home.punkt(&["status", "--fact", "os=plan9"]);
    assert_eq!(here.contains("bin/hello"), cfg!(target_os = "linux"));
    assert!(!there.contains("bin/hello"), "{there}");
    let preview = [
        "diff",
        "--fact",
        "os=linux",
        "--fact",
        "arch=riscv",
        "--profile",
        "work",
    ];
    insta::assert_snapshot!("preview_facts", home.ok(&preview));
    insta::assert_snapshot!(
        "unknown_fact",
        home.fails(&["status", "--fact", "oss=linux"])
    );
}

#[test]
fn paths_are_templates_and_dotfiles_render() {
    let home = Home::new();
    home.write(
        "zsh/.zshrc.tmpl",
        "export EMAIL={{ email }}\n{{ run(\"echo generated\") }}\n",
    );
    home.write("ghostty/config.macos", "mac\n");
    home.write("ghostty/config.linux", "linux\n");
    home.write("ssh/config", "Host *\n");
    home.write(
        ".gitignore",
        &format!("{IGNORE}/shell/env\n/ghostty/config\n/ssh/known_hosts\n"),
    );
    let config = CONFIG
        .replace(
            "  bin/*: ~/.local/bin/{{ name }}\n",
            "  ssh: ~/.ssh\n  \"ghostty/config.{{ os }}\": ghostty/config\n",
        )
        .replace(
            "      mode: \"0600\"\n",
            "      mode: \"0600\"\n    zsh/.zshrc.tmpl:\n      to: shell/env\n      readonly: true\n      vars:\n        email: other@example.com\n",
        );
    home.write("punkt/config.yaml", &config);
    home.commit("more");
    home.ok(&["apply"]);

    // A template in a dotfile, with its own output path, mode and variables.
    assert_eq!(
        home.read("shell/env"),
        "export EMAIL=other@example.com\ngenerated\n"
    );
    assert_eq!(home.mode("shell/env"), 0o444);
    // A whole directory is one link, and what an app writes there is the repo's.
    std::fs::write(home.path().join(".ssh/known_hosts"), "github.com\n").unwrap();
    assert_eq!(home.read("ssh/known_hosts"), "github.com\n");
    // A relative target stays in the repo: one plain file per OS.
    let variant = std::fs::read_link(home.repo().join("ghostty/config")).unwrap();
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    assert_eq!(variant, home.repo().join(format!("ghostty/config.{os}")));
    assert_eq!(home.git(&["status", "--porcelain"]), "");
    assert_eq!(home.ok(&["apply"]), "");
}

#[test]
fn completions_carry_hook_names() {
    let home = Home::new();
    for shell in ["bash", "zsh", "fish", "nushell"] {
        let script = home.ok(&["completions", shell]);
        assert!(script.contains("brew-bundle"), "{shell} lacks the hook");
        assert!(script.contains("work"), "{shell} lacks the profile");
    }
    // Without a config there is still a script.
    assert!(Home::empty().ok(&["completions", "fish"]).contains("punkt"));
}

#[test]
fn the_schema_in_the_repo_is_current() {
    let schema = Home::empty().ok(&["schema"]);
    let committed = include_str!("../schema/config.json");
    assert_eq!(schema, committed, "run `mise run schema`");
}

#[test]
fn clone_brings_a_repo_to_an_empty_home() {
    let origin = Home::new();
    let home = Home::empty();
    let url = origin.repo();
    let url = url.to_str().unwrap();
    insta::assert_snapshot!("clone", home.ok(&["clone", "--profile", "work", url]));
    assert_eq!(home.read("punkt/local.yaml"), "profile: work\n");
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@work.example\n");
    assert!(home.path().join(".profile").is_symlink());
    assert_eq!(home.git(&["status", "--porcelain"]), "");

    // Again, with the same origin: the profile is chosen, nothing left to do.
    assert_eq!(home.ok(&["clone", url]), "");
    let other = home.fails(&["clone", "https://example.com/other.git"]);
    assert!(other.contains("is already a repo"), "{other}");
}

#[test]
fn clone_without_a_terminal_needs_the_profile_named() {
    let origin = Home::new();
    let home = Home::empty();
    let url = origin.repo();
    let url = url.to_str().unwrap();
    // The repo arrives, and nothing is applied before the profile is known.
    insta::assert_snapshot!("clone_no_profile", home.fails(&["clone", url]));
    assert!(!home.repo().join("punkt/local.yaml").exists());
    assert!(!home.path().join(".profile").exists());
    insta::assert_snapshot!(
        "clone_undeclared_profile",
        home.fails(&["clone", "--profile", "wrok", url])
    );

    home.ok(&["clone", "--profile", "home", url]);
    assert_eq!(home.read("punkt/local.yaml"), "profile: home\n");
    assert!(home.path().join(".profile").is_symlink());
    // Naming another one on a later clone switches.
    home.ok(&["clone", "--profile", "work", url]);
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@work.example\n");
}

#[test]
fn clone_keeps_the_files_that_are_already_there() {
    let origin = Home::new();
    let home = Home::empty();
    home.write("shell/profile", "export EDITOR=vi\n");
    home.write("nvim/init.lua", "-- local\n");
    let url = origin.repo();
    let clone = ["clone", "--no-git-hooks", "--profile", "home"];
    home.ok(&[&clone[..], &[url.to_str().unwrap()]].concat());
    assert_eq!(home.read("shell/profile"), "export EDITOR=vi\n");
    assert_eq!(
        home.git(&["status", "--porcelain"]),
        " M shell/profile\n?? nvim/\n"
    );
    assert_eq!(home.read("git/user"), "[user]\n\temail = me@example.com\n");
    assert!(!home.repo().join(".git/hooks/post-merge").exists());
    // The scratch directory is gone.
    let leftovers: Vec<_> = std::fs::read_dir(home.repo())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn clone_dry_run_shows_the_plan_and_a_repo_without_punkt_stops() {
    let origin = Home::new();
    let home = Home::empty();
    let url = origin.repo();
    let dry_run = ["clone", "--dry-run", "--profile", "home"];
    let plan = home.ok(&[&dry_run[..], &[url.to_str().unwrap()]].concat());
    assert!(
        plan.contains("missing  render ~/.config/git/user"),
        "{plan}"
    );
    assert!(!home.repo().join("git/user").exists());

    std::fs::remove_file(origin.repo().join("punkt/config.yaml")).unwrap();
    origin.commit("no punkt");
    let bare = Home::empty();
    insta::assert_snapshot!(
        "clone_without_punkt",
        bare.ok(&["clone", origin.repo().to_str().unwrap()])
    );
}

#[test]
fn a_pull_applies_through_the_git_hook() {
    let origin = Home::new();
    let home = origin.cloned();
    assert_eq!(home.mode(".git/hooks/post-merge"), 0o755);

    origin.write(
        "git/user.tmpl",
        "[user]\n\temail = {{ email }}\n\tname = An\n",
    );
    origin.commit("name");
    home.git(&["pull", "--quiet"]);
    assert_eq!(
        home.read("git/user"),
        "[user]\n\temail = me@example.com\n\tname = An\n"
    );
}

#[test]
fn init_scaffolds_a_repo_that_does_not_use_punkt() {
    let home = Home::empty();
    insta::assert_snapshot!("init_no_repo", home.fails(&["init"]));

    home.write("shell/profile", "export EDITOR=nvim\n");
    home.write("ssh/config", "Host *\n");
    home.write(".gitignore", "/ssh/known_hosts\n");
    home.git(&["init", "--quiet", "--initial-branch", "main"]);
    home.commit("before punkt");
    // What a hand-written setup script left behind.
    let link = |source: &str, target: &str| {
        std::os::unix::fs::symlink(home.repo().join(source), home.path().join(target)).unwrap();
    };
    link("ssh", ".ssh");
    link("shell/profile", ".profile");
    link("shell/profile", ".zprofile");

    insta::assert_snapshot!("init", home.ok(&["init"]));
    // The starter config declares no profiles, so there is none to choose.
    assert!(home.read("punkt/local.yaml").contains("# profile: work\n"));
    assert!(home.repo().join(".git/hooks/post-rewrite").exists());
    // The existing links are found, and the first apply takes them over.
    insta::assert_snapshot!("init_status", home.ok(&["status"]));
    assert_eq!(home.ok(&["apply"]), "");
    insta::assert_snapshot!("init_again", home.ok(&["init"]));
    assert_eq!(
        home.git(&["status", "--porcelain"]),
        " M .gitignore\n?? punkt/\n"
    );
}

#[test]
fn adopt_moves_a_file_into_the_repo_and_links_it_back() {
    let home = Home::new();
    home.ok(&["apply"]);
    let outside = home.path().join(".hushlogin");
    std::fs::write(&outside, "quiet\n").unwrap();
    let args = ["adopt", outside.to_str().unwrap(), "shell/hushlogin"];
    insta::assert_snapshot!("adopt", home.ok(&args));
    assert_eq!(home.read("shell/hushlogin"), "quiet\n");
    assert_eq!(
        std::fs::read_link(&outside).unwrap(),
        home.repo().join("shell/hushlogin")
    );
    // The comments and the order of the config survive.
    let config = home.read("punkt/config.yaml");
    assert!(config.contains("  bin/*: ~/.local/bin/{{ name }}\n  shell/hushlogin: ~/.hushlogin\n"));
    assert_eq!(
        config.replace("  shell/hushlogin: ~/.hushlogin\n", ""),
        CONFIG
    );

    // Until it is tracked, punkt says what is missing.
    insta::assert_snapshot!("adopt_untracked", home.fails(&["status"]));
    home.git(&["add", "shell/hushlogin"]);
    assert!(
        home.ok(&["status"])
            .contains("ok       link   ~/.hushlogin")
    );
    insta::assert_snapshot!("adopt_twice", home.fails(&args));
}

#[test]
fn unlink_removes_what_punkt_made() {
    let home = Home::new().cloned();
    home.write("git/user", "edited\n");
    insta::assert_snapshot!("unlink_dry_run", home.ok(&["unlink", "--dry-run"]));
    assert!(home.path().join(".profile").exists());

    home.ok(&["unlink"]);
    assert!(!home.path().join(".profile").exists());
    assert!(!home.path().join(".local/bin/hello").exists());
    assert!(!home.repo().join(".git/hooks/post-merge").exists());
    // An edited output is not punkt's to delete.
    assert_eq!(home.read("git/user"), "edited\n");
    assert_eq!(home.ok(&["unlink", "--dry-run"]), "");
}

#[test]
fn doctor_reports_every_problem() {
    let home = Home::new();
    home.ok(&["apply"]);
    insta::assert_snapshot!("doctor_ok", home.ok(&["doctor"]));

    home.write("git/user.tmpl", "{{ emial }}\n");
    home.write("fish/config.fish.tmpl", "set -x EDITOR nvim\n");
    home.git(&["add", "fish"]);
    let config = CONFIG
        .replace("shell/profile:", "shell/profil:")
        .replace("watch: homebrew/Brewfile", "watch: homebrew/Brewfil");
    home.write("punkt/config.yaml", &config);
    insta::assert_snapshot!("doctor", home.fails(&["doctor"]));
}

#[test]
fn self_update_is_only_for_a_binary_from_the_installer() {
    let home = Home::new();
    // Without a receipt, cargo or a package manager installed this binary.
    insta::assert_snapshot!("self_update_no_receipt", home.fails(&["self", "update"]));

    // A receipt for another directory is not about this binary either.
    let prefix = home.path().join(".local/bin");
    let receipt = format!(
        r#"{{"install_prefix":"{}","binaries":["punkt"],"source":{{"release_type":"github","owner":"AnH0ang","name":"punkt","app_name":"punkt"}},"version":"0.1.0","provider":{{"source":"cargo-dist","version":"0.34.0"}},"modify_path":true}}"#,
        prefix.display()
    );
    home.write("punkt/punkt-receipt.json", &receipt);
    let elsewhere = home.fails(&["self", "update", "--check"]);
    let expected = "Error: the installer put punkt in ~/.local/bin, and this one is ";
    assert!(elsewhere.starts_with(expected), "{elsewhere}");

    // The receipt names this machine's install, so doctor wants it ignored.
    // So do the env scripts that the installer writes when it edits PATH.
    home.write("punkt/env.sh", "export PATH=\"$HOME/.local/bin:$PATH\"\n");
    home.write("punkt/env.fish", "fish_add_path \"$HOME/.local/bin\"\n");
    insta::assert_snapshot!("doctor_receipt", home.ok(&["doctor"]));
}

#[test]
fn a_secret_is_sealed_once_and_decrypted_on_another_machine() {
    let home = Home::new();
    let key = home.with_key();
    home.write(".gitignore", &format!("{IGNORE}/ssh/conf.d/work\n"));
    home.write("ssh/conf.d/work", "Host work\n");
    insta::assert_snapshot!("seal", home.ok(&["seal", "ssh/conf.d/work"]));
    let sealed = home.read("ssh/conf.d/work.age");
    assert!(sealed.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
    home.commit("a secret");

    // Nothing to do here, and sealing again writes nothing.
    assert_eq!(home.ok(&["apply"]).lines().count(), 5);
    assert!(
        home.punkt(&["status"])
            .contains("ok       decrypt ~/.config/ssh/conf.d/work")
    );
    assert_eq!(home.ok(&["seal"]), "");
    assert_eq!(home.ok(&["seal", "ssh/conf.d/work"]), "");
    assert_eq!(home.read("ssh/conf.d/work.age"), sealed);
    assert_eq!(home.git(&["status", "--porcelain"]), "");

    // Another machine, without the key: locked, and the rest goes on.
    let other = Home::empty();
    let locked = other.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    insta::assert_snapshot!("locked", locked);
    assert!(other.repo().join("git/user").exists());

    // With the key, one apply decrypts.
    std::fs::write(other.path().join("key"), &key).unwrap();
    insta::assert_snapshot!("unlocked", other.ok(&["apply"]));
    assert_eq!(other.read("ssh/conf.d/work"), "Host work\n");
    assert_eq!(other.mode("ssh/conf.d/work"), 0o600);
    assert_eq!(other.ok(&["apply"]), "");
    assert_eq!(other.git(&["status", "--porcelain"]), "");

    // An edit is unsealed until `seal`, and `apply` leaves it alone.
    other.write("ssh/conf.d/work", "Host work\n\tUser an\n");
    insta::assert_snapshot!("unsealed", other.punkt(&["status"]));
    assert!(other.ok(&["apply"]).contains("unsealed, skipped"));
    assert_eq!(other.read("ssh/conf.d/work"), "Host work\n\tUser an\n");
    insta::assert_snapshot!("seal_edited", other.ok(&["seal"]));
    assert_eq!(
        other.git(&["status", "--porcelain"]),
        " M ssh/conf.d/work.age\n"
    );
    assert_eq!(other.ok(&["seal"]), "");
    assert_eq!(other.ok(&["apply"]), "");
}

#[test]
fn a_sealed_file_keeps_its_plaintext_until_it_is_tracked() {
    let home = Home::new();
    home.with_key();
    home.write(".gitignore", &format!("{IGNORE}/work\n"));
    home.write("work", "first\n");
    home.ok(&["seal", "work"]);

    // `work.age` waits for `git add`. Until then nothing is stale.
    assert!(!home.punkt(&["status"]).contains("stale"));
    home.ok(&["apply"]);
    assert_eq!(home.read("work"), "first\n");
    assert!(!home.ok(&["unlink", "--dry-run"]).contains(".config/work"));

    // Tracked, it is a secret like any other.
    home.git(&["add", "work.age"]);
    assert!(home.punkt(&["status"]).contains("ok       decrypt"));
    assert_eq!(home.ok(&["apply"]), "");
}

#[test]
fn a_pulled_secret_overwrites_and_an_edit_on_both_sides_is_a_conflict() {
    let home = Home::new();
    let key = home.with_key();
    home.write(".gitignore", &format!("{IGNORE}/work\n"));
    home.write("work", "first\n");
    home.ok(&["seal", "work"]);
    home.commit("a secret");
    let other = Home::empty();
    std::fs::write(other.path().join("key"), &key).unwrap();
    other.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    assert_eq!(other.read("work"), "first\n");

    // The ciphertext changed, as after a pull: the plaintext follows.
    home.write("work", "second\n");
    home.ok(&["seal"]);
    home.commit("second");
    other.git(&["pull", "--quiet"]);
    assert_eq!(other.read("work"), "second\n");

    // Both changed: skipped, and `--backup` takes the repo's version.
    home.write("work", "third\n");
    home.ok(&["seal"]);
    home.commit("third");
    other.write("work", "mine\n");
    let pulled = other.git(&["pull"]);
    assert!(
        pulled.contains("conflict, skipped: decrypt ~/.config/work"),
        "{pulled}"
    );
    assert_eq!(other.read("work"), "mine\n");
    assert!(other.punkt(&["status"]).contains("conflict decrypt"));
    insta::assert_snapshot!("secret_diff", other.ok(&["diff"]));
    other.ok(&["apply", "--backup"]);
    assert_eq!(other.read("work"), "third\n");

    // A lost state directory costs no edits.
    other.write("work", "edited\n");
    std::fs::remove_dir_all(other.repo().join("punkt/state")).unwrap();
    assert!(other.punkt(&["status"]).contains("changed  decrypt"));
    other.ok(&["apply", "--no-hooks"]);
    assert_eq!(other.read("work"), "edited\n");
    assert!(other.punkt(&["status"]).contains("unsealed decrypt"));

    // `when: false` removes an unedited plaintext.
    let config = home.read("punkt/config.yaml");
    home.write(
        "punkt/config.yaml",
        &format!("{config}  files:\n    work.age:\n      when: false\n"),
    );
    assert!(home.ok(&["apply"]).contains("remove ~/.config/work"));
    assert!(!home.repo().join("work").exists());
}

#[test]
fn a_decrypted_file_can_be_a_template_and_an_include() {
    let home = Home::new();
    let key = home.with_key();
    let ignore = format!("{IGNORE}/app/conf.tmpl\n/app/conf\n/app/token\n/app/env\n");
    home.write(".gitignore", &ignore);
    home.write("app/conf.tmpl", "email = {{ email }}\n");
    home.write("app/token", "s3cret\n");
    home.write("app/env.tmpl", "TOKEN={% include \"app/token\" %}");
    let config = home
        .read("punkt/config.yaml")
        .replace("watch: homebrew/Brewfile", "watch: app/token");
    home.write("punkt/config.yaml", &config);
    home.ok(&["seal", "app/conf.tmpl", "app/token"]);
    home.commit("secrets");

    // A fresh machine: one apply decrypts, renders both and runs the hook once.
    let other = Home::empty();
    std::fs::write(other.path().join("key"), &key).unwrap();
    insta::assert_snapshot!(
        "stacked",
        other.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()])
    );
    assert_eq!(other.read("app/conf"), "email = me@example.com\n");
    assert_eq!(other.read("app/env"), "TOKEN=s3cret\n");
    assert_eq!(other.ok(&["apply"]), "");
    let log = std::fs::read_to_string(other.path().join("hooks.log")).unwrap();
    assert_eq!(log, "bundle\n");

    // Without the key, the readers wait with the secret.
    let locked = Home::empty();
    let waiting = locked.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    assert!(!waiting.contains("app/env"), "{waiting}");
    assert!(locked.repo().join("git/user").exists());
}

#[test]
fn rekey_moves_every_secret_to_the_new_key() {
    let home = Home::new();
    let old = home.with_key();
    home.write(".gitignore", &format!("{IGNORE}/work\n"));
    home.write("work", "first\n");
    home.ok(&["seal", "work"]);
    home.commit("a secret");

    // A different key does not open what the repo holds.
    let stranger = home.cloned();
    let strange = String::from_utf8(stranger.output(&["keygen"]).stdout).unwrap();
    std::fs::write(stranger.path().join("key"), strange).unwrap();
    insta::assert_snapshot!("wrong_key", stranger.fails(&["apply"]));
    stranger.write("other", "new\n");
    insta::assert_snapshot!("wrong_key_seal", stranger.fails(&["seal", "other"]));

    std::fs::write(home.path().join("old"), &old).unwrap();
    let new = String::from_utf8(home.output(&["keygen"]).stdout).unwrap();
    std::fs::write(home.path().join("key"), &new).unwrap();
    let old_key = home.path().join("old");
    insta::assert_snapshot!(
        "rekey",
        home.ok(&["rekey", "--old-key", old_key.to_str().unwrap()])
    );
    assert_eq!(home.git(&["status", "--porcelain"]), " M work.age\n");
    assert!(home.punkt(&["status"]).contains("ok       decrypt"));
    home.commit("rekeyed");

    let with_new = Home::empty();
    std::fs::write(with_new.path().join("key"), &new).unwrap();
    with_new.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    assert_eq!(with_new.read("work"), "first\n");

    let with_old = Home::empty();
    std::fs::write(with_old.path().join("key"), &old).unwrap();
    let refused = with_old.fails(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    assert!(refused.contains("the key does not open"), "{refused}");
}

#[test]
fn key_sources_are_asked_in_order() {
    let home = Home::new();
    let key = home.with_key();
    home.write(".gitignore", &format!("{IGNORE}/work\n/punkt/key\n"));
    home.write("work", "first\n");
    home.ok(&["seal", "work"]);
    home.commit("a secret");
    let config = home.read("punkt/config.yaml");
    let sources = |sources: &str| config.replace("    - file: ~/key\n", sources);

    // An environment variable, for CI. A command is not asked without a terminal.
    let other = home.cloned();
    other.write(
        "punkt/config.yaml",
        &sources("    - command: cat ~/key\n    - env: PUNKT_KEY\n      when: os != \"plan9\"\n"),
    );
    std::fs::write(other.path().join("key"), &key).unwrap();
    assert!(other.ok(&["apply"]).contains("locked, skipped"));
    let unlocked = other
        .command(&["apply"])
        .env("PUNKT_KEY", &key)
        .output()
        .unwrap();
    assert!(unlocked.status.success());
    assert_eq!(other.read("work"), "first\n");

    // `local.yaml` replaces the tracked list.
    let third = Home::empty();
    third.ok(&["clone", "--profile", "home", home.repo().to_str().unwrap()]);
    third.write(
        "punkt/local.yaml",
        "profile: home\nencryption:\n  key:\n    - file: punkt/key\n",
    );
    third.write("punkt/key", &key);
    third.ok(&["apply"]);
    assert_eq!(third.read("work"), "first\n");

    // Each misuse is refused with a message that names the fix.
    home.write(
        "punkt/config.yaml",
        &sources("    - file: ~/key\n      op: op://x\n"),
    );
    insta::assert_snapshot!("two_sources", home.fails(&["status"]));
    home.write(
        "punkt/config.yaml",
        &sources("    - file: ~/key\n  suffix: .tmpl\n"),
    );
    insta::assert_snapshot!("suffix_overlap", home.fails(&["status"]));
    home.write(
        "punkt/config.yaml",
        &sources("    - file: ~/key\n  files:\n    work:\n      mode: \"0400\"\n"),
    );
    insta::assert_snapshot!("override_without_suffix", home.fails(&["status"]));
    home.write("punkt/config.yaml", &config);
    home.write("notes.age", "not encrypted\n");
    home.write(".gitignore", &format!("{IGNORE}/work\n/notes\n"));
    home.git(&["add", "."]);
    insta::assert_snapshot!("not_an_age_file", home.fails(&["status"]));
}

#[test]
fn a_wrapped_key_and_an_ssh_key_both_parse() {
    // Without a terminal a passphrase cannot be asked for: locked, not broken.
    let home = Home::new();
    let wrapped = home.fails(&["keygen", "--passphrase"]);
    assert!(wrapped.contains("public key: age1pq1"), "{wrapped}");

    // An SSH key seals and opens.
    let ssh = home.path().join("id_ed25519");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&ssh)
        .stdin(Stdio::null())
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("ssh-keygen is not available: skipped");
        return;
    }
    let config = home.read("punkt/config.yaml");
    home.write(
        "punkt/config.yaml",
        &format!("{config}\nencryption:\n  key:\n    - ssh: ~/id_ed25519\n"),
    );
    home.write(".gitignore", &format!("{IGNORE}/work\n"));
    home.write("work", "first\n");
    home.ok(&["seal", "work"]);
    home.commit("a secret");
    std::fs::remove_file(home.repo().join("work")).unwrap();
    home.ok(&["apply"]);
    assert_eq!(home.read("work"), "first\n");
}

#[test]
fn watch_renders_on_save_and_runs_no_hooks() {
    let home = Home::new();
    let mut watch = Command::new(assert_cmd::cargo::cargo_bin!("punkt"))
        .args(["apply", "--watch", "--no-hooks"])
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let output = home.repo().join("git/user");
    let holds =
        |text: &str| std::fs::read_to_string(&output).is_ok_and(|on_disk| on_disk.contains(text));
    wait_for("the first apply", &|| holds("me@example.com"));
    // Give the watcher a moment to start before the save.
    std::thread::sleep(Duration::from_millis(500));

    home.write(
        "git/user.tmpl",
        "[user]\n\temail = {{ email }}\n\tname = An\n",
    );
    wait_for("a render after the save", &|| holds("name = An"));

    // A template saved mid-edit keeps the last good output.
    home.write("git/user.tmpl", "{% if %}\n");
    std::thread::sleep(Duration::from_millis(800));
    assert!(holds("name = An"));
    home.write("git/user.tmpl", "fixed\n");
    wait_for("a render after the fix", &|| holds("fixed"));

    watch.kill().unwrap();
    watch.wait().unwrap();
    assert!(!home.path().join("hooks.log").exists());
}
