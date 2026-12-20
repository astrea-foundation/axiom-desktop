use std::process::Command;

#[test]
fn exec_uses_the_shared_runtime_and_persists_a_terminal_turn() {
    let workspace = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("isolated state");
    let binary = env!("CARGO_BIN_EXE_axiomcli");
    let configure = |command: &mut Command| {
        command
            .env("AXIOMCLI_TEST_RUNNER", "echo")
            .env("XDG_CONFIG_HOME", state.path().join("config"))
            .env("XDG_DATA_HOME", state.path().join("data"))
            .current_dir(workspace.path());
    };

    let mut exec = Command::new(binary);
    configure(&mut exec);
    let output = exec
        .args(["exec", "persist this turn"])
        .output()
        .expect("headless exec");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("AxiomCLI received: persist this turn")
    );

    let mut list = Command::new(binary);
    configure(&mut list);
    let output = list
        .args(["sessions", "list", "--all"])
        .output()
        .expect("list sessions");
    assert!(output.status.success());
    let listing = String::from_utf8(output.stdout).expect("listing");
    let id = listing.split_whitespace().next().expect("session ID");

    let mut show = Command::new(binary);
    configure(&mut show);
    let output = show
        .args(["sessions", "show", id])
        .output()
        .expect("show session");
    assert!(output.status.success());
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).expect("state JSON");
    assert_eq!(state["thread"]["origin"], "headless");
    assert_eq!(state["thread"]["lifecycle"], "ready");
    assert!(
        state["turns"]
            .as_array()
            .expect("turns")
            .iter()
            .any(|turn| turn["status"] == "completed")
    );
    let timeline = state["timeline_items"].as_array().expect("timeline items");
    assert!(timeline.iter().any(|item| item["kind"] == "user_message"));
    assert!(timeline.iter().any(|item| {
        item["kind"] == "assistant_message"
            && item["content"] == "AxiomCLI received: persist this turn"
    }));
}

#[test]
fn system_prompt_file_is_global_and_validated_before_launch() {
    let workspace = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("isolated state");
    let prompt_file = workspace.path().join("agent-instructions.md");
    std::fs::write(&prompt_file, "Be concise and verify every change.\n").expect("write prompt");

    let output = Command::new(env!("CARGO_BIN_EXE_axiomcli"))
        .env("AXIOMCLI_TEST_RUNNER", "echo")
        .env("XDG_CONFIG_HOME", state.path().join("config"))
        .env("XDG_DATA_HOME", state.path().join("data"))
        .current_dir(workspace.path())
        .args([
            "exec",
            "use the launch instructions",
            "--system-prompt-file",
        ])
        .arg(&prompt_file)
        .output()
        .expect("headless exec with prompt file");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let missing = workspace.path().join("missing-instructions.md");
    let output = Command::new(env!("CARGO_BIN_EXE_axiomcli"))
        .env("AXIOMCLI_TEST_RUNNER", "echo")
        .env("XDG_CONFIG_HOME", state.path().join("config"))
        .env("XDG_DATA_HOME", state.path().join("data"))
        .current_dir(workspace.path())
        .arg("--system-prompt-file")
        .arg(&missing)
        .args(["exec", "this must not run"])
        .output()
        .expect("missing prompt file rejection");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed to open system prompt file"));
}

#[test]
fn exec_reconciles_auto_and_retired_stored_model_preferences() {
    let workspace = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("isolated state");
    let db_path = state
        .path()
        .join("data/axiom/accounts/local-test-account/cli/state.sqlite3");
    std::fs::create_dir_all(db_path.parent().expect("db parent")).expect("create db dir");

    {
        let store =
            axiomcli::session::SessionStore::open_fixture(&db_path).expect("open fixture store");
        store
            .set_profile_preferences("auto", axiomcli::app::ThinkingLevel::High)
            .expect("seed auto preference");
    }

    let binary = env!("CARGO_BIN_EXE_axiomcli");
    let output = Command::new(binary)
        .env("AXIOMCLI_TEST_RUNNER", "echo")
        .env("AXIOM_MODEL", "auto")
        .env("XDG_CONFIG_HOME", state.path().join("config"))
        .env("XDG_DATA_HOME", state.path().join("data"))
        .current_dir(workspace.path())
        .args(["exec", "reconcile auto preference"])
        .output()
        .expect("exec with auto preference");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    {
        let store =
            axiomcli::session::SessionStore::open_fixture(&db_path).expect("reopen fixture store");
        assert_eq!(
            store.last_used_model().expect("last_used_model").as_deref(),
            Some("alternate-model")
        );
        assert_eq!(
            store.last_used_thinking().expect("last_used_thinking"),
            Some(axiomcli::app::ThinkingLevel::High)
        );
        store
            .set_profile_preferences("retired/old-model", axiomcli::app::ThinkingLevel::High)
            .expect("seed retired preference");
    }

    let output = Command::new(binary)
        .env("AXIOMCLI_TEST_RUNNER", "echo")
        .env("XDG_CONFIG_HOME", state.path().join("config"))
        .env("XDG_DATA_HOME", state.path().join("data"))
        .current_dir(workspace.path())
        .args(["exec", "reconcile retired preference"])
        .output()
        .expect("exec with retired preference");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let store =
        axiomcli::session::SessionStore::open_fixture(&db_path).expect("reopen fixture store");
    assert_eq!(
        store.last_used_model().expect("last_used_model").as_deref(),
        Some("alternate-model")
    );
    assert_eq!(
        store.last_used_thinking().expect("last_used_thinking"),
        Some(axiomcli::app::ThinkingLevel::High)
    );
}

#[test]
fn migration_reports_once_on_stderr_and_keeps_acp_and_cli_stdout_clean() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path();
    std::fs::create_dir_all(root.join("config/axiom")).unwrap();
    let path = root.join("config/axiom/config.toml");
    let legacy = "base_url = \"https://api.axiom.stream\"\n";
    std::fs::write(&path, legacy).unwrap();
    for args in [&["sessions", "list"][..], &["acp"][..]] {
        let output = Command::new(env!("CARGO_BIN_EXE_axiomcli"))
            .current_dir(root)
            .env("AXIOMCLI_TEST_RUNNER", "echo")
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env_remove("AXIOM_API_KEY")
            .env_remove("AXIOM_BASE_URL")
            .env_remove("AXIOM_DESKTOP_LOCAL_PROFILE")
            .env_remove("AXIOM_DESKTOP_STAGING_PROFILE")
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            stderr.matches("config.toml targeted legacy").count(),
            1,
            "{stderr}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
    }
}
