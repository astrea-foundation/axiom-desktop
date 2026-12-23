//! One native update path for Desktop and terminal installations.
mod apply;
mod installation;
#[cfg(target_os = "macos")]
mod macos;
mod manifest;
mod staging;

use anyhow::{Context as _, ensure};
use axiom_update_client::{download_verified, latest_release as fetch_latest_release, verify_file};
#[cfg(test)]
use axiom_update_client::{read_release, release_client};
use installation::{Installation, cache, discover};
#[cfg(test)]
use manifest::MAX_FEED_BYTES;
use manifest::{Artifact, Release, parse_release, verify_release, version_parts};
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(test)]
use sha2::{Digest as _, Sha256};
use std::{
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
};

pub use apply::check_launcher;
pub use installation::lease;

const TRUSTED_KEYS: &str = match option_env!("AXIOM_UPDATE_PUBLIC_KEYS") {
    Some(keys) => keys,
    None => "",
};

#[derive(Debug, Default, clap::Args)]
#[allow(clippy::struct_excessive_bools)] // Independent Clap switches; incompatible operations are rejected.
pub struct Arguments {
    /// Check for a newer version without installing it.
    #[arg(long)]
    pub check: bool,
    /// Emit newline-delimited JSON for the Desktop update controller.
    #[arg(long)]
    pub json: bool,
    #[arg(long, hide = true)]
    pub prepare: bool,
    #[arg(long, hide = true)]
    pub desktop: bool,
    #[arg(long, hide = true)]
    pub start_job: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub apply_job: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub parent: Option<u32>,
    #[arg(long, hide = true)]
    pub trust_keys: bool,
    #[arg(long, hide = true, requires = "apply_job")]
    pub ready_file: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frontend", rename_all = "camelCase", deny_unknown_fields)]
pub enum Restart {
    Desktop,
    Tui {
        cwd: PathBuf,
        resume: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Job {
    installation: Installation,
    release: Release,
    artifact: String,
    restart: Restart,
}

impl Job {
    fn astrea_release(&self) -> bool {
        // The Linux package name stays frozen. The signed desktop inventory
        // determines the product brand even for axiom-desktop-*.pkg.tar.xz.
        self.artifact.starts_with("Astrea-")
            || self.artifact.starts_with("AstreaCLI-")
            || (self.installation.format == "pacman"
                && self
                    .release
                    .downloads
                    .iter()
                    .any(|file| file.name.starts_with("Astrea-")))
    }
}

fn emit(event: &serde_json::Value, machine: bool) {
    if machine {
        println!("{event}");
    } else if let Some(message) = event["message"].as_str() {
        eprintln!("{message}");
    }
}

async fn latest_release() -> anyhow::Result<Release> {
    fetch_latest_release(TRUSTED_KEYS).await
}

fn read_verified_accepted(dir: &Path, trusted_keys: &str) -> anyhow::Result<Option<Release>> {
    let path = dir.join("accepted.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let release = parse_release(&bytes)?;
    verify_release(&release, trusted_keys)?;
    Ok(Some(release))
}

fn seed_target_cache(
    target_cache: &Path,
    source_caches: &[PathBuf],
    fallback_release: Option<&Release>,
    trusted_keys: &str,
) -> anyhow::Result<()> {
    let target = read_verified_accepted(target_cache, trusted_keys)?;
    let target_sequence = target.as_ref().map(|head| head.sequence);
    let mut history: Vec<_> = target.into_iter().collect();
    for dir in source_caches
        .iter()
        .map(PathBuf::as_path)
        .filter(|dir| *dir != target_cache)
    {
        if let Some(release) = read_verified_accepted(dir, trusted_keys)
            .with_context(|| format!("Cannot verify update history at {}", dir.display()))?
        {
            history.push(release);
        }
    }
    if let Some(release) = fallback_release {
        verify_release(release, trusted_keys)?;
        history.push(release.clone());
    }
    // Compare every adjacent pair, even when the newest head would dominate
    // both sides of a historical fork.
    history.sort_unstable_by_key(|head| head.sequence);
    for pair in history.windows(2) {
        axiom_update_client::require_successor(&pair[0], &pair[1])?;
    }
    if let Some(latest) = history.last()
        && Some(latest.sequence) != target_sequence
    {
        axiom_update_client::accept_sequence(target_cache, latest, trusted_keys)?;
    }
    Ok(())
}

pub(super) fn seed_accepted_after_rename(
    previous: &Installation,
    updated: &Installation,
    installed_release: &Release,
    trusted_keys: &str,
) -> anyhow::Result<()> {
    let target_cache = cache(updated)?;
    let mut sources = installation::equivalent_caches(updated)?;
    let previous_cache = cache(previous)?;
    if !sources.contains(&previous_cache) {
        sources.push(previous_cache);
    }
    seed_target_cache(
        &target_cache,
        &sources,
        Some(installed_release),
        trusted_keys,
    )
}

fn accept_sequence(installation: &Installation, release: &Release) -> anyhow::Result<()> {
    accept_sequence_with_keys(installation, release, TRUSTED_KEYS)
}
fn accept_sequence_with_keys(
    installation: &Installation,
    release: &Release,
    trusted_keys: &str,
) -> anyhow::Result<()> {
    let target = cache(installation)?;
    let equivalents = installation::equivalent_caches(installation)?;
    seed_target_cache(&target, &equivalents, None, trusted_keys)?;
    axiom_update_client::accept_sequence(&target, release, trusted_keys)
}

fn prune_caches(installation: &Installation) -> anyhow::Result<()> {
    for directory in installation::equivalent_caches(installation)? {
        staging::prune(&directory);
    }
    Ok(())
}

fn host_platform() -> &'static str {
    if cfg!(windows) {
        "win"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unsupported"
    }
}
fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "unsupported"
    }
}

fn matches_target(file: &Artifact, platform: &str, arch: &str) -> bool {
    file.platform == platform
        && matches!(arch, "x64" | "arm64")
        && (file.arch == arch || (matches!(platform, "mac" | "win") && file.arch == "universal"))
}

fn select<'a>(release: &'a Release, installation: &Installation) -> anyhow::Result<&'a Artifact> {
    let files = if installation.product == "desktop" {
        &release.downloads
    } else {
        &release.cli_downloads
    };
    files
        .iter()
        .find(|f| {
            matches_target(f, host_platform(), host_arch()) && f.format == installation.format
        })
        .context("No update has been published for this installation")
}

async fn download(file: &Artifact, destination: &Path, machine: bool) -> anyhow::Result<()> {
    download_verified(file, destination, |received, total| {
        let percent = received * 100 / total;
        emit(
            &json!({"event":"progress", "name":file.name, "received":received, "total":total,
            "message":format!("Downloading update: {percent}%")}),
            machine,
        );
    })
    .await
}

async fn prepare(
    installation: Installation,
    release: Release,
    restart: Restart,
    machine: bool,
) -> anyhow::Result<PathBuf> {
    ensure!(
        version_parts(&release.version)? > version_parts(env!("CARGO_PKG_VERSION"))?,
        "Already up to date"
    );
    let file = select(&release, &installation)?;
    prune_caches(&installation)?;
    let root = cache(&installation)?;
    let directory = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(root)?;
    let _lease = staging::lock(directory.path())?;
    download(file, &directory.path().join(&file.name), machine).await?;
    let helper = directory.path().join(if cfg!(windows) {
        "update-helper.exe"
    } else {
        "update-helper"
    });
    std::fs::copy(std::env::current_exe()?, &helper)?;
    #[cfg(windows)]
    {
        let current = std::env::current_exe()?;
        for entry in std::fs::read_dir(current.parent().context("Missing runtime directory")?)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            {
                std::fs::copy(entry.path(), directory.path().join(entry.file_name()))?;
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))?;
    }
    let job = Job {
        artifact: file.name.clone(),
        installation,
        release,
        restart,
    };
    let path = directory.path().join("job.json");
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    output.write_all(&serde_json::to_vec(&job)?)?;
    output.sync_all()?;
    let _ = directory.keep();
    emit(
        &json!({"event":"ready", "job":path, "message":"Update verified. Ready to install."}),
        machine,
    );
    Ok(path)
}

fn read_job(path: &Path) -> anyhow::Result<(PathBuf, Job)> {
    let path = path.canonicalize()?;
    let job = read_job_with_keys(&path, TRUSTED_KEYS)?;
    Ok((path, job))
}
fn read_job_with_keys(path: &Path, trusted_keys: &str) -> anyhow::Result<Job> {
    ensure!(
        std::fs::metadata(path)?.len() <= 256 * 1024,
        "Invalid update job"
    );
    let job: Job = serde_json::from_slice(&std::fs::read(path)?)?;
    parse_release(&serde_json::to_vec(&job.release)?)?;
    ensure!(
        path.canonicalize()?
            .starts_with(cache(&job.installation)?.canonicalize()?),
        "Update job is outside its private cache"
    );
    if let Some(image) = &job.installation.app_image {
        ensure!(
            image.is_absolute()
                && image.canonicalize()? == *image
                && *image == job.installation.root
                && job.installation.product == "desktop"
                && job.installation.format == "AppImage",
            "Installation changed"
        );
    } else {
        ensure!(
            installation::discover_at(&job.installation.cli, None)? == job.installation,
            "Installation changed"
        );
    }
    ensure!(
        !matches!(job.restart, Restart::Desktop) || job.installation.product == "desktop",
        "Wrong restart frontend"
    );
    verify_release(&job.release, trusted_keys)?;
    accept_sequence_with_keys(&job.installation, &job.release, trusted_keys)?;
    ensure!(
        version_parts(&job.release.version)? > version_parts(env!("CARGO_PKG_VERSION"))?,
        "Refusing update downgrade"
    );
    let artifact = select(&job.release, &job.installation)?;
    ensure!(artifact.name == job.artifact, "Update target changed");
    verify_file(
        &path
            .parent()
            .context("Invalid update job path")?
            .join(&job.artifact),
        artifact,
    )?;
    Ok(job)
}

pub async fn command(arguments: Arguments) -> anyhow::Result<()> {
    let modes = [
        arguments.check,
        arguments.prepare,
        arguments.start_job.is_some(),
        arguments.apply_job.is_some(),
        arguments.trust_keys,
    ];
    ensure!(
        modes.into_iter().filter(|x| *x).count() <= 1,
        "Choose one update operation"
    );
    ensure!(
        arguments.parent.is_none()
            || arguments.start_job.is_some()
            || arguments.apply_job.is_some(),
        "Invalid parent option"
    );
    ensure!(
        !arguments.desktop || arguments.prepare,
        "Desktop requires prepare mode"
    );
    if arguments.trust_keys {
        println!("{TRUSTED_KEYS}");
        return Ok(());
    }
    if let Some(path) = arguments.apply_job {
        return apply::run(&path, arguments.parent, arguments.ready_file);
    }
    if let Some(path) = arguments.start_job {
        return apply::spawn(&path, arguments.parent);
    }
    let installation = discover()
        .context("Use an installed AstreaAI package to update; source builds must be rebuilt")?;
    prune_caches(&installation)?;
    let release = latest_release().await.inspect_err(|error| {
        if arguments.json
            && let Some(unavailable) = error.downcast_ref::<axiom_update_client::FeedsUnavailable>()
        {
            emit(&json!({"event":"unavailable", "dns":unavailable.dns_failure, "message":unavailable.details}), true);
        }
    })?;
    accept_sequence(&installation, &release)?;
    let newer = version_parts(&release.version)? > version_parts(env!("CARGO_PKG_VERSION"))?;
    let previous_error = last_error(&installation);
    if !arguments.json
        && let Some(error) = &previous_error
    {
        eprintln!("Previous update: {error}");
    }
    emit(
        &json!({"event":"checked", "release":release, "installation":installation, "available":newer, "lastError":previous_error,
        "message":if newer { format!("AstreaAI {} is available.", release.version) } else { "AstreaAI is up to date.".into() }}),
        arguments.json,
    );
    if arguments.check || !newer {
        return Ok(());
    }
    if !arguments.prepare {
        check_launcher()?;
    }
    let restart = if arguments.desktop {
        Restart::Desktop
    } else {
        Restart::Tui {
            cwd: std::env::current_dir()?,
            resume: None,
        }
    };
    let path = prepare(installation, release, restart, arguments.json).await?;
    if arguments.prepare {
        return Ok(());
    }
    apply::handoff(&path)
}

pub async fn run_with_resume(cwd: PathBuf, resume: String) -> anyhow::Result<()> {
    check_launcher()?;
    let installation = discover()?;
    let release = latest_release().await?;
    accept_sequence(&installation, &release)?;
    if version_parts(&release.version)? <= version_parts(env!("CARGO_PKG_VERSION"))? {
        eprintln!("AstreaAI is up to date.");
        return Ok(());
    }
    let path = prepare(
        installation,
        release,
        Restart::Tui {
            cwd,
            resume: Some(resume),
        },
        false,
    )
    .await?;
    apply::handoff(&path)
}

pub async fn startup_notice() -> anyhow::Result<Option<String>> {
    let Ok(installation) = discover() else {
        return Ok(None);
    };
    prune_caches(&installation)?;
    if let Some(error) = last_error(&installation) {
        return Ok(Some(format!(
            "Previous update: {error}. Use /update to retry."
        )));
    }
    let release = latest_release().await?;
    accept_sequence(&installation, &release)?;
    Ok(
        (version_parts(&release.version)? > version_parts(env!("CARGO_PKG_VERSION"))?).then(|| {
            format!(
                "AstreaAI {} is available. Use /update to install and restart.",
                release.version
            )
        }),
    )
}

enum CacheOutcome {
    Missing,
    Success,
    Failed(String),
}

#[derive(Deserialize)]
struct Outcome {
    version: Option<String>,
    success: bool,
    error: Option<String>,
}

fn applicable_failure(outcome: &Outcome, installed: &str) -> anyhow::Result<Option<String>> {
    if outcome.success {
        return Ok(None);
    }
    let error = outcome
        .error
        .as_deref()
        .filter(|text| !text.is_empty())
        .context("Missing update error")?;
    if let Some(version) = outcome.version.as_deref()
        && version_parts(version)? <= version_parts(installed)?
    {
        return Ok(None);
    }
    Ok(Some(error.to_owned()))
}

fn read_outcome_state(directory: &Path) -> anyhow::Result<CacheOutcome> {
    let path = directory.join("last-update.json");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CacheOutcome::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file() && metadata.len() <= 16 * 1024,
        "Invalid update outcome file"
    );
    let outcome: Outcome = serde_json::from_slice(&std::fs::read(path)?)?;
    if outcome.success {
        return Ok(CacheOutcome::Success);
    }
    match applicable_failure(&outcome, env!("CARGO_PKG_VERSION"))? {
        Some(error) => Ok(CacheOutcome::Failed(error)),
        None => Ok(CacheOutcome::Missing),
    }
}

fn last_error(installation: &Installation) -> Option<String> {
    // Display damaged outcome records, but allow an explicit retry to replace
    // them. Signed accepted.json history is enforced separately and strictly.
    read_last_error(installation)
        .unwrap_or_else(|error| Some(format!("Cannot read update history: {error}")))
}

fn read_last_error(installation: &Installation) -> anyhow::Result<Option<String>> {
    let primary = cache(installation)?;
    match read_outcome_state(&primary)? {
        CacheOutcome::Failed(error) => return Ok(Some(error)),
        CacheOutcome::Success => return Ok(None),
        CacheOutcome::Missing => {}
    }
    for directory in installation::equivalent_caches(installation)? {
        if directory != primary
            && let CacheOutcome::Failed(error) = read_outcome_state(&directory)?
        {
            return Ok(Some(error));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
