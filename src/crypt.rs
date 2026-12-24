//! age: one key that opens files, and its public half that seals them.
use std::io::{IsTerminal, Read, Write};

use age::armor::{ArmoredReader, ArmoredWriter, Format};
use age::encrypted::EncryptedIdentity;
use age::secrecy::{ExposeSecret, SecretString};
use age::{Callbacks, Decryptor, Encryptor, IdentityFile};
use anyhow::{Context, Result, bail};

/// The key after one unlock: what opens files, and the public half that
/// seals them.
pub struct Key {
    identities: Vec<Box<dyn age::Identity>>,
    /// One recipient per line. Not secret, so the state file caches it.
    pub public: String,
}

impl Key {
    /// `text` is whatever a key source returned: an age key, a key file
    /// wrapped with a passphrase, or an SSH private key.
    pub fn parse(text: &str, name: &str, ask: impl Callbacks) -> Result<Self> {
        // A wrapped key file is itself an age file.
        if let Ok(file) = Decryptor::new_buffered(ArmoredReader::new(text.as_bytes())) {
            let wrapped = EncryptedIdentity::new(file, ask, None)
                .with_context(|| format!("{name} is encrypted, but not with a passphrase"))?;
            return Self::native(wrapped.decrypt(Some(name))?);
        }
        if let Ok(ssh) = age::ssh::Identity::from_buffer(text.as_bytes(), Some(name.to_owned())) {
            #[allow(deprecated)] // age marks SSH recipients as legacy; they still work.
            let Ok(public) = age::ssh::Recipient::try_from(ssh.clone()) else {
                bail!("{name} is an SSH key of a type age cannot use");
            };
            return Ok(Self {
                identities: vec![Box::new(ssh.with_callbacks(ask))],
                public: format!("{public}\n"),
            });
        }
        let file = IdentityFile::from_buffer(text.as_bytes())
            .with_context(|| format!("{name} does not hold a key"))?;
        Self::native(file.with_callbacks(ask))
    }

    fn native(file: IdentityFile<impl Callbacks>) -> Result<Self> {
        let mut public = Vec::new();
        file.write_recipients_file(&mut public)?;
        let identities = file.into_identities()?;
        Ok(Self {
            identities: identities.into_iter().map(|key| key as _).collect(),
            public: String::from_utf8(public)?,
        })
    }

    pub fn open(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let mut plain = Vec::new();
        self.reader(ciphertext)?.read_to_end(&mut plain)?;
        Ok(plain)
    }

    /// Whether this key opens the file. Reads the header only.
    pub fn opens(&self, ciphertext: &[u8]) -> bool {
        self.reader(ciphertext).is_ok()
    }

    fn reader<'a>(&self, ciphertext: &'a [u8]) -> Result<impl Read + use<'a>> {
        let identities = self.identities.iter().map(|key| &**key);
        Ok(Decryptor::new_buffered(ArmoredReader::new(ciphertext))?.decrypt(identities)?)
    }
}

/// Encrypt to a public half, armored. Needs no key, so `seal` never prompts.
pub fn seal(public: &str, plain: &[u8]) -> Result<String> {
    let mut recipients: Vec<Box<dyn age::Recipient>> = Vec::new();
    for line in public.lines() {
        #[allow(deprecated)] // as above: SSH keys still seal.
        if let Ok(key) = line.parse::<age::pq::Recipient>() {
            recipients.push(Box::new(key));
        } else if let Ok(key) = line.parse::<age::x25519::Recipient>() {
            recipients.push(Box::new(key));
        } else if let Ok(key) = line.parse::<age::ssh::Recipient>() {
            recipients.push(Box::new(key));
        } else {
            bail!("`{line}` is not a public key");
        }
    }
    let encryptor = Encryptor::with_recipients(recipients.iter().map(|key| &**key))?;
    armored(encryptor, plain)
}

/// A new post-quantum key: the secret line and its public half.
pub fn generate() -> (String, String) {
    let key = age::pq::Identity::generate();
    (
        key.to_string().expose_secret().to_owned(),
        key.to_public().to_string(),
    )
}

/// Key text wrapped with a passphrase: what `keygen --passphrase` prints.
pub fn wrap(key: &str, passphrase: String) -> Result<String> {
    let encryptor = Encryptor::with_user_passphrase(SecretString::from(passphrase));
    armored(encryptor, key.as_bytes())
}

fn armored(encryptor: Encryptor, plain: &[u8]) -> Result<String> {
    let mut out = Vec::new();
    let armor = ArmoredWriter::wrap_output(&mut out, Format::AsciiArmor)?;
    let mut writer = encryptor.wrap_output(armor)?;
    writer.write_all(plain)?;
    writer.finish()?.finish()?;
    Ok(String::from_utf8(out)?)
}

/// Whether the bytes are an age file, armored or binary.
pub fn is_age(bytes: &[u8]) -> bool {
    Decryptor::new_buffered(ArmoredReader::new(bytes)).is_ok()
}

/// How a key asks for its passphrase: on the terminal, or not at all.
#[derive(Debug, Clone, Copy)]
pub struct Terminal;

impl Callbacks for Terminal {
    fn display_message(&self, message: &str) {
        eprintln!("{message}");
    }

    fn confirm(&self, _: &str, _: &str, _: Option<&str>) -> Option<bool> {
        None
    }

    fn request_public_string(&self, _: &str) -> Option<String> {
        None
    }

    fn request_passphrase(&self, description: &str) -> Option<SecretString> {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        let passphrase = dialoguer::Password::new()
            .with_prompt(description)
            .interact()
            .ok()?;
        Some(SecretString::from(passphrase))
    }
}
