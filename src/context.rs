//! Facts, profiles and variables: everything a template may read.
use std::collections::BTreeMap;

use anyhow::{Result, bail};
use camino::{Utf8Path, Utf8PathBuf};
use minijinja::value::Serde;
use serde::Serialize;
use serde_json::Value;

use crate::config::{Config, Local, Vars};

/// What punkt finds out about the machine by itself.
#[derive(Debug, Serialize)]
pub struct Facts {
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub user: String,
    pub home: Utf8PathBuf,
    pub repo: Utf8PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Facts {
    pub fn detect(home: &Utf8Path, repo: &Utf8Path) -> Self {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other,
        };
        // The short name: `studio`, not `studio.local`.
        let hostname = gethostname::gethostname().to_string_lossy().into_owned();
        let hostname = hostname.split('.').next().unwrap_or_default().to_owned();
        let utf8 = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        };
        Self {
            os: std::env::consts::OS.to_owned(),
            arch: arch.to_owned(),
            hostname,
            user: whoami::username().unwrap_or_default(),
            home: home.to_owned(),
            repo: repo.to_owned(),
            env: std::env::vars_os().filter_map(utf8).collect(),
        }
    }

    /// `--fact os=linux`: preview another machine.
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        let value = value.to_owned();
        match name {
            "os" => self.os = value,
            "arch" => self.arch = value,
            "hostname" => self.hostname = value,
            "user" => self.user = value,
            "home" => self.home = value.into(),
            "repo" => self.repo = value.into(),
            _ => match name.strip_prefix("env.") {
                Some(variable) => {
                    self.env.insert(variable.to_owned(), value);
                }
                None => bail!(
                    "`{name}` is not a fact: os, arch, hostname, user, home, repo or env.NAME"
                ),
            },
        }
        Ok(())
    }
}

/// `vars`, then each active profile in the order `config.yaml` declares
/// them, then `local.vars`.
pub fn variables(config: &Config, local: &Local) -> Result<Vars> {
    if let Some(unknown) = local
        .profiles
        .iter()
        .find(|name| !config.profiles.contains_key(*name))
    {
        bail!("profile `{unknown}` in local.yaml is not declared in config.yaml");
    }
    let mut vars = config.vars.clone();
    for (name, profile) in &config.profiles {
        if local.profiles.contains(name) {
            merge(&mut vars, &profile.vars);
        }
    }
    merge(&mut vars, &local.vars);
    Ok(vars)
}

/// The variables, the facts and a flag per declared profile, as one value.
pub fn build(
    vars: Vars,
    config: &Config,
    local: &Local,
    facts: &Facts,
) -> Result<minijinja::Value> {
    let mut root = vars;
    let Value::Object(facts) = serde_json::to_value(facts)? else {
        unreachable!("facts are a struct")
    };
    let flags = config
        .profiles
        .keys()
        .map(|name| (name.clone(), Value::Bool(local.profiles.contains(name))))
        .collect();
    let builtin = facts
        .into_iter()
        .chain([("profile".to_owned(), Value::Object(flags))]);
    for (name, value) in builtin {
        if root.insert(name.clone(), value).is_some() {
            bail!("`{name}` is a built-in name and cannot be a variable");
        }
    }
    Ok(minijinja::Value::from(Serde(root)))
}

/// What a hook receives: `PUNKT_OS`, `PUNKT_PROFILES` and each scalar
/// variable as `PUNKT_VAR_NAME`.
pub fn hook_env(vars: &Vars, local: &Local, facts: &Facts) -> Vec<(String, String)> {
    let mut env = vec![
        ("PUNKT_OS".to_owned(), facts.os.clone()),
        ("PUNKT_PROFILES".to_owned(), local.profiles.join(" ")),
    ];
    for (name, value) in vars {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            Value::Null | Value::Array(_) | Value::Object(_) => continue,
        };
        let name: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .collect();
        env.push((format!("PUNKT_VAR_{name}"), text));
    }
    env
}

/// Maps merge key by key; everything else is replaced.
fn merge(base: &mut Vars, overlay: &Vars) {
    for (key, value) in overlay {
        match (base.get_mut(key), value) {
            (Some(Value::Object(below)), Value::Object(above)) => merge(below, above),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn vars(value: &Value) -> Vars {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn maps_merge_and_everything_else_is_replaced() {
        let mut base = vars(&json!({
            "email": "me@example.com",
            "paths": ["a", "b"],
            "git": { "name": "An", "sign": true },
        }));
        let overlay = vars(&json!({
            "email": "me@work.example",
            "paths": ["c"],
            "git": { "sign": false, "editor": "nvim" },
        }));
        merge(&mut base, &overlay);
        assert_eq!(
            Value::Object(base),
            json!({
                "email": "me@work.example",
                "paths": ["c"],
                "git": { "name": "An", "sign": false, "editor": "nvim" },
            })
        );
    }

    #[test]
    fn profiles_overlay_in_the_order_they_are_declared() {
        let config: Config = yaml_serde::from_str(
            "version: 1\nvars: {email: base}\nprofiles:\n  work: {vars: {email: work}}\n  client: {vars: {email: client}}\n",
        )
        .unwrap();
        // Neither the alphabet nor the order in local.yaml decides.
        let local = Local {
            profiles: vec!["client".into(), "work".into()],
            ..Local::default()
        };
        assert_eq!(variables(&config, &local).unwrap()["email"], "client");

        let local = Local {
            profiles: vec!["work".into()],
            ..Local::default()
        };
        assert_eq!(variables(&config, &local).unwrap()["email"], "work");
    }

    #[test]
    fn a_map_replaces_a_scalar() {
        let mut base = vars(&json!({ "git": "plain" }));
        merge(&mut base, &vars(&json!({ "git": { "name": "An" } })));
        assert_eq!(Value::Object(base), json!({ "git": { "name": "An" } }));
    }
}
