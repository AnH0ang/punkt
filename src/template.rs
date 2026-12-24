//! One MiniJinja environment for file content, paths and `when:`.
use std::process::Command;

use anyhow::{Result, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use minijinja::syntax::SyntaxConfig;
use minijinja::{Environment, Error, ErrorKind, UndefinedBehavior, Value};

use crate::config::When;

pub fn environment(repo: &Utf8Path) -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_syntax(
        SyntaxConfig::builder()
            .keep_trailing_newline(true)
            .build()
            .expect("default delimiters are valid"),
    );
    let root = repo.to_owned();
    env.set_loader(move |name| load(&root, name));
    let root = repo.to_owned();
    env.add_function("run", move |command: &str| run(&root, command));
    env
}

/// Template names are repo paths, so `{% include "git/shared" %}` works.
/// MiniJinja's own `path_loader` refuses names with a leading dot, and a
/// dotfiles repo has plenty of those: `zsh/.zshrc.tmpl`.
fn load(repo: &Utf8Path, name: &str) -> Result<Option<String>, Error> {
    let inside = Utf8Path::new(name)
        .components()
        .all(|part| matches!(part, camino::Utf8Component::Normal(_)));
    if !inside {
        return Ok(None);
    }
    match std::fs::read_to_string(repo.join(name)) {
        Ok(source) => Ok(Some(source)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::new(
            ErrorKind::InvalidOperation,
            format!("could not read {name}"),
        )
        .with_source(err)),
    }
}

/// `{{ run("mise activate fish") }}`, run from the repo root.
fn run(repo: &Utf8PathBuf, command: &str) -> Result<String, Error> {
    let fail = |detail: String| Error::new(ErrorKind::InvalidOperation, detail);
    let output = Command::new("sh")
        .args(["-c", command])
        .current_dir(repo)
        .output()
        .map_err(|err| fail(format!("`{command}`: {err}")))?;
    if !output.status.success() {
        return Err(fail(format!("`{command}` exited with {}", output.status)));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

pub fn holds(env: &Environment, when: &When, ctx: &Value) -> Result<bool> {
    match when {
        When::Bool(value) => Ok(*value),
        When::Expr(source) => {
            let value = env.compile_expression(source)?.eval(ctx)?;
            ensure!(
                !value.is_undefined(),
                "`when: {source}` uses an undefined name"
            );
            Ok(value.is_true())
        }
    }
}
