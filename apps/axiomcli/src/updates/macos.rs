//! User-space macOS `.pkg` installation with atomic bundle swap and rollback.
//!
//! Avoids `osascript ... with administrator privileges` (which triggers macOS's
//! unverified-script malware prompt) by verifying and expanding the `.pkg` with
//! `/usr/sbin/pkgutil --expand-full` and atomically swapping the installed
//! bundle when the current user has write access. When the target is not
//! user-writable (for example a legacy `root:wheel` install or a standard
//! non-admin account), falls back to Apple's native signed `Installer.app`.

use super::{Job, apply, installation};
use anyhow::{Context as _, ensure};
use axiom_installation::Marker;
use nix::{
    errno::Errno,
    fcntl::{AT_FDCWD, AtFlags},
    sys::stat::{FileStat, lstat},
    unistd::{AccessFlags, Gid, Group, Uid, access, fchownat, getegid, geteuid},
};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const DESKTOP_COMPONENT_PKG: &str = "stream.axiom.desktop.pkg";
const CLI_COMPONENT_PKG: &str = "stream.axiom.cli.pkg";
const DESKTOP_BUNDLE_NAMES: &[&str] = &["Astrea.app", "Axiom.app"];
#[cfg(test)]
const DESKTOP_BUNDLE_NAME: &str = "Axiom.app";
const DESKTOP_EXECUTABLES: &[&str] = &["Astrea", "Axiom"];
const CLI_BUNDLE_NAMES: &[&str] = &["astrea-cli", "axiom-cli"];
const CLI_BINARIES: &[&str] = &["astrea", "axiomcli"];
const PROXY_BINARIES: &[&str] = &["astrea-proxy", "axiom-proxy"];
const INSTALLER_APP_PATH: &str = "/System/Library/CoreServices/Installer.app";
const LSREGISTER_PATH: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

// macOS <sys/stat.h> BSD flags that prevent unlinking or renaming entries.
const UF_IMMUTABLE: u32 = 0x0000_0002;
const UF_APPEND: u32 = 0x0000_0004;
const SF_IMMUTABLE: u32 = 0x0002_0000;
const SF_APPEND: u32 = 0x0004_0000;
const BLOCKING_BSD_FLAGS: u32 = UF_IMMUTABLE | UF_APPEND | SF_IMMUTABLE | SF_APPEND;

// POSIX directory sticky bit (`S_ISVTX`).
const S_ISVTX: u32 = 0o1000;

// macOS `EXDEV` errno for cross-device `rename(2)`.
const EXDEV: i32 = 18;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CodeSignIdentity {
    identifier: String,
    team_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwapOutcome {
    Swapped,
    NeedsNativeInstaller,
}

pub(super) fn install_pkg(job: &Job, artifact: &Path) -> anyhow::Result<()> {
    let work_root = artifact
        .parent()
        .context("Missing installer staging directory")?;
    install_pkg_with_fallback(job, artifact, work_root, fallback_native_installer)
}

fn install_pkg_with_fallback<F>(
    job: &Job,
    artifact: &Path,
    work_root: &Path,
    fallback: F,
) -> anyhow::Result<()>
where
    F: FnOnce(&Job, &Path) -> anyhow::Result<()>,
{
    ensure!(
        job.installation.format == "pkg"
            && matches!(job.installation.product.as_str(), "desktop" | "cli"),
        "Unsupported macOS package installation"
    );
    ensure!(
        fs::symlink_metadata(artifact)?.file_type().is_file(),
        "Installer package is missing"
    );

    let current_identity = current_signing_identity(job)?;
    if let Some(team_id) = current_identity
        .as_ref()
        .and_then(|identity| identity.team_id.as_deref())
    {
        verify_pkg_signature(artifact, team_id)?;
    }

    match try_user_space_swap(job, artifact, work_root, current_identity.as_ref())? {
        SwapOutcome::Swapped => Ok(()),
        SwapOutcome::NeedsNativeInstaller => fallback(job, artifact),
    }
}

fn current_signing_identity(job: &Job) -> anyhow::Result<Option<CodeSignIdentity>> {
    let target = if job.installation.product == "desktop" {
        &job.installation.root
    } else {
        &job.installation.cli
    };
    codesign_identity(target)
}

fn codesign_identity(path: &Path) -> anyhow::Result<Option<CodeSignIdentity>> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-dv"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .context("Could not inspect macOS code signature")?;
    if !output.status.success() {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(parse_codesign_identity(&stderr))
}

fn parse_codesign_identity(stderr: &str) -> Option<CodeSignIdentity> {
    let mut identifier = None;
    let mut team_id = None;
    for line in stderr.lines() {
        if let Some(value) = line.strip_prefix("Identifier=") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                identifier = Some(trimmed.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = value.trim();
            if !trimmed.is_empty() && trimmed != "not set" {
                team_id = Some(trimmed.to_owned());
            }
        }
    }
    identifier.map(|identifier| CodeSignIdentity {
        identifier,
        team_id,
    })
}

fn verify_pkg_signature(pkg: &Path, expected_team_id: &str) -> anyhow::Result<()> {
    let output = Command::new("/usr/sbin/pkgutil")
        .args(["--check-signature"])
        .arg(pkg)
        .stdin(Stdio::null())
        .output()
        .context("Could not verify macOS installer package signature")?;
    ensure!(
        output.status.success(),
        "Installer package signature verification failed"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    verify_pkg_signature_output(&stdout, expected_team_id)
}

fn verify_pkg_signature_output(stdout: &str, expected_team_id: &str) -> anyhow::Result<()> {
    let has_developer_status = stdout
        .lines()
        .map(str::trim)
        .any(|line| line.starts_with("Status: signed by a developer certificate"));
    ensure!(
        has_developer_status,
        "Installer package is not signed with a trusted Developer ID certificate"
    );
    let suffix = format!("({expected_team_id})");
    let has_expected_leaf = stdout
        .lines()
        .map(str::trim)
        .any(|line| line.starts_with("1. Developer ID Installer:") && line.ends_with(&suffix));
    ensure!(
        has_expected_leaf,
        "Installer package signing team does not match the installed application"
    );
    Ok(())
}

fn verify_codesign_bundle(app: &Path, expected: &CodeSignIdentity) -> anyhow::Result<()> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .stdin(Stdio::null())
        .output()
        .context("Could not verify extracted application signature")?;
    ensure!(
        output.status.success(),
        "Extracted application failed code signature verification"
    );
    let actual = codesign_identity(app)?
        .context("Extracted application does not report a valid code signing identity")?;
    ensure!(
        actual.team_id == expected.team_id && actual.identifier == expected.identifier,
        "Extracted application signing identity does not match the installed application"
    );
    Ok(())
}

fn verify_codesign_binary(binary: &Path, expected_team_id: &str) -> anyhow::Result<()> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(binary)
        .stdin(Stdio::null())
        .output()
        .context("Could not verify extracted CLI binary signature")?;
    ensure!(
        output.status.success(),
        "Extracted CLI binary failed code signature verification"
    );
    let actual = codesign_identity(binary)?
        .context("Extracted CLI binary does not report a valid code signing identity")?;
    ensure!(
        actual.team_id.as_deref() == Some(expected_team_id),
        "Extracted CLI binary signing team does not match the installed CLI"
    );
    Ok(())
}

fn try_user_space_swap(
    job: &Job,
    artifact: &Path,
    work_root: &Path,
    expected_identity: Option<&CodeSignIdentity>,
) -> anyhow::Result<SwapOutcome> {
    let target = &job.installation.root;
    ensure!(
        fs::symlink_metadata(target)?.file_type().is_dir(),
        "Installation root is not a directory"
    );
    let parent = target
        .parent()
        .context("Installation root has no parent directory")?;
    let target_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .context("Invalid installation directory name")?
        .to_owned();

    if !can_replace_installation(parent, target)? {
        return Ok(SwapOutcome::NeedsNativeInstaller);
    }

    let work_dir = tempfile::Builder::new()
        .prefix("expand-")
        .tempdir_in(work_root)
        .context("Could not create private package expansion directory")?;
    let expanded = expand_pkg(artifact, work_dir.path())?;
    let extracted_payload = locate_and_validate_payload(job, &expanded, expected_identity)?;
    let extracted_name = extracted_payload
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid extracted payload name")?;
    if extracted_name != target_name {
        // Rename upgrades (e.g. Axiom.app -> Astrea.app or axiom-cli -> astrea-cli)
        // must flow through Installer.app so package receipts, symlinks, and bundle
        // cleanup transition atomically.
        return Ok(SwapOutcome::NeedsNativeInstaller);
    }

    let stage_dir = match tempfile::Builder::new()
        .prefix(&format!(".{target_name}.update-"))
        .tempdir_in(parent)
    {
        Ok(dir) => dir,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return Ok(SwapOutcome::NeedsNativeInstaller);
        }
        Err(error) => {
            return Err(error).context("Could not create staging directory next to installation");
        }
    };

    let staged = stage_dir.path().join(&target_name);
    move_or_copy_bundle(&extracted_payload, &staged)?;
    drop(work_dir);

    apply_admin_directory_permissions(parent, &staged);

    let outcome = atomic_swap_with_rollback(target, &staged, || {
        verify_live_installation(job).map(|_| ())
    })?;
    drop(stage_dir);

    if outcome == SwapOutcome::Swapped {
        if job.installation.product == "desktop" {
            refresh_launch_services(target);
        }
        ensure_astreaai_symlink(&job.installation);
    }
    Ok(outcome)
}

fn ensure_astreaai_symlink(installation: &installation::Installation) {
    let expected_target = match installation.product.as_str() {
        "desktop" => Path::new("/Applications/Astrea.app/Contents/Resources/bin/astrea"),
        "cli" => Path::new("/usr/local/lib/astrea-cli/bin/astrea"),
        _ => return,
    };
    if installation.cli != expected_target {
        return;
    }
    let astrea_link = Path::new("/usr/local/bin/astrea");
    let astreaai_link = Path::new("/usr/local/bin/astreaai");
    if fs::read_link(astrea_link).ok().as_deref() == Some(expected_target)
        && fs::symlink_metadata(astreaai_link)
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        let _ = std::os::unix::fs::symlink(expected_target, astreaai_link);
    }
}

fn expand_pkg(pkg: &Path, work_dir: &Path) -> anyhow::Result<PathBuf> {
    let expanded = work_dir.join("expanded");
    let output = Command::new("/usr/sbin/pkgutil")
        .args(["--expand-full"])
        .arg(pkg)
        .arg(&expanded)
        .stdin(Stdio::null())
        .output()
        .context("Could not run pkgutil to expand installer package")?;
    ensure!(
        output.status.success(),
        "Could not expand macOS installer package: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(
        fs::symlink_metadata(&expanded)?.file_type().is_dir(),
        "Expanded installer package is missing its root directory"
    );
    Ok(expanded)
}

fn resolve_no_symlinks(root: &Path, segments: &[&str]) -> anyhow::Result<Option<PathBuf>> {
    let mut current = root.to_path_buf();
    for (index, segment) in segments.iter().enumerate() {
        current.push(segment);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            !metadata.file_type().is_symlink(),
            "Installer payload contains an unexpected symlink at {}",
            current.display()
        );
        if index + 1 < segments.len() {
            ensure!(
                metadata.file_type().is_dir(),
                "Installer payload path component is not a directory: {}",
                current.display()
            );
        }
    }
    Ok(Some(current))
}

fn require_regular_file(
    root: &Path,
    segments: &[&str],
    executable: bool,
) -> anyhow::Result<PathBuf> {
    let path = resolve_no_symlinks(root, segments)?
        .with_context(|| format!("Installer payload is missing {}", segments.join("/")))?;
    let metadata = fs::symlink_metadata(&path)?;
    ensure!(
        metadata.file_type().is_file(),
        "Installer payload entry is not a regular file: {}",
        segments.join("/")
    );
    if executable {
        ensure!(
            (metadata.permissions().mode() & 0o111) != 0,
            "Installer payload binary is not executable: {}",
            segments.join("/")
        );
    }
    Ok(path)
}

fn verify_marker(path: &Path, expected_product: &str) -> anyhow::Result<()> {
    let marker: Marker = serde_json::from_slice(&fs::read(path)?)
        .context("Installer payload contains an invalid installation marker")?;
    ensure!(
        marker.schema_version == 1
            && marker.product == expected_product
            && marker.format == "pkg"
            && !marker.versioned,
        "Installer payload marker does not match this installation"
    );
    Ok(())
}

fn verify_cli_version(cli: &Path, expected_version: &str) -> anyhow::Result<()> {
    let output = Command::new(cli)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .context("Could not execute extracted AstreaAI CLI")?;
    ensure!(
        output.status.success(),
        "Extracted AstreaAI CLI failed its version check"
    );
    let reported = String::from_utf8_lossy(&output.stdout);
    ensure!(
        apply::version_matches(&reported, expected_version),
        "Extracted AstreaAI CLI version ({}) does not match release {}",
        reported.trim(),
        expected_version
    );
    Ok(())
}

fn find_unique_payload_entry(
    expanded: &Path,
    bases: &[&[&str]],
    names: &[&str],
    ambiguous_message: &str,
    missing_message: &str,
) -> anyhow::Result<PathBuf> {
    let mut matches = Vec::new();
    for base in bases {
        for name in names {
            let mut segments = base.to_vec();
            segments.push(name);
            if let Some(found) = resolve_no_symlinks(expanded, &segments)? {
                matches.push(found);
            }
        }
    }
    match matches.len() {
        0 => anyhow::bail!("{missing_message}"),
        1 => Ok(matches.remove(0)),
        _ => anyhow::bail!("{ambiguous_message}"),
    }
}

fn require_any_regular_file(
    root: &Path,
    parent_segments: &[&str],
    names: &[&str],
    executable: bool,
    missing_message: &str,
) -> anyhow::Result<PathBuf> {
    for name in names {
        let mut segments = parent_segments.to_vec();
        segments.push(name);
        if resolve_no_symlinks(root, &segments)?.is_some() {
            return require_regular_file(root, &segments, executable);
        }
    }
    anyhow::bail!("{missing_message}")
}

fn locate_and_validate_payload(
    job: &Job,
    expanded: &Path,
    expected_identity: Option<&CodeSignIdentity>,
) -> anyhow::Result<PathBuf> {
    match job.installation.product.as_str() {
        "desktop" => {
            let app = find_unique_payload_entry(
                expanded,
                &[&[DESKTOP_COMPONENT_PKG, "Payload"], &["Payload"]],
                DESKTOP_BUNDLE_NAMES,
                "Installer package has ambiguous app payloads",
                "Installer package does not contain Axiom.app or Astrea.app",
            )?;
            let bundle_label = app
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("app bundle");
            ensure!(
                fs::symlink_metadata(&app)?.file_type().is_dir(),
                "Extracted {bundle_label} is not a directory"
            );
            let _ = require_regular_file(&app, &["Contents", "Info.plist"], false)?;
            let _ = require_any_regular_file(
                &app,
                &["Contents", "MacOS"],
                DESKTOP_EXECUTABLES,
                true,
                "Installer package is missing desktop executable",
            )?;
            let marker = require_regular_file(
                &app,
                &["Contents", "Resources", "axiom-install.json"],
                false,
            )?;
            verify_marker(&marker, "desktop")?;
            let cli = require_any_regular_file(
                &app,
                &["Contents", "Resources", "bin"],
                CLI_BINARIES,
                true,
                "Installer package is missing bundled CLI binary",
            )?;
            if let Some(identity) = expected_identity.filter(|id| id.team_id.is_some()) {
                verify_codesign_bundle(&app, identity)?;
            }
            verify_cli_version(&cli, &job.release.version)?;
            Ok(app)
        }
        "cli" => {
            let payload = find_unique_payload_entry(
                expanded,
                &[
                    &["Payload", "usr", "local", "lib"],
                    &[CLI_COMPONENT_PKG, "Payload", "usr", "local", "lib"],
                ],
                CLI_BUNDLE_NAMES,
                "Installer package has ambiguous CLI payloads",
                "Installer package does not contain axiom-cli or astrea-cli payload",
            )?;
            ensure!(
                fs::symlink_metadata(&payload)?.file_type().is_dir(),
                "Extracted CLI payload is not a directory"
            );
            let marker = require_regular_file(&payload, &["axiom-install.json"], false)?;
            verify_marker(&marker, "cli")?;
            let cli = require_any_regular_file(
                &payload,
                &["bin"],
                CLI_BINARIES,
                true,
                "Installer package is missing CLI binary",
            )?;
            let proxy = require_any_regular_file(
                &payload,
                &["bin"],
                PROXY_BINARIES,
                true,
                "Installer package is missing proxy binary",
            )?;
            if let Some(team_id) = expected_identity.and_then(|id| id.team_id.as_deref()) {
                verify_codesign_binary(&cli, team_id)?;
                verify_codesign_binary(&proxy, team_id)?;
            }
            verify_cli_version(&cli, &job.release.version)?;
            Ok(payload)
        }
        _ => anyhow::bail!("Unsupported macOS package product"),
    }
}

fn can_replace_installation(parent: &Path, target: &Path) -> anyhow::Result<bool> {
    let euid = geteuid();
    let parent_stat = match lstat(parent) {
        Ok(stat) => stat,
        Err(nix::errno::Errno::EACCES | nix::errno::Errno::EPERM) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if (parent_stat.st_flags & BLOCKING_BSD_FLAGS) != 0 {
        return Ok(false);
    }
    if access(
        parent,
        AccessFlags::R_OK | AccessFlags::W_OK | AccessFlags::X_OK,
    )
    .is_err()
    {
        return Ok(false);
    }
    let target_stat = match lstat(target) {
        Ok(stat) => stat,
        Err(nix::errno::Errno::EACCES | nix::errno::Errno::EPERM) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if (u32::from(parent_stat.st_mode) & S_ISVTX) != 0
        && !euid.is_root()
        && target_stat.st_uid != euid.as_raw()
        && parent_stat.st_uid != euid.as_raw()
    {
        return Ok(false);
    }
    can_remove_tree(target)
}

fn posix_mode_rwx_allowed(
    owner_uid: u32,
    group_gid: u32,
    mode: u32,
    user_id: Uid,
    primary_group: Gid,
    groups: &[Gid],
) -> bool {
    if user_id.is_root() {
        return true;
    }
    if owner_uid == user_id.as_raw() {
        (mode & 0o700) == 0o700
    } else if group_gid == primary_group.as_raw()
        || groups.iter().any(|gid| gid.as_raw() == group_gid)
    {
        (mode & 0o070) == 0o070
    } else {
        (mode & 0o007) == 0o007
    }
}

fn posix_dir_rwx_allowed(
    stat: &FileStat,
    user_id: Uid,
    primary_group: Gid,
    groups: &[Gid],
) -> bool {
    posix_mode_rwx_allowed(
        stat.st_uid,
        stat.st_gid,
        u32::from(stat.st_mode),
        user_id,
        primary_group,
        groups,
    )
}

fn current_process_gids() -> Vec<Gid> {
    let mut gids = vec![getegid()];
    if let Ok(output) = Command::new("/usr/bin/id")
        .arg("-G")
        .stdin(Stdio::null())
        .output()
        && output.status.success()
    {
        for token in String::from_utf8_lossy(&output.stdout).split_whitespace() {
            if let Ok(raw) = token.parse::<u32>() {
                let gid = Gid::from_raw(raw);
                if !gids.contains(&gid) {
                    gids.push(gid);
                }
            }
        }
    }
    gids
}

fn can_remove_tree(root: &Path) -> anyhow::Result<bool> {
    let user_id = geteuid();
    let primary_group = getegid();
    let groups = current_process_gids();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let dir_stat = match lstat(&dir) {
            Ok(stat) => stat,
            Err(Errno::EACCES | Errno::EPERM) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if (dir_stat.st_flags & BLOCKING_BSD_FLAGS) != 0 {
            return Ok(false);
        }
        if !posix_dir_rwx_allowed(&dir_stat, user_id, primary_group, &groups) {
            return Ok(false);
        }
        match access(
            &dir,
            AccessFlags::R_OK | AccessFlags::W_OK | AccessFlags::X_OK,
        ) {
            // macOS AppleSystemPolicy returns EPERM for W_OK probes inside
            // executed notarized app bundles even when atomic rename and
            // directory removal are permitted for the current user.
            Ok(()) | Err(Errno::EPERM) => {}
            Err(_) => return Ok(false),
        }
        let sticky = (u32::from(dir_stat.st_mode) & S_ISVTX) != 0;
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::PermissionDenied => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.kind() == ErrorKind::PermissionDenied => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            let path = entry.path();
            let entry_stat = match lstat(&path) {
                Ok(stat) => stat,
                Err(Errno::EACCES | Errno::EPERM) => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            if (entry_stat.st_flags & BLOCKING_BSD_FLAGS) != 0 {
                return Ok(false);
            }
            if sticky
                && !user_id.is_root()
                && entry_stat.st_uid != user_id.as_raw()
                && dir_stat.st_uid != user_id.as_raw()
            {
                return Ok(false);
            }
            if entry.file_type()?.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(true)
}

fn move_or_copy_bundle(source: &Path, destination: &Path) -> anyhow::Result<()> {
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == ErrorKind::CrossesDevices || error.raw_os_error() == Some(EXDEV) =>
        {
            copy_bundle_with_ditto(source, destination)
        }
        Err(error) => Err(error).context("Could not move expanded update into staging directory"),
    }
}

fn copy_bundle_with_ditto(source: &Path, destination: &Path) -> anyhow::Result<()> {
    let output = Command::new("/usr/bin/ditto")
        .arg(source)
        .arg(destination)
        .stdin(Stdio::null())
        .output()
        .context("Could not copy expanded update with ditto")?;
    ensure!(
        output.status.success(),
        "Could not stage expanded update across volumes: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Match `postinstall`'s multi-admin directory permissions when installing inside
/// an `admin`-grouped directory (such as `/Applications`). Regular files and
/// Mach-O binaries are never modified and symlinks are never followed.
fn apply_admin_directory_permissions(parent: &Path, staged: &Path) {
    let Ok(Some(admin_group)) = Group::from_name("admin") else {
        return;
    };
    let Ok(parent_stat) = lstat(parent) else {
        return;
    };
    if parent_stat.st_gid != admin_group.gid.as_raw() {
        return;
    }
    set_directory_group_writable(staged, admin_group.gid);
}

fn set_directory_group_writable(root: &Path, group_gid: Gid) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(metadata) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.file_type().is_dir() {
            continue;
        }
        let _ = fchownat(
            AT_FDCWD,
            &dir,
            None,
            Some(group_gid),
            AtFlags::AT_SYMLINK_NOFOLLOW,
        );
        let mode = metadata.permissions().mode();
        let desired = mode | 0o070;
        if desired != mode {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(desired));
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
}

fn atomic_swap_with_rollback<F>(
    target: &Path,
    staged: &Path,
    verify_live: F,
) -> anyhow::Result<SwapOutcome>
where
    F: FnOnce() -> anyhow::Result<()>,
{
    let parent = target
        .parent()
        .context("Installation root has no parent directory")?;
    let target_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid installation directory name")?;

    // Persist the backup container path before touching `target` so an
    // unexpected error or panic never destroys the previous installation.
    let backup_dir = match tempfile::Builder::new()
        .prefix(&format!(".{target_name}.previous-"))
        .tempdir_in(parent)
    {
        Ok(dir) => dir,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return Ok(SwapOutcome::NeedsNativeInstaller);
        }
        Err(error) => return Err(error).context("Could not create update backup directory"),
    };
    let backup_dir_path = backup_dir.keep();
    let backup_target = backup_dir_path.join(target_name);

    if let Err(error) = fs::rename(target, &backup_target) {
        let _ = fs::remove_dir(&backup_dir_path);
        if matches!(
            error.kind(),
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
        ) {
            return Ok(SwapOutcome::NeedsNativeInstaller);
        }
        return Err(error).context("Could not move current installation aside for update");
    }

    if let Err(swap_error) = fs::rename(staged, target) {
        return match fs::rename(&backup_target, target) {
            Ok(()) => {
                let _ = fs::remove_dir(&backup_dir_path);
                Err(swap_error).context(
                    "Could not activate updated installation; previous version was restored",
                )
            }
            Err(restore_error) => Err(anyhow::anyhow!(
                "Could not activate updated installation ({swap_error}) and rollback from {} failed ({restore_error})",
                backup_target.display()
            )),
        };
    }

    if let Err(verify_error) = verify_live() {
        let failed_slot = staged.parent().map_or_else(
            || backup_dir_path.join("failed-activation"),
            |dir| dir.join("failed-activation"),
        );
        let move_failed = fs::rename(target, &failed_slot);
        return match move_failed {
            Ok(()) => match fs::rename(&backup_target, target) {
                Ok(()) => {
                    let _ = remove_tree_best_effort(&failed_slot);
                    let _ = fs::remove_dir(&backup_dir_path);
                    Err(verify_error).context(
                        "Updated installation failed verification; previous version was restored",
                    )
                }
                Err(restore_error) => Err(anyhow::anyhow!(
                    "Updated installation failed verification ({verify_error}) and rollback from {} failed ({restore_error})",
                    backup_target.display()
                )),
            },
            Err(move_error) => Err(anyhow::anyhow!(
                "Updated installation failed verification ({verify_error}) and could not move failed install aside ({move_error}); previous backup preserved at {}",
                backup_target.display()
            )),
        };
    }

    if let Err(error) = remove_tree_best_effort(&backup_dir_path) {
        eprintln!(
            "Warning: updated successfully, but could not remove previous backup {}: {error}",
            backup_dir_path.display()
        );
    }
    Ok(SwapOutcome::Swapped)
}

fn remove_tree_best_effort(path: &Path) -> std::io::Result<()> {
    let mut last_error = None;
    for attempt in 0..5 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("could not remove directory")))
}

fn verify_live_installation(job: &Job) -> anyhow::Result<installation::Installation> {
    let expected_parent = job
        .installation
        .root
        .parent()
        .and_then(|p| fs::canonicalize(p).ok().or_else(|| Some(p.to_path_buf())));
    let candidates = installation::rediscover_target(&job.installation, job.astrea_release())
        .context("Updated installation marker is missing or invalid")?;
    let mut last_error = None;
    for discovered in candidates {
        let same_parent = expected_parent.as_ref().is_none_or(|parent| {
            discovered
                .root
                .parent()
                .is_some_and(|p| fs::canonicalize(p).as_ref().ok() == Some(parent) || p == parent)
        });
        if !same_parent
            || discovered.product != job.installation.product
            || discovered.format != job.installation.format
        {
            continue;
        }
        let mut probe_job = job.clone();
        probe_job.installation = discovered.clone();
        match apply::cli_command(&probe_job)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
        {
            Ok(output)
                if output.status.success()
                    && apply::version_matches(
                        &String::from_utf8_lossy(&output.stdout),
                        &job.release.version,
                    ) =>
            {
                return Ok(discovered);
            }
            Ok(output) => {
                last_error = Some(anyhow::anyhow!(
                    "Updated CLI did not report expected version {} ({})",
                    job.release.version,
                    String::from_utf8_lossy(&output.stdout).trim()
                ));
            }
            Err(error) => {
                last_error =
                    Some(anyhow::Error::from(error).context("Updated CLI could not start"));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        anyhow::anyhow!(
            "Updated CLI did not report expected version {}",
            job.release.version
        )
    }))
}

// Installer.app's privileged postinstall normally removes the old copy.
// If it remains, clean only a recognized sibling and surface permission errors.
fn cleanup_legacy(
    old: &installation::Installation,
    new: &installation::Installation,
    remove: impl FnOnce(&Path) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    let root = &old.root;
    let metadata = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_dir() && root.parent() == new.root.parent() && old.product == new.product,
        "Refusing to remove an unrelated installation"
    );
    let marker = if old.product == "desktop" {
        ensure!(
            root.ends_with("Axiom.app") && new.root.ends_with("Astrea.app"),
            "Unexpected bundle transition"
        );
        let plist = require_regular_file(root, &["Contents", "Info.plist"], false)?;
        let id = Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleIdentifier"])
            .arg(plist)
            .output()?;
        ensure!(
            id.status.success()
                && String::from_utf8_lossy(&id.stdout).trim() == "stream.axiom.desktop",
            "Refusing to remove an unrelated application"
        );
        require_regular_file(
            root,
            &["Contents", "Resources", "axiom-install.json"],
            false,
        )?
    } else {
        ensure!(
            root.ends_with("axiom-cli") && new.root.ends_with("astrea-cli"),
            "Unexpected standalone transition"
        );
        require_regular_file(root, &["axiom-install.json"], false)?
    };
    verify_marker(&marker, &old.product)?;
    remove(root).with_context(|| {
        format!(
            "macOS Installer did not remove {}. Retry the package with administrator authorization",
            root.display()
        )
    })
}

fn finish_native_installer(job: &Job) -> anyhow::Result<installation::Installation> {
    let installed = verify_live_installation(job)
        .context("Package installation was cancelled or did not complete")?;
    if installed.root != job.installation.root {
        cleanup_legacy(&job.installation, &installed, remove_tree_best_effort)?;
    }
    if installed.product == "desktop" {
        refresh_launch_services(&installed.root);
    }
    Ok(installed)
}

fn refresh_launch_services(app: &Path) {
    if Path::new(LSREGISTER_PATH).is_file() {
        let _ = Command::new(LSREGISTER_PATH)
            .args(["-f"])
            .arg(app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn is_headless_ssh() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some()
}

fn fallback_native_installer(job: &Job, artifact: &Path) -> anyhow::Result<()> {
    ensure!(
        !is_headless_ssh(),
        "This installation is not writable by the current user and cannot open macOS Installer over SSH. Update from a local macOS session or install the package as an administrator."
    );
    let status = Command::new("/usr/bin/open")
        .args(["-W", "-n", "-a", INSTALLER_APP_PATH])
        .arg(artifact)
        .stdin(Stdio::null())
        .status()
        .context("Could not launch macOS Installer")?;
    ensure!(
        status.success(),
        "Package installation was cancelled or failed"
    );
    let _ = finish_native_installer(job)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::{Restart, cache, manifest, select};
    use sha2::{Digest as _, Sha256};
    use std::os::unix::fs::symlink;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn signed_fixture() -> (manifest::Release, String) {
        let value: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/desktop-releases/signed-fixture.json"
        ))
        .unwrap();
        (
            manifest::parse_release(&serde_json::to_vec(&value["release"]).unwrap()).unwrap(),
            value["publicKey"].as_str().unwrap().to_owned(),
        )
    }

    fn sign_test_release(release: &mut manifest::Release) -> String {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use ed25519_dalek::Signer as _;
        let key = ed25519_dalek::SigningKey::from_bytes(&[42; 32]);
        let public = key.verifying_key().to_bytes();
        release.signing = "signed".into();
        release.signature = None;
        let bytes = manifest::canonical_json(&serde_json::to_value(&*release).unwrap()).unwrap();
        release.signature = Some(manifest::ReleaseSignature {
            key_id: hex::encode(Sha256::digest(public))[..16].to_owned(),
            value: STANDARD.encode(key.sign(&bytes).to_bytes()),
        });
        hex::encode(public)
    }

    fn write_executable(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn create_fake_desktop_app_named(
        app_path: &Path,
        desktop_executable: &str,
        cli_executable: &str,
        version: &str,
        cli_script: Option<&str>,
    ) {
        fs::create_dir_all(app_path.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(app_path.join("Contents/Resources/bin")).unwrap();
        fs::create_dir_all(app_path.join("Contents/Frameworks/Example.framework/Versions/A"))
            .unwrap();
        fs::write(
            app_path.join("Contents/Frameworks/Example.framework/Versions/A/Example"),
            format!("framework-{version}"),
        )
        .unwrap();
        symlink(
            "A",
            app_path.join("Contents/Frameworks/Example.framework/Versions/Current"),
        )
        .unwrap();
        fs::write(
            app_path.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>stream.axiom.desktop</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        write_executable(
            &app_path.join("Contents/MacOS").join(desktop_executable),
            &format!("#!/bin/sh\necho {desktop_executable} {version}\n"),
        );
        fs::write(
            app_path.join("Contents/Resources/axiom-install.json"),
            br#"{"schemaVersion":1,"product":"desktop","format":"pkg","versioned":false}"#,
        )
        .unwrap();
        let cli_body = cli_script.map_or_else(
            || format!("#!/bin/sh\nprintf '{cli_executable} {version}\\n'\n"),
            ToOwned::to_owned,
        );
        write_executable(
            &app_path.join("Contents/Resources/bin").join(cli_executable),
            &cli_body,
        );
    }

    fn create_fake_desktop_app(app_path: &Path, version: &str, cli_script: Option<&str>) {
        create_fake_desktop_app_named(app_path, "Axiom", "axiomcli", version, cli_script);
    }

    fn build_desktop_product_pkg(app_source: &Path, version: &str, destination: &Path) {
        let temp = tempfile::tempdir().unwrap();
        let pkg_root = temp.path().join("root");
        fs::create_dir_all(&pkg_root).unwrap();
        let bundle_name = app_source.file_name().unwrap();
        copy_bundle_with_ditto(app_source, &pkg_root.join(bundle_name)).unwrap();
        let component = temp.path().join(DESKTOP_COMPONENT_PKG);
        let status = Command::new("/usr/bin/pkgbuild")
            .args([
                "--root",
                pkg_root.to_str().unwrap(),
                "--install-location",
                "/Applications",
                "--identifier",
                "stream.axiom.desktop",
                "--version",
                version,
                component.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "pkgbuild failed");
        let status = Command::new("/usr/bin/productbuild")
            .args([
                "--package",
                component.to_str().unwrap(),
                destination.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "productbuild failed");
    }

    fn create_fake_cli_dir(cli_root: &Path, version: &str) {
        fs::create_dir_all(cli_root.join("bin")).unwrap();
        fs::write(
            cli_root.join("axiom-install.json"),
            br#"{"schemaVersion":1,"product":"cli","format":"pkg","versioned":false}"#,
        )
        .unwrap();
        write_executable(
            &cli_root.join("bin/axiomcli"),
            &format!("#!/bin/sh\nprintf 'axiomcli {version}\\n'\n"),
        );
        write_executable(
            &cli_root.join("bin/axiom-proxy"),
            &format!("#!/bin/sh\nprintf 'axiom-proxy {version}\\n'\n"),
        );
    }

    fn build_cli_component_pkg(cli_source: &Path, version: &str, destination: &Path) {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("root/usr/local/lib/axiom-cli");
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        copy_bundle_with_ditto(cli_source, &installed).unwrap();
        let status = Command::new("/usr/bin/pkgbuild")
            .args([
                "--root",
                temp.path().join("root").to_str().unwrap(),
                "--identifier",
                "stream.axiom.cli",
                "--version",
                version,
                destination.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "pkgbuild for cli failed");
    }

    fn next_version() -> String {
        let parts = manifest::version_parts(env!("CARGO_PKG_VERSION")).unwrap();
        format!("{}.{}.{}", parts[0], parts[1], parts[2] + 1)
    }

    fn make_job_and_release(
        installation: &installation::Installation,
        version: &str,
        pkg_bytes: &[u8],
    ) -> (Job, String) {
        let (mut release, _) = signed_fixture();
        let previous = release.version.clone();
        release.version = version.to_owned();
        for file in release
            .downloads
            .iter_mut()
            .chain(release.cli_downloads.iter_mut())
        {
            file.name = file.name.replace(&previous, version);
            file.url = file.url.replace(&previous, version);
            file.github_url = file.github_url.replace(&previous, version);
        }
        let target_name = select(&release, installation).unwrap().name.clone();
        let target = release
            .downloads
            .iter_mut()
            .chain(release.cli_downloads.iter_mut())
            .find(|file| file.name == target_name)
            .unwrap();
        target.bytes = pkg_bytes.len() as u64;
        target.sha256 = hex::encode(Sha256::digest(pkg_bytes));
        let key = sign_test_release(&mut release);
        let job = Job {
            installation: installation.clone(),
            release,
            artifact: target_name,
            restart: if installation.product == "desktop" {
                Restart::Desktop
            } else {
                Restart::Tui {
                    cwd: PathBuf::from("/tmp"),
                    resume: None,
                }
            },
        };
        (job, key)
    }

    fn residual_temp_entries(parent: &Path) -> Vec<String> {
        fs::read_dir(parent)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect()
    }

    #[test]
    fn parses_codesign_and_pkgutil_signature_outputs_strictly() {
        let signed = "\
Executable=/Applications/Axiom.app/Contents/MacOS/Axiom
Identifier=stream.axiom.desktop
TeamIdentifier=TUYZ893FMJ
";
        assert_eq!(
            parse_codesign_identity(signed),
            Some(CodeSignIdentity {
                identifier: "stream.axiom.desktop".into(),
                team_id: Some("TUYZ893FMJ".into()),
            })
        );
        let adhoc = "\
Executable=/tmp/Axiom
Identifier=axiom-adhoc
Signature=adhoc
TeamIdentifier=not set
";
        assert_eq!(
            parse_codesign_identity(adhoc),
            Some(CodeSignIdentity {
                identifier: "axiom-adhoc".into(),
                team_id: None,
            })
        );

        let good_pkg = "\
Package \"Axiom.pkg\":
   Status: signed by a developer certificate issued by Apple for distribution
   Notarization: trusted by the Apple notary service
   Certificate Chain:
    1. Developer ID Installer: Astrea Labs, Inc. (TUYZ893FMJ)
    2. Developer ID Certification Authority
    3. Apple Root CA
";
        verify_pkg_signature_output(good_pkg, "TUYZ893FMJ").unwrap();
        assert!(verify_pkg_signature_output(good_pkg, "WRONGTEAM0").is_err());

        let wrong_cert_type = good_pkg.replace(
            "1. Developer ID Installer: Astrea Labs, Inc. (TUYZ893FMJ)",
            "1. Apple Development: Someone (TUYZ893FMJ)",
        );
        assert!(verify_pkg_signature_output(&wrong_cert_type, "TUYZ893FMJ").is_err());

        let unsigned_pkg = "Package \"Axiom.pkg\":\n   Status: unsigned\n";
        assert!(verify_pkg_signature_output(unsigned_pkg, "TUYZ893FMJ").is_err());
    }

    #[test]
    fn desktop_pkg_swaps_atomically_via_install_staged_without_admin_fallback() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        // Mirror /usr/local/bin/axiomcli -> Axiom.app/Contents/Resources/bin/axiomcli
        let usr_local_bin = workspace.path().join("usr-local-bin");
        fs::create_dir_all(&usr_local_bin).unwrap();
        let cli_link = usr_local_bin.join("axiomcli");
        symlink(
            installed_app.join("Contents/Resources/bin/axiomcli"),
            &cli_link,
        )
        .unwrap();

        let next_source = workspace.path().join("next-src/Axiom.app");
        create_fake_desktop_app(&next_source, &next, None);
        let pkg_path = workspace.path().join("Axiom-next.pkg");
        build_desktop_product_pkg(&next_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation = installation::discover_at(&cli_link, None).unwrap();
        assert_eq!(installation.product, "desktop");
        assert_eq!(installation.format, "pkg");
        assert_eq!(installation.root, installed_app.canonicalize().unwrap());

        let (job, key) = make_job_and_release(&installation, &next, &pkg_bytes);
        let cache_root = cache(&installation).unwrap();
        let staging_dir = tempfile::Builder::new()
            .prefix("pending-")
            .tempdir_in(&cache_root)
            .unwrap();
        let job_path = staging_dir.path().join("job.json");
        fs::write(&job_path, serde_json::to_vec(&job).unwrap()).unwrap();

        // Corrupt bytes fail closed before touching the live app.
        fs::write(staging_dir.path().join(&job.artifact), b"corrupt pkg").unwrap();
        assert!(apply::install_staged(&job_path, &key).is_err());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(&cli_link)
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {}", env!("CARGO_PKG_VERSION"))
        );

        // Verified real .pkg swaps atomically in user space.
        fs::write(staging_dir.path().join(&job.artifact), &pkg_bytes).unwrap();
        apply::install_staged(&job_path, &key).unwrap();

        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(&cli_link)
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {next}")
        );
        assert_eq!(
            fs::read_to_string(
                installed_app
                    .join("Contents/Frameworks/Example.framework/Versions/Current/Example")
            )
            .unwrap(),
            format!("framework-{next}")
        );
        assert!(residual_temp_entries(&apps_dir).is_empty());

        // Idempotent second call succeeds without re-installing.
        apply::install_staged(&job_path, &key).unwrap();
        assert!(residual_temp_entries(&apps_dir).is_empty());

        drop(staging_dir);
        let _ = fs::remove_dir_all(cache_root);
    }

    #[test]
    fn standalone_cli_pkg_swaps_atomically_in_writable_parent() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let lib_dir = workspace.path().join("local-lib");
        let installed_cli = lib_dir.join("axiom-cli");
        create_fake_cli_dir(&installed_cli, env!("CARGO_PKG_VERSION"));

        let next_source = workspace.path().join("next-cli");
        create_fake_cli_dir(&next_source, &next);
        let pkg_path = workspace.path().join("AxiomCLI-next.pkg");
        build_cli_component_pkg(&next_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation =
            installation::discover_at(&installed_cli.join("bin/axiomcli"), None).unwrap();
        assert_eq!(installation.product, "cli");
        let (job, _) = make_job_and_release(&installation, &next, &pkg_bytes);

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();

        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_cli.join("bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {next}")
        );
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_cli.join("bin/axiom-proxy"))
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiom-proxy {next}")
        );
        assert!(residual_temp_entries(&lib_dir).is_empty());
    }

    #[test]
    fn post_swap_verification_failure_atomically_restores_previous_app() {
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let live_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&live_app, "0.1.34", None);

        let stage_dir = tempfile::Builder::new()
            .prefix(".Axiom.app.update-")
            .tempdir_in(&apps_dir)
            .unwrap();
        let staged_app = stage_dir.path().join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&staged_app, "0.1.35", Some("#!/bin/sh\nexit 1\n"));

        let err = atomic_swap_with_rollback(&live_app, &staged_app, || {
            anyhow::bail!("simulated live startup crash")
        })
        .unwrap_err();
        assert!(err.to_string().contains("previous version was restored"));

        // Previous working app must be 100% restored and executable!
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(live_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            "axiomcli 0.1.34"
        );
        drop(stage_dir);
        assert!(residual_temp_entries(&apps_dir).is_empty());
    }

    #[test]
    fn bad_pkg_payload_fails_closed_without_touching_target_or_invoking_fallback() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        // Package reports wrong version (0.0.1 instead of `next`).
        let bad_source = workspace.path().join("bad-src/Axiom.app");
        create_fake_desktop_app(&bad_source, "0.0.1", None);
        let pkg_path = workspace.path().join("Axiom-wrong-version.pkg");
        build_desktop_product_pkg(&bad_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation =
            installation::discover_at(&installed_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let (job, _) = make_job_and_release(&installation, &next, &pkg_bytes);

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        let err = install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("does not match release"));
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {}", env!("CARGO_PKG_VERSION"))
        );
        assert!(residual_temp_entries(&apps_dir).is_empty());
    }

    #[test]
    fn unwritable_subdirectory_or_immutable_flag_routes_cleanly_to_fallback_without_mutation() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        let next_source = workspace.path().join("next-src/Axiom.app");
        create_fake_desktop_app(&next_source, &next, None);
        let pkg_path = workspace.path().join("Axiom-next.pkg");
        build_desktop_product_pkg(&next_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation =
            installation::discover_at(&installed_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let (job, _) = make_job_and_release(&installation, &next, &pkg_bytes);

        // Case 1: Deep read-only subdirectory inside Axiom.app (mirrors root:wheel 0755).
        let locked_dir = installed_app.join("Contents/Resources/locked");
        fs::create_dir_all(&locked_dir).unwrap();
        fs::write(locked_dir.join("file"), b"locked").unwrap();
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);
        assert!(residual_temp_entries(&apps_dir).is_empty());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {}", env!("CARGO_PKG_VERSION"))
        );

        // Restore dir permissions so Case 2 tests macOS BSD `uchg` immutable flag.
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let locked_file = locked_dir.join("file");
        let chflags = Command::new("/usr/bin/chflags")
            .arg("uchg")
            .arg(&locked_file)
            .status()
            .unwrap();
        assert!(chflags.success());

        assert!(!can_remove_tree(&installed_app).unwrap());
        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 2);
        assert!(residual_temp_entries(&apps_dir).is_empty());

        // Clear immutable flag and prove swap now succeeds with zero fallback!
        let clear = Command::new("/usr/bin/chflags")
            .arg("nouchg")
            .arg(&locked_file)
            .status()
            .unwrap();
        assert!(clear.success());
        assert!(can_remove_tree(&installed_app).unwrap());

        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {next}")
        );
    }

    #[test]
    fn symlink_escape_in_expanded_payload_is_rejected() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = workspace.path().join("outside-app");
        create_fake_desktop_app(&outside, "9.9.9", None);
        let expanded = workspace.path().join("expanded");
        fs::create_dir_all(expanded.join("Payload")).unwrap();
        symlink(&outside, expanded.join("Payload/Axiom.app")).unwrap();

        let err = resolve_no_symlinks(&expanded, &["Payload", DESKTOP_BUNDLE_NAME]).unwrap_err();
        assert!(err.to_string().contains("unexpected symlink"));
    }

    #[test]
    fn ditto_copy_preserves_framework_symlinks_and_executables() {
        let workspace = tempfile::tempdir().unwrap();
        let src = workspace.path().join("src/Axiom.app");
        let dst = workspace.path().join("dst/Axiom.app");
        create_fake_desktop_app(&src, "0.2.0", None);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();

        copy_bundle_with_ditto(&src, &dst).unwrap();

        let link = dst.join("Contents/Frameworks/Example.framework/Versions/Current");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("A"));
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(dst.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            "axiomcli 0.2.0"
        );
    }

    #[test]
    fn directory_group_write_never_makes_regular_files_or_executables_group_writable() {
        let workspace = tempfile::tempdir().unwrap();
        let app = workspace.path().join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&app, "0.2.0", None);
        let gid = Gid::from_raw(lstat(&app).unwrap().st_gid);

        set_directory_group_writable(&app, gid);

        let dir_mode = fs::symlink_metadata(app.join("Contents/Resources/bin"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o070, 0o070);

        let bin_mode = fs::symlink_metadata(app.join("Contents/Resources/bin/axiomcli"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(bin_mode & 0o020, 0);

        let plist_mode = fs::symlink_metadata(app.join("Contents/Info.plist"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(plist_mode & 0o020, 0);
    }

    #[test]
    fn read_only_parent_directory_routes_cleanly_to_fallback_without_mutation() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        let next_source = workspace.path().join("next-src/Axiom.app");
        create_fake_desktop_app(&next_source, &next, None);
        let pkg_path = workspace.path().join("Axiom-next.pkg");
        build_desktop_product_pkg(&next_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation =
            installation::discover_at(&installed_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let (job, _) = make_job_and_release(&installation, &next, &pkg_bytes);

        fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        let result = install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o755)).unwrap();
        result.unwrap();

        assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);
        assert!(residual_temp_entries(&apps_dir).is_empty());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn internal_symlinks_to_unwritable_paths_and_dangling_symlinks_do_not_block_swap() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        // Symlink to a root-owned non-writable system dir and a dangling symlink.
        symlink("/usr", installed_app.join("Contents/Resources/sys-link")).unwrap();
        symlink(
            "does-not-exist",
            installed_app.join("Contents/Resources/dangling-link"),
        )
        .unwrap();
        assert!(can_remove_tree(&installed_app).unwrap());

        let next_source = workspace.path().join("next-src/Axiom.app");
        create_fake_desktop_app(&next_source, &next, None);
        let pkg_path = workspace.path().join("Axiom-next.pkg");
        build_desktop_product_pkg(&next_source, &next, &pkg_path);
        let pkg_bytes = fs::read(&pkg_path).unwrap();

        let installation =
            installation::discover_at(&installed_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let (job, _) = make_job_and_release(&installation, &next, &pkg_bytes);

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();

        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert!(residual_temp_entries(&apps_dir).is_empty());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {next}")
        );
    }

    #[test]
    fn swap_step_two_failure_atomically_restores_previous_app() {
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let live_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&live_app, "0.1.34", None);

        let missing_staged = apps_dir.join("does-not-exist/Axiom.app");
        let err = atomic_swap_with_rollback(&live_app, &missing_staged, || Ok(())).unwrap_err();
        assert!(err.to_string().contains("previous version was restored"));

        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(live_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            "axiomcli 0.1.34"
        );
        assert!(residual_temp_entries(&apps_dir).is_empty());
    }

    #[test]
    fn corrupt_pkg_archive_fails_closed_without_invoking_fallback() {
        let next = next_version();
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let installed_app = apps_dir.join(DESKTOP_BUNDLE_NAME);
        create_fake_desktop_app(&installed_app, env!("CARGO_PKG_VERSION"), None);

        let corrupt_pkg = workspace.path().join("Axiom-corrupt.pkg");
        let bytes = b"not a valid xar archive";
        fs::write(&corrupt_pkg, bytes).unwrap();

        let installation =
            installation::discover_at(&installed_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let (job, _) = make_job_and_release(&installation, &next, bytes);

        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        assert!(
            install_pkg_with_fallback(&job, &corrupt_pkg, workspace.path(), move |_, _| {
                spy.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert!(residual_temp_entries(&apps_dir).is_empty());
        assert_eq!(
            String::from_utf8_lossy(
                &Command::new(installed_app.join("Contents/Resources/bin/axiomcli"))
                    .arg("--version")
                    .output()
                    .unwrap()
                    .stdout
            )
            .trim(),
            format!("axiomcli {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn standalone_postinstall_retires_only_matching_cli_packages() {
        let volume = tempfile::tempdir().unwrap();
        let lib = volume.path().join("usr/local/lib");
        let new = lib.join("astrea-cli");
        let old = lib.join("axiom-cli");
        create_fake_cli_dir(&old, "0.1.38");
        create_fake_cli_dir(&new, "0.1.38");
        fs::rename(new.join("bin/axiomcli"), new.join("bin/astrea")).unwrap();
        fs::rename(new.join("bin/axiom-proxy"), new.join("bin/astrea-proxy")).unwrap();
        let run = || {
            let status = Command::new("/bin/sh")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../scripts/cli-pkg-postinstall.sh"),
                )
                .args(["", ""])
                .arg(volume.path())
                .status()
                .unwrap();
            assert!(status.success());
        };
        run();
        assert!(!old.exists());
        for name in ["astrea", "axiomcli", "astrea-proxy", "axiom-proxy"] {
            let target = fs::read_link(volume.path().join("usr/local/bin").join(name)).unwrap();
            assert!(target.starts_with("/usr/local/lib/astrea-cli/bin"));
        }
        let unrelated = lib.join("other");
        create_fake_cli_dir(&unrelated, "0.1.38");
        symlink(&unrelated, &old).unwrap();
        run();
        assert!(old.is_symlink() && unrelated.exists());
        fs::remove_file(&old).unwrap();
        fs::rename(unrelated, &old).unwrap();
        fs::write(old.join("axiom-install.json"), "{}").unwrap();
        run();
        assert!(old.join("bin/axiomcli").exists());
    }

    #[test]
    fn postinstall_removes_only_an_owned_non_link_legacy_bundle() {
        let volume = tempfile::tempdir().unwrap();
        let apps = volume.path().join("Applications");
        let old = apps.join("Axiom.app");
        create_fake_astrea_app(&apps.join("Astrea.app"), "0.1.38");
        let run = || {
            let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../desktop/build/pkg-scripts/postinstall");
            assert!(
                Command::new("/bin/sh")
                    .arg(script)
                    .args(["", ""])
                    .arg(volume.path())
                    .status()
                    .unwrap()
                    .success()
            );
        };
        create_fake_desktop_app(&old, "0.1.38", None);
        run();
        assert!(!old.exists());
        let other = apps.join("Unrelated.app");
        create_fake_desktop_app(&other, "0.1.38", None);
        symlink(&other, &old).unwrap();
        run();
        assert!(old.is_symlink() && other.exists());
        fs::remove_file(&old).unwrap();
        fs::rename(other, &old).unwrap();
        fs::write(
            old.join("Contents/Info.plist"),
            "<plist><dict><key>CFBundleIdentifier</key><string>other.app</string></dict></plist>",
        )
        .unwrap();
        run();
        assert!(old.exists());
    }

    #[test]
    fn desktop_postinstall_sets_admin_writable_dirs_and_keeps_binaries_strict() {
        let workspace = tempfile::tempdir().unwrap();
        let fake_volume = workspace.path().join("Volume With Spaces");
        let app = fake_volume.join("Applications").join("Astrea.app");
        create_fake_desktop_app_named(&app, "Astrea", "astrea", "0.1.35", None);

        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../desktop/build/pkg-scripts/postinstall");
        let output = Command::new("/bin/sh")
            .arg(&script)
            .args(["", "", fake_volume.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "postinstall failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let expected_target =
            PathBuf::from("/Applications/Astrea.app/Contents/Resources/bin/astrea");
        for link_name in ["astrea", "axiomcli"] {
            let cli_link = fake_volume.join("usr/local/bin").join(link_name);
            assert!(
                fs::symlink_metadata(&cli_link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_link(&cli_link).unwrap(), expected_target);
        }

        let dir_mode = fs::symlink_metadata(app.join("Contents/Resources/bin"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o070, 0o070);

        let cli_mode = fs::symlink_metadata(app.join("Contents/Resources/bin/astrea"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(cli_mode & 0o020, 0);

        let app_bin_mode = fs::symlink_metadata(app.join("Contents/MacOS/Astrea"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(app_bin_mode & 0o020, 0);
    }

    #[test]
    #[ignore = "requires AXIOM_TEST_REAL_SIGNED_PKG pointing to a signed Astrea-*.pkg and /Applications/Astrea.app"]
    fn real_signed_pkg_swap_and_unsigned_rejection() {
        let pkg_path = PathBuf::from(
            std::env::var("AXIOM_TEST_REAL_SIGNED_PKG")
                .expect("set AXIOM_TEST_REAL_SIGNED_PKG to a signed Astrea-*.pkg"),
        );
        let real_app = Path::new("/Applications/Astrea.app");
        assert!(
            real_app.is_dir(),
            "requires installed /Applications/Astrea.app"
        );

        // 1. Verify current signed identity is read from the real notarized bundle.
        let real_identity = codesign_identity(real_app)
            .unwrap()
            .expect("real Astrea.app must be signed");
        assert_eq!(real_identity.identifier, "stream.axiom.desktop");
        assert!(
            real_identity.team_id.is_some(),
            "real Astrea.app must carry a Developer ID TeamIdentifier"
        );

        // 2. Copy the real notarized app into an isolated temporary volume and apply postinstall.
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let temp_app = apps_dir.join("Astrea.app");
        fs::create_dir_all(&apps_dir).unwrap();
        copy_bundle_with_ditto(real_app, &temp_app).unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../desktop/build/pkg-scripts/postinstall");
        let postinstall = Command::new("/bin/sh")
            .arg(&script)
            .args(["", "", workspace.path().to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            postinstall.status.success(),
            "postinstall failed: {}",
            String::from_utf8_lossy(&postinstall.stderr)
        );
        assert!(can_replace_installation(&apps_dir, &temp_app).unwrap());

        let reported_version = String::from_utf8_lossy(
            &Command::new(temp_app.join("Contents/Resources/bin/astrea"))
                .arg("--version")
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .strip_prefix("astrea ")
        .unwrap()
        .to_owned();

        let installation =
            installation::discover_at(&temp_app.join("Contents/Resources/bin/astrea"), None)
                .unwrap();

        // 3. An unsigned .pkg MUST fail closed before touching the signed app or calling fallback.
        let unsigned_src = workspace.path().join("unsigned-src/Astrea.app");
        create_fake_astrea_app(&unsigned_src, &reported_version);
        let unsigned_pkg = workspace.path().join("unsigned.pkg");
        build_desktop_product_pkg(&unsigned_src, &reported_version, &unsigned_pkg);
        let (unsigned_job, _) = make_job_and_release(
            &installation,
            &reported_version,
            &fs::read(&unsigned_pkg).unwrap(),
        );
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let spy = fallback_calls.clone();
        let unsigned_err = install_pkg_with_fallback(
            &unsigned_job,
            &unsigned_pkg,
            workspace.path(),
            move |_, _| {
                spy.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(
            unsigned_err
                .to_string()
                .contains("signature verification failed"),
            "unexpected error: {unsigned_err:#}"
        );
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);

        // If /Applications/Astrea.app is a legacy root:wheel 0755 install, verify we
        // conservatively defer to Installer.app instead of attempting a partial delete.
        let real_stat = lstat(real_app).unwrap();
        if real_stat.st_uid == 0
            && real_stat.st_gid == 0
            && (u32::from(real_stat.st_mode) & 0o002) == 0
        {
            assert!(
                !can_replace_installation(Path::new("/Applications"), real_app).unwrap(),
                "legacy root:wheel Astrea.app must route to Installer.app fallback"
            );
        }

        // 4. The real signed + notarized .pkg MUST verify and swap atomically without fallback,
        // even after executing astrea inside the notarized bundle triggered AppleSystemPolicy!
        assert!(
            can_replace_installation(installation.root.parent().unwrap(), &installation.root)
                .unwrap()
        );
        let (mut signed_job, _) = make_job_and_release(
            &installation,
            &reported_version,
            &fs::read(&pkg_path).unwrap(),
        );
        signed_job.artifact = format!("Astrea-{reported_version}-mac-universal.pkg");
        let spy = fallback_calls.clone();
        install_pkg_with_fallback(&signed_job, &pkg_path, workspace.path(), move |_, _| {
            spy.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
        assert!(residual_temp_entries(&apps_dir).is_empty());

        // 5. Swapped real app MUST pass deep strict codesign and Gatekeeper notarization assessment.
        let codesign = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&temp_app)
            .status()
            .unwrap();
        assert!(codesign.success(), "codesign failed after swap");
        let spctl = Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&temp_app)
            .output()
            .unwrap();
        assert!(
            spctl.status.success(),
            "spctl failed after swap: {}",
            String::from_utf8_lossy(&spctl.stderr)
        );
    }

    #[test]
    fn posix_dir_rwx_checks_owner_admin_group_and_standard_users() {
        let root = Uid::from_raw(0);
        let alice = Uid::from_raw(501);
        let bob = Uid::from_raw(502);
        let staff = Gid::from_raw(20);
        let admin = Gid::from_raw(80);

        // Legacy 0.1.34 root:wheel 0755 is NOT writable by local admins.
        assert!(!posix_mode_rwx_allowed(
            0,
            0,
            0o40755,
            alice,
            staff,
            &[staff, admin]
        ));
        // Headless 0.1.35 root:admin 0775 IS writable by admins, NOT by standard users.
        assert!(posix_mode_rwx_allowed(
            0,
            80,
            0o40775,
            alice,
            staff,
            &[staff, admin]
        ));
        assert!(!posix_mode_rwx_allowed(
            0,
            80,
            0o40775,
            bob,
            staff,
            &[staff]
        ));
        // Interactive 0.1.35 alice:admin 0775 IS writable by alice and another admin bob, NOT standard bob.
        assert!(posix_mode_rwx_allowed(
            501,
            80,
            0o40775,
            alice,
            staff,
            &[staff, admin]
        ));
        assert!(posix_mode_rwx_allowed(
            501,
            80,
            0o40775,
            bob,
            staff,
            &[staff, admin]
        ));
        assert!(!posix_mode_rwx_allowed(
            501,
            80,
            0o40775,
            bob,
            staff,
            &[staff]
        ));
        // Owner read-only 0555 is NOT writable by owner even when in admin group.
        assert!(!posix_mode_rwx_allowed(
            501,
            80,
            0o40555,
            alice,
            staff,
            &[staff, admin]
        ));
        // Root euid=0 can remove regardless of mode bits.
        assert!(posix_mode_rwx_allowed(
            0,
            0,
            0o40555,
            root,
            Gid::from_raw(0),
            &[]
        ));
    }

    fn create_fake_astrea_app(app_path: &Path, version: &str) {
        let macos = app_path.join("Contents/MacOS");
        let bin = app_path.join("Contents/Resources/bin");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            app_path.join("Contents/Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>stream.axiom.desktop</string></dict></plist>\n",
        )
        .unwrap();
        fs::write(
            app_path.join("Contents/Resources/axiom-install.json"),
            r#"{"schemaVersion":1,"product":"desktop","format":"pkg","versioned":false}"#,
        )
        .unwrap();
        write_executable(&macos.join("Astrea"), "#!/bin/sh\nexit 0\n");
        write_executable(
            &bin.join("astrea"),
            &format!("#!/bin/sh\nprintf 'astrea {version}\\n'\n"),
        );
    }

    #[test]
    fn desktop_bundle_rename_routes_to_native_installer_and_cleans_legacy_app() {
        let workspace = tempfile::tempdir().unwrap();
        let apps_dir = workspace.path().join("Applications");
        let old_app = apps_dir.join("Axiom.app");
        create_fake_desktop_app(&old_app, env!("CARGO_PKG_VERSION"), None);

        let next = next_version();
        let astrea_src = workspace.path().join("next-src/Astrea.app");
        create_fake_astrea_app(&astrea_src, &next);
        let pkg_path = workspace.path().join("Astrea-next.pkg");
        build_desktop_product_pkg(&astrea_src, &next, &pkg_path);

        let installation =
            installation::discover_at(&old_app.join("Contents/Resources/bin/axiomcli"), None)
                .unwrap();
        let pkg_bytes = fs::read(&pkg_path).unwrap();
        let (mut job, _) = make_job_and_release(&installation, &next, &pkg_bytes);
        job.artifact = "Astrea-next.pkg".into();

        let mut installer_invoked = false;
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), |pending_job, _| {
            installer_invoked = true;
            let astrea_installed = apps_dir.join("Astrea.app");
            move_or_copy_bundle(&astrea_src, &astrea_installed).unwrap();
            let verified = finish_native_installer(pending_job).unwrap();
            assert_eq!(verified.root, fs::canonicalize(&astrea_installed).unwrap());
            assert_eq!(
                verified.cli,
                fs::canonicalize(astrea_installed.join("Contents/Resources/bin/astrea")).unwrap()
            );
            Ok(())
        })
        .unwrap();

        assert!(
            installer_invoked,
            "bundle rename Axiom.app -> Astrea.app must route through Installer.app flow"
        );
        assert!(
            !old_app.exists(),
            "finish_native_installer must clean up old Axiom.app after Astrea.app verifies"
        );
        assert!(apps_dir.join("Astrea.app").is_dir());

        // Also confirm post-install rediscovery returns Astrea.app even on job from Axiom.app.
        let rediscovered = installation::rediscover_target(&job.installation, true)
            .unwrap()
            .remove(0);
        assert_eq!(
            rediscovered.root,
            fs::canonicalize(apps_dir.join("Astrea.app")).unwrap()
        );
        job.installation = rediscovered;
        assert_eq!(
            verify_live_installation(&job).unwrap().root,
            job.installation.root
        );
    }

    #[test]
    fn cli_bundle_rename_routes_to_native_installer_and_verifies_astrea_binary() {
        let workspace = tempfile::tempdir().unwrap();
        let lib_dir = workspace.path().join("usr/local/lib");
        let old_cli = lib_dir.join("axiom-cli");
        create_fake_cli_dir(&old_cli, env!("CARGO_PKG_VERSION"));

        let next = next_version();
        let new_cli_src = workspace.path().join("cli-src/astrea-cli");
        fs::create_dir_all(new_cli_src.join("bin")).unwrap();
        fs::write(
            new_cli_src.join("axiom-install.json"),
            r#"{"schemaVersion":1,"product":"cli","format":"pkg","versioned":false}"#,
        )
        .unwrap();
        write_executable(
            &new_cli_src.join("bin/astrea"),
            &format!("#!/bin/sh\nprintf 'astrea {next}\\n'\n"),
        );
        write_executable(
            &new_cli_src.join("bin/astrea-proxy"),
            &format!("#!/bin/sh\nprintf 'astrea-proxy {next}\\n'\n"),
        );
        let staging_root = workspace.path().join("cli-pkg-root");
        let packaged_astrea = staging_root.join("usr/local/lib/astrea-cli");
        fs::create_dir_all(packaged_astrea.parent().unwrap()).unwrap();
        copy_bundle_with_ditto(&new_cli_src, &packaged_astrea).unwrap();
        let pkg_path = workspace.path().join("AstreaCLI-next.pkg");
        let status = Command::new("pkgbuild")
            .args(["--root"])
            .arg(&staging_root)
            .args([
                "--identifier",
                "stream.axiom.cli",
                "--version",
                &next,
                "--ownership",
                "recommended",
            ])
            .arg(&pkg_path)
            .status()
            .unwrap();
        assert!(status.success());

        let installation = installation::discover_at(&old_cli.join("bin/axiomcli"), None).unwrap();
        let pkg_bytes = fs::read(&pkg_path).unwrap();
        let (mut job, _) = make_job_and_release(&installation, &next, &pkg_bytes);
        job.artifact = "AstreaCLI-next.pkg".into();

        let mut installer_invoked = false;
        install_pkg_with_fallback(&job, &pkg_path, workspace.path(), |pending_job, _| {
            installer_invoked = true;
            let new_cli_dst = lib_dir.join("astrea-cli");
            copy_bundle_with_ditto(&new_cli_src, &new_cli_dst).unwrap();
            let verified = finish_native_installer(pending_job).unwrap();
            assert_eq!(verified.root, fs::canonicalize(&new_cli_dst).unwrap());
            Ok(())
        })
        .unwrap();

        assert!(installer_invoked);
        assert!(!old_cli.exists());
        assert!(lib_dir.join("astrea-cli/bin/astrea").is_file());
    }

    #[test]
    fn restricted_cleanup_propagates_and_unrelated_bundles_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Axiom.app");
        create_fake_desktop_app(&app, "0.1.38", None);
        let old =
            installation::discover_at(&app.join("Contents/Resources/bin/axiomcli"), None).unwrap();
        let mut new = old.clone();
        new.root.set_file_name("Astrea.app");
        let denied =
            cleanup_legacy(&old, &new, |_| Err(ErrorKind::PermissionDenied.into())).unwrap_err();
        assert!(denied.to_string().contains("administrator"));
        fs::write(
            app.join("Contents/Info.plist"),
            "<plist><dict><key>CFBundleIdentifier</key><string>other.app</string></dict></plist>",
        )
        .unwrap();
        assert!(cleanup_legacy(&old, &new, |_| panic!("unrelated bundle")).is_err());
        assert!(app.exists());
    }
}
