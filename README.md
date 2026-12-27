# punkt

Dotfiles that live in `~/.config`.

Most tools already read their settings from `~/.config`. punkt makes that
directory the git repo itself, so most of your dotfiles need no management at
all: you edit the file the program reads, and you commit it. punkt handles only
the exceptions:

- files that must appear **somewhere else** (`~/.ssh`, `~/.zprofile`, `/etc`),
- files that **differ per machine** (a work email, a token, an OS-specific path),
- steps that **must run** (install packages after the Brewfile changed).

```yaml
# ~/.config/punkt/config.yaml
version: 1

vars:
  email: me@example.com

links:
  ssh: ~/.ssh
  shell/profile: [~/.profile, ~/.zprofile]
  bin/*: ~/.local/bin/{{ name }}

hooks:
  after:
    - name: brew-bundle
      run: brew bundle install --file=homebrew/Brewfile
      watch: homebrew/Brewfile
```

```console
$ punkt clone https://github.com/you/dotfiles
render /home/you/.config/git/user
link   /home/you/.local/bin/hello -> /home/you/.config/bin/hello
link   /home/you/.profile -> /home/you/.config/shell/profile
link   /home/you/.zprofile -> /home/you/.config/shell/profile
link   /home/you/.ssh -> /home/you/.config/ssh
hook   brew-bundle
```

## Features

- [**Links and copies**](#links): symlink a file, a directory or a glob to one
  or more targets; copy instead where a symlink will not do, with `sudo` for
  system paths.
- [**Templates**](#templates): a tracked `*.tmpl` renders next to itself with
  [MiniJinja](https://github.com/mitsuhiko/minijinja). No entry in the config needed.
- [**Variables, facts and profiles**](#variables-facts-and-profiles): one repo
  for every machine, with `os`, `hostname` and named overlays such as `work`.
- [**Secrets**](#secrets): a tracked `*.age` decrypts next to itself. The key
  comes from a file, an SSH key, 1Password, a command or the environment.
- [**Hooks**](#hooks): commands that run only when what they watch has changed.
- [**A plan before every change**](#how-it-works): `status`, `diff` and
  `apply --dry-run` show what would happen, also
  [for another machine](#preview-another-machine).
- [**Safe by default**](#what-punkt-owns): punkt overwrites and deletes only
  what it wrote itself. Anything else is a conflict that you resolve.
- [**Applies on `git pull`**](#git-hooks), and [on every save](#watch-mode)
  with `apply --watch`.

## Contents

- [Installation](#installation)
- [Quick start](#quick-start)
- [How it works](#how-it-works)
- [Configuration](#configuration)
  ([links](#links),
  [variables, facts and profiles](#variables-facts-and-profiles),
  [templates](#templates),
  [secrets](#secrets),
  [hooks](#hooks),
  [`when:`](#when),
  [`local.yaml`](#localyaml))
- [Commands](#commands)
- [Reference](#reference)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [License](#license)

## Installation

punkt runs on macOS and Linux, on x86-64 and ARM64. It is a single binary with
git support built in, through [gitoxide](https://github.com/GitoxideLabs/gitoxide).

**Prebuilt binary.** The installer puts `punkt` in `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/AnH0ang/punkt/releases/latest/download/punkt-installer.sh | sh
```

When `~/.local/bin` is not on your `PATH` yet, the installer puts it there. It
writes `punkt/env.sh`, `punkt/env.fish` and `fish/conf.d/punkt.env.fish` in
`~/.config`, and appends a line that sources `env.sh` to `.profile`, `.zshrc`
and the bash profiles. If punkt manages those files, the line shows up as a
change in your repo. Set `PUNKT_NO_MODIFY_PATH` to keep the installer out of
them, and put `~/.local/bin` on your `PATH` yourself:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/AnH0ang/punkt/releases/latest/download/punkt-installer.sh | PUNKT_NO_MODIFY_PATH=1 sh
```

**From source**, with Rust 1.95 or later:

```sh
cargo install --locked --git https://github.com/AnH0ang/punkt
```

### Updating

A punkt from the installer updates itself:

```console
$ punkt self update
updated punkt 0.1.0 -> 0.2.0
```

`punkt self update --check` only says whether a newer release exists. A punkt
from `cargo install` is updated with the same command that installed it. See
[`punkt self update`](#punkt-self-update).

### Shell completions

`punkt completions <shell>` prints a script for `bash`, `zsh`, `fish` or
`nushell`:

```sh
punkt completions fish > ~/.config/fish/completions/punkt.fish
punkt completions zsh  > ~/.zfunc/_punkt        # a directory in your $fpath
punkt completions bash > ~/.local/share/bash-completion/completions/punkt
```

The names of your hooks and profiles are written into the script, so
`punkt run <Tab>` completes them. Generate it again when they change. A hook
can do that for you:

```yaml
hooks:
  after:
    - name: completions
      run: punkt completions fish > fish/completions/punkt.fish
      watch: punkt/config.yaml
```

## Quick start

### Your `~/.config` is not a repo yet

```sh
cd ~/.config
git init
```

`~/.config` also holds caches and other things you do not want in git. A
`.gitignore` that ignores everything and then names what you keep works well:

```gitignore
/*
!/.gitignore
!/punkt/
!/git/
!/fish/
!/nvim/
```

Then add punkt:

```console
$ punkt init
--- punkt/config.yaml
+++ punkt/config.yaml
@@ -0,0 +1,46 @@
+# punkt: ~/.config is the repo, and this file lists the exceptions.
+version: 1
…
--- .gitignore
+++ .gitignore
+/punkt/local.yaml
+/punkt/state/
+/punkt/punkt-receipt.json
+/punkt/env.sh
+/punkt/env.fish
review the changes, then `git add punkt/config.yaml .gitignore`
```

`init` writes a starter `punkt/config.yaml` with every feature as a commented
example. Symlinks at the top of your home directory that already point into the
repo are found and listed under `links:`, so a setup made by hand or by a
script is taken over as it is. Nothing is committed for you.

Move a file that lives outside `~/.config` into the repo:

```console
$ punkt adopt ~/.hushlogin shell/hushlogin
--- punkt/config.yaml
+++ punkt/config.yaml
@@ -11,6 +11,7 @@
 links:
   shell/profile: [~/.profile, ~/.zprofile]
   bin/*: ~/.local/bin/{{ name }}
+  shell/hushlogin: ~/.hushlogin
link   /home/you/.hushlogin -> /home/you/.config/shell/hushlogin
track it with `git add shell/hushlogin punkt/config.yaml`
```

From here on the loop is: edit, `punkt` to see the status, `punkt apply`,
commit.

### On a new machine

```sh
punkt clone https://github.com/you/dotfiles
```

`clone` puts the repo at `~/.config`, asks which [profile](#profiles) this
machine uses, installs the [git hooks](#git-hooks) and applies. Files that are
already in `~/.config` stay as they are, and `git status` shows where they
differ from the repo. `punkt clone --dry-run <url>` fetches the repo and prints
the plan without applying it.

## How it works

Every command reads the same things and builds the same **plan**: a list of
steps, each with a status. Only `apply` executes it.

```console
$ punkt status
ok       decrypt /home/you/.config/ssh/conf.d/work
changed  render /home/you/.config/git/user
ok       link   /home/you/.local/bin/hello -> /home/you/.config/bin/hello
missing  link   /home/you/.profile -> /home/you/.config/shell/profile
stale    remove /home/you/.zprofile
due      hook   brew-bundle
```

The steps always come in this order:

1. `before` hooks
2. secrets: decrypt each `*.age`
3. templates: render each `*.tmpl`
4. links and copies, with `sudo` copies last so that the password is asked once
5. removals: whatever punkt made earlier and the config no longer declares
6. `after` hooks

The order lets the kinds build on each other. A decrypted file can be a
template (`x.tmpl.age` → `x.tmpl` → `x`), a template can `include` a decrypted
file, a rendered file can be the source of a link, and a hook can watch any of
them.

`apply` is idempotent. A second run right after the first prints nothing,
writes nothing and runs no hooks.

### Statuses

| Status     | Meaning                                                                                   | What `apply` does                                   |
| ---------- | ----------------------------------------------------------------------------------------- | --------------------------------------------------- |
| `ok`       | In place.                                                                                 | Nothing.                                            |
| `missing`  | The target does not exist.                                                                | Creates it.                                         |
| `changed`  | punkt's own file is out of date: the source, the template, a variable or the ciphertext moved on. | Overwrites it.                              |
| `conflict` | Something punkt did not write is in the way: a foreign file, or an output edited by hand. | Skips it, unless `--adopt` or `--backup` is given.  |
| `unsealed` | A decrypted secret was edited and not yet encrypted again.                                | Skips it. Run [`punkt seal`](#punkt-seal).          |
| `stale`    | punkt made it, and the config no longer declares it.                                      | Removes it while it is still punkt's own.           |
| `due`      | A hook has to run.                                                                        | Runs it.                                            |

A skipped step is reported on standard error and does not fail the apply:

```console
$ punkt apply
conflict, skipped: link   /home/you/.profile -> /home/you/.config/shell/profile
```

### What punkt owns

punkt remembers what it created in `punkt/state/state.json`: the symlinks, and
a hash of every file it wrote. That is how it tells its own files from yours:

- A rendered or copied file is overwritten only while it still holds what punkt
  last wrote. After an edit by hand it is a `conflict`.
- A symlink is replaced only when punkt created it. A symlink that already
  points at the right source is `ok`, and punkt owns it from then on.
- A stale symlink is removed while it is still a symlink. A stale output is
  removed while its content is unchanged. A stale copy is never removed, only
  forgotten.

The state directory holds no secrets and nothing that cannot be rebuilt.
Deleting it loses no edits: the next `apply` compares before it writes.

### What punkt asks of git

punkt reads the git index to find templates, secrets and link sources, and it
insists that an apply leaves `git status` clean:

- A link source must be tracked. `punkt adopt` and the error message both name
  the `git add` to run.
- Everything punkt writes inside the repo (a rendered file, a decrypted file, a
  link with a relative target) must be untracked and ignored.
- `punkt/state/` and `punkt/local.yaml` must be ignored. `punkt init` adds both.
  It also ignores what the installer writes there: `punkt/punkt-receipt.json`
  for [`punkt self update`](#punkt-self-update), and the env scripts
  `punkt/env.sh` and `punkt/env.fish`.

When a rule is broken, punkt stops before it changes anything and prints the
line to add:

```console
$ punkt apply
Error: git/user is not ignored: add `/git/user` to .gitignore
```

## Configuration

punkt reads two files in the repo:

| File                 | Tracked | Holds                                                    |
| -------------------- | ------- | -------------------------------------------------------- |
| `punkt/config.yaml`  | yes     | Everything that is the same on every machine.            |
| `punkt/local.yaml`   | never   | What this machine switches on. See [`local.yaml`](#localyaml). |

Unknown keys are errors, so a typo such as `linkz:` does not pass silently.
A JSON Schema is in [`schema/config.json`](schema/config.json). With the YAML
language server, this first line gives completion and validation in your editor:

```yaml
# yaml-language-server: $schema=https://raw.githubusercontent.com/AnH0ang/punkt/HEAD/schema/config.json
```

A config that uses everything:

```yaml
version: 1

vars:
  email: me@example.com
  git:
    name: An
    sign: true

profiles:
  home: {}
  work:
    vars:
      email: me@work.example
      git:
        sign: false

links:
  ssh: ~/.ssh                                # a whole directory
  shell/profile: [~/.profile, ~/.zprofile]   # one source, two targets
  bin/*: ~/.local/bin/{{ name }}             # a glob with a templated target
  "ghostty/config.{{ os }}": ghostty/config  # one plain file per OS
  ssh/sshd_config:                           # long form
    to: /etc/ssh/sshd_config
    copy: true
    sudo: true
    mode: "0644"
    when: os == "linux"

templates:
  files:
    git/user.tmpl:
      mode: "0600"

encryption:
  key:
    - file: ~/.local/share/punkt/key
    - op: op://Private/punkt/key
    - env: PUNKT_KEY
  files:
    work/vpn.conf.age:
      when: profile.work

hooks:
  before:
    - name: xcode-tools
      run: xcode-select --install || true
      when: os == "macos"
  after:
    - name: brew-bundle
      run: brew bundle install --file=homebrew/Brewfile
      watch: homebrew/Brewfile
```

### Links

`links:` maps a path in the repo to the places where it must also appear.

```yaml
links:
  ssh: ~/.ssh
  shell/profile: [~/.profile, ~/.zprofile]
  bin/*: ~/.local/bin/{{ name }}
```

**The source** is the key. It is one of:

- a tracked file,
- a directory that holds tracked files, linked as one symlink. Whatever a
  program writes into `~/.ssh` then lands in the repo, so ignore what you do
  not want (`/ssh/known_hosts`),
- a glob (`*`, `?`, `[…]`, `{a,b}`), matched against the tracked files. `*`
  stops at a `/`, and `**` crosses directories. Each match is one link,
- an output of punkt itself: a rendered template or a decrypted secret.

**The target** is a string or a list of strings:

- `~/…` is in your home directory,
- an absolute path is taken as it is,
- a relative path is inside the repo, and has to be ignored like every other
  output. This gives you one plain file per OS without a template:
  `"ghostty/config.{{ os }}": ghostty/config`.

Both sides may hold `{{ }}` with any [variable or fact](#variables-facts-and-profiles).
The target also knows the source it is made for, which is what makes globs useful:

| Name   | For `bin/backup.sh` |
| ------ | ------------------- |
| `name` | `backup.sh`         |
| `stem` | `backup`            |
| `ext`  | `sh`                |

Quote a YAML string that starts with `{{`.

Missing parent directories of a target are created. Two entries may not write
the same target.

**The long form** takes options:

| Key    | Type            | Default        | Meaning                                                                        |
| ------ | --------------- | -------------- | ------------------------------------------------------------------------------ |
| `to`   | string or list  | required       | The target or targets.                                                         |
| `copy` | boolean         | `false`        | Write a real file instead of a symlink.                                        |
| `mode` | octal string    | source's mode  | Permissions of a copy, as in `"0600"`.                                         |
| `sudo` | boolean         | `false`        | Write a copy with `sudo install`. Needs a terminal, and is skipped without one. |
| `when` | expression      | `true`         | See [`when:`](#when).                                                          |

`mode` and `sudo` apply to copies only.

**Copies** are for places where a symlink does not work: a program that
replaces the file, or a system path that must not point into your home
directory. punkt tracks a hash of each copy. When the source changes, the copy
follows (`changed`). When the copy is edited, it is a `conflict` and stays.

### Variables, facts and profiles

One namespace feeds the templates, every `{{ }}` in a path, the `run:` of a
hook and every [`when:`](#when).

**Variables** are yours:

```yaml
vars:
  email: me@example.com
  git:
    name: An
```

**Facts** are what punkt finds out about the machine:

| Name          | Example                 | Notes                                               |
| ------------- | ----------------------- | --------------------------------------------------- |
| `os`          | `macos`, `linux`        |                                                     |
| `arch`        | `arm64`, `x86_64`       |                                                     |
| `hostname`    | `studio`                | The short name, without `.local` or a domain.       |
| `user`        | `an`                    |                                                     |
| `home`        | `/home/an`              |                                                     |
| `repo`        | `/home/an/.config`      |                                                     |
| `env.NAME`    | `env.EDITOR`            | The environment punkt was started with.             |
| `profile.NAME`| `profile.work`          | `true` for the machine's profile, else `false`.     |

A variable cannot take the name of a fact.

#### Profiles

A profile is a named overlay of `vars`. It is declared in `config.yaml`, and
every machine uses exactly one:

```yaml
profiles:
  home: {}
  work:
    vars:
      email: me@work.example
```

```console
$ punkt profile
* home
  work
$ punkt profile use work
profile: work; `punkt apply` converges
$ punkt profile
  home
* work
```

[`punkt clone`](#punkt-clone) asks for the profile, and
[`punkt profile use`](#punkt-profile) changes it. A machine that has none
stops with an error that lists the names; it never runs with a profile left
out. A profile without variables of its own, like `home` above, is the way to
say "none of the others". A repo that declares no profiles has nothing to
choose.

Beyond its variables, a profile is a flag: `when: profile.work` switches a
link, a template, a secret, a key source or a hook on for the machines that
use it.

#### Precedence

Later wins:

1. `vars` in `config.yaml`
2. the `vars` of the machine's profile
3. `vars` in [`local.yaml`](#localyaml)
4. `vars` of a single template, under `templates.files`, for that file only

Maps merge key by key. Everything else, lists included, is replaced.

#### Preview another machine

`status` and `diff` take `--fact` and `--profile`, so you can see the result
for a machine you are not sitting at. Nothing on this machine changes.

```console
$ punkt diff --profile work
--- /home/you/.config/git/user
+++ rendered
@@ -1,2 +1,2 @@
 [user]
-	email = me@example.com
+	email = me@work.example
$ punkt status --fact os=linux --fact hostname=server --fact env.CI=1
```

`--fact` sets `os`, `arch`, `hostname`, `user`, `home`, `repo` or `env.NAME`.
`--profile` replaces the profile of `local.yaml`.

### Templates

A tracked file that ends in `.tmpl` renders to the same path without the
suffix. It needs no entry in the config, only a line in `.gitignore` for the
output.

```ini
# git/user.tmpl  →  git/user
[user]
	email = {{ email }}
	name = {{ git.name }}
{% if git.sign %}
	signingkey = {{ home }}/.ssh/id_ed25519.pub
{% endif %}
```

The language is [MiniJinja](https://docs.rs/minijinja/latest/minijinja/syntax/index.html),
which follows Jinja2: `{{ value }}`, `{% if %}`, `{% for %}`, filters and
tests. punkt adds or changes four things:

- **An undefined name is an error**, never an empty string. A typo such as
  `{{ emial }}` stops the apply.
- **`{% include "git/shared" %}`** takes a path from the repo root. The file
  does not have to be tracked, so a decrypted secret can be included.
- **`{{ run("mise activate fish") }}`** runs a shell command from the repo root
  and inserts what it prints, without the trailing newline. A command that
  fails is an error.
- The trailing newline of the file is kept.

A template that fails to render changes nothing: the last good output stays.

Settings for single files go under `templates.files`, with the template's path
as the key:

```yaml
templates:
  suffix: .tmpl
  files:
    zsh/.zshrc.tmpl:
      to: shell/env
      readonly: true
      vars:
        email: other@example.com
```

| Key        | Type         | Default                     | Meaning                                                    |
| ---------- | ------------ | --------------------------- | ---------------------------------------------------------- |
| `to`       | string       | the path without the suffix | Output path inside the repo. May hold `{{ }}`.             |
| `mode`     | octal string | `"0644"`                    | Permissions of the output.                                 |
| `readonly` | boolean      | `false`                     | Write the output as `0444`, as a reminder not to edit it.  |
| `vars`     | map          | none                        | Extra variables for this file only.                        |
| `when`     | expression   | `true`                      | See [`when:`](#when).                                      |

`templates.suffix` changes the suffix for the whole repo. A suffix starts with
a dot and holds no slash.

To put a rendered file outside the repo, link it: `git/user: ~/.gituser`.

### Secrets

A tracked file that ends in `.age` decrypts to the same path without the
suffix, with mode `0600`. The files are ASCII-armored
[age](https://age-encryption.org) files, and one key opens all of them.

#### Set up

Make a key and keep it outside the repo:

```sh
mkdir -p ~/.local/share/punkt
punkt keygen > ~/.local/share/punkt/key
chmod 600 ~/.local/share/punkt/key
```

`keygen` prints the key to standard output and its public half to standard
error. `punkt keygen --passphrase` asks for a passphrase twice and prints the
key wrapped with it. Then tell punkt where the key is:

```yaml
encryption:
  key:
    - file: ~/.local/share/punkt/key
```

#### Add a secret

```console
$ echo /ssh/conf.d/work >> .gitignore
$ punkt seal ssh/conf.d/work
sealed ssh/conf.d/work.age
$ git add .gitignore ssh/conf.d/work.age
```

`seal` takes the path of the plaintext from the repo root, wherever you run it,
and writes the `.age` file next to it. punkt finds secrets in the git index, so
the new file shows up in `punkt status` once it is tracked. Until then the
plaintext is left alone.

If the plaintext is not ignored yet, or was committed earlier, `seal` says so:

```console
$ punkt seal work/token
sealed work/token.age
work/token is tracked in plaintext: run `git rm --cached work/token`; history keeps it
```

#### Edit a secret

Edit the decrypted file. Its status becomes `unsealed`, and `apply` leaves it
alone until you seal it:

```console
$ punkt status
unsealed decrypt /home/you/.config/ssh/conf.d/work
$ punkt seal
sealed ssh/conf.d/work.age
$ git commit -am "work hosts"
```

`punkt seal` without a path seals every unsealed secret. It never asks for the
key: the public half is kept in the state file after the first unlock on a
machine. Sealing a file that has not changed writes nothing, so the work tree
stays clean.

When a pull brings a new ciphertext, the plaintext follows (`changed`). When
both sides changed, it is a `conflict`: `punkt diff` shows the two, and
`punkt apply --backup` takes the repo's version and keeps yours in the backup
directory.

#### Key sources

`encryption.key` is a list. The first source that answers gives the key, and a
run unlocks at most once.

| Source    | Value                                | Notes                                                        |
| --------- | ------------------------------------ | ------------------------------------------------------------ |
| `file`    | path to an age key file              | Plain, or wrapped with a passphrase.                         |
| `ssh`     | path to an SSH private key           | Ed25519 or RSA. Its passphrase is asked for.                 |
| `op`      | a 1Password reference                | Read with `op read`. Asked only on a terminal.               |
| `command` | a shell command that prints the key  | Asked only on a terminal.                                    |
| `env`     | name of an environment variable      | The variable holds the key itself. For CI.                   |

Each source takes exactly one of these keys, plus an optional
[`when:`](#when):

```yaml
encryption:
  key:
    - op: op://Private/punkt/key
      when: os == "macos"
    - file: ~/.local/share/punkt/key
    - env: PUNKT_KEY
```

A path is anchored like a link target: `~/…` at home, a relative path in the
repo. A key file inside the repo is never taken for a secret, whatever its
name. A machine can replace the whole list in [`local.yaml`](#localyaml).

#### Without the key

A machine without the key is **locked**, not broken. The secrets are skipped,
and so is everything that reads them: a template that includes a secret, a link
to one. The rest of the apply goes on, and nothing is pruned in the meantime.

```console
$ punkt apply
render /home/you/.config/git/user
link   /home/you/.profile -> /home/you/.config/shell/profile
locked: no key source answered
locked, skipped: decrypt /home/you/.config/ssh/conf.d/work
```

A passphrase is asked for on the terminal. Without a terminal, as in a git hook
or in CI, a wrapped key stays locked too.

#### Settings for single files

```yaml
encryption:
  suffix: .age
  files:
    work/vpn.conf.age:
      mode: "0400"
      when: profile.work
```

| Key    | Type         | Default  | Meaning                            |
| ------ | ------------ | -------- | ---------------------------------- |
| `mode` | octal string | `"0600"` | Permissions of the decrypted file. |
| `when` | expression   | `true`   | See [`when:`](#when).              |

When a `when:` turns false, the plaintext is removed from that machine, as long
as it was not edited.

#### Change the key

```sh
mv ~/.local/share/punkt/key ~/old-key
punkt keygen > ~/.local/share/punkt/key
punkt rekey --old-key ~/old-key
git commit -am "rekey"
```

`rekey` decrypts every secret with the old key and seals it to the key your
sources give now. `--old-key -` reads the old key from standard input.

#### What this protects

- The repo can be public: it holds only ciphertext. On your machine the
  plaintext is an ordinary file with mode `0600`, and git ignores it.
- punkt refuses to work while a plaintext path is tracked or not ignored.
- The state file holds hashes and the public key, nothing secret.
- Old ciphertexts stay in the git history. After a key leaked, `rekey` is not
  enough: change the secrets themselves.

### Hooks

Hooks are shell commands around an apply. `before` hooks run first, `after`
hooks last, each list in the order written.

```yaml
hooks:
  after:
    - name: brew-bundle
      run: brew bundle install --file=homebrew/Brewfile
      watch: homebrew/Brewfile
    - name: macos-defaults
      run: scripts/macos-defaults.sh
      when: os == "macos"
    - name: tldr
      run: tldr --update
      always: true
```

| Key      | Type           | Default  | Meaning                                                        |
| -------- | -------------- | -------- | -------------------------------------------------------------- |
| `name`   | string         | required | Unique. Used by `punkt run`, `punkt apply <name>` and the state. |
| `run`    | string         | required | Run with `sh -c` from the repo root. May hold `{{ }}`.         |
| `watch`  | path or list   | none     | Repo paths whose content makes the hook due again.             |
| `always` | boolean        | `false`  | Due on every apply.                                            |
| `when`   | expression     | `true`   | See [`when:`](#when).                                          |

**A hook runs when its fingerprint changed** since its last successful run. The
fingerprint covers:

- the command, after `{{ }}` is rendered,
- the content of every watched file,
- the script itself, when the command starts with the path of a tracked file
  (`scripts/macos-defaults.sh` above needs no `watch:`).

So a hook without `watch:` runs once per machine, and again when you change its
command. A watched path can be a rendered output. The hook then sees the
content that the same apply is about to write, and runs in that apply.

**A hook that fails stops the apply** and stays due. The steps before it are
done and are not repeated.

Hooks get this environment in addition to your own:

| Variable          | Value                                                                    |
| ----------------- | ------------------------------------------------------------------------ |
| `PUNKT_OS`        | The `os` fact.                                                           |
| `PUNKT_PROFILE`   | The machine's profile; empty when the repo declares none.                |
| `PUNKT_VAR_<NAME>`| Each variable that is a string, a number or a boolean. `email` becomes `PUNKT_VAR_EMAIL`; a character that is not a letter or digit becomes `_`. |

`punkt run <name>` runs one hook now, due or not. `punkt apply --no-hooks`
skips both lists and leaves the hooks due.

### `when:`

Links, templates, secrets, key sources and hooks all take `when:`. It is a
YAML boolean or a MiniJinja expression over the
[variables and facts](#variables-facts-and-profiles):

```yaml
when: os == "macos"
when: profile.work
when: hostname in ["studio", "laptop"]
when: os == "linux" and not profile.work
when: env.CI is not defined
when: false
```

An entry whose `when:` is false does not exist on that machine. What it made
earlier becomes `stale` and is removed by the next apply. A name that is not
defined is an error, so `profile.wrok` does not silently mean "no".

### `local.yaml`

`punkt/local.yaml` belongs to one machine and is never tracked.

```yaml
profile: work

vars:
  email: me@client.example

encryption:
  key:
    - file: punkt/key
```

| Key              | Meaning                                                                  |
| ---------------- | ------------------------------------------------------------------------ |
| `profile`        | The machine's profile. Required once `config.yaml` declares any.         |
| `vars`           | Variables for this machine. They win over `config.yaml` and the profile. |
| `encryption.key` | Key sources for this machine. They replace the tracked list, not extend it. |

`punkt profile use` writes this file. It keeps the other keys and drops comments.

## Commands

```text
Usage: punkt [COMMAND]

Commands:
  clone        Put an existing dotfiles repo at ~/.config, choose the profile and apply
  init         Add punkt to a ~/.config repo that does not use it yet
  apply        Converge this machine: decrypt, render, link, prune, run hooks
  status       One line per link, template, secret and hook
  diff         Show the content `apply` would write, as a diff
  adopt        Move a file from outside into the repo and add its link entry
  seal         Encrypt a new plaintext file, or every secret whose plaintext was edited
  rekey        Decrypt every secret with the old key and seal it to the current one
  keygen       Print a new key to stdout, and its public half to stderr
  run          Run one hook now, due or not
  profile      Show the profiles, or switch this machine to another one
  unlink       Remove every link, output and git hook punkt created
  doctor       Check the setup and report every problem, not just the first
  completions  Print a completion script to stdout
  self         Manage the punkt binary itself
```

`punkt` without a command is `punkt status`. Every command works on the repo at
`~/.config`, from any directory. Paths given to a command are taken from the
repo root, not from the current directory.

A command exits with 0 on success. On an error it prints `Error: …` to standard
error and exits with 1.

### `punkt status`

```text
punkt status [--fact NAME=VALUE]... [--profile NAME]
```

Prints the plan: one line per step, with its [status](#statuses). Reads only.
With `--fact` and `--profile` it shows the plan of
[another machine](#preview-another-machine).

### `punkt diff`

```text
punkt diff [PATHS]... [--fact NAME=VALUE]... [--profile NAME]
```

Shows, as a unified diff, the content that `apply` would write over what is on
disk: rendered templates, decrypted secrets and copies. Paths narrow the diff.
Without the key, secrets are skipped.

### `punkt apply`

```text
punkt apply [ONLY]... [-n | --dry-run] [--adopt | --backup] [--no-hooks] [--watch]
```

Executes the plan and prints each step it takes. Steps that are `ok` are
silent.

| Flag              | Effect                                                                          |
| ----------------- | ------------------------------------------------------------------------------- |
| `-n`, `--dry-run` | Print the steps that are not `ok`. Change nothing, run no hooks.                |
| `--adopt`         | Resolve a conflict at a link or copy target by moving the existing file into the repo, over the source. `git diff` then shows what differed. Takes plain files only. |
| `--backup`        | Resolve any conflict by moving what is in the way to `punkt/state/backup/`, under its full path. |
| `--no-hooks`      | Skip both hook lists. The hooks stay due.                                       |
| `--watch`         | Apply, then stay running. See [watch mode](#watch-mode).                        |

**Narrowing.** Arguments limit the apply to the steps they name:

```sh
punkt apply git/user.tmpl     # the template, by its source or its output
punkt apply ssh               # everything under a directory
punkt apply '~/.profile'      # a target outside the repo
punkt apply brew-bundle       # a hook, by its name
```

A narrowed apply runs only the hooks you name. A name that matches nothing is
an error.

#### Watch mode

`punkt apply --watch` applies once, then redoes the file steps whenever
something in the repo is saved: templates render, links and plain copies
follow, stale files are pruned. It is made for editing a template and seeing
the result at once.

Watch mode runs no hooks, decrypts nothing, does no `sudo` copies and resolves
no conflicts. A hook that became due is announced once:

```text
due, runs on the next apply: hook brew-bundle
```

A template saved in the middle of an edit prints its error and keeps the last
good output.

#### Git hooks

`punkt clone` and `punkt init` install two hooks in `.git/hooks`, so that the
machine converges after every pull:

- `post-merge` runs `punkt apply`,
- `post-rewrite` runs `punkt apply` after a rebase.

A hook file that already exists is left as it is, and punkt asks you to add
`punkt apply` to it yourself. `--no-git-hooks` skips the installation.

### `punkt clone`

```text
punkt clone <URL> [--profile NAME] [-n | --dry-run] [--no-git-hooks]
```

Puts a dotfiles repo at `~/.config` and applies it. The URL is whatever
`git clone` takes.

- `~/.config` is empty or missing: a normal clone.
- `~/.config` holds files: the repo is cloned around them. Existing files win,
  and `git status` shows them as modified.
- `~/.config` is already a clone of the same URL: the clone is skipped and the
  rest goes on. A different origin is an error.

When the repo declares [profiles](#profiles), `clone` asks which one this
machine uses and writes it to `local.yaml`. `--profile` answers the question
up front. Without a terminal to ask on, `clone` stops before it applies and
names the flag. A machine that has a profile already is not asked again. A
repo without `punkt/config.yaml` is cloned and left for `punkt init`.

### `punkt init`

```text
punkt init [--no-git-hooks]
```

Adds punkt to a `~/.config` that is a git repo and does not use punkt yet. It
writes the starter `punkt/config.yaml`, an empty `punkt/local.yaml` and the
lines in `.gitignore`, shows all of it as a diff, and leaves the commit to you.
Run again, it does nothing.

### `punkt adopt`

```text
punkt adopt <PATH> [REPO_PATH]
```

Moves a file or directory from outside into the repo, adds its entry under
`links:` and links it back to where it was. Without `REPO_PATH` it lands at the
top of the repo under its name without the leading dot: `~/.hushlogin` becomes
`hushlogin`. The entry is added as text, so the comments and the order of your
config survive.

### `punkt seal`

```text
punkt seal [PATHS]...
```

Encrypts plaintext files to `<path>.age`. Without paths it seals every secret
that is `unsealed`. See [Secrets](#secrets).

### `punkt rekey`

```text
punkt rekey --old-key <FILE>
```

Moves every secret from the old key to the current one. `-` reads the old key
from standard input. See [Change the key](#change-the-key).

### `punkt keygen`

```text
punkt keygen [--passphrase]
```

Prints a new post-quantum age key (`AGE-SECRET-KEY-PQ-1…`) to standard output
and its public half (`age1pq1…`) to standard error. With `--passphrase` the key
is printed wrapped with a passphrase.

### `punkt run`

```text
punkt run <HOOK>
```

Runs one hook now, whether it is due or not, and records the run.

### `punkt profile`

```text
punkt profile
punkt profile use <NAME>
```

Without arguments, lists the declared profiles and marks the machine's one
with `*`. `use` switches to the profile named, in place of the one before. It
changes `local.yaml` only, and `punkt apply` then converges.

### `punkt unlink`

```text
punkt unlink [-n | --dry-run]
```

Removes what punkt created on this machine: its symlinks, the outputs that
still hold what punkt wrote, and the git hooks that are still exactly what
punkt installed. Edited outputs and copies stay. The repo itself is not
touched. `--dry-run` lists what would be removed.

### `punkt doctor`

```text
punkt doctor
```

Checks every entry on its own and reports all problems, where the other
commands stop at the first:

```console
$ punkt doctor
problem  fish/config.fish.tmpl: fish/config.fish is not ignored: add `/fish/config.fish` to .gitignore
problem  git/user.tmpl: undefined value: `emial` is undefined (in git/user.tmpl:1)
problem  shell/profil: link source shell/profil is not tracked: run `git add shell/profil`
problem  hook brew-bundle: watches homebrew/Brewfil, which does not exist
note     git hook post-merge is not installed: a pull will not apply by itself
note     git hook post-rewrite is not installed: a pull will not apply by itself
Error: 4 of 7 checks found a problem
```

It also finds links whose source is gone, hooks that watch a file that does not
exist, a key file that is missing and secrets that the key does not open.

### `punkt completions`

```text
punkt completions <bash|zsh|fish|nushell>
```

See [Shell completions](#shell-completions).

### `punkt self update`

```text
punkt self update [VERSION]
punkt self update --check
```

Replaces the binary with the latest release from GitHub, through the installer
script of that release. With a `VERSION` such as `0.2.0` it installs that
release, which is also the way back to an older one. `--check` changes nothing
and says whether a newer release exists.

The installer leaves a receipt at `punkt/punkt-receipt.json`: where it put the
binary, and which release. punkt updates only a binary that the receipt
describes. One that came from `cargo install` or a package manager gets an
error instead, and is updated the way it was installed.

The receipt describes this machine, so it does not belong in git, and neither
do the installer's env scripts next to it. `punkt init` adds them to
`.gitignore`, and `punkt doctor` names the line when one is missing.

An update edits your shell profiles only if the install did: the receipt
records `PUNKT_NO_MODIFY_PATH`.

Set `PUNKT_GITHUB_TOKEN` to a GitHub token when the unauthenticated rate limit
gets in the way.

## Reference

### Files

| Path                             | Purpose                                                          |
| -------------------------------- | ---------------------------------------------------------------- |
| `~/.config`                      | The repo. `$XDG_CONFIG_HOME` when that is set, on macOS too.     |
| `punkt/config.yaml`              | The tracked config.                                              |
| `punkt/local.yaml`               | This machine's profile, variables and key sources. Ignored.      |
| `punkt/state/state.json`         | What punkt created here, as paths and hashes. Ignored.           |
| `punkt/state/backup/`            | What `apply --backup` moved out of the way, under its full path. |
| `punkt/punkt-receipt.json`       | Where the installer put punkt, for `self update`. Ignored.       |
| `punkt/env.sh`, `punkt/env.fish` | Put `~/.local/bin` on `PATH`, if the installer had to. Ignored.  |
| `.git/hooks/post-merge`, `post-rewrite` | Run `punkt apply` after a pull.                           |

### `config.yaml`

| Key                        | Type                  | Default  | Meaning                                              |
| -------------------------- | --------------------- | -------- | ---------------------------------------------------- |
| `version`                  | integer               | required | The schema version, `1`. punkt refuses a newer one.  |
| `vars`                     | map                   | `{}`     | [Variables](#variables-facts-and-profiles).          |
| `profiles.<name>.vars`     | map                   | `{}`     | A [profile](#profiles)'s overlay of `vars`.          |
| `links.<source>`           | string, list or map   |          | [Links](#links): `to`, `copy`, `mode`, `sudo`, `when`. |
| `templates.suffix`         | string                | `.tmpl`  | What marks a [template](#templates).                 |
| `templates.files.<path>`   | map                   |          | `to`, `mode`, `readonly`, `vars`, `when`.            |
| `encryption.suffix`        | string                | `.age`   | What marks a [secret](#secrets).                     |
| `encryption.key`           | list                  | `[]`     | [Key sources](#key-sources): `file`, `ssh`, `op`, `command`, `env`, each with `when`. |
| `encryption.files.<path>`  | map                   |          | `mode`, `when`.                                      |
| `hooks.before`, `hooks.after` | list               | `[]`     | [Hooks](#hooks): `name`, `run`, `watch`, `always`, `when`. |

The two suffixes may not overlap, and a key under `templates.files` or
`encryption.files` has to end in its suffix. A mode is an octal number in
quotes: `"0600"`.

## Troubleshooting

**`… is not ignored: add … to .gitignore`**<br>
punkt writes this file into the repo, and git would show it as untracked. Add
the line the message names.

**`… is tracked: run git rm --cached …`**<br>
An output was committed, usually before it became a template or a secret. Run
the command. For a secret, remember that the history still holds the plaintext.

**`link source … is not tracked: run git add …`**<br>
punkt links only what git knows. This also catches a typo in a key of `links:`.

**`punkt/state/ is not ignored`**<br>
Add `/punkt/state/` to `.gitignore`, or run `punkt init` in a repo that has no
config yet.

**`conflict, skipped: …`**<br>
Something punkt did not write is at the target. Look at it, then choose:
`punkt apply --adopt` keeps the machine's file and moves it into the repo,
`punkt apply --backup` takes the repo's version and keeps the other one in
`punkt/state/backup/`. `punkt diff` shows the difference for templates, secrets
and copies.

**`locked: no key source answered`**<br>
No entry of `encryption.key` gave a key. `op` and `command` are asked only on a
terminal, so in a git hook or in CI use `file` or `env`. `punkt doctor` names a
key file that is missing.

**`the key does not open …`**<br>
This machine has a key, and it is not the one the repo is sealed with. Get the
right key, or run [`punkt rekey`](#change-the-key) on a machine that has both.

**`two entries write …`**<br>
Two links, or a link and a template, have the same target. Narrow one of them
with `when:`.

**A hook does not run again**<br>
A hook runs when its command or a watched file changed. Run it once with
`punkt run <name>`, add the file it depends on to `watch:`, or set
`always: true`. `punkt doctor` reports a watched path that does not exist.

**A pull did not apply**<br>
`punkt doctor` says whether the git hooks are installed. git also has to find
`punkt` in its `PATH`.

## Development

The toolchain and the tasks are in [`mise.toml`](mise.toml):

```sh
mise run ci       # fmt --check, clippy -D warnings, test
mise run test     # cargo test
mise run schema   # write schema/config.json again after a config change
```

The tests in [`tests/apply.rs`](tests/apply.rs) run the real binary, each in
its own home directory, and compare what it prints with the snapshots in
`tests/snapshots/`. Review a changed snapshot with
[`cargo insta review`](https://insta.rs).

Every command builds the same read-only plan (`src/plan.rs`), and only
`src/apply.rs` changes the machine.

### Releases

[release-please](https://github.com/googleapis/release-please) cuts the
releases from the commits on `main`, so their messages follow
[Conventional Commits](https://www.conventionalcommits.org). It keeps a pull
request open that bumps the version and writes `CHANGELOG.md`, and merging
that pull request publishes the release to GitHub and PyPI. Before 1.0 a
`fix:` or a `feat:` bumps the patch version and a breaking change, `feat!:`
for one, bumps the minor version.

## License

[MIT](LICENSE)
