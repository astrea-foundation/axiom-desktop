#[cfg(unix)]
mod appimage;
use super::{Job, Restart, cache, installation, read_job, staging};
use anyhow::{Context as _, ensure};
use fs2::FileExt as _;
use serde_json::json;
use std::io::Write as _;
use std::{
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn helper(path: &Path) -> anyhow::Result<PathBuf> {
    Ok(path
        .parent()
        .context("Invalid update job")?
        .join(if cfg!(windows) {
            "update-helper.exe"
        } else {
            "update-helper"
        }))
}

pub fn spawn(path: &Path, parent: Option<u32>) -> anyhow::Result<()> {
    let (resolved, _) = read_job(path)?;
    let path = resolved.as_path();
    ensure!(
        parent.is_some(),
        "Desktop update requires its parent process"
    );
    let ready = path.with_file_name("ready");
    ensure!(!ready.try_exists()?, "Update job already started");
    let mut command = Command::new(helper(path)?);
    command
        .arg("update")
        .arg("--apply-job")
        .arg(path)
        .arg("--ready-file");
    if let Some(parent) = parent {
        command.arg("--parent").arg(parent.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    let mut child = command
        .spawn()
        .context("Could not start the update installer")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready.try_exists()? {
        ensure!(
            child.try_wait()?.is_none(),
            "Update helper exited before it was ready"
        );
        if Instant::now() >= deadline {
            let _ = child.kill();
            anyhow::bail!("Update helper did not become ready");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("{}", json!({"event":"installing"}));
    Ok(())
}

const LAUNCHER_HANDOFF: &str = "AXIOM_UPDATE_HANDOFF";

/// A terminal update on Windows needs the installed launcher to keep the
/// console open. Check this before the TUI closes or a download starts.
pub fn check_launcher() -> anyhow::Result<()> {
    ensure!(
        !cfg!(windows) || std::env::var_os(LAUNCHER_HANDOFF).is_some(),
        "Start the TUI using the installed astreaai (or astrea) command to update in this terminal"
    );
    Ok(())
}

/// The ordinary form of a verbatim Windows path, where one exists.
#[cfg(any(windows, test))]
pub(super) fn ordinary_windows_path(path: &str) -> Option<String> {
    let Some(verbatim) = path.strip_prefix(r"\\?\") else {
        return Some(path.to_owned());
    };
    if let Some((prefix, share)) = verbatim.split_at_checked(4)
        && prefix.eq_ignore_ascii_case(r"UNC\")
    {
        return Some(format!(r"\\{share}"));
    }
    let drive = verbatim.as_bytes();
    (drive.len() >= 3 && drive[0].is_ascii_alphabetic() && drive[1..3] == *br":\")
        .then(|| verbatim.to_owned())
}

/// What the Windows launcher reads after this process exits. Its PowerShell path
/// provider cannot join verbatim paths, so it gets the ordinary form once that is
/// shown to name the same checked files. Any problem is an error here, while the
/// installed version is still running and nothing has been replaced.
#[cfg(any(windows, test))]
pub(super) fn launcher_handoff(path: &Path) -> anyhow::Result<String> {
    // Windows PowerShell 5 does not open longer paths.
    const MAX_PATH_UNITS: usize = 259;
    let ordinary = |file: &Path| {
        let ordinary = file
            .to_str()
            .and_then(ordinary_windows_path)
            .context("The terminal launcher cannot use the update folder path")?;
        ensure!(
            ordinary.encode_utf16().count() <= MAX_PATH_UNITS,
            "The update folder path is too long for the terminal launcher"
        );
        ensure!(
            same_file::is_same_file(file, &ordinary)? && std::fs::metadata(&ordinary)?.is_file(),
            "The update files changed before the terminal launcher could use them"
        );
        Ok(ordinary)
    };
    ordinary(&helper(path)?)?;
    ordinary(path)
}

pub fn handoff(path: &Path) -> anyhow::Result<()> {
    let (resolved, _) = read_job(path)?;
    let path = resolved.as_path();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        Err(Command::new(helper(path)?)
            .arg("update")
            .arg("--apply-job")
            .arg(path)
            .exec()
            .into())
    }
    #[cfg(windows)]
    {
        // The installed .cmd/PowerShell launcher holds the console open while
        // the old executable exits. Its temporary helper can then replace it.
        check_launcher()?;
        let handoff = std::env::var_os(LAUNCHER_HANDOFF).context("Missing launcher handoff")?;
        std::fs::write(handoff, launcher_handoff(path)?)?;
        std::process::exit(85);
    }
}

fn wait_parent(parent: Option<u32>) -> anyhow::Result<()> {
    let Some(parent) = parent else { return Ok(()) };
    ensure!(
        parent != 0 && parent != std::process::id(),
        "Invalid update parent"
    );
    #[cfg(unix)]
    {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(parent)?);
        let deadline = Instant::now() + Duration::from_secs(180);
        while nix::sys::signal::kill(pid, None).is_ok() {
            ensure!(
                Instant::now() < deadline,
                "AstreaAI did not close for the update"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let script = format!(
            "$p = Get-Process -Id {parent} -ErrorAction SilentlyContinue; if ($p) {{ try {{ $p | Wait-Process -Timeout 180 -ErrorAction Stop }} catch {{ if (-not $p.HasExited) {{ throw }} }} }}; exit 0"
        );
        ensure!(
            Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .status()?
                .success(),
            "AstreaAI did not close for the update"
        );
    }
    Ok(())
}

fn exclusive(job: &Job) -> anyhow::Result<File> {
    let file = installation::lock(&job.installation)?;
    eprintln!(
        "Waiting for other AstreaAI CLI sessions, Desktop, and proxies to close before installation…"
    );
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        if file.try_lock_exclusive().is_ok() {
            return Ok(file);
        }
        ensure!(
            Instant::now() < deadline,
            "Other AstreaAI CLI or proxy sessions are still running. Close them and retry."
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn install(job: &mut Job, artifact: &Path) -> anyhow::Result<()> {
    let owner = &job.installation;
    match owner.format.as_str() {
        #[cfg(unix)]
        "AppImage" => {
            let destination = owner.app_image.as_ref().context("Missing AppImage path")?;
            let home = directories::BaseDirs::new().context("Home is unavailable")?;
            let installed =
                appimage::update(home.home_dir(), destination, artifact, job.astrea_release())?;
            job.installation.root.clone_from(&installed);
            job.installation.app_image = Some(installed);
        }
        "sh" => {
            ensure!(
                owner.product == "cli" && cfg!(target_os = "linux"),
                "Wrong installer kind"
            );
            ensure!(
                Command::new("/bin/sh")
                    .arg(artifact)
                    .arg("--prefix")
                    .arg(&owner.root)
                    .status()?
                    .success(),
                "CLI installer failed"
            );
        }
        "deb" | "pacman" => {
            ensure!(cfg!(target_os = "linux"), "Wrong installer platform");
            let mut command = Command::new("/usr/bin/pkexec");
            if owner.format == "deb" {
                command.args(["/usr/bin/apt-get", "--yes", "install", "--"]);
            } else {
                command.args(["/usr/bin/pacman", "--noconfirm", "-U", "--"]);
            }
            ensure!(
                command.arg(artifact).status()?.success(),
                "Package installation was cancelled or failed"
            );
        }
        #[cfg(windows)]
        "exe" => {
            use std::os::windows::process::CommandExt as _;
            let mut command = Command::new(artifact);
            command.arg("/S");
            // NSIS /D is the unquoted remainder and must be last, even for
            // Unicode paths containing spaces. There is no shell evaluation.
            command.raw_arg(format!("/D={}", installation::nsis_directory(&owner.root)?));
            ensure!(command.status()?.success(), "Windows installer failed");
        }
        #[cfg(target_os = "macos")]
        "pkg" => {
            super::macos::install_pkg(job, artifact)?;
        }
        _ => anyhow::bail!("This package cannot be installed automatically"),
    }
    Ok(())
}

pub(super) fn cli_command(job: &Job) -> Command {
    if let Some(image) = &job.installation.app_image {
        let mut command = Command::new(image);
        command
            .arg("--axiom-cli")
            .env_remove("APPDIR")
            .env_remove("APPIMAGE");
        command
    } else {
        Command::new(&job.installation.cli)
    }
}

fn restart_arguments(restart: &Restart) -> Vec<OsString> {
    match restart {
        Restart::Desktop => vec![],
        Restart::Tui { cwd, resume } => {
            let mut args = vec!["tui".into(), "--cwd".into(), cwd.as_os_str().to_owned()];
            if let Some(id) = resume {
                args.extend(["--resume".into(), id.into()]);
            }
            args
        }
    }
}

fn relaunch(job: &Job) -> anyhow::Result<()> {
    match &job.restart {
        Restart::Desktop => {
            let mut command = if let Some(image) = &job.installation.app_image {
                Command::new(image)
            } else {
                let app = job
                    .installation
                    .desktop
                    .as_ref()
                    .context("Not a Desktop installation")?;
                if cfg!(target_os = "macos") {
                    let mut command = Command::new("/usr/bin/open");
                    command.arg("-n").arg(app);
                    command
                } else {
                    Command::new(app)
                }
            };
            command
                .env_remove("APPDIR")
                .env_remove("APPIMAGE")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(())
        }
        Restart::Tui { cwd, .. } => {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt as _;
                Err(cli_command(job)
                    .args(restart_arguments(&job.restart))
                    .current_dir(cwd)
                    .exec()
                    .into())
            }
            // Windows' console launcher restarts after this helper returns.
            #[cfg(windows)]
            {
                let _ = cwd;
                Ok(())
            }
        }
    }
}

pub fn run(path: &Path, parent: Option<u32>, ready_file: bool) -> anyhow::Result<()> {
    let (resolved, mut job) = read_job(path)?;
    let path = resolved.as_path();
    let previous_installation = job.installation.clone();
    let directory = path.parent().context("Invalid update job")?;
    let lease = staging::lock(directory)?;
    // A bounded acknowledgement is written only after the copied helper has
    // started and independently authenticated its complete staging input.
    if ready_file {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path.with_file_name("ready"))?
            .sync_all()?;
    }
    let mut updated_installation = None;
    let result = (|| {
        wait_parent(parent)?;
        let updated = install_staged_with_installation(path, super::TRUSTED_KEYS)?;
        updated_installation = Some(updated.clone());
        if updated.root != previous_installation.root {
            super::seed_accepted_after_rename(
                &previous_installation,
                &updated,
                &job.release,
                super::TRUSTED_KEYS,
            )?;
        }
        Ok::<(), anyhow::Error>(())
    })();
    let recorded = record_outcome_across(
        &previous_installation,
        updated_installation.as_ref(),
        &job,
        &result,
    );
    staging::finish(directory, lease);
    if let Err(error) = &recorded {
        eprintln!("Could not record update outcome: {error}");
    }
    if let Err(error) = &result {
        eprintln!("AstreaAI update failed: {error}");
    }
    // A failed install also returns the user to their app where possible. The
    // persistent outcome explains failure; it never claims the target ran.
    if let Some(updated) = updated_installation {
        job.installation = updated;
    }
    if let Err(error) = relaunch(&job) {
        let failed = Err(error.context("AstreaAI could not restart"));
        record_outcome_across(
            &previous_installation,
            Some(&job.installation),
            &job,
            &failed,
        )?;
        return failed;
    }
    result.and(recorded)
}

pub(super) fn version_matches(reported: &str, expected_version: &str) -> bool {
    let trimmed = reported.trim();
    trimmed == format!("axiomcli {expected_version}")
        || trimmed == format!("astrea {expected_version}")
        || trimmed == format!("astreaai {expected_version}")
}

#[cfg(test)]
pub(super) fn install_staged(path: &Path, trusted_keys: &str) -> anyhow::Result<()> {
    install_staged_with_installation(path, trusted_keys).map(|_| ())
}

fn install_staged_with_installation(
    path: &Path,
    trusted_keys: &str,
) -> anyhow::Result<installation::Installation> {
    let resolved = path.canonicalize()?;
    let path = resolved.as_path();
    let guard = exclusive(&super::read_job_with_keys(path, trusted_keys)?)?;
    // Reverify after waiting: never install stale or changed staging bytes.
    let mut checked = super::read_job_with_keys(path, trusted_keys)?;
    let artifact = path
        .parent()
        .context("Missing update directory")?
        .join(&checked.artifact);
    let current = cli_command(&checked).arg("--version").output()?;
    let current_version = String::from_utf8_lossy(&current.stdout);
    ensure!(
        current.status.success(),
        "The installed CLI could not start"
    );
    if !version_matches(&current_version, &checked.release.version) {
        ensure!(
            version_matches(&current_version, env!("CARGO_PKG_VERSION")),
            "The installation changed while waiting; check for updates again"
        );
        install(&mut checked, &artifact)?;
    }
    let candidates =
        installation::rediscover_target(&checked.installation, checked.astrea_release())?;
    let mut verified_installation = None;
    for candidate in candidates {
        let mut probe_job = checked.clone();
        probe_job.installation = candidate.clone();
        if let Ok(output) = cli_command(&probe_job).arg("--version").output()
            && output.status.success()
            && version_matches(
                &String::from_utf8_lossy(&output.stdout),
                &checked.release.version,
            )
        {
            verified_installation = Some(candidate);
            break;
        }
    }
    let verified =
        verified_installation.context("Installed version did not pass its startup check")?;
    drop(guard);
    Ok(verified)
}

fn record_outcome_at(
    installation: &installation::Installation,
    job: &Job,
    result: &anyhow::Result<()>,
) -> anyhow::Result<()> {
    let outcome = json!({"version":job.release.version, "success":result.is_ok(), "error":result.as_ref().err().map(ToString::to_string), "restartArguments":restart_arguments(&job.restart).iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>()});
    let directory = cache(installation)?;
    let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
    pending.write_all(&serde_json::to_vec(&outcome)?)?;
    pending.as_file().sync_all()?;
    pending.persist(directory.join("last-update.json"))?;
    Ok(())
}

pub(super) fn record_outcome_across(
    previous: &installation::Installation,
    updated: Option<&installation::Installation>,
    job: &Job,
    result: &anyhow::Result<()>,
) -> anyhow::Result<()> {
    let previous_record = record_outcome_at(previous, job, result);
    if let Some(target) = updated
        && target.root != previous.root
    {
        record_outcome_at(target, job, result)?;
    }
    previous_record
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn already_exited_windows_parent_is_ready_for_installation() {
        let mut parent = Command::new("cmd.exe")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let id = parent.id();
        assert!(parent.wait().unwrap().success());
        wait_parent(Some(id)).unwrap();
        assert!(wait_parent(Some(0)).is_err());
        assert!(wait_parent(Some(std::process::id())).is_err());
    }

    #[test]
    fn running_windows_parent_is_waited_for() {
        use std::os::windows::process::CommandExt as _;
        let mut parent = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Milliseconds 800",
            ])
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        wait_parent(Some(parent.id())).unwrap();
        assert!(parent.try_wait().unwrap().is_some());
    }
}
