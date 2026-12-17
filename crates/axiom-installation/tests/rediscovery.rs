use axiom_installation::{discover_at, rediscover_after_install, rediscover_target};
use std::fs;
use std::path::Path;

fn write_marker(resources: &Path, product: &str, format: &str, versioned: bool) {
    fs::create_dir_all(resources).unwrap();
    let json = serde_json::json!({
        "schemaVersion": 1,
        "product": product,
        "format": format,
        "versioned": versioned,
    });
    fs::write(resources.join("axiom-install.json"), json.to_string()).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn rediscover_after_install_handles_macos_desktop_and_cli_renames() {
    let temp = tempfile::tempdir().unwrap();
    let applications = temp.path().join("Applications");

    let old_app = applications.join("Axiom.app");
    let old_resources = old_app.join("Contents/Resources");
    fs::create_dir_all(old_resources.join("bin")).unwrap();
    write_marker(&old_resources, "desktop", "pkg", false);
    let old_cli = old_resources.join("bin/axiomcli");
    fs::write(&old_cli, "#!/bin/sh\n").unwrap();
    let previous = discover_at(&old_cli, None).unwrap();

    // Unchanged in-place Stage 1 update still finds Axiom.app.
    assert_eq!(
        rediscover_after_install(&previous).unwrap().root,
        previous.root
    );

    // Stage 2 rename: Astrea.app installed, Axiom.app removed.
    let new_app = applications.join("Astrea.app");
    let new_resources = new_app.join("Contents/Resources");
    fs::create_dir_all(new_resources.join("bin")).unwrap();
    write_marker(&new_resources, "desktop", "pkg", false);
    let new_cli = new_resources.join("bin/astrea");
    fs::write(&new_cli, "#!/bin/sh\n").unwrap();

    // Only a known brand transition may probe the sibling.
    assert_eq!(
        rediscover_after_install(&previous).unwrap().root,
        previous.root
    );
    let candidates = rediscover_target(&previous, true).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].root, fs::canonicalize(&new_app).unwrap());
    assert_eq!(candidates[0].cli, fs::canonicalize(&new_cli).unwrap());
    assert_eq!(
        candidates[0].desktop,
        Some(fs::canonicalize(&new_app).unwrap())
    );

    // Remove old Axiom.app and ensure rediscover_after_install succeeds cleanly.
    fs::remove_dir_all(&old_app).unwrap();
    let rediscovered = rediscover_target(&previous, true).unwrap().remove(0);
    assert_eq!(rediscovered.root, fs::canonicalize(&new_app).unwrap());
    assert_eq!(rediscovered.cli, fs::canonicalize(&new_cli).unwrap());

    // Standalone CLI rename: axiom-cli -> astrea-cli with axiomcli -> astrea.
    let lib = temp.path().join("usr/local/lib");
    let old_cli_root = lib.join("axiom-cli");
    fs::create_dir_all(old_cli_root.join("bin")).unwrap();
    write_marker(&old_cli_root, "cli", "pkg", false);
    let old_standalone = old_cli_root.join("bin/axiomcli");
    fs::write(&old_standalone, "#!/bin/sh\n").unwrap();
    let prev_cli = discover_at(&old_standalone, None).unwrap();

    fs::remove_dir_all(&old_cli_root).unwrap();
    let new_cli_root = lib.join("astrea-cli");
    fs::create_dir_all(new_cli_root.join("bin")).unwrap();
    write_marker(&new_cli_root, "cli", "pkg", false);
    let new_standalone = new_cli_root.join("bin/astrea");
    fs::write(&new_standalone, "#!/bin/sh\n").unwrap();
    let rediscovered_cli = rediscover_target(&prev_cli, true).unwrap().remove(0);
    assert_eq!(
        rediscovered_cli.root,
        fs::canonicalize(&new_cli_root).unwrap()
    );
    assert_eq!(
        rediscovered_cli.cli,
        fs::canonicalize(&new_standalone).unwrap()
    );

    // equivalent_caches retains old Axiom.app cache even after Axiom.app is deleted.
    let old_cache = axiom_installation::cache(&previous).unwrap();
    let astrea_caches = axiom_installation::equivalent_caches(&rediscovered).unwrap();
    assert_eq!(astrea_caches.len(), 2);
    assert_eq!(
        astrea_caches[0],
        axiom_installation::cache(&rediscovered).unwrap()
    );
    assert!(astrea_caches.contains(&old_cache));
    fs::remove_dir_all(&old_cache).unwrap();
    fs::remove_dir_all(axiom_installation::cache(&rediscovered).unwrap()).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn rediscover_after_install_handles_linux_desktop_and_appimage_renames() {
    let temp = tempfile::tempdir().unwrap();
    let opt = temp.path().join("opt");

    let old_dir = opt.join("Axiom");
    let old_res = old_dir.join("resources");
    fs::create_dir_all(old_res.join("bin")).unwrap();
    write_marker(&old_res, "desktop", "deb", false);
    fs::write(old_dir.join("axiom-desktop"), "").unwrap();
    let old_cli = old_res.join("bin/axiomcli");
    fs::write(&old_cli, "").unwrap();
    let previous = discover_at(&old_cli, None).unwrap();

    fs::remove_dir_all(&old_dir).unwrap();
    let new_dir = opt.join("Astrea");
    let new_res = new_dir.join("resources");
    fs::create_dir_all(new_res.join("bin")).unwrap();
    write_marker(&new_res, "desktop", "deb", false);
    let new_desktop = new_dir.join("astrea-desktop");
    fs::write(&new_desktop, "").unwrap();
    let new_cli = new_res.join("bin/astrea");
    fs::write(&new_cli, "").unwrap();

    let rediscovered = rediscover_target(&previous, true).unwrap().remove(0);
    assert_eq!(rediscovered.root, fs::canonicalize(&new_dir).unwrap());
    assert_eq!(
        rediscovered.desktop,
        Some(fs::canonicalize(&new_desktop).unwrap())
    );
    assert_eq!(rediscovered.cli, fs::canonicalize(&new_cli).unwrap());
}

#[cfg(windows)]
#[test]
fn rediscover_after_install_handles_windows_executable_rename() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Axiom");
    let res = root.join("resources");
    fs::create_dir_all(res.join("bin")).unwrap();
    write_marker(&res, "desktop", "exe", false);
    fs::write(root.join("Axiom.exe"), "").unwrap();
    let old_cli = res.join("bin/axiomcli.exe");
    fs::write(&old_cli, "").unwrap();
    let previous = discover_at(&old_cli, None).unwrap();

    fs::remove_file(root.join("Axiom.exe")).unwrap();
    fs::remove_file(&old_cli).unwrap();
    let new_exe = root.join("Astrea.exe");
    let new_cli = res.join("bin/astrea.exe");
    fs::write(&new_exe, "").unwrap();
    fs::write(&new_cli, "").unwrap();

    let rediscovered = rediscover_after_install(&previous).unwrap();
    assert_eq!(
        rediscovered.desktop,
        Some(fs::canonicalize(&new_exe).unwrap())
    );
    assert_eq!(rediscovered.cli, fs::canonicalize(&new_cli).unwrap());
}

#[test]
fn portable_image_never_discovers_an_adjacent_executable() {
    let temp = tempfile::tempdir().unwrap();
    let image = temp.path().join("portable.AppImage");
    let other = temp.path().join("Astrea.AppImage");
    fs::write(&image, "original").unwrap();
    fs::write(other, "unrelated").unwrap();
    let owner = axiom_installation::Installation {
        product: "desktop".into(),
        format: "AppImage".into(),
        cli: "mounted/bin/axiomcli".into(),
        root: image.clone(),
        app_image: Some(image.clone()),
        desktop: None,
    };
    assert_eq!(
        rediscover_target(&owner, true).unwrap(),
        std::slice::from_ref(&owner)
    );
    fs::remove_file(image).unwrap();
    assert!(rediscover_after_install(&owner).is_err());
}
