//! The shape of `punkt/config.yaml` and `punkt/local.yaml`.
use std::collections::BTreeMap;

use camino::Utf8Path;
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_with::{FromInto, OneOrMany, serde_as};

pub type Vars = serde_json::Map<String, serde_json::Value>;

#[serde_as]
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Schema version; punkt refuses a newer one than it knows.
    pub version: u32,
    /// Values for templates, for `{{ }}` in paths and for `when:`.
    #[serde(default)]
    pub vars: Vars,
    /// Named overlays of `vars`. When any is declared, each machine picks
    /// exactly one in `local.yaml`.
    #[serde(default)]
    pub profiles: IndexMap<String, Profile>,
    /// Repo path -> where it must also appear.
    #[serde(default)]
    #[serde_as(as = "BTreeMap<_, FromInto<LinkForm>>")]
    pub links: BTreeMap<String, Link>,
    #[serde(default)]
    pub templates: Templates,
    #[serde(default)]
    pub encryption: Encryption,
    #[serde(default)]
    pub hooks: Hooks,
}

/// A named overlay of `vars`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub vars: Vars,
}

#[serde_as]
#[derive(Debug, Default, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Link {
    /// One target or a list. `~` and `{{ }}` are allowed; a relative
    /// target is inside the repo.
    #[serde_as(as = "OneOrMany<_>")]
    pub to: Vec<String>,
    /// Write a real file and track its hash instead of symlinking.
    #[serde(default)]
    pub copy: bool,
    /// Allow elevation for this target.
    #[serde(default)]
    pub sudo: bool,
    /// Permissions for a copy. The default is the mode of the source.
    pub mode: Option<Mode>,
    #[serde(default)]
    pub when: When,
}

/// `source: target` is short for `source: {to: target}`.
#[serde_as]
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum LinkForm {
    Short(#[serde_as(as = "OneOrMany<_>")] Vec<String>),
    Long(Link),
}

impl From<LinkForm> for Link {
    fn from(form: LinkForm) -> Self {
        match form {
            LinkForm::Short(to) => Self {
                to,
                ..Self::default()
            },
            LinkForm::Long(link) => link,
        }
    }
}

impl From<Link> for LinkForm {
    fn from(link: Link) -> Self {
        Self::Long(link)
    }
}

/// A Jinja expression, or a plain YAML boolean.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum When {
    Bool(bool),
    Expr(String),
}

impl Default for When {
    fn default() -> Self {
        Self::Bool(true)
    }
}

/// A file mode, written as an octal string: `mode: "0600"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(try_from = "String")]
pub struct Mode(pub u32);

impl TryFrom<String> for Mode {
    type Error = std::num::ParseIntError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        u32::from_str_radix(&text, 8).map(Self)
    }
}

/// `templates:` and `encryption:` have one shape: a suffix that finds the
/// files, and optional settings per file.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Templates {
    #[serde(default = "Suffix::tmpl")]
    pub suffix: Suffix,
    #[serde(default)]
    pub files: BTreeMap<String, Template>,
}

impl Default for Templates {
    fn default() -> Self {
        Self {
            suffix: Suffix::tmpl(),
            files: BTreeMap::new(),
        }
    }
}

/// Settings for one template.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// Output path inside the repo. The default is the path without the suffix.
    pub to: Option<String>,
    /// Permissions of the output. The default is `0644`.
    pub mode: Option<Mode>,
    /// Write the output without write permission.
    #[serde(default)]
    pub readonly: bool,
    /// Extra variables for this file only.
    #[serde(default)]
    pub vars: Vars,
    #[serde(default)]
    pub when: When,
}

/// A file-name suffix such as `.tmpl`: a dot, then anything but a slash.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
pub struct Suffix(String);

impl TryFrom<String> for Suffix {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.len() > 1 && text.starts_with('.') && !text.contains('/') {
            Ok(Self(text))
        } else {
            Err("a suffix starts with a dot and holds no slash")
        }
    }
}

impl Suffix {
    fn tmpl() -> Self {
        Self(".tmpl".into())
    }

    fn age() -> Self {
        Self(".age".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `git/user.tmpl` -> `git/user`. `None` for every other path, and for
    /// a file that is named exactly like the suffix.
    pub fn strip<'a>(&self, path: &'a Utf8Path) -> Option<&'a Utf8Path> {
        let rest = path.as_str().strip_suffix(self.as_str())?;
        (!rest.is_empty() && !rest.ends_with('/')).then_some(Utf8Path::new(rest))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Encryption {
    #[serde(default = "Suffix::age")]
    pub suffix: Suffix,
    /// Where the key comes from. The first source that answers wins.
    #[serde(default)]
    pub key: Vec<KeySource>,
    #[serde(default)]
    pub files: BTreeMap<String, Secret>,
}

impl Default for Encryption {
    fn default() -> Self {
        Self {
            suffix: Suffix::age(),
            key: Vec::new(),
            files: BTreeMap::new(),
        }
    }
}

/// Settings for one encrypted file.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    /// Permissions of the decrypted file. The default is `0600`.
    pub mode: Option<Mode>,
    #[serde(default)]
    pub when: When,
}

/// One place the key can come from: `- op: op://Private/punkt/key`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(try_from = "KeySourceForm")]
#[schemars(with = "KeySourceForm")]
pub struct KeySource {
    pub from: KeyFrom,
    pub when: When,
}

#[derive(Debug, Clone)]
pub enum KeyFrom {
    Op(String),
    Ssh(String),
    File(String),
    Command(String),
    Env(String),
}

/// The YAML shape of a key source: one of the five keys, plus `when:`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeySourceForm {
    /// A 1Password reference, read through `op read`.
    op: Option<String>,
    /// An SSH private key file.
    ssh: Option<String>,
    /// An age key file.
    file: Option<String>,
    /// A shell command that prints the key.
    command: Option<String>,
    /// An environment variable that holds the key.
    env: Option<String>,
    #[serde(default)]
    when: When,
}

impl TryFrom<KeySourceForm> for KeySource {
    type Error = &'static str;

    fn try_from(form: KeySourceForm) -> Result<Self, Self::Error> {
        let KeySourceForm {
            op,
            ssh,
            file,
            command,
            env,
            when,
        } = form;
        let from = match (op, ssh, file, command, env) {
            (Some(op), None, None, None, None) => KeyFrom::Op(op),
            (None, Some(ssh), None, None, None) => KeyFrom::Ssh(ssh),
            (None, None, Some(file), None, None) => KeyFrom::File(file),
            (None, None, None, Some(command), None) => KeyFrom::Command(command),
            (None, None, None, None, Some(env)) => KeyFrom::Env(env),
            _ => return Err("a key source names exactly one of op, ssh, file, command, env"),
        };
        Ok(Self { from, when })
    }
}

/// Commands around an apply, in the order written.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hooks {
    #[serde(default)]
    pub before: Vec<Hook>,
    #[serde(default)]
    pub after: Vec<Hook>,
}

#[serde_as]
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    /// Unique; used by `punkt run` and in the state file.
    pub name: String,
    /// A shell command, run from the repo root.
    pub run: String,
    /// Paths whose content makes the hook due again.
    #[serde(default)]
    #[serde_as(as = "OneOrMany<_>")]
    pub watch: Vec<String>,
    /// Due on every apply.
    #[serde(default)]
    pub always: bool,
    #[serde(default)]
    pub when: When,
}

/// `punkt/local.yaml`: what this machine chooses. Never tracked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    /// The machine's one profile. Required as soon as the config declares any.
    pub profile: Option<String>,
    #[serde(default)]
    pub vars: Vars,
    pub encryption: Option<LocalEncryption>,
}

/// This machine's own key sources, which replace the tracked list.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalEncryption {
    #[serde(default)]
    pub key: Vec<KeySource>,
}
