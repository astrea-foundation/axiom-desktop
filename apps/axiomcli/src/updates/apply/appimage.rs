//! The explicit installer owns this exact layout. A portable image is always
//! replaced at the path it was launched from, regardless of its basename.
use anyhow::{Context as _, ensure};
use std::{
    fs,
    io::Write as _,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
};

fn launcher(image: &str, cli: bool) -> String {
    let flag = if cli { " --axiom-cli" } else { "" };
    format!("#!/bin/sh\nexec \"$HOME/.local/share/axiom-desktop/{image}\"{flag} \"$@\"\n")
}

fn replace(path: &Path, content: &[u8], mode: u32) -> anyhow::Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing launcher directory")?)?;
    temp.write_all(content)?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn vacant(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

pub(super) fn update(
    home: &Path,
    image: &Path,
    artifact: &Path,
    astrea: bool,
) -> anyhow::Result<PathBuf> {
    ensure!(
        fs::symlink_metadata(image)?.is_file(),
        "Invalid AppImage destination"
    );
    let dir = image.parent().context("Missing AppImage directory")?;
    let staged = tempfile::NamedTempFile::new_in(dir)?;
    fs::copy(artifact, staged.path())?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    if !astrea || image != home.join(".local/share/axiom-desktop/Axiom.AppImage") {
        staged.persist(image)?;
        if astrea && image == home.join(".local/share/axiom-desktop/Astrea.AppImage") {
            let _ = refresh_managed_astrea_entry(home, dir, image);
        }
        return Ok(image.to_owned());
    }
    let bin = home.join(".local/bin");
    let desktop = home.join(".local/share/applications/stream.axiom.desktop.desktop");
    let target = dir.join("Astrea.AppImage");
    for directory in [
        dir,
        &bin,
        desktop.parent().context("Missing desktop directory")?,
    ] {
        ensure!(
            directory.canonicalize()? == directory,
            "Unexpected managed installation symlink"
        );
    }
    let commands = [
        ("axiomcli", "astrea", true),
        ("axiom-desktop", "astrea-desktop", false),
    ];
    // Only the installed launchers and their exact links establish ownership.
    for (old, new, cli) in commands {
        let path = dir.join(old);
        ensure!(
            fs::symlink_metadata(&path)?.is_file()
                && fs::read_to_string(&path)? == launcher("Axiom.AppImage", cli)
                && fs::read_link(bin.join(old))? == path,
            "Unrecognized managed AppImage launcher"
        );
        ensure!(
            vacant(&dir.join(new)) && vacant(&bin.join(new)),
            "Another installation owns {new}"
        );
    }
    ensure!(
        fs::symlink_metadata(&desktop)?.is_file(),
        "Unexpected desktop entry"
    );
    let original = fs::read_to_string(&desktop)?;
    let escaped = image
        .to_str()
        .context("Invalid AppImage path")?
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    ensure!(
        original
            .lines()
            .any(|line| line == format!("Exec=\"{escaped}\" %U"))
            && original
                .lines()
                .any(|line| line == "Icon=stream.axiom.desktop"),
        "Unrelated desktop entry"
    );
    let updated = original
        .replace("Axiom.AppImage", "Astrea.AppImage")
        .replace("Name=Axiom\n", "Name=AstreaAI\n")
        .replace("StartupWMClass=Axiom", "StartupWMClass=AstreaAI");
    staged.persist_noclobber(&target)?;
    let mut created = Vec::new();
    let result = (|| -> anyhow::Result<()> {
        for (old, new, cli) in commands {
            let path = dir.join(new);
            let mut file = fs::File::create_new(&path)?;
            created.push(path.clone());
            let command = launcher("Astrea.AppImage", cli);
            file.write_all(command.as_bytes())?;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
            file.sync_all()?;
            symlink(&path, bin.join(new))?;
            created.push(bin.join(new));
            replace(&dir.join(old), command.as_bytes(), 0o755)?;
        }
        if vacant(&dir.join("astreaai")) && vacant(&bin.join("astreaai")) {
            let path = dir.join("astreaai");
            let mut file = fs::File::create_new(&path)?;
            created.push(path.clone());
            let command = launcher("Astrea.AppImage", true);
            file.write_all(command.as_bytes())?;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
            file.sync_all()?;
            symlink(&path, bin.join("astreaai"))?;
            created.push(bin.join("astreaai"));
        }
        replace(&desktop, updated.as_bytes(), 0o644)?;
        fs::remove_file(image)?;
        Ok(())
    })();
    if let Err(error) = result {
        for (old, _, cli) in commands {
            replace(
                &dir.join(old),
                launcher("Axiom.AppImage", cli).as_bytes(),
                0o755,
            )?;
        }
        replace(&desktop, original.as_bytes(), 0o644)?;
        for path in created {
            fs::remove_file(path)?;
        }
        fs::remove_file(target)?;
        return Err(error);
    }
    Ok(target)
}

fn refresh_managed_astrea_entry(home: &Path, dir: &Path, image: &Path) -> anyhow::Result<()> {
    let bin = home.join(".local/bin");
    let desktop = home.join(".local/share/applications/stream.axiom.desktop.desktop");
    if let Ok(original) = fs::read_to_string(&desktop) {
        let escaped = image
            .to_str()
            .context("Invalid AppImage path")?
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('`', "\\`")
            .replace('$', "\\$")
            .replace('%', "%%");
        if fs::symlink_metadata(&desktop)?.is_file()
            && original
                .lines()
                .any(|line| line == format!("Exec=\"{escaped}\" %U"))
            && original
                .lines()
                .any(|line| line == "Icon=stream.axiom.desktop")
        {
            let updated = original
                .replace("Name=Astrea\n", "Name=AstreaAI\n")
                .replace("StartupWMClass=Astrea\n", "StartupWMClass=AstreaAI\n");
            if updated != original {
                replace(&desktop, updated.as_bytes(), 0o644)?;
            }
        }
    }
    if dir.canonicalize()? == dir
        && bin.canonicalize()? == bin
        && vacant(&dir.join("astreaai"))
        && vacant(&bin.join("astreaai"))
    {
        let path = dir.join("astreaai");
        let mut file = fs::File::create_new(&path)?;
        let command = launcher("Astrea.AppImage", true);
        file.write_all(command.as_bytes())?;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
        file.sync_all()?;
        symlink(&path, bin.join("astreaai"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_upgrade_migrates_owned_launchers_only() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let dir = home.join(".local/share/axiom-desktop");
        let bin = home.join(".local/bin");
        let desktop = home.join(".local/share/applications/stream.axiom.desktop.desktop");
        fs::create_dir_all(&dir)?;
        fs::create_dir_all(&bin)?;
        fs::create_dir_all(desktop.parent().unwrap())?;
        let legacy = dir.join("Axiom.AppImage");
        let artifact = home.join("signed.AppImage");
        fs::write(&artifact, b"updated")?;
        fs::write(&legacy, b"old")?;
        for (old, cli) in [("axiomcli", true), ("axiom-desktop", false)] {
            fs::write(dir.join(old), launcher("Axiom.AppImage", cli))?;
            symlink(dir.join(old), bin.join(old))?;
        }
        fs::write(
            &desktop,
            format!(
                "Name=Axiom\nExec=\"{}\" %U\nIcon=stream.axiom.desktop\nStartupWMClass=Axiom\n",
                legacy.display()
            ),
        )?;
        fs::write(bin.join("astrea"), "other")?;
        assert!(update(&home, &legacy, &artifact, true).is_err());
        assert_eq!(fs::read(&legacy)?, b"old");
        assert_eq!(fs::read(bin.join("astrea"))?, b"other");
        fs::remove_file(bin.join("astrea"))?;
        let new = update(&home, &legacy, &artifact, true)?;
        assert_eq!(new, dir.join("Astrea.AppImage"));
        assert!(!legacy.exists());
        for name in [
            "astreaai",
            "astrea",
            "axiomcli",
            "astrea-desktop",
            "axiom-desktop",
        ] {
            assert!(fs::read_to_string(bin.join(name))?.contains("Astrea.AppImage"));
        }
        assert!(fs::read_to_string(&desktop)?.contains("Name=AstreaAI\n"));
        assert!(fs::read_to_string(&desktop)?.contains("StartupWMClass=AstreaAI"));
        let portable = home.join("Axiom.AppImage");
        fs::write(&portable, b"old")?;
        fs::write(home.join("Astrea.AppImage"), b"other")?;
        assert_eq!(update(&home, &portable, &artifact, true)?, portable);
        assert_eq!(fs::read(portable)?, b"updated");
        assert_eq!(fs::read(home.join("Astrea.AppImage"))?, b"other");
        Ok(())
    }
}
