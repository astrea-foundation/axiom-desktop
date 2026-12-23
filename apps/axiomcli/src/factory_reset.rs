//! Offline recovery, independent of configuration, account or database initialization.
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context as _, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use directories::BaseDirs;
use sha2::{Digest as _, Sha256};

use crate::{auth, desktop_mcp, local_storage, paths::AxiomPaths};

mod lease;
pub use lease::RuntimeLease;
pub(crate) use lease::{MaintenanceGuard, maintenance_for_database};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Profile {
    #[default]
    System,
    Staging,
    Local,
}

#[derive(Debug, clap::Args)]
pub struct Arguments {
    #[arg(
        long,
        help = "Permanently erase all local AstreaAI accounts, settings and saved credentials."
    )]
    pub confirm: bool,
    #[arg(long, value_enum, default_value_t = Profile::System, hide = true)]
    pub profile: Profile,
    #[arg(long, hide = true)]
    pub profile_name: Option<String>,
    /// Desktop supplies its profile path; arbitrary deletion paths are rejected.
    #[arg(long, hide = true)]
    pub desktop_user_data: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub restart_executable: Option<PathBuf>,
    #[arg(
        long,
        hide = true,
        requires = "restart_executable",
        allow_hyphen_values = true
    )]
    pub restart_arg: Vec<OsString>,
}

/// All native frontends hold a shared lease. Reset takes an exclusive lease
/// outside the deleted tree, so a CLI cannot recreate credentials or databases
/// while Desktop is resetting. The empty coordination file intentionally stays.
fn open_lease(paths: &AxiomPaths) -> anyhow::Result<File> {
    let path = lease_path(paths)?;
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        ensure!(
            metadata.is_file() && !metadata.is_symlink(),
            "Invalid AstreaAI reset lock"
        );
    }
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

fn lease_path(paths: &AxiomPaths) -> anyhow::Result<PathBuf> {
    let parent = paths.data_root().parent().context("Missing data parent")?;
    fs::create_dir_all(parent)?;
    Ok(parent.canonicalize()?.join(".axiom-factory-reset.lock"))
}

pub fn runtime_lease(paths: &AxiomPaths) -> anyhow::Result<RuntimeLease> {
    lease::runtime(paths)
}

fn reset_lease(paths: &AxiomPaths) -> anyhow::Result<MaintenanceGuard> {
    lease::offline(paths)
}

/// Offline backup/recovery uses the same exclusive fence as reset, before the
/// ordinary frontend takes its shared runtime lease.
pub(crate) fn maintenance_lease(paths: &AxiomPaths) -> anyhow::Result<MaintenanceGuard> {
    lease::offline(paths)
}

struct ResetPlan {
    paths: AxiomPaths,
    directories: BTreeSet<PathBuf>,
    marked: HashMap<PathBuf, same_file::Handle>,
    profile: Profile,
}

impl ResetPlan {
    fn discover(
        profile: Profile,
        profile_name: Option<&str>,
        desktop_user_data: Option<&Path>,
    ) -> anyhow::Result<Self> {
        ensure!(
            profile == Profile::System || cfg!(debug_assertions),
            "Development profiles require a debug build"
        );
        ensure!(
            profile != Profile::System || profile_name.is_none(),
            "Named profiles require a development profile"
        );
        if let Some(name) = profile_name {
            ensure!(
                !name.is_empty()
                    && name.len() <= 48
                    && name.as_bytes()[0].is_ascii_alphanumeric()
                    && name.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'-'),
                "Invalid development profile name"
            );
        }
        let base = BaseDirs::new().context("Platform data directories are unavailable")?;
        let (paths, names) = match profile {
            Profile::System => (
                AxiomPaths::discover()?,
                vec!["Axiom".to_owned(), "axiom-desktop".to_owned()],
            ),
            Profile::Staging | Profile::Local => {
                let (directory, name) = if profile == Profile::Staging {
                    (".axiom-staging", "Axiom Staging")
                } else {
                    (".axiom-local", "Axiom Local")
                };
                let mut root = base.home_dir().join(directory);
                let name = if let Some(profile_name) = profile_name {
                    root = root.join("profiles").join(profile_name);
                    format!("{name} {profile_name}")
                } else {
                    name.to_owned()
                };
                (
                    AxiomPaths::from_roots(root.join("config/axiom"), root.join("data/axiom")),
                    vec![name],
                )
            }
        };
        // Electron's appData follows XDG_CONFIG_HOME on Linux, APPDATA on
        // Windows and Application Support on macOS, independently of native XDG overrides.
        let desktop_root = base.config_dir();
        let mut directories =
            BTreeSet::from([paths.config_root().to_owned(), paths.data_root().to_owned()]);
        let mut marked = HashMap::new();
        let mut valid_user_data = BTreeSet::new();
        for name in names {
            let user_data = desktop_root.join(&name);
            valid_user_data.insert(user_data.clone());
            directories.insert(user_data);
            directories.insert(base.cache_dir().join(&name));
            #[cfg(target_os = "macos")]
            directories.insert(base.home_dir().join("Library/Logs").join(name));
        }
        if profile == Profile::System {
            for name in ["Astrea", "AstreaAI", "astrea-desktop"] {
                valid_user_data.insert(desktop_root.join(name));
                for root in [desktop_root, base.cache_dir()] {
                    include_marked_desktop(&mut marked, root.join(name))?;
                }
                #[cfg(target_os = "macos")]
                include_marked_desktop(
                    &mut marked,
                    base.home_dir().join("Library/Logs").join(name),
                )?;
            }
        }
        if let Some(path) = desktop_user_data {
            ensure!(
                valid_user_data.contains(path)
                    && (directories.contains(path) || marked.contains_key(path)),
                "The Desktop data path is not a standard AstreaAI profile; no data was deleted."
            );
        }
        if profile == Profile::System {
            directories.insert(base.cache_dir().join("axiom"));
        }
        Ok(Self {
            paths,
            directories,
            marked,
            profile,
        })
    }

    fn erase(&self, erase_credentials: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
        let _lease = reset_lease(&self.paths)?;
        // Credentials go first. If the vault is locked, preserve files and
        // their scope references so the user can unlock it and retry.
        erase_credentials()?;
        for (path, identity) in &self.marked {
            erase_marked_desktop(path, identity)?;
        }
        for path in &self.directories {
            remove_owned_tree(path).with_context(|| {
                format!(
                    "Could not delete {}. Some local data may remain.",
                    path.display()
                )
            })?;
        }
        Ok(())
    }
}

// System Electron data stays pinned to Axiom. A display name alone is
// never evidence of ownership, including for sibling cache and log trees.
fn marked_desktop(root: &Path) -> std::io::Result<Option<same_file::Handle>> {
    if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return Ok(None);
    }
    let identity = same_file::Handle::from_path(root)?;
    let marker = root.join(".stream.axiom.desktop");
    Ok(
        (fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() == 20)
            && fs::read(&marker).is_ok_and(|bytes| bytes == b"stream.axiom.desktop"))
        .then_some(identity),
    )
}

fn include_marked_desktop(
    marked: &mut HashMap<PathBuf, same_file::Handle>,
    root: PathBuf,
) -> std::io::Result<()> {
    if let Some(identity) = marked_desktop(&root)? {
        marked.insert(root, identity);
    }
    Ok(())
}

fn erase_marked_desktop(path: &Path, expected: &same_file::Handle) -> anyhow::Result<()> {
    ensure!(
        marked_desktop(path)?.as_ref() == Some(expected),
        "Desktop ownership changed during reset at {}",
        path.display()
    );
    // Move the entry atomically into a private sibling first. Never recursively
    // delete by the public name, even if it was replaced after the last check.
    let parent = path.parent().context("Missing Desktop profile parent")?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".axiom-reset-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let quarantine = builder.tempdir_in(parent)?;
    let moved = quarantine.path().join("profile");
    fs::rename(path, &moved)?;
    // Disable automatic recursive cleanup until the moved identity is proven.
    let quarantine = quarantine.keep();
    ensure!(
        marked_desktop(&moved).ok().flatten().as_ref() == Some(expected),
        "Desktop ownership changed during reset. Files preserved at {}",
        moved.display()
    );
    fs::remove_dir_all(&moved).with_context(|| format!("Could not remove {}", moved.display()))?;
    fs::remove_dir(quarantine)?;
    Ok(())
}

fn remove_owned_tree(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        // remove_dir_all does not follow symlinks inside the tree. Handle a
        // symlink at the root separately, too; never erase its destination.
        Ok(metadata) if metadata.is_symlink() => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::FileTypeExt as _;
                if metadata.file_type().is_symlink_dir() {
                    return fs::remove_dir(path);
                }
            }
            fs::remove_file(path)
        }
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn credential_search(service: &str) -> HashMap<&'static str, String> {
    #[cfg(windows)]
    {
        HashMap::from([("pattern", format!(r"\.{}$", service.replace('.', r"\.")))])
    }
    #[cfg(not(windows))]
    {
        HashMap::from([("service", service.to_owned())])
    }
}

fn delete_system_credential(entry: &keyring_core::Entry) -> keyring_core::Result<()> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        #[cfg(target_os = "macos")]
        Err(keyring_core::Error::NoStorageAccess(_)) => {
            let Some((service, account)) = entry.get_specifiers() else {
                return Err(keyring_core::Error::NoStorageAccess(
                    "Missing credential specifiers".into(),
                ));
            };
            crate::native_secrets::delete_user_keychain_item(&service, &account)
                .map_err(|detail| keyring_core::Error::NoStorageAccess(detail.into()))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
fn erase_matching_credentials(
    search: impl Fn(&HashMap<&str, &str>) -> keyring_core::Result<Vec<keyring_core::Entry>>,
    include: impl Fn(&str, &keyring_core::Entry) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    erase_matching_credentials_with_deleter(search, include, keyring_core::Entry::delete_credential)
}

fn erase_matching_credentials_with_deleter(
    search: impl Fn(&HashMap<&str, &str>) -> keyring_core::Result<Vec<keyring_core::Entry>>,
    include: impl Fn(&str, &keyring_core::Entry) -> anyhow::Result<bool>,
    delete: impl Fn(&keyring_core::Entry) -> keyring_core::Result<()>,
) -> anyhow::Result<()> {
    for service in [
        auth::KEYRING_SERVICE,
        desktop_mcp::KEYRING_SERVICE,
        local_storage::KEYRING_SERVICE,
        #[cfg(target_os = "macos")]
        crate::native_secrets::KEYRING_SERVICE,
    ] {
        let spec = credential_search(service);
        let spec = spec
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        for entry in search(&spec).context(
            "Could not find AstreaAI credentials. Unlock your system credential store and retry.",
        )? {
            if include(service, &entry)? {
                match delete(&entry) {
                    Ok(()) | Err(keyring_core::Error::NoEntry) => {}
                    Err(_) => anyhow::bail!(
                        "Could not remove all AstreaAI credentials. Unlock your system credential store and retry."
                    ),
                }
            }
        }
    }
    Ok(())
}

fn erase_system_credentials(plan: &ResetPlan) -> anyhow::Result<()> {
    let (logins, mcp) = credential_scopes(plan)?;
    let storage_scope = storage_credential_scope(&plan.paths)?;
    let login_root = auth::DeploymentScope::root_id(&plan.paths);
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = (|| {
            keyring::Entry::store_status().as_ref().map_err(|_| {
                anyhow::anyhow!("System credential store is unavailable. Unlock it and retry.")
            })?;
            erase_matching_credentials_with_deleter(
                keyring_core::Entry::search,
                |service, entry| {
                    #[cfg(target_os = "macos")]
                    if service == crate::native_secrets::KEYRING_SERVICE {
                        return storage_credential_matches(entry, &storage_scope);
                    }
                    if service == local_storage::KEYRING_SERVICE {
                        return storage_credential_matches(entry, &storage_scope);
                    }
                    #[cfg(windows)]
                    let user = entry
                        .get_attributes()?
                        .remove("username")
                        .context("Missing credential account")?;
                    #[cfg(not(windows))]
                    let user = entry
                        .get_specifiers()
                        .map(|(_, user)| user)
                        .context("Missing credential account")?;
                    if service == auth::KEYRING_SERVICE
                        && let Some(id) = user.strip_prefix(auth::ISOLATED_ACCOUNT_PREFIX)
                    {
                        return Ok(id
                            .strip_prefix(&login_root)
                            .is_some_and(|suffix| suffix.starts_with('-')));
                    }
                    Ok(if service == auth::KEYRING_SERVICE {
                        logins.contains(&user)
                    } else {
                        mcp.iter().any(|scope| user.starts_with(scope))
                    })
                },
                delete_system_credential,
            )
        })();
        let _ = send.send(result);
    });
    receive.recv_timeout(Duration::from_secs(30)).context(
        "The system credential store did not respond. Unlock it and retry factory reset.",
    )?
}

fn storage_credential_scope(paths: &AxiomPaths) -> anyhow::Result<String> {
    let root = paths.data_root();
    let canonical = if root.exists() {
        root.canonicalize()?
    } else if let Some(parent) = root.parent().filter(|p| p.exists()) {
        parent
            .canonicalize()?
            .join(root.file_name().context("Missing storage root name")?)
    } else {
        root.to_owned()
    };
    Ok(local_storage::scope_prefix(&canonical))
}

fn storage_credential_matches(entry: &keyring_core::Entry, scope: &str) -> anyhow::Result<bool> {
    #[cfg(windows)]
    let user = entry
        .get_attributes()?
        .remove("username")
        .context("Missing credential account")?;
    #[cfg(not(windows))]
    let user = entry
        .get_specifiers()
        .map(|(_, user)| user)
        .context("Missing credential account")?;
    Ok(user.starts_with(scope))
}

fn credential_scopes(plan: &ResetPlan) -> anyhow::Result<(BTreeSet<String>, BTreeSet<String>)> {
    // Hashes do not reveal their origin. Enumerate this profile's known
    // accounts instead of deleting every user of the same OS service.
    let mut logins = BTreeSet::new();
    let origins = match plan.profile {
        Profile::System => vec![
            "https://api.axiom.stream".to_owned(),
            "https://api.ai.astrea.systems".to_owned(),
        ],
        Profile::Staging => vec![
            "https://api-staging.axiom.stream".to_owned(),
            "https://api-staging.ai.astrea.systems".to_owned(),
        ],
        Profile::Local => {
            vec![std::env::var("AXIOM_BASE_URL").context("Local profile requires an API origin")?]
        }
    };
    for origin in origins {
        let origin = url::Url::parse(&origin)?;
        if plan.profile == Profile::Local {
            ensure!(
                matches!(origin.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
                "Local reset requires a loopback origin"
            );
        }
        let deployment = auth::DeploymentScope::select(
            &origin,
            &plan.paths,
            None,
            plan.profile != Profile::System,
        );
        let (login, _) = deployment.credential(&origin, &plan.paths.identity_path());
        logins.insert(login);
    }
    let mut mcp = BTreeSet::new();
    mcp.insert(crate::desktop_mcp::remote::cli_oauth_scope_prefix(
        &plan.paths,
    ));
    let accounts = plan.paths.data_root().join("accounts");
    if accounts.try_exists()? {
        for account in fs::read_dir(accounts)? {
            let chat = account?.path().join("desktop/chat");
            if let Ok(chat) = chat.canonicalize() {
                let hash = Sha256::digest(chat.as_os_str().to_string_lossy().as_bytes());
                mcp.insert(format!("{hash:x}:"));
            }
        }
    }
    Ok((logins, mcp))
}

pub fn command(arguments: &Arguments) -> anyhow::Result<()> {
    ensure!(
        arguments.confirm,
        "Refusing factory reset without --confirm. This permanently deletes all local AstreaAI chats, credentials and settings."
    );
    // Validate relaunch before changing anything. Only Desktop's trusted main
    // process supplies these arguments; renderer input never selects a path.
    if let Some(executable) = &arguments.restart_executable {
        ensure!(
            executable.is_absolute() && executable.is_file(),
            "Desktop restart executable is unavailable"
        );
    }
    let result = (|| {
        let plan = ResetPlan::discover(
            arguments.profile,
            arguments.profile_name.as_deref(),
            arguments.desktop_user_data.as_deref(),
        )?;
        plan.erase(|| erase_system_credentials(&plan))
    })();
    if let Some(executable) = &arguments.restart_executable {
        let mut restart = Command::new(executable);
        restart
            .args(&arguments.restart_arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Err(error) = &result {
            let message = format!("{error:#}");
            let message: String = message.chars().take(2048).collect();
            restart.arg(format!(
                "--axiom-factory-reset-error={}",
                URL_SAFE_NO_PAD.encode(message)
            ));
        }
        restart
            .spawn()
            .context("Could not reopen AstreaAI. Start it manually.")?;
    }
    result?;
    println!("Factory reset complete. All local AstreaAI data and saved credentials were deleted.");
    Ok(())
}

#[cfg(test)]
mod tests;
