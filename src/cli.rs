//! The command line: one enum, and the completion scripts for it.
use std::io;

use camino::Utf8PathBuf;
use clap::builder::PossibleValuesParser;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::generate;

use crate::apply::Conflicts;

/// Dotfiles that live in ~/.config.
///
/// `~/.config` is the repo. punkt manages only the exceptions: files that
/// must appear somewhere else, files that differ per machine, and steps
/// that must run. Without a command it prints the status.
#[derive(Debug, Parser)]
#[command(name = "punkt", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Put an existing dotfiles repo at ~/.config, choose the profile and apply
    Clone {
        /// The repo to clone, as `git clone` takes it
        url: String,
        /// The profile of this machine; without it, clone asks
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
        /// Fetch the repo, then print the plan instead of applying it
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Do not install the post-merge and post-rewrite git hooks
        #[arg(long)]
        no_git_hooks: bool,
    },
    /// Add punkt to a ~/.config repo that does not use it yet
    Init {
        /// Do not install the post-merge and post-rewrite git hooks
        #[arg(long)]
        no_git_hooks: bool,
    },
    /// Converge this machine: decrypt, render, link, prune, run hooks
    Apply(Apply),
    /// One line per link, template, secret and hook
    Status(Preview),
    /// Show the content `apply` would write, as a diff
    Diff {
        /// Narrow the diff to these paths, taken from the repo root
        paths: Vec<String>,
        #[command(flatten)]
        preview: Preview,
    },
    /// Move a file from outside into the repo and add its link entry
    Adopt {
        /// The file or directory to move
        path: Utf8PathBuf,
        /// Where it goes in the repo; by default its name without a leading dot
        repo_path: Option<Utf8PathBuf>,
    },
    /// Encrypt a new plaintext file, or every secret whose plaintext was edited
    Seal {
        /// Plaintext files, taken from the repo root
        paths: Vec<Utf8PathBuf>,
    },
    /// Decrypt every secret with the old key and seal it to the current one
    Rekey {
        /// The key the files are sealed with today; `-` reads it from standard input
        #[arg(long, value_name = "FILE")]
        old_key: Utf8PathBuf,
    },
    /// Print a new key to stdout, and its public half to stderr
    Keygen {
        /// Ask for a passphrase twice and print the key wrapped with it
        #[arg(long)]
        passphrase: bool,
    },
    /// Run one hook now, due or not
    Run {
        /// The hook's `name:` in the config
        hook: String,
    },
    /// Show the profiles, or switch this machine to another one
    Profile {
        #[command(subcommand)]
        action: Option<ProfileAction>,
    },
    /// Remove every link, output and git hook punkt created
    Unlink {
        /// Print what would be removed and change nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Check the setup and report every problem, not just the first
    Doctor,
    /// Print a completion script to stdout
    Completions { shell: Shell },
    /// Manage the punkt binary itself
    #[command(name = "self")]
    Self_ {
        #[command(subcommand)]
        action: SelfAction,
    },
    /// Print the JSON Schema of config.yaml
    #[command(hide = true)]
    Schema,
}

#[derive(Debug, Default, Args)]
pub struct Apply {
    /// Narrow the apply to these entries: hook names, or paths from the repo root
    pub only: Vec<String>,
    /// Print the plan, change nothing, run no hooks
    #[arg(short = 'n', long)]
    pub dry_run: bool,
    /// Resolve a conflict by moving the existing target into the repo
    #[arg(long, conflicts_with = "backup")]
    pub adopt: bool,
    /// Resolve a conflict by moving the existing target into punkt/state/backup
    #[arg(long)]
    pub backup: bool,
    /// Skip both hook lists
    #[arg(long)]
    pub no_hooks: bool,
    /// Stay running and redo the file steps whenever something is saved
    #[arg(long, conflicts_with = "dry_run")]
    pub watch: bool,
}

impl Apply {
    pub fn conflicts(&self) -> Conflicts {
        match (self.adopt, self.backup) {
            (true, _) => Conflicts::Adopt,
            (_, true) => Conflicts::Backup,
            _ => Conflicts::Skip,
        }
    }
}

/// Look at the plan of another machine.
#[derive(Debug, Default, Args)]
pub struct Preview {
    /// Override a fact, for example `--fact os=linux`
    #[arg(long, value_name = "NAME=VALUE", value_parser = pair)]
    pub fact: Vec<(String, String)>,
    /// Use this profile instead of the one in local.yaml
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
}

fn pair(text: &str) -> Result<(String, String), String> {
    let (name, value) = text.split_once('=').ok_or("expected NAME=VALUE")?;
    Ok((name.to_owned(), value.to_owned()))
}

#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// Make this the machine's profile, in place of the one it has
    Use { name: String },
}

#[derive(Debug, Subcommand)]
pub enum SelfAction {
    /// Replace this binary with the latest release, or with the one named
    Update {
        /// The release to install instead of the latest, for example `0.2.0`
        #[arg(conflicts_with = "check")]
        version: Option<String>,
        /// Only say whether a newer release exists
        #[arg(long)]
        check: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Nushell,
}

/// Hook and profile names are baked in when the script is generated, so
/// the stable ahead-of-time generator can complete them.
pub fn completions(shell: Shell, hooks: &[String], profiles: &[String]) {
    let names = |names: &[String]| PossibleValuesParser::new(names.to_vec());
    let mut cmd = Cli::command();
    // A parser without values would complete, and accept, nothing at all.
    if !hooks.is_empty() {
        cmd = cmd.mut_subcommand("run", |run| {
            run.mut_arg("hook", |arg| arg.value_parser(names(hooks)))
        });
    }
    if !profiles.is_empty() {
        cmd = cmd.mut_subcommand("profile", |profile| {
            profile.mut_subcommand("use", |r#use| {
                r#use.mut_arg("name", |arg| arg.value_parser(names(profiles)))
            })
        });
    }
    let out = &mut io::stdout();
    match shell {
        Shell::Bash => generate(clap_complete::Shell::Bash, &mut cmd, "punkt", out),
        Shell::Zsh => generate(clap_complete::Shell::Zsh, &mut cmd, "punkt", out),
        Shell::Nushell => generate(clap_complete_nushell::Nushell, &mut cmd, "punkt", out),
        Shell::Fish => {
            generate(clap_complete::Shell::Fish, &mut cmd, "punkt", out);
            // clap's fish generator leaves positional values out.
            let run = "__fish_punkt_using_subcommand run";
            let profile =
                "__fish_punkt_using_subcommand profile; and __fish_seen_subcommand_from use";
            println!(
                "complete -c punkt -n \"{run}\" -f -a \"{}\"",
                hooks.join(" ")
            );
            println!(
                "complete -c punkt -n \"{profile}\" -f -a \"{}\"",
                profiles.join(" ")
            );
        }
    }
}
