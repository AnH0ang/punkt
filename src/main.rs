//! punkt: dotfiles that live in ~/.config.
//!
//! Every command builds the same read-only plan, and only `apply` executes it.
mod apply;
mod cli;
mod cmd;
mod config;
mod context;
mod crypt;
mod dirs;
mod files;
mod machine;
mod plan;
mod repo;
mod state;
mod template;
mod update;

use anyhow::Result;
use clap::Parser;

use crate::apply::Conflicts;
use crate::cli::{Cli, Command, Preview, ProfileAction, SelfAction};
use crate::config::Config;
use crate::dirs::Dirs;
use crate::machine::Machine;
use crate::plan::{Action, Step, plan};

fn main() -> Result<()> {
    let cli = Cli::parse();
    let dirs = Dirs::locate()?;
    match cli.command.unwrap_or(Command::Status(Preview::default())) {
        Command::Status(preview) => {
            for step in plan(&Machine::preview(dirs, &preview)?)? {
                println!("{:9}{}", step.status, step.action);
            }
        }
        Command::Diff { paths, preview } => cmd::diff(dirs, &paths, &preview)?,
        Command::Apply(args) => {
            cmd::check_names(&dirs, &args.only)?;
            let keep = |step: &Step| {
                let hook = matches!(step.action, Action::Run { .. });
                let named = args.only.iter().any(|name| step.named(name, &dirs));
                !(hook && args.no_hooks) && (named || args.only.is_empty())
            };
            if args.dry_run {
                cmd::dry_run(&dirs, keep)?;
            } else if args.watch {
                // A normal apply first. Its error is no reason not to watch.
                if let Err(err) = cmd::converge(&dirs, keep, args.conflicts()) {
                    eprintln!("{err:#}");
                }
                cmd::watch(&dirs)?;
            } else {
                cmd::converge(&dirs, keep, args.conflicts())?;
            }
        }
        Command::Run { hook } => cmd::run_hook(&dirs, &hook)?,
        Command::Clone {
            url,
            profile,
            dry_run,
            no_git_hooks,
        } => {
            if cmd::clone(&url, &dirs, profile.as_deref(), !no_git_hooks)? {
                if dry_run {
                    cmd::dry_run(&dirs, |_| true)?;
                } else {
                    cmd::converge(&dirs, |_| true, Conflicts::Skip)?;
                }
            }
        }
        Command::Init { no_git_hooks } => cmd::init(&dirs, !no_git_hooks)?,
        Command::Adopt { path, repo_path } => cmd::adopt(&dirs, &path, repo_path.as_deref())?,
        Command::Seal { paths } => cmd::seal(&dirs, &paths)?,
        Command::Rekey { old_key } => cmd::rekey(&dirs, &old_key)?,
        Command::Keygen { passphrase } => cmd::keygen(passphrase)?,
        Command::Profile { action: None } => cmd::profiles(&dirs)?,
        Command::Profile {
            action: Some(ProfileAction::Use { name }),
        } => {
            cmd::use_profile(&dirs, &name)?;
            println!("profile: {name}; `punkt apply` converges");
        }
        Command::Unlink { dry_run } => cmd::unlink(&dirs, dry_run)?,
        Command::Doctor => cmd::doctor(&dirs)?,
        Command::Completions { shell } => {
            let (hooks, profiles) = cmd::names(&dirs);
            cli::completions(shell, &hooks, &profiles);
        }
        Command::Self_ {
            action: SelfAction::Update { version, check },
        } => update::update(version.as_deref(), check)?,
        Command::Schema => {
            let schema = schemars::schema_for!(Config);
            println!("{}", serde_json::to_string_pretty(&schema)?);
        }
    }
    Ok(())
}
