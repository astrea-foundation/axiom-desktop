use super::*;

fn isolated_plan(root: &Path) -> ResetPlan {
    let paths = AxiomPaths::from_roots(root.join("config/axiom"), root.join("data/axiom"));
    ResetPlan {
        marked: HashMap::new(),
        directories: BTreeSet::from([
            paths.config_root().to_owned(),
            paths.data_root().to_owned(),
            root.join("electron/Axiom"),
            root.join("cache/axiom"),
        ]),
        paths,
        profile: Profile::System,
    }
}

#[test]
fn deletes_all_accounts_corrupt_config_identity_and_browser_storage_without_loading_them() {
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    for relative in [
        "config/axiom/config.toml",
        "config/axiom/desktop/config.toml",
        "config/axiom/cli/config.toml",
        "data/axiom/accounts/one/desktop/state.sqlite3",
        "data/axiom/accounts/one/desktop/state.sqlite3-wal",
        "data/axiom/accounts/two/cli/state.sqlite3",
        "data/axiom/accounts/two/desktop/chat/thread/attachment.png",
        "data/axiom/shared/identity/client-id",
        "data/axiom/shared/trust-policy.json",
        "electron/Axiom/Local Storage/leveldb/000001.log",
        "electron/Axiom/Network/Cookies",
        "cache/axiom/updates/pending/job.json",
    ] {
        let path = root.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "invalid old data, deliberately not parseable").unwrap();
    }
    let external = root.path().join("my-project.txt");
    fs::write(&external, "keep user files").unwrap();
    let other_app = root.path().join("electron/OtherApp");
    fs::create_dir_all(&other_app).unwrap();
    plan.erase(|| Ok(())).unwrap();
    assert!(plan.directories.iter().all(|path| !path.exists()));
    assert_eq!(fs::read_to_string(external).unwrap(), "keep user files");
    assert!(other_app.exists());
    plan.erase(|| Ok(())).unwrap(); // A missing/already-reset installation is safe.
}

#[test]
fn credential_failure_preserves_files_for_retry() {
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    fs::create_dir_all(plan.paths.data_root()).unwrap();
    let database = plan.paths.data_root().join("state.sqlite3");
    fs::write(&database, "saved chat").unwrap();
    assert!(plan.erase(|| anyhow::bail!("vault locked")).is_err());
    assert_eq!(fs::read_to_string(database).unwrap(), "saved chat");
}

#[cfg(unix)]
#[test]
fn filesystem_failure_reports_an_incomplete_reset_after_credential_cleanup() {
    use std::{cell::Cell, os::unix::fs::PermissionsExt as _};
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    let protected = plan.paths.config_root();
    fs::create_dir_all(protected).unwrap();
    fs::write(protected.join("config.toml"), "saved settings").unwrap();
    fs::set_permissions(protected, fs::Permissions::from_mode(0o500)).unwrap();
    let credentials_cleared = Cell::new(false);
    let result = plan.erase(|| {
        credentials_cleared.set(true);
        Ok(())
    });
    // Restore access even when an assertion fails, so the fixture is removable.
    fs::set_permissions(protected, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(credentials_cleared.get());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Some local data may remain")
    );
    assert!(protected.join("config.toml").exists());
}

#[test]
fn live_native_frontends_exclude_reset_and_reset_excludes_startup() {
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    let cli = runtime_lease(&plan.paths).unwrap();
    let proxy = runtime_lease(&plan.paths).unwrap();
    assert!(maintenance_lease(&plan.paths).is_err());
    assert!(
        plan.erase(|| panic!("must fail before touching credentials"))
            .is_err()
    );
    drop(cli);
    assert!(reset_lease(&plan.paths).is_err());
    drop(proxy);
    let reset = reset_lease(&plan.paths).unwrap();
    assert!(runtime_lease(&plan.paths).is_err());
    drop(reset);
    let maintenance = maintenance_lease(&plan.paths).unwrap();
    assert!(runtime_lease(&plan.paths).is_err());
    assert!(reset_lease(&plan.paths).is_err());
    drop(maintenance);
    plan.erase(|| Ok(())).unwrap();
}

#[cfg(unix)]
#[test]
fn root_and_nested_symlinks_are_removed_without_following_them() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    fs::create_dir_all(plan.paths.config_root().parent().unwrap()).unwrap();
    symlink(&outside, plan.paths.config_root()).unwrap();
    fs::create_dir_all(plan.paths.data_root()).unwrap();
    symlink(&outside, plan.paths.data_root().join("external-workspace")).unwrap();
    plan.erase(|| Ok(())).unwrap();
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "keep"
    );
    assert!(fs::symlink_metadata(plan.paths.config_root()).is_err());
}

#[test]
fn confirmation_is_required_before_platform_or_credential_access() {
    let error = command(&Arguments {
        confirm: false,
        profile: Profile::System,
        profile_name: None,
        desktop_user_data: None,
        restart_executable: None,
        restart_arg: vec![],
    })
    .unwrap_err();
    assert!(error.to_string().contains("without --confirm"));
}

#[test]
fn arbitrary_desktop_deletion_paths_are_rejected_before_any_mutation() {
    let root = tempfile::tempdir().unwrap();
    assert!(ResetPlan::discover(Profile::System, None, Some(root.path())).is_err());
}

#[cfg(not(windows))]
#[test]
fn vault_cleanup_erases_old_logins_and_orphaned_mcp_secrets_only_in_axiom_services() {
    use keyring_core::api::CredentialStoreApi as _;
    let store = keyring_core::mock::Store::new().unwrap();
    let login = store
        .build(auth::KEYRING_SERVICE, "old-native-session", None)
        .unwrap();
    let mcp = store
        .build(desktop_mcp::KEYRING_SERVICE, "orphaned:server:old-id", None)
        .unwrap();
    let storage = store
        .build(local_storage::KEYRING_SERVICE, "profile:database", None)
        .unwrap();
    let other = store.build("other-app", "saved-account", None).unwrap();
    for entry in [&login, &mcp, &storage, &other] {
        entry.set_password("synthetic secret").unwrap();
    }
    erase_matching_credentials(|spec| store.search(spec), |_, _| Ok(true)).unwrap();
    assert!(matches!(
        login.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
    assert!(matches!(
        mcp.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
    assert_eq!(other.get_password().unwrap(), "synthetic secret");
    assert!(matches!(
        storage.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
}

#[cfg(not(windows))]
#[test]
fn system_reset_only_removes_storage_keys_for_the_canonical_root_being_erased() {
    use keyring_core::api::CredentialStoreApi as _;
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    fs::create_dir_all(plan.paths.data_root()).unwrap();
    let scope = storage_credential_scope(&plan.paths).unwrap();
    assert_eq!(
        scope,
        local_storage::scope_prefix(&plan.paths.data_root().canonicalize().unwrap())
    );
    let other_scope = local_storage::scope_prefix(
        &root
            .path()
            .canonicalize()
            .unwrap()
            .join("staging/data/axiom"),
    );
    let store = keyring_core::mock::Store::new().unwrap();
    let selected = store
        .build(
            local_storage::KEYRING_SERVICE,
            &format!("{scope}database-one"),
            None,
        )
        .unwrap();
    let other = store
        .build(
            local_storage::KEYRING_SERVICE,
            &format!("{other_scope}database-two"),
            None,
        )
        .unwrap();
    let login = store
        .build(auth::KEYRING_SERVICE, "legacy-login", None)
        .unwrap();
    for entry in [&selected, &other, &login] {
        entry.set_password("synthetic key").unwrap();
    }
    erase_matching_credentials(
        |spec| store.search(spec),
        |service, entry| {
            if service == local_storage::KEYRING_SERVICE {
                storage_credential_matches(entry, &scope)
            } else {
                Ok(true)
            }
        },
    )
    .unwrap();
    assert!(matches!(
        selected.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
    assert!(matches!(
        login.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
    assert_eq!(other.get_password().unwrap(), "synthetic key");
}

#[cfg(target_os = "macos")]
#[test]
fn reset_only_removes_combined_keychain_items_for_the_profile_being_erased() {
    use keyring_core::api::CredentialStoreApi as _;
    let root = tempfile::tempdir().unwrap();
    let plan = isolated_plan(root.path());
    fs::create_dir_all(plan.paths.data_root()).unwrap();
    let scope = storage_credential_scope(&plan.paths).unwrap();
    let store = keyring_core::mock::Store::new().unwrap();
    let selected = store
        .build(
            crate::native_secrets::KEYRING_SERVICE,
            &format!("{scope}native-secrets-v1"),
            None,
        )
        .unwrap();
    let other = store
        .build(
            crate::native_secrets::KEYRING_SERVICE,
            "other-profile:native-secrets-v1",
            None,
        )
        .unwrap();
    selected.set_password("selected-profile-keys").unwrap();
    other.set_password("keep-other-profile-keys").unwrap();
    erase_matching_credentials(
        |spec| store.search(spec),
        |service, entry| {
            if service == crate::native_secrets::KEYRING_SERVICE {
                storage_credential_matches(entry, &scope)
            } else {
                Ok(false)
            }
        },
    )
    .unwrap();
    assert!(matches!(
        selected.get_password(),
        Err(keyring_core::Error::NoEntry)
    ));
    assert_eq!(other.get_password().unwrap(), "keep-other-profile-keys");
}

#[cfg(windows)]
#[test]
fn windows_search_anchors_the_full_axiom_service_name() {
    assert_eq!(
        credential_search(auth::KEYRING_SERVICE)["pattern"],
        r"\.stream\.axiom\.axiomcli$"
    );
    assert_eq!(
        credential_search(desktop_mcp::KEYRING_SERVICE)["pattern"],
        r"\.stream\.axiom\.desktop\.mcp$"
    );
    assert_eq!(
        credential_search(local_storage::KEYRING_SERVICE)["pattern"],
        r"\.stream\.axiom\.local-storage$"
    );
}

#[cfg(debug_assertions)]
#[test]
fn named_development_reset_targets_only_the_selected_profile() {
    let base = BaseDirs::new().unwrap();
    for (profile, directory, name) in [
        (Profile::Staging, ".axiom-staging", "Axiom Staging"),
        (Profile::Local, ".axiom-local", "Axiom Local"),
    ] {
        let user_data = base.config_dir().join(format!("{name} reset-test"));
        let plan = ResetPlan::discover(profile, Some("reset-test"), Some(&user_data)).unwrap();
        let root = base.home_dir().join(directory).join("profiles/reset-test");
        assert_eq!(plan.paths.config_root(), root.join("config/axiom"));
        assert_eq!(plan.paths.data_root(), root.join("data/axiom"));
        assert!(plan.directories.contains(&user_data));
        assert!(!plan.directories.contains(&base.config_dir().join(name)));
        assert!(!plan.directories.contains(&base.config_dir().join("Axiom")));
    }
}

#[test]
fn production_reset_never_matches_named_or_default_staging_logins() {
    let system = ResetPlan::discover(Profile::System, None, None).unwrap();
    let (production, _) = credential_scopes(&system).unwrap();
    assert_eq!(production.len(), 2);
    for name in [None, Some("independent")] {
        let staging = ResetPlan::discover(Profile::Staging, name, None).unwrap();
        let (logins, _) = credential_scopes(&staging).unwrap();
        assert_eq!(logins.len(), 2);
        assert!(logins.is_disjoint(&production));
        for host in [
            "https://api-staging.axiom.stream",
            "https://api-staging.ai.astrea.systems",
        ] {
            let api = url::Url::parse(host).unwrap();
            let (account, _) =
                auth::DeploymentScope::Staging.credential(&api, &staging.paths.identity_path());
            assert!(logins.contains(&account));
            assert!(!production.contains(&account));
        }
    }
}

#[test]
fn invalid_profile_names_fail_before_any_mutation() {
    for name in ["", "../Axiom", "UPPER", "with spaces", "-leading", "a/b"] {
        assert!(ResetPlan::discover(Profile::Local, Some(name), None).is_err());
    }
    assert!(ResetPlan::discover(Profile::System, Some("other"), None).is_err());
}

#[test]
fn system_profile_accepts_pinned_desktop_user_data_only() {
    let base = BaseDirs::new().unwrap();
    for folder in ["Axiom", "axiom-desktop"] {
        let user_data = base.config_dir().join(folder);
        let plan = ResetPlan::discover(Profile::System, None, Some(&user_data)).unwrap();
        assert!(plan.directories.contains(&user_data));
        assert!(plan.directories.contains(&base.cache_dir().join(folder)));
        for non_system in [Profile::Staging, Profile::Local] {
            assert!(
                ResetPlan::discover(non_system, None, Some(&user_data)).is_err(),
                "{folder} must not be accepted as a non-system profile directory"
            );
        }
    }
}

#[test]
fn reset_preserves_unrelated_astrea_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Astrea");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("sentinel"), "unrelated").unwrap();
    let mut plan = isolated_plan(temp.path());
    include_marked_desktop(&mut plan.marked, root.clone()).unwrap();
    assert!(plan.marked.is_empty());
    plan.erase(|| Ok(())).unwrap();
    assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"unrelated");
    fs::write(root.join(".stream.axiom.desktop"), "stream.axiom.desktop").unwrap();
    include_marked_desktop(&mut plan.marked, root.clone()).unwrap();
    assert!(plan.marked.contains_key(&root));
    plan.erase(|| Ok(())).unwrap();
    assert!(!root.exists());
}

#[test]
fn reset_rechecks_marker_and_directory_identity_after_credential_erasure() {
    for replacement in ["unmarked", "copied marker", "marker removed"] {
        let temp = tempfile::tempdir().unwrap();
        let mut plan = isolated_plan(temp.path());
        let root = temp.path().join("Astrea");
        let marker = root.join(".stream.axiom.desktop");
        fs::create_dir(&root).unwrap();
        fs::write(&marker, "stream.axiom.desktop").unwrap();
        include_marked_desktop(&mut plan.marked, root.clone()).unwrap();
        let error = plan
            .erase(|| {
                if replacement == "marker removed" {
                    fs::remove_file(&marker)?;
                } else {
                    fs::rename(&root, temp.path().join("original"))?;
                    fs::create_dir(&root)?;
                    if replacement == "copied marker" {
                        fs::write(&marker, "stream.axiom.desktop")?;
                    }
                }
                fs::write(root.join("sentinel"), "preserve")?;
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains("ownership changed"));
        assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"preserve");
    }
}
