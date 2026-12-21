use anyhow::{Context as _, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Marker {
    pub schema_version: u32,
    pub product: String,
    pub format: String,
    pub versioned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Installation {
    pub product: String,
    pub format: String,
    pub root: PathBuf,
    pub cli: PathBuf,
    pub desktop: Option<PathBuf>,
    pub app_image: Option<PathBuf>,
}

fn resolve_preferred_path(dir: &Path, preferred: &str, legacy_fallback: &str) -> PathBuf {
    let candidate = dir.join(preferred);
    if candidate.exists() {
        candidate
    } else {
        dir.join(legacy_fallback)
    }
}

fn push_unique_path(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

/// Search only the destination selected by the authenticated installer. NSIS
/// /D, portable `AppImages` and `sh --prefix` always replace in place.
pub fn rediscover_candidates(previous: &Installation) -> anyhow::Result<Vec<Installation>> {
    rediscover_target(previous, false)
}

pub fn rediscover_target(
    previous: &Installation,
    astrea_release: bool,
) -> anyhow::Result<Vec<Installation>> {
    if previous.format == "AppImage" {
        let image = previous
            .app_image
            .as_ref()
            .context("Missing AppImage path")?;
        ensure!(
            image == &previous.root && std::fs::symlink_metadata(image)?.is_file(),
            "Updated AppImage is not an ordinary file at its expected destination"
        );
        return Ok(vec![previous.clone()]);
    }
    let mut root = previous.root.clone();
    if astrea_release {
        let leaf = previous.root.file_name().and_then(|name| name.to_str());
        match (previous.product.as_str(), previous.format.as_str(), leaf) {
            ("desktop", "pkg", Some("Axiom.app")) => root.set_file_name("Astrea.app"),
            ("desktop", "deb" | "pacman", Some("Axiom")) => root.set_file_name("Astrea"),
            ("cli", "pkg", Some("axiom-cli")) => root.set_file_name("astrea-cli"),
            _ => {}
        }
    }
    ensure!(
        std::fs::symlink_metadata(&root)?.is_dir(),
        "Unexpected installation root"
    );
    let candidate_roots = [root];
    let cli_names: &[&str] = if cfg!(windows) {
        &["astrea.exe", "axiomcli.exe"]
    } else {
        &["astrea", "axiomcli"]
    };

    let mut installations = Vec::new();
    let mut seen_cli_paths = Vec::new();
    for root in candidate_roots {
        let relative_bin_dirs: &[&str] =
            match (previous.product.as_str(), cfg!(target_os = "macos")) {
                ("desktop", true) => &["Contents/Resources/bin"],
                ("desktop", false) => &["resources/bin"],
                ("cli", _) => &["current/bin", "bin"],
                _ => &[
                    "Contents/Resources/bin",
                    "resources/bin",
                    "current/bin",
                    "bin",
                ],
            };
        for rel in relative_bin_dirs {
            let bin_dir = root.join(rel);
            for bin_name in cli_names {
                let candidate_cli = bin_dir.join(bin_name);
                if !candidate_cli.is_file() {
                    continue;
                }
                if let Ok(discovered) = discover_at(&candidate_cli, None)
                    && discovered.product == previous.product
                    && discovered.format == previous.format
                    && discovered.root == root
                    && discovered.cli == candidate_cli
                    && std::fs::symlink_metadata(&candidate_cli).is_ok_and(|m| m.is_file())
                    && (previous.format == "sh" || candidate_cli.canonicalize()? == candidate_cli)
                    && !seen_cli_paths.contains(&discovered.cli)
                {
                    seen_cli_paths.push(discovered.cli.clone());
                    installations.push(discovered);
                }
            }
        }
    }

    ensure!(
        !installations.is_empty(),
        "Could not locate updated installation after update"
    );
    Ok(installations)
}

pub fn rediscover_after_install(previous: &Installation) -> anyhow::Result<Installation> {
    rediscover_candidates(previous)?
        .into_iter()
        .next()
        .context("Could not locate updated installation after update")
}

pub fn discover_at(executable: &Path, app_image: Option<&Path>) -> anyhow::Result<Installation> {
    let cli = executable.canonicalize()?;
    let resources = cli
        .parent()
        .and_then(Path::parent)
        .context("Unknown installation")?;
    let marker: Marker =
        serde_json::from_slice(&std::fs::read(resources.join("axiom-install.json"))?)?;
    ensure!(
        marker.schema_version == 1 && matches!(marker.product.as_str(), "desktop" | "cli"),
        "Unknown installation owner"
    );
    let supported = if cfg!(windows) {
        marker.format == "exe"
    } else if cfg!(target_os = "macos") {
        marker.format == "pkg"
    } else {
        match marker.product.as_str() {
            "desktop" => matches!(marker.format.as_str(), "AppImage" | "deb" | "pacman"),
            _ => marker.format == "sh",
        }
    };
    ensure!(
        supported && marker.versioned == (marker.product == "cli" && marker.format == "sh"),
        "Unsupported installation format"
    );
    let desktop = if marker.product == "desktop" {
        let root = resources.parent().context("Unknown Desktop installation")?;
        Some(if cfg!(target_os = "macos") {
            root.parent().context("Unknown app bundle")?.to_path_buf()
        } else if cfg!(windows) {
            resolve_preferred_path(root, "Astrea.exe", "Axiom.exe")
        } else {
            resolve_preferred_path(root, "astrea-desktop", "axiom-desktop")
        })
    } else {
        None
    };
    let image = if marker.format == "AppImage" {
        Some(
            app_image
                .context("Run this AppImage through its installed launcher")?
                .canonicalize()?,
        )
    } else {
        None
    };
    let root = if let Some(image) = &image {
        image.clone()
    } else if marker.product == "desktop" {
        if cfg!(target_os = "macos") {
            desktop.clone().context("Missing app bundle")?
        } else {
            resources
                .parent()
                .context("Missing installation root")?
                .to_path_buf()
        }
    } else if marker.versioned {
        resources
            .parent()
            .and_then(Path::parent)
            .context("Invalid versioned installation")?
            .to_path_buf()
    } else {
        resources.to_path_buf()
    };
    let cli = if marker.versioned {
        resolve_preferred_path(&root.join("current/bin"), "astrea", "axiomcli")
    } else if cfg!(windows) {
        resolve_preferred_path(&resources.join("bin"), "astrea.exe", "axiomcli.exe")
    } else {
        resolve_preferred_path(&resources.join("bin"), "astrea", "axiomcli")
    };
    Ok(Installation {
        product: marker.product,
        format: marker.format,
        root,
        cli,
        desktop,
        app_image: image,
    })
}

pub fn discover() -> anyhow::Result<Installation> {
    discover_at(
        &std::env::current_exe()?,
        std::env::var_os("APPIMAGE").as_deref().map(Path::new),
    )
}

/// NSIS and ShellLink need ordinary Windows paths, not canonical verbatim paths.
#[cfg(windows)]
pub fn nsis_directory(root: &Path) -> anyhow::Result<String> {
    use std::path::{Component, Prefix};
    ensure!(root.is_absolute(), "Installer destination must be absolute");
    ensure!(
        matches!(root.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..))),
        "Unsupported installer destination"
    );
    let value = root
        .to_str()
        .context("Installer destination is not Unicode")?;
    ensure!(
        !value.chars().any(|c| c.is_control() || c == '"'),
        "Invalid installer destination"
    );
    let value = if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(value).to_owned()
    };
    Ok(value.replace('/', r"\"))
}

fn cache_path_for_root(base_cache: &Path, root: &Path) -> PathBuf {
    let id = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
    base_cache.join("axiom").join("updates").join(&id[..24])
}

/// Deterministic sibling installation roots that represent the same install
/// across the Axiom <-> Astrea rename, without probing unrelated directories.
#[must_use]
pub fn equivalent_roots(installation: &Installation) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    push_unique_path(&mut roots, installation.root.clone());

    let Some(parent) = installation.root.parent() else {
        return roots;
    };
    let Some(leaf) = installation.root.file_name().and_then(|n| n.to_str()) else {
        return roots;
    };

    let mut parents = vec![parent.to_path_buf()];
    if let Ok(canonical_parent) = std::fs::canonicalize(parent)
        && canonical_parent != parent
    {
        parents.push(canonical_parent);
    }

    for candidate_parent in parents {
        match (installation.product.as_str(), installation.format.as_str()) {
            ("desktop", "pkg") => match leaf {
                "Axiom.app" => push_unique_path(&mut roots, candidate_parent.join("Astrea.app")),
                "Astrea.app" => push_unique_path(&mut roots, candidate_parent.join("Axiom.app")),
                _ => {}
            },
            ("desktop", "deb" | "pacman") => match leaf {
                "Axiom" => push_unique_path(&mut roots, candidate_parent.join("Astrea")),
                "Astrea" => push_unique_path(&mut roots, candidate_parent.join("Axiom")),
                _ => {}
            },
            ("desktop", "AppImage") if candidate_parent.ends_with(".local/share/axiom-desktop") => {
                match leaf {
                    "Axiom.AppImage" => {
                        push_unique_path(&mut roots, candidate_parent.join("Astrea.AppImage"));
                    }
                    "Astrea.AppImage" => {
                        push_unique_path(&mut roots, candidate_parent.join("Axiom.AppImage"));
                    }
                    _ => {}
                }
            }
            ("cli", "pkg") => match leaf {
                "axiom-cli" => push_unique_path(&mut roots, candidate_parent.join("astrea-cli")),
                "astrea-cli" => push_unique_path(&mut roots, candidate_parent.join("axiom-cli")),
                _ => {}
            },
            _ => {}
        }
    }
    roots
}

/// Returns the active cache directory first, followed by any existing update
/// cache directories belonging to deterministic Axiom <-> Astrea renamed
/// sibling roots (even after the old bundle/prefix has been removed).
pub fn equivalent_caches(installation: &Installation) -> anyhow::Result<Vec<PathBuf>> {
    let base = directories::BaseDirs::new().context("No user cache directory")?;
    let primary = cache(installation)?;
    let mut caches = vec![primary];
    for root in equivalent_roots(installation) {
        let candidate = cache_path_for_root(base.cache_dir(), &root);
        if candidate.is_dir() && !caches.contains(&candidate) {
            caches.push(candidate);
        }
    }
    Ok(caches)
}

pub fn cache(installation: &Installation) -> anyhow::Result<PathBuf> {
    let base = directories::BaseDirs::new().context("No user cache directory")?;
    let directory = cache_path_for_root(base.cache_dir(), &installation.root);
    std::fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(directory)
}

pub fn lock(installation: &Installation) -> anyhow::Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(cache(installation)?.join("installation.lock"))?)
}

/// All installed CLI/ACP/proxy processes hold a shared lease. The installer
/// requires an exclusive lease after every old process has stopped.
pub fn lease() -> anyhow::Result<Option<File>> {
    let executable = std::env::current_exe()?;
    let executable = executable.canonicalize()?;
    let resources = executable
        .parent()
        .and_then(Path::parent)
        .context("Unknown executable directory")?;
    if !resources.join("axiom-install.json").try_exists()? {
        return Ok(None);
    }
    let installation = discover()?;
    let file = lock(&installation)?;
    fs2::FileExt::try_lock_shared(&file)
        .context("An AstreaAI update is installing; retry when it finishes")?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn nsis_paths_preserve_unicode_and_spaces_without_verbatim_namespaces() {
        for (input, expected) in [
            (
                r"\\?\C:\Users\équipe\Axiom Chat",
                r"C:\Users\équipe\Axiom Chat",
            ),
            (r"\\?\UNC\server\share\Axiom", r"\\server\share\Axiom"),
            (
                r"C:/Users/Test/Programs/Axiom",
                r"C:\Users\Test\Programs\Axiom",
            ),
        ] {
            assert_eq!(nsis_directory(Path::new(input)).unwrap(), expected);
        }
        for input in ["relative", "C:Axiom", r"\\.\device", "C:\\Axiom\" /S"] {
            assert!(nsis_directory(Path::new(input)).is_err());
        }
    }
    #[test]
    fn installed_cli_and_proxy_share_the_owner_and_exclusive_lease() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let versioned = cfg!(target_os = "linux");
        let payload = if versioned {
            root.join("versions/0.1.0")
        } else {
            root.clone()
        };
        std::fs::create_dir_all(payload.join("bin")).unwrap();
        let extension = if cfg!(windows) { ".exe" } else { "" };
        let cli = payload.join(format!("bin/axiomcli{extension}"));
        let proxy = payload.join(format!("bin/axiom-proxy{extension}"));
        std::fs::write(&cli, b"cli").unwrap();
        std::fs::write(&proxy, b"proxy").unwrap();
        let format = if cfg!(windows) {
            "exe"
        } else if cfg!(target_os = "macos") {
            "pkg"
        } else {
            "sh"
        };
        let marker = Marker {
            schema_version: 1,
            product: "cli".into(),
            format: format.into(),
            versioned,
        };
        std::fs::write(
            payload.join("axiom-install.json"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let installation = discover_at(&cli, None).unwrap();
        assert_eq!(installation.root, root);
        assert_eq!(installation, discover_at(&proxy, None).unwrap());
        let a = lock(&installation).unwrap();
        let b = lock(&installation).unwrap();
        fs2::FileExt::try_lock_shared(&a).unwrap();
        assert!(fs2::FileExt::try_lock_exclusive(&b).is_err());
        drop(a);
        fs2::FileExt::try_lock_exclusive(&b).unwrap();
        let c = lock(&installation).unwrap();
        assert!(fs2::FileExt::try_lock_shared(&c).is_err());
        drop(b);
        drop(c);
        std::fs::remove_dir_all(cache(&installation).unwrap()).unwrap();
    }
    #[test]
    fn unknown_or_wrong_platform_marker_is_rejected() {
        let fixture = tempfile::tempdir().unwrap();
        std::fs::create_dir(fixture.path().join("bin")).unwrap();
        let executable = fixture.path().join("bin/axiomcli");
        std::fs::write(&executable, b"cli").unwrap();
        assert!(discover_at(&executable, None).is_err());
        std::fs::write(
            fixture.path().join("axiom-install.json"),
            br#"{"schemaVersion":1,"product":"cli","format":"zip","versioned":false}"#,
        )
        .unwrap();
        assert!(discover_at(&executable, None).is_err());
    }
}
