//! `punkt self update`: replace this binary with a release, through axoupdater.
use anyhow::{Context, Result, bail};
use axoupdater::{AxoUpdater, AxoupdateError, UpdateRequest, Version};

const ELSEWHERE: &str = "update it the way you installed it";

/// Install the latest release, or the one named. With `check`, only say
/// whether a newer one exists.
///
/// The installer script leaves a receipt in `punkt/`. Only a binary that sits
/// where the receipt says is punkt's to replace: one from cargo or a package
/// manager belongs to that tool.
pub fn update(version: Option<&str>, check: bool) -> Result<()> {
    let mut updater = AxoUpdater::new_for("punkt");
    match updater.load_receipt() {
        Ok(_) => {}
        Err(AxoupdateError::NoReceipt { .. }) => {
            bail!("punkt was not installed by its installer script: {ELSEWHERE}")
        }
        Err(err) => return Err(err.into()),
    }
    if !updater.check_receipt_is_for_this_executable()? {
        let prefix = updater.install_prefix_root()?;
        let exe = std::env::current_exe()?;
        bail!(
            "the installer put punkt in {prefix}, and this one is {}: {ELSEWHERE}",
            exe.display()
        );
    }

    // The receipt can be stale. The binary knows its own version.
    let current: Version = env!("CARGO_PKG_VERSION").parse()?;
    updater.set_current_version(current.clone())?;
    if let Some(version) = version {
        let version: Version = version
            .trim_start_matches('v')
            .parse()
            .with_context(|| format!("`{version}` is not a version"))?;
        updater.configure_version_specifier(UpdateRequest::SpecificVersion(version.to_string()));
    }
    // Unauthenticated requests share a small rate limit per IP address.
    if let Ok(token) = std::env::var("PUNKT_GITHUB_TOKEN") {
        updater.set_github_token(&token);
    }
    // An error carries what the installer printed. A success needs one line.
    updater.disable_installer_output();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        if check {
            let latest = updater.query_new_version().await?.cloned();
            let latest = latest.context("punkt has no release yet")?;
            if latest > current {
                println!("punkt {latest} is available: run `punkt self update`");
            } else {
                println!("punkt {current} is up to date");
            }
            return Ok(());
        }
        match updater.run().await {
            Ok(Some(update)) => println!("updated punkt {current} -> {}", update.new_version),
            Ok(None) => println!("punkt {current} is up to date"),
            Err(AxoupdateError::VersionNotFound { version, .. }) => {
                bail!("punkt has no release {version}")
            }
            Err(err) => return Err(err.into()),
        }
        Ok(())
    })
}
