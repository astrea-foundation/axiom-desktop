//! Storage, account ownership and recovery regressions.

#[cfg(unix)]
use std::ffi::OsString;
use std::{path::PathBuf, sync::Arc};

use chrono::Utc;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::{
    AxiomError,
    app::{
        AppEvent, CorrelationId, EventEnvelope, Origin, PermissionProfile, SessionId,
        ThinkingLevel, TurnId,
    },
    paths::{AxiomPaths, FrontendKind},
};

use super::SessionStore;
use super::records::{
    ThreadLifecycle, ThreadRevision, TimelineItemKind, TimelineItemStatus, TurnStatus,
};
use super::schema::{APPLICATION_ID, SCHEMA_BASELINE, SCHEMA_VERSION};

use std::sync::Barrier;

use tempfile::tempdir;

fn envelope(id: &SessionId, sequence: u64, event: AppEvent) -> EventEnvelope {
    EventEnvelope {
        schema_version: 1,
        turn_id: event.turn_id().cloned(),
        sequence,
        occurred_at: Utc::now(),
        correlation_id: CorrelationId::new(),
        origin: Origin::Test,
        session_id: id.clone(),
        event,
    }
}

fn create(store: &SessionStore, id: &SessionId) {
    store
        .append(&envelope(
            id,
            1,
            AppEvent::SessionCreated {
                cwd: PathBuf::from("/tmp/axiom-state-test"),
                origin: Origin::Test,
                profile: PermissionProfile::Confirm,
            },
        ))
        .expect("create thread");
}

fn routed_store() -> (tempfile::TempDir, SessionStore) {
    let root = tempdir().expect("temporary account root");
    let paths = AxiomPaths::from_roots(root.path().join("config"), root.path().join("data"));
    paths.prepare().expect("prepare account paths");
    let store = SessionStore::account_routed(paths, FrontendKind::DesktopChat);
    (root, store)
}

#[test]
fn temporary_threads_cannot_enter_the_account_journal_or_survive_an_account_switch() {
    let (_root, store) = routed_store();
    assert!(store.temporary_store().is_err());
    store.activate_account("account-a").unwrap();
    let temporary = store.temporary_store().unwrap();
    let id = SessionId::temporary();
    create(&temporary, &id);
    assert!(temporary.thread_summary(&id).is_ok());

    let event = envelope(
        &id,
        1,
        AppEvent::SessionCreated {
            cwd: PathBuf::from("/tmp/axiom-state-test"),
            origin: Origin::Test,
            profile: PermissionProfile::Confirm,
        },
    );
    assert!(store.append(&event).is_err());
    assert!(store.thread_summary(&id).is_err());

    store.activate_account("account-b").unwrap();
    assert!(!temporary.is_active());
    store.activate_account("account-a").unwrap();
    assert!(
        store
            .temporary_store()
            .unwrap()
            .thread_summary(&id)
            .is_err()
    );
}

#[test]
fn temporary_chat_clears_generated_png_and_mp4_without_using_disk_assets() {
    let (_root, disk) = routed_store();
    disk.activate_account("account-a").unwrap();
    let store = disk.temporary_store().unwrap();
    let id = SessionId::temporary();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let disk_assets = disk.lock().unwrap().assets().clone();
    let memory_assets = store.lock().unwrap().assets().clone();
    let append = |sequence, event| store.append(&envelope(&id, sequence, event)).unwrap();
    let image = super::asset_tests::generated();
    let video = crate::video_tool::tests::h3_mp4_generated_fixture(0xab);
    for (sequence, name, generated) in [
        (
            4,
            "generate",
            AppEvent::ImageGenerated {
                call_id: "generate".into(),
                image: Box::new(image.clone()),
            },
        ),
        (
            7,
            "generate_video",
            AppEvent::VideoGenerated {
                call_id: "generate_video".into(),
                video: Box::new(video.clone()),
            },
        ),
    ] {
        append(
            sequence,
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn.clone(),
                call_id: name.into(),
                name: name.into(),
                arguments: json!({"prompt":"Synthetic media"}),
            },
        );
        append(sequence + 1, generated);
        append(
            sequence + 2,
            AppEvent::ToolCompleted {
                call_id: name.into(),
                success: true,
            },
        );
    }
    append(10, AppEvent::TurnCompleted { turn_id: turn });
    let read_image = || store.generated_image(&id, "generate", &image.sha256);
    let read_video = || store.generated_video(&id, "generate_video", &video.sha256);
    assert_eq!(read_image().unwrap().data, image.data);
    assert_eq!(read_video().unwrap().data, video.data);
    assert_eq!(memory_assets.stored_asset_count(), 2);
    assert_eq!(disk_assets.stored_asset_count(), 0);

    assert_eq!(store.delete_sessions(std::slice::from_ref(&id)).unwrap(), 1);
    assert!(read_image().is_err());
    assert!(read_video().is_err());
    assert_eq!(memory_assets.stored_asset_count(), 0);
    assert_eq!(disk_assets.stored_asset_count(), 0);
}

#[test]
fn title_generation_survives_activity_but_never_overwrites_a_manual_rename() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let generation = store
        .begin_title_generation(&id, "First prompt")
        .unwrap()
        .unwrap();
    assert!(
        store
            .begin_title_generation(&id, "Duplicate")
            .unwrap()
            .is_none()
    );
    store
        .record_request_usage(
            &id,
            &axiom_inference::RequestUsage {
                request_id: "title-request".into(),
                purpose: axiom_inference::InvocationPurpose::Title,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        store
            .finish_title_generation(&id, &generation, Some("Generated title"))
            .unwrap()
    );
    assert_eq!(
        store.thread_summary(&id).unwrap().title.as_deref(),
        Some("Generated title")
    );
    assert!(
        !store
            .finish_title_generation(&id, &generation, Some("Duplicate result"))
            .unwrap()
    );

    for manual in ["First prompt", "My custom title"] {
        let id = SessionId::new();
        create(&store, &id);
        let generation = store
            .begin_title_generation(&id, "First prompt")
            .unwrap()
            .unwrap();
        store.rename(&id, manual).unwrap();
        assert!(!store.title_generation_pending(&id, &generation).unwrap());
        assert!(
            !store
                .finish_title_generation(&id, &generation, Some("Late result"))
                .unwrap()
        );
        assert_eq!(
            store.thread_summary(&id).unwrap().title.as_deref(),
            Some(manual)
        );
    }
}

#[test]
fn title_generation_is_account_bound_and_cannot_recreate_a_deleted_thread() {
    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let bound = store.bind_active_account().unwrap();
    let generation = bound
        .begin_title_generation(&id, "Fallback")
        .unwrap()
        .unwrap();
    store.activate_account("account-b").unwrap();
    assert!(
        bound
            .finish_title_generation(&id, &generation, Some("Late title"))
            .is_err()
    );
    store.activate_account("account-a").unwrap();
    assert_eq!(
        store.thread_summary(&id).unwrap().title.as_deref(),
        Some("Fallback")
    );
    store.delete_sessions(std::slice::from_ref(&id)).unwrap();
    assert!(
        !store
            .finish_title_generation(&id, &generation, Some("Late title"))
            .unwrap()
    );
    assert!(store.thread_summary(&id).is_err());
}

#[test]
fn version_two_store_upgrades_preserving_titles_and_history() {
    let root = tempdir().unwrap();
    let path = root.path().join("history.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&store, &id);
    store.rename(&id, "Existing name").unwrap();
    let history = store.load(&id).unwrap();
    // Reproduce a schema-2 database with its original data, then reopen it.
    store
        .lock()
        .unwrap()
        .execute_batch(
            "ALTER TABLE profile_preferences DROP COLUMN deepseek_1214_pending; ALTER TABLE threads DROP COLUMN custom_instructions; ALTER TABLE profile_preferences DROP COLUMN custom_instructions; DROP TABLE composer_items; DROP TABLE asset_maintenance; DROP TABLE local_payloads; DROP TABLE asset_owners; DROP TABLE binary_assets; DROP TABLE model_messages; DROP TABLE model_history; DROP TABLE model_history_threads; ALTER TABLE turns DROP COLUMN owner_id; DROP TABLE desktop_mcp_catalog; DROP TABLE desktop_mcp_threads; DROP TABLE desktop_mcp_state; ALTER TABLE threads DROP COLUMN title_generation_id; PRAGMA user_version=2;",
        )
        .unwrap();
    drop(store);
    let upgraded = SessionStore::open(&path).unwrap();
    assert_eq!(
        upgraded.thread_summary(&id).unwrap().title.as_deref(),
        Some("Existing name")
    );
    assert_eq!(upgraded.load(&id).unwrap()[0].event, history[0].event);
    assert!(
        upgraded
            .begin_title_generation(&id, "Replacement")
            .unwrap()
            .is_none()
    );
    let fresh = SessionId::new();
    create(&upgraded, &fresh);
    assert!(
        upgraded
            .begin_title_generation(&fresh, "Fresh prompt")
            .unwrap()
            .is_some()
    );
}

/// Every schema object with its columns in order.
fn schema_shape(store: &SessionStore) -> Vec<(String, String, Vec<String>)> {
    let connection = store.lock().unwrap();
    let mut objects = connection
        .prepare("SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .unwrap();
    let names = objects
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<Vec<(String, String)>, _>>()
        .unwrap();
    names
        .into_iter()
        .map(|(kind, name)| {
            let source = if kind == "index" {
                "SELECT seqno || ':' || cid || ':' || COALESCE(name, '') FROM pragma_index_info(?1) ORDER BY seqno"
            } else {
                "SELECT cid || ':' || name || ':' || type || ':' || \"notnull\" || ':' || pk FROM pragma_table_info(?1) ORDER BY cid"
            };
            let columns = connection
                .prepare(source)
                .unwrap()
                .query_map([&name], |row| row.get(0))
                .unwrap()
                .collect::<std::result::Result<Vec<String>, _>>()
                .unwrap();
            (kind, name, columns)
        })
        .collect()
}

#[test]
fn every_version_nine_and_ten_variant_converges_on_the_fresh_schema() {
    const WITHOUT_TABLE: &str = "DROP TABLE desktop_mcp_catalog;";
    const WITHOUT_COLUMNS: &str = "ALTER TABLE threads DROP COLUMN custom_instructions; ALTER TABLE profile_preferences DROP COLUMN custom_instructions;";
    let root = tempdir().unwrap();
    let fresh = SessionStore::open(root.path().join("fresh.sqlite3")).unwrap();
    let expected = schema_shape(&fresh);
    assert!(
        expected
            .iter()
            .any(|(_, name, _)| name == "desktop_mcp_catalog_server")
    );

    for (name, version, keeps_table, keeps_columns) in [
        ("nine", 9, false, false),
        ("ten-catalog", 10, true, false),
        ("ten-instructions", 10, false, true),
        ("ten-both", 10, true, true),
    ] {
        let path = root.path().join(format!("{name}.sqlite3"));
        let store = SessionStore::open(&path).unwrap();
        let id = SessionId::new();
        create(&store, &id);
        store.rename(&id, "Kept chat").unwrap();
        store
            .set_profile_preferences("near/model", ThinkingLevel::High)
            .unwrap();
        {
            let connection = store.lock().unwrap();
            connection
                .execute_batch("ALTER TABLE profile_preferences DROP COLUMN deepseek_1214_pending;")
                .unwrap();
            if keeps_table {
                connection
                    .execute_batch("INSERT INTO desktop_mcp_catalog VALUES('files','mcp_files_read','read','Read a file','{}','hash');")
                    .unwrap();
            } else {
                connection.execute_batch(WITHOUT_TABLE).unwrap();
            }
            if keeps_columns {
                connection
                    .execute_batch("UPDATE profile_preferences SET custom_instructions='Be brief'; UPDATE threads SET custom_instructions='Be brief';")
                    .unwrap();
            } else {
                connection.execute_batch(WITHOUT_COLUMNS).unwrap();
            }
            connection
                .pragma_update(None, "user_version", version)
                .unwrap();
        }
        drop(store);

        // Reopen twice: the second open must find nothing left to change.
        for _ in 0..2 {
            let upgraded = SessionStore::open(&path).unwrap();
            assert_eq!(schema_shape(&upgraded), expected, "{name}");
            let thread = upgraded.thread_summary(&id).unwrap();
            assert_eq!(thread.title.as_deref(), Some("Kept chat"), "{name}");
            let preferences = upgraded.profile_preferences().unwrap();
            assert_eq!(preferences.model.as_deref(), Some("near/model"), "{name}");
            let instructions = keeps_columns.then_some("Be brief");
            assert_eq!(
                preferences.custom_instructions.as_deref(),
                instructions,
                "{name}"
            );
            assert_eq!(
                thread.custom_instructions.as_deref(),
                instructions,
                "{name}"
            );
            let connection = upgraded.lock().unwrap();
            let catalog: i64 = connection
                .query_row("SELECT COUNT(*) FROM desktop_mcp_catalog", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(catalog, i64::from(keeps_table), "{name}");
            let version: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION, "{name}");
        }
        assert_eq!(
            SessionStore::open(&path)
                .unwrap()
                .set_custom_instructions("Use tables")
                .unwrap()
                .custom_instructions
                .as_deref(),
            Some("Use tables"),
            "{name}"
        );
    }
}

#[test]
fn a_failed_convergence_leaves_the_version_ten_store_unchanged() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    // The missing columns are added before validation finds the missing table.
    store
        .lock()
        .unwrap()
        .execute_batch("ALTER TABLE profile_preferences DROP COLUMN deepseek_1214_pending; ALTER TABLE threads DROP COLUMN custom_instructions; ALTER TABLE profile_preferences DROP COLUMN custom_instructions; DROP TABLE composer_items; PRAGMA user_version=10;")
        .unwrap();
    drop(store);

    let error = SessionStore::open(&path).err().unwrap().to_string();
    assert!(error.contains("composer_items"), "{error}");

    let key = Arc::new(crate::local_storage::StorageKey::from_bytes([0x53; 32]));
    let connection = crate::local_storage::open_database_with_key(&path, key)
        .unwrap()
        .connection;
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 10);
    let added: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('threads') WHERE name='custom_instructions'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(added, 0);
}

#[test]
fn desktop_mcp_selections_are_account_scoped_revision_checked_and_independent() {
    use axiom_acp_extension::{DesktopMcpServer, DesktopMcpTool};
    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let first = SessionId::new();
    let second = SessionId::new();
    create(&store, &first);
    create(&store, &second);
    let server = DesktopMcpServer {
        display_name: None,
        remote: None,
        name: "local".into(),
        command: "local-server".into(),
        args: vec![],
        enabled: true,
        environment_keys: vec![],
        credential_id: None,
        secret_header_keys: vec![],
        secret_headers_credential_id: None,
        read_only_tools: vec![],
        tool_timeout_secs: 300,
        startup_timeout_secs: 30,
        required: false,
        cwd: None,
        tools: vec![DesktopMcpTool {
            name: "mcp__local__echo".into(),
            remote_name: None,
            description: "Echo".into(),
            schema_hash: "schema".into(),
        }],
        tool_count: 1,
        prompts: vec![],
        supports_resources: false,
        transport_used: None,
        catalog_stale: false,
        diagnostics: None,
        status: "tested".into(),
        error: None,
    };
    store
        .save_desktop_mcp(0, vec![server.clone()], None)
        .unwrap();
    store
        .save_desktop_mcp(
            1,
            vec![server.clone()],
            Some((&first, vec!["mcp__local__echo".into()])),
        )
        .unwrap();
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&first))
            .unwrap()
            .selected_tools,
        vec!["mcp__local__echo"]
    );
    assert!(
        store
            .desktop_mcp_snapshot(Some(&second))
            .unwrap()
            .selected_tools
            .is_empty()
    );
    assert!(!store.desktop_agent_settings(&first).unwrap().enabled);
    assert!(
        store
            .save_desktop_mcp(1, vec![server.clone()], Some((&second, vec![])))
            .is_err()
    );
    assert!(
        store
            .save_desktop_mcp(
                2,
                vec![server.clone()],
                Some((&first, vec!["run_command".into()]))
            )
            .is_err()
    );
    let mut unrelated = server.clone();
    unrelated.name = "other".into();
    unrelated.tools.clear();
    store
        .save_desktop_mcp(2, vec![server.clone(), unrelated], None)
        .unwrap();
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&first))
            .unwrap()
            .selected_tools
            .len(),
        1
    );
    let mut changed = server;
    changed.command = "different-server".into();
    store.save_desktop_mcp(3, vec![changed], None).unwrap();
    assert!(
        store
            .desktop_mcp_snapshot(Some(&first))
            .unwrap()
            .selected_tools
            .is_empty()
    );
    let bound = store.bind_active_account().unwrap();
    store.activate_account("account-b").unwrap();
    assert!(bound.desktop_mcp_snapshot(None).is_err());
    assert!(store.desktop_mcp_snapshot(None).unwrap().servers.is_empty());
    assert!(store.desktop_mcp_snapshot(Some(&first)).is_err());
    store.activate_account("account-a").unwrap();
    assert_eq!(store.desktop_mcp_snapshot(None).unwrap().revision, 4);
}

#[test]
fn desktop_mcp_tool_refresh_preserves_thread_selection_while_authority_changes_clear_it() {
    use crate::session::mcp::DesktopMcpSelectionWrite;
    use axiom_acp_extension::{
        DesktopMcpServer, DesktopMcpServerSelection, DesktopMcpTool, McpAuthentication,
        McpRemoteConnection,
    };

    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let enabled_thread = SessionId::new();
    let partly_enabled_thread = SessionId::new();
    let unselected_thread = SessionId::new();
    let by_server_all = SessionId::new();
    let by_server_include = SessionId::new();
    let by_server_include_dropped = SessionId::new();
    let by_server_exclude_promoted = SessionId::new();
    for id in [
        &enabled_thread,
        &partly_enabled_thread,
        &unselected_thread,
        &by_server_all,
        &by_server_include,
        &by_server_include_dropped,
        &by_server_exclude_promoted,
    ] {
        create(&store, id);
    }

    let mut sume = DesktopMcpServer {
        display_name: Some("Sume".into()),
        remote: Some(McpRemoteConnection {
            url: "https://mcp.sume.com/mcp".into(),
            auth: McpAuthentication::None,
            client_id: None,
            client_metadata_url: None,
            http_headers: std::collections::BTreeMap::new(),
            legacy_sse: false,
        }),
        name: "sume".into(),
        command: String::new(),
        args: vec![],
        enabled: true,
        environment_keys: vec![],
        credential_id: None,
        secret_header_keys: vec![],
        secret_headers_credential_id: None,
        read_only_tools: vec![],
        tool_timeout_secs: 300,
        startup_timeout_secs: 15,
        required: false,
        cwd: None,
        tools: vec![
            DesktopMcpTool {
                name: "mcp__sume__kept".into(),
                remote_name: Some("kept".into()),
                description: "Kept".into(),
                schema_hash: "hash-v1".into(),
            },
            DesktopMcpTool {
                name: "mcp__sume__removed".into(),
                remote_name: Some("removed".into()),
                description: "Removed".into(),
                schema_hash: "hash-old".into(),
            },
        ],
        tool_count: 2,
        prompts: vec![],
        supports_resources: false,
        transport_used: Some("streamable_http".into()),
        catalog_stale: false,
        diagnostics: None,
        status: "tested".into(),
        error: None,
    };
    let mut other = DesktopMcpServer {
        display_name: Some("Other".into()),
        remote: None,
        name: "other".into(),
        command: "other-server".into(),
        args: vec![],
        enabled: true,
        environment_keys: vec![],
        credential_id: None,
        secret_header_keys: vec![],
        secret_headers_credential_id: None,
        read_only_tools: vec![],
        tool_timeout_secs: 300,
        startup_timeout_secs: 15,
        required: false,
        cwd: None,
        tools: vec![DesktopMcpTool {
            name: "mcp__other__ping".into(),
            remote_name: Some("ping".into()),
            description: "Ping".into(),
            schema_hash: "other-hash".into(),
        }],
        tool_count: 1,
        prompts: vec![],
        supports_resources: false,
        transport_used: Some("stdio".into()),
        catalog_stale: false,
        diagnostics: None,
        status: "tested".into(),
        error: None,
    };
    store
        .save_desktop_mcp(0, vec![sume.clone(), other.clone()], None)
        .unwrap();
    store
        .save_desktop_mcp(
            1,
            vec![sume.clone(), other.clone()],
            Some((
                &enabled_thread,
                vec![
                    "mcp__other__ping".into(),
                    "mcp__sume__kept".into(),
                    "mcp__sume__removed".into(),
                ],
            )),
        )
        .unwrap();
    store
        .save_desktop_mcp_with_catalog(
            2,
            vec![sume.clone(), other.clone()],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(
                &by_server_all,
                std::collections::BTreeMap::from([("sume".into(), DesktopMcpServerSelection::All)]),
            )),
        )
        .unwrap();
    store
        .save_desktop_mcp_with_catalog(
            3,
            vec![sume.clone(), other.clone()],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(
                &by_server_include,
                std::collections::BTreeMap::from([(
                    "sume".into(),
                    DesktopMcpServerSelection::Include {
                        tools: vec!["mcp__sume__kept".into(), "mcp__sume__removed".into()],
                    },
                )]),
            )),
        )
        .unwrap();
    store
        .save_desktop_mcp_with_catalog(
            4,
            vec![sume.clone(), other.clone()],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(
                &by_server_include_dropped,
                std::collections::BTreeMap::from([(
                    "sume".into(),
                    DesktopMcpServerSelection::Include {
                        tools: vec!["mcp__sume__removed".into()],
                    },
                )]),
            )),
        )
        .unwrap();
    store
        .save_desktop_mcp_with_catalog(
            5,
            vec![sume.clone(), other.clone()],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(
                &by_server_exclude_promoted,
                std::collections::BTreeMap::from([(
                    "sume".into(),
                    DesktopMcpServerSelection::Exclude {
                        tools: vec!["mcp__sume__removed".into()],
                    },
                )]),
            )),
        )
        .unwrap();

    store
        .save_desktop_mcp(
            6,
            vec![sume.clone(), other.clone()],
            Some((&partly_enabled_thread, vec!["mcp__sume__kept".into()])),
        )
        .unwrap();

    // Re-testing Sume with changed schemas, removed tools, and added tools keeps
    // Sume enabled in threads that already opted in, without leaking into others.
    sume.tools = vec![
        DesktopMcpTool {
            name: "mcp__sume__kept".into(),
            remote_name: Some("kept".into()),
            description: "Kept updated".into(),
            schema_hash: "hash-v2".into(),
        },
        DesktopMcpTool {
            name: "mcp__sume__added".into(),
            remote_name: Some("added".into()),
            description: "Added".into(),
            schema_hash: "hash-new".into(),
        },
    ];
    store
        .save_desktop_mcp(7, vec![sume.clone(), other.clone()], None)
        .unwrap();
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&partly_enabled_thread))
            .unwrap()
            .selected_tools,
        vec!["mcp__sume__kept"],
        "tools the user left out stay out"
    );
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&enabled_thread))
            .unwrap()
            .selected_tools,
        vec!["mcp__other__ping", "mcp__sume__kept", "mcp__sume__added",]
    );
    assert!(
        store
            .desktop_mcp_snapshot(Some(&unselected_thread))
            .unwrap()
            .selected_tools
            .is_empty()
    );
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&by_server_all))
            .unwrap()
            .server_selections
            .get("sume"),
        Some(&DesktopMcpServerSelection::All)
    );
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&by_server_include))
            .unwrap()
            .server_selections
            .get("sume"),
        Some(&DesktopMcpServerSelection::Include {
            tools: vec!["mcp__sume__kept".into()]
        })
    );
    assert!(
        store
            .desktop_mcp_snapshot(Some(&by_server_include_dropped))
            .unwrap()
            .server_selections
            .is_empty()
    );
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&by_server_exclude_promoted))
            .unwrap()
            .server_selections
            .get("sume"),
        Some(&DesktopMcpServerSelection::All)
    );
    let turn = crate::desktop_mcp::turn_config(&store, &enabled_thread, 8)
        .unwrap()
        .expect("enabled thread has MCP servers");
    assert_eq!(
        turn.servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        vec!["other", "sume"]
    );
    assert!(
        crate::desktop_mcp::turn_config(&store, &unselected_thread, 8)
            .unwrap()
            .is_none()
    );

    // Clearing Sume's discovered tools (e.g. failed test) clears only Sume across Flat & ByServer.
    sume.tools.clear();
    sume.tool_count = 0;
    sume.status = "error".into();
    store
        .save_desktop_mcp(8, vec![sume.clone(), other.clone()], None)
        .unwrap();
    assert_eq!(
        store
            .desktop_mcp_snapshot(Some(&enabled_thread))
            .unwrap()
            .selected_tools,
        vec!["mcp__other__ping"]
    );
    assert!(
        store
            .desktop_mcp_snapshot(Some(&by_server_all))
            .unwrap()
            .server_selections
            .is_empty()
    );

    // Authority changes (e.g. command change) still clear the affected server.
    other.command = "other-server-v2".into();
    store.save_desktop_mcp(9, vec![sume, other], None).unwrap();
    assert!(
        store
            .desktop_mcp_snapshot(Some(&enabled_thread))
            .unwrap()
            .selected_tools
            .is_empty()
    );
}

#[test]
fn request_accounting_recovery_is_idempotent_account_scoped_and_never_verifies() {
    use axiom_inference::{InvocationState, RequestUsage, UsageCompleteness};
    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let local = RequestUsage {
        request_id: "a".repeat(32),
        model_id: "m".into(),
        provider_id: "near".into(),
        state: InvocationState::Failed,
        turn_id: Some("turn-a".into()),
        started_at_ms: "1000".into(),
        error_code: Some("CLIENT_INTERRUPTED".into()),
        ..RequestUsage::default()
    };
    store.record_request_usage(&id, &local).unwrap();
    let remote = RequestUsage {
        state: InvocationState::Completed,
        completeness: UsageCompleteness::Final,
        input_tokens: Some("9007199254740993".into()),
        output_tokens: Some("55".into()),
        reasoning_tokens: Some("40".into()),
        cost_microusd: Some("112".into()),
        settled: true,
        finished_at_ms: Some("8000".into()),
        ..local.clone()
    };
    store
        .reconcile_request_usage(&id, &[remote.clone(), remote.clone()])
        .unwrap();
    let recovered = store.thread_snapshot(&id, None, 100).unwrap().request_usage;
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        recovered[0].input_tokens.as_deref(),
        Some("9007199254740993")
    );
    assert_eq!(recovered[0].state, InvocationState::Failed);
    assert!(!recovered[0].response_verified);
    assert_eq!(recovered[0].finished_at_ms.as_deref(), Some("8000"));
    assert_eq!(recovered[0].turn_id, local.turn_id);
    assert!(
        store
            .reconcile_request_usage(
                &id,
                &[RequestUsage {
                    response_verified: true,
                    ..remote.clone()
                }]
            )
            .is_err()
    );
    store.activate_account("account-b").unwrap();
    create(&store, &id);
    store.reconcile_request_usage(&id, &[remote]).unwrap();
    assert!(
        store
            .thread_snapshot(&id, None, 100)
            .unwrap()
            .request_usage
            .is_empty()
    );
    store.activate_account("account-a").unwrap();
    assert_eq!(
        store.thread_snapshot(&id, None, 100).unwrap().request_usage,
        recovered
    );
}

#[test]
fn image_accounting_recovery_preserves_worker_identity_and_exposes_billing_model() {
    use axiom_inference::{RequestBillingModel, RequestUsage};

    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let mut payload = serde_json::json!({
        "requestId": "a".repeat(32),
        "providerId": "axiom-direct",
        "modelId": "direct:qwen3.8-27b",
        "state": "failed",
    });
    let local: RequestUsage = serde_json::from_value(payload.clone()).unwrap();
    assert!(local.billing_model.is_none());
    store.record_request_usage(&id, &local).unwrap();

    payload["billingModel"] = serde_json::json!({
        "providerId": "axiom-direct",
        "modelId": "direct:image-generation",
        "modelName": "Image generation",
    });
    payload["costMicrousd"] = serde_json::json!("1049");
    payload["settled"] = serde_json::json!(true);
    let remote: RequestUsage = serde_json::from_value(payload).unwrap();
    let mismatched = RequestUsage {
        model_id: "direct:image-generation".into(),
        ..remote.clone()
    };
    assert!(store.reconcile_request_usage(&id, &[mismatched]).is_err());
    store.reconcile_request_usage(&id, &[remote]).unwrap();

    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    let recovered = &snapshot.request_usage[0];
    assert_eq!(recovered.model_id, local.model_id);
    assert_eq!(recovered.provider_id, local.provider_id);
    assert_eq!(
        recovered.billing_model.as_deref(),
        Some(&RequestBillingModel {
            provider_id: "axiom-direct".into(),
            model_id: "direct:image-generation".into(),
            model_name: "Image generation".into(),
        })
    );
    assert_eq!(recovered.cost_microusd.as_deref(), Some("1049"));
    assert!(recovered.settled);
    assert!(!recovered.response_verified);
}

#[test]
fn message_revision_is_idle_account_scoped_and_preserves_request_accounting() {
    let (_root, store) = routed_store();
    store.activate_account("a").unwrap();
    let id = SessionId::new();
    let first = TurnId::new();
    let second = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &first, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::TurnCompleted {
                turn_id: first.clone(),
            },
        ))
        .unwrap();
    begin_turn(&store, &id, &second, None);
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    let item = snapshot
        .items
        .iter()
        .rev()
        .find(|item| item.kind == TimelineItemKind::UserMessage)
        .unwrap()
        .id
        .clone();
    let revision = store.thread_summary(&id).unwrap().revision;
    assert!(
        store
            .truncate_before_user_message(&id, &item, revision)
            .is_err(),
        "active turns cannot be revised"
    );
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::TurnCancelled {
                turn_id: second.clone(),
            },
        ))
        .unwrap();
    let usage = axiom_inference::RequestUsage {
        request_id: "c".repeat(32),
        model_id: "m".into(),
        provider_id: "tinfoil".into(),
        turn_id: Some(second.to_string()),
        ..Default::default()
    };
    store.record_request_usage(&id, &usage).unwrap();
    let revision = store.thread_summary(&id).unwrap().revision;
    assert!(
        store
            .truncate_before_user_message(&id, &item, revision - 1)
            .is_err()
    );
    assert!(
        store
            .truncate_before_user_message(&id, "foreign-message", revision)
            .is_err()
    );
    let before = store.thread_snapshot(&id, None, 100).unwrap();
    let invalid_replacement = [
        envelope(
            &id,
            7,
            AppEvent::PromptAccepted {
                attachments: Vec::new(),
                turn_id: first.clone(),
                text: "replacement".into(),
            },
        ),
        envelope(&id, 8, AppEvent::TurnStarted { turn_id: first }),
    ];
    assert!(
        store
            .append_prompt_revision(
                &invalid_replacement,
                None,
                Some(&axiom_acp_extension::PromptRevision {
                    user_item_id: item.clone(),
                    expected_revision: revision,
                    replace_attachments: false,
                })
            )
            .is_err(),
        "a replacement using an existing turn ID must roll back both truncation and insertion"
    );
    assert_eq!(store.thread_snapshot(&id, None, 100).unwrap(), before);
    store
        .truncate_before_user_message(&id, &item, revision)
        .unwrap();
    let after = store.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(after.items.len(), 2);
    assert_eq!(after.request_usage, vec![usage]);
    let events = store.load(&id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.event, AppEvent::PromptAccepted { .. }))
            .count(),
        1
    );
    assert!(
        store
            .truncate_before_user_message(&id, &item, revision)
            .is_err(),
        "cannot replay an edit"
    );
    store.activate_account("b").unwrap();
    create(&store, &id);
    assert!(
        store
            .truncate_before_user_message(&id, &item, store.thread_summary(&id).unwrap().revision)
            .is_err()
    );
}

#[test]
fn cancelling_a_live_turn_preserves_pending_usage_for_recovery_without_restart() {
    use axiom_inference::{InvocationState, RequestUsage, UsageCompleteness};
    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let running = RequestUsage {
        request_id: "b".repeat(32),
        model_id: "m".into(),
        provider_id: "tinfoil".into(),
        state: InvocationState::Running,
        turn_id: Some(turn.to_string()),
        started_at_ms: "1000".into(),
        ..RequestUsage::default()
    };
    store.record_request_usage(&id, &running).unwrap();
    store
        .append(&envelope(&id, 4, AppEvent::TurnCancelled { turn_id: turn }))
        .unwrap();
    let usage = store.thread_snapshot(&id, None, 100).unwrap().request_usage;
    assert_eq!(usage[0].state, InvocationState::Cancelled);
    assert!(!usage[0].settled && !usage[0].response_verified);
    assert!(usage[0].finished_at_ms.is_some());
    let remote = RequestUsage {
        state: InvocationState::Completed,
        settled: true,
        completeness: UsageCompleteness::Final,
        input_tokens: Some("10".into()),
        output_tokens: Some("20".into()),
        cost_microusd: Some("30".into()),
        ..running
    };
    store.reconcile_request_usage(&id, &[remote]).unwrap();
    let usage = store.thread_snapshot(&id, None, 100).unwrap().request_usage;
    assert_eq!(usage[0].state, InvocationState::Cancelled);
    assert!(usage[0].settled);
    assert!(!usage[0].response_verified);
    assert_eq!(usage[0].cost_microusd.as_deref(), Some("30"));
}

#[test]
fn desktop_agent_settings_are_atomic_idle_only_and_account_scoped() {
    use axiom_acp_extension::{ConfigureDesktopAgentRequest, DesktopAgentPermission};
    let (root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let original = store.desktop_agent_settings(&id).unwrap();
    assert!(!original.enabled);
    let chosen = root.path().join("My Project 日本語");
    std::fs::create_dir(&chosen).unwrap();
    let request = ConfigureDesktopAgentRequest {
        thread_id: id.to_string(),
        expected_revision: 0,
        enabled: true,
        permission: DesktopAgentPermission::FullAccess,
        working_directory: Some(chosen.to_str().unwrap().into()),
    };
    let settings = store.prepare_desktop_agent_settings(&id, &request).unwrap();
    let event = envelope(
        &id,
        2,
        AppEvent::DesktopAgentConfigured {
            settings: settings.clone(),
        },
    );
    store.append(&event).unwrap();
    assert_eq!(store.desktop_agent_settings(&id).unwrap(), settings);
    let summary = store.thread_summary(&id).unwrap();
    assert_eq!(summary.profile, PermissionProfile::FullAccess.to_string());
    assert_eq!(summary.cwd, chosen.canonicalize().unwrap());
    assert!(summary.last_message_at.is_none());
    assert!(
        store.append(&event).is_err(),
        "stale revisions cannot apply twice"
    );
    assert!(store.prepare_desktop_agent_settings(&id, &request).is_err());
    let mut update = request.clone();
    update.expected_revision = 1;
    update.enabled = false;
    let off = store.prepare_desktop_agent_settings(&id, &update).unwrap();
    let turn = TurnId::new();
    begin_turn(&store, &id, &turn, None);
    assert!(
        store
            .append(&envelope(
                &id,
                5,
                AppEvent::DesktopAgentConfigured { settings: off }
            ))
            .is_err()
    );
    assert_eq!(store.desktop_agent_settings(&id).unwrap(), settings);
    assert_eq!(
        store.thread_summary(&id).unwrap().profile,
        PermissionProfile::FullAccess.to_string()
    );
    let account_a = store.bind_active_account().unwrap();
    store.activate_account("account-b").unwrap();
    assert!(account_a.desktop_agent_settings(&id).is_err());
    assert!(store.desktop_agent_settings(&id).is_err());
    store.activate_account("account-a").unwrap();
    assert_eq!(store.desktop_agent_settings(&id).unwrap(), settings);
}

#[test]
fn account_bound_read_paused_before_store_lock_cannot_disclose_the_next_account() {
    let (_root, store) = routed_store();
    store.activate_account("account-a").expect("activate A");
    let thread_a = SessionId::new();
    create(&store, &thread_a);
    store
        .rename(&thread_a, "account-a-private")
        .expect("name A thread");
    let account_a_store = store.bind_active_account().expect("bind A store");

    let paused_before_lock = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let reader_paused = paused_before_lock.clone();
    let reader_resume = resume.clone();
    let reader = std::thread::spawn(move || {
        reader_paused.wait();
        reader_resume.wait();
        account_a_store.thread_catalog(None, true, None, 200)
    });

    paused_before_lock.wait();
    store.activate_account("account-b").expect("activate B");
    let thread_b = SessionId::new();
    create(&store, &thread_b);
    store
        .rename(&thread_b, "account-b-private")
        .expect("name B thread");
    resume.wait();

    let error = reader
        .join()
        .expect("reader thread")
        .expect_err("the A binding must be stale");
    assert!(
        matches!(error, AxiomError::InvalidTransition(ref detail) if detail.contains("changed"))
    );
    let account_b_threads = store.list_threads(true).expect("B catalog");
    assert_eq!(account_b_threads.len(), 1);
    assert_eq!(
        account_b_threads[0].title.as_deref(),
        Some("account-b-private")
    );
}

#[test]
fn account_bound_mutation_paused_before_store_lock_cannot_write_the_next_account() {
    let (_root, store) = routed_store();
    store.activate_account("account-a").expect("activate A");
    let account_a_store = store.bind_active_account().expect("bind A store");

    let paused_before_lock = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let writer_paused = paused_before_lock.clone();
    let writer_resume = resume.clone();
    let writer = std::thread::spawn(move || {
        writer_paused.wait();
        writer_resume.wait();
        account_a_store.create_collection("must-not-reach-account-b")
    });

    paused_before_lock.wait();
    store.activate_account("account-b").expect("activate B");
    resume.wait();

    let error = writer
        .join()
        .expect("writer thread")
        .expect_err("the A binding must be stale");
    assert!(
        matches!(error, AxiomError::InvalidTransition(ref detail) if detail.contains("changed"))
    );
    assert!(
        store
            .list_collections()
            .expect("B collections")
            .collections
            .is_empty()
    );
}

#[test]
fn account_binding_generation_rejects_a_reactivated_copy_of_the_same_account() {
    let (_root, store) = routed_store();
    store.activate_account("account-a").expect("activate A");
    let original_activation = store.bind_active_account().expect("bind first A");

    store.deactivate_account().expect("deactivate A");
    store.activate_account("account-a").expect("reactivate A");

    assert!(store.profile_preferences().is_ok());
    assert!(matches!(
        original_activation.profile_preferences(),
        Err(AxiomError::InvalidTransition(detail)) if detail.contains("changed")
    ));
}

fn begin_turn(
    store: &SessionStore,
    id: &SessionId,
    turn: &TurnId,
    client_item_id: Option<&str>,
) -> ThreadRevision {
    store
        .append_all_with_client_item_id(
            &[
                envelope(
                    id,
                    2,
                    AppEvent::PromptAccepted {
                        attachments: Vec::new(),
                        turn_id: turn.clone(),
                        text: "hello".into(),
                    },
                ),
                envelope(
                    id,
                    3,
                    AppEvent::TurnStarted {
                        turn_id: turn.clone(),
                    },
                ),
            ],
            client_item_id,
        )
        .expect("begin turn")
}

#[test]
fn missing_presentation_media_is_omitted_without_damaging_authoritative_history() {
    for corrupt_metadata in [false, true] {
        let store = SessionStore::in_memory().unwrap();
        let id = SessionId::new();
        let turn = TurnId::new();
        create(&store, &id);
        begin_turn(&store, &id, &turn, Some("original"));
        for (sequence, event) in [
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn.clone(),
                call_id: "image".into(),
                name: "generate".into(),
                arguments: json!({"prompt":"Synthetic image"}),
            },
            AppEvent::ImageGenerated {
                call_id: "image".into(),
                image: Box::new(crate::image_tool::tests::generated_fixture()),
            },
            AppEvent::ToolCompleted {
                call_id: "image".into(),
                success: true,
            },
            AppEvent::TurnCompleted {
                turn_id: turn.clone(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append(&envelope(&id, sequence as u64 + 4, event))
                .unwrap();
        }
        let user_id: String = {
            let connection = store.lock().unwrap();
            connection.execute("UPDATE timeline_items SET metadata='{\"attachments\":[{\"kind\":\"image\"}]}' WHERE thread_id=?1 AND kind='user_message'", [id.to_string()]).unwrap();
            connection.execute(if corrupt_metadata {
                "UPDATE timeline_items SET metadata='broken json' WHERE thread_id=?1 AND kind='tool_call'"
            } else {
                "UPDATE timeline_items SET metadata=json_remove(metadata,'$.content') WHERE thread_id=?1 AND kind='tool_call'"
            }, [id.to_string()]).unwrap();
            connection
                .query_row(
                    "SELECT id FROM timeline_items WHERE thread_id=?1 AND kind='user_message'",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let page = store
            .thread_page_with_image_resources(&id, None, None, 250)
            .unwrap();
        assert!(
            page.items
                .iter()
                .any(|item| item.kind == TimelineItemKind::UserMessage)
        );
        let history = store.load(&id).unwrap();
        assert!(history.iter().any(|event| matches!(&event.event, AppEvent::PromptAccepted { text, attachments, .. } if text=="hello" && attachments.is_empty())));
        assert!(
            history
                .iter()
                .any(|event| matches!(event.event, AppEvent::ImageGenerated { .. }))
        );
        assert!(store.prompt_attachments(&id, &user_id).unwrap().is_empty());
        let revision = axiom_acp_extension::PromptRevision {
            user_item_id: user_id,
            expected_revision: store.thread_summary(&id).unwrap().revision,
            replace_attachments: false,
        };
        assert!(store.history_before_user_message(&id, &revision).is_ok());
        assert!(store.thread_snapshot(&id, None, 100).is_ok());
        begin_turn(&store, &id, &TurnId::new(), Some("after-recovery"));
    }
}

#[test]
fn timeline_sequence_uniqueness_also_supplies_the_pagination_index() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let connection = store.lock().unwrap();
    let insert = "INSERT INTO timeline_items
            (id, thread_id, sequence, kind, status, created_at, updated_at)
            VALUES (?1, ?2, 1, 'user_message', 'completed', 'now', 'now')";
    connection
        .execute(insert, params!["first", id.to_string()])
        .unwrap();
    assert!(
        connection
            .execute(insert, params!["duplicate", id.to_string()])
            .is_err()
    );
    let duplicate_index: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='idx_timeline_thread_sequence')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!duplicate_index);
    let detail: String = connection
        .query_row(
            "EXPLAIN QUERY PLAN SELECT id FROM timeline_items
             WHERE thread_id=?1 AND sequence>?2 ORDER BY sequence LIMIT 10",
            params![id.to_string(), 0],
            |row| row.get(3),
        )
        .unwrap();
    assert!(
        detail.contains("USING INDEX"),
        "pagination must remain indexed: {detail}"
    );
}

#[test]
fn fresh_and_current_databases_use_the_clean_baseline() {
    let directory = tempdir().expect("temp dir");
    let fresh = directory.path().join("state.sqlite3");
    let store = SessionStore::open(&fresh).expect("fresh store");
    assert!(
        store.is_active(),
        "explicit non-routed stores remain usable by tests and automation"
    );
    let connection = store.lock().expect("lock");
    assert_eq!(
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .expect("version"),
        SCHEMA_VERSION
    );
    assert_eq!(
        connection
            .query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0))
            .expect("application ID"),
        APPLICATION_ID
    );
    for retired in ["sessions", "events", "snapshots", "app_settings"] {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [retired],
                |row| row.get(0),
            )
            .expect("schema lookup");
        assert!(!exists, "retired table {retired} must not exist");
    }
    drop(connection);
    drop(store);
    SessionStore::open(&fresh).expect("current schema reopens without migration");

    let old = directory.path().join("old.sqlite3");
    Connection::open(&old)
        .expect("old db")
        .execute_batch("CREATE TABLE events(payload TEXT); PRAGMA user_version=0;")
        .expect("old schema");
    assert!(SessionStore::open(&old).is_err());

    // Even schema v1 from the old application contract must be reset.
    let retired = directory.path().join("retired.sqlite3");
    Connection::open(&retired).unwrap().execute_batch(
            "CREATE TABLE threads(id TEXT); PRAGMA application_id=1096302898; PRAGMA user_version=1;"
        ).unwrap();
    assert!(SessionStore::open(&retired).is_err());

    let future = directory.path().join("future.sqlite3");
    Connection::open(&future)
        .expect("future db")
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .expect("future schema");
    assert!(SessionStore::open(&future).is_err());
}

fn usage_report(input_tokens: u64) -> axiom_acp_extension::ContextUsage {
    axiom_acp_extension::ContextUsage {
        input_tokens,
        output_tokens: 1_000,
        model_id: "original-model".into(),
        reported_at: "2026-09-07T00:00:00Z".into(),
        context_window_tokens: Some(100_000),
        auto_compact_threshold_tokens: Some(85_000),
    }
}

#[test]
fn provider_reports_persist_across_reload_without_auxiliary_usage_or_compaction_overwriting_them() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("state.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    let other = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    create(&store, &other);
    begin_turn(&store, &id, &turn, None);
    let before = store.thread_snapshot(&id, None, 100).unwrap();
    for (sequence, input) in [(4, 70_000), (5, 75_000)] {
        store
            .append(&envelope(
                &id,
                sequence,
                AppEvent::ContextUsageUpdated {
                    usage: usage_report(input),
                },
            ))
            .unwrap();
    }
    let after = store.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(
        after.context_usage,
        Some(usage_report(75_000)),
        "last request, never a sum"
    );
    assert_eq!(
        after.items, before.items,
        "no report rows or altered transcript"
    );
    assert_eq!(after.thread.last_message_at, before.thread.last_message_at);
    assert!(after.thread.revision > before.thread.revision);
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::UsageUpdated {
                input_tokens: 9,
                output_tokens: 8,
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            7,
            AppEvent::ContextCompacted {
                summary: "Compacted context".into(),
                messages_before: 2,
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            8,
            AppEvent::ModelChanged {
                model: "different-model".into(),
            },
        ))
        .unwrap();
    store
        .append(&envelope(&id, 9, AppEvent::TurnCompleted { turn_id: turn }))
        .unwrap();
    store.rename(&id, "Renamed thread").unwrap();
    drop(store);
    let reopened = SessionStore::open(&path).unwrap();
    assert_eq!(
        reopened
            .thread_snapshot(&id, None, 100)
            .unwrap()
            .context_usage,
        Some(usage_report(75_000))
    );
    assert!(
        reopened
            .thread_snapshot(&other, None, 100)
            .unwrap()
            .context_usage
            .is_none()
    );
    reopened.delete_sessions(std::slice::from_ref(&id)).unwrap();
    assert!(reopened.thread_snapshot(&id, None, 100).is_err());
    assert!(reopened.thread_snapshot(&other, None, 100).is_ok());
}

#[test]
fn provider_report_is_account_scoped_even_when_the_same_thread_id_is_reused() {
    let (_root, store) = routed_store();
    let id = SessionId::new();
    store.activate_account("account-a").unwrap();
    create(&store, &id);
    store
        .append(&envelope(
            &id,
            2,
            AppEvent::ContextUsageUpdated {
                usage: usage_report(75_000),
            },
        ))
        .unwrap();
    store.activate_account("account-b").unwrap();
    create(&store, &id);
    assert!(
        store
            .thread_snapshot(&id, None, 10)
            .unwrap()
            .context_usage
            .is_none()
    );
    store.activate_account("account-a").unwrap();
    assert_eq!(
        store.thread_snapshot(&id, None, 10).unwrap().context_usage,
        Some(usage_report(75_000))
    );
}

#[test]
fn prompt_transaction_creates_turn_user_and_assistant_with_client_identity() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    let revision = begin_turn(&store, &id, &turn, Some("renderer-message-1"));
    assert_eq!(revision.revision, 2);
    assert_eq!(revision.last_timeline_sequence, 2);

    let snapshot = store.thread_snapshot(&id, None, 10).expect("snapshot");
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.turns[0].status, TurnStatus::Running);
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(snapshot.items[0].kind, TimelineItemKind::UserMessage);
    assert_eq!(
        snapshot.items[0].client_item_id.as_deref(),
        Some("renderer-message-1")
    );
    assert_eq!(snapshot.items[1].kind, TimelineItemKind::AssistantMessage);
    assert_eq!(snapshot.items[1].status, TimelineItemStatus::InProgress);
}

#[test]
fn continuation_survives_restart_without_creating_a_user_message() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("continuation.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let original = TurnId::new();
    begin_turn(&store, &id, &original, Some("original-message"));
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::TurnCompleted { turn_id: original },
        ))
        .unwrap();
    let continued = TurnId::new();
    for (index, event) in [
        AppEvent::TurnStarted {
            turn_id: continued.clone(),
        },
        AppEvent::PromptContinued {
            turn_id: continued.clone(),
        },
        AppEvent::TextDelta {
            turn_id: continued.clone(),
            text: "Continued answer".into(),
        },
        AppEvent::TurnCompleted {
            turn_id: continued.clone(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append(&envelope(&id, 5 + index as u64, event))
            .unwrap();
    }
    drop(store);
    let reopened = SessionStore::open(&path).unwrap();
    let snapshot = reopened.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(
        snapshot
            .items
            .iter()
            .filter(|item| item.kind == TimelineItemKind::UserMessage)
            .count(),
        1
    );
    assert!(
        snapshot
            .items
            .iter()
            .any(|item| item.content == "Continued answer")
    );
    assert_eq!(snapshot.turns.len(), 2);
    assert!(
        snapshot
            .turns
            .iter()
            .all(|turn| turn.status == TurnStatus::Completed)
    );
    let history = reopened.load(&id).unwrap();
    assert!(history.iter().any(|event| matches!(&event.event,
        AppEvent::PromptContinued { turn_id } if turn_id == &continued)));
}

#[test]
fn streaming_updates_mutate_single_items_and_terminal_commit_finishes_them() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    for (sequence, text) in [(4, "one "), (5, "two"), (6, " three")] {
        store
            .append(&envelope(
                &id,
                sequence,
                AppEvent::TextDelta {
                    turn_id: turn.clone(),
                    text: text.into(),
                },
            ))
            .expect("stream checkpoint");
    }
    store
        .append(&envelope(
            &id,
            7,
            AppEvent::TurnCompleted {
                turn_id: turn.clone(),
            },
        ))
        .expect("complete");
    let snapshot = store.thread_snapshot(&id, None, 10).expect("snapshot");
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(snapshot.items[1].content, "one two three");
    assert_eq!(snapshot.items[1].status, TimelineItemStatus::Completed);
    assert_eq!(snapshot.turns[0].status, TurnStatus::Completed);
    assert_eq!(snapshot.thread.lifecycle, ThreadLifecycle::Ready);
}

#[test]
fn steering_preserves_same_turn_chronology_after_restart() {
    let directory = tempdir().expect("temp dir");
    let path = directory.path().join("state.sqlite3");
    let store = SessionStore::open(&path).expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, Some("original-input"));
    let before = store
        .append(&envelope(
            &id,
            4,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: "Before steering.".into(),
            },
        ))
        .unwrap();
    let input = AppEvent::SteeringApplied {
        turn_id: turn.clone(),
        client_item_id: "steer-input".into(),
        text: "New direction".into(),
    };
    store.append(&envelope(&id, 5, input.clone())).unwrap();
    let after = store
        .append(&envelope(
            &id,
            6,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: "After steering.".into(),
            },
        ))
        .unwrap();
    assert_ne!(before.timeline_item_id, after.timeline_item_id);
    assert!(
        store.append(&envelope(&id, 7, input)).is_err(),
        "duplicate input IDs never create another message"
    );
    store
        .append(&envelope(
            &id,
            8,
            AppEvent::ResponseVerified {
                turn_id: turn.clone(),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            9,
            AppEvent::TurnCompleted {
                turn_id: turn.clone(),
            },
        ))
        .unwrap();
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.turns[0].status, TurnStatus::Completed);
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| item.content.as_str())
            .collect::<Vec<_>>(),
        vec![
            "hello",
            "Before steering.",
            "New direction",
            "After steering."
        ]
    );
    assert!(
        snapshot
            .items
            .iter()
            .all(|item| item.turn_id.as_deref() == Some(turn.to_string().as_str()))
    );
    assert_eq!(
        snapshot.items[2].client_item_id.as_deref(),
        Some("steer-input")
    );
    assert_eq!(snapshot.items[2].metadata["steering"], true);
    drop(store);
    let reopened = SessionStore::open(&path).unwrap();
    assert_eq!(snapshot, reopened.thread_snapshot(&id, None, 100).unwrap());
    let replay = reopened.load(&id).unwrap();
    assert_eq!(
        replay
            .iter()
            .filter(|event| matches!(event.event, AppEvent::TurnStarted { .. }))
            .count(),
        1
    );
    assert_eq!(
        replay
            .iter()
            .filter(|event| matches!(event.event, AppEvent::PromptAccepted { .. }))
            .count(),
        1
    );
    assert_eq!(
        replay
            .iter()
            .filter(|event| matches!(event.event, AppEvent::SteeringApplied { .. }))
            .count(),
        1
    );
    let mut kernel = crate::app::Kernel::default();
    kernel
        .restore_from_events(&replay)
        .expect("valid same-turn replay");
}

#[test]
fn tool_boundaries_preserve_message_segments_through_restart_and_replay() {
    let directory = tempdir().expect("temp dir");
    let path = directory.path().join("state.sqlite3");
    let store = SessionStore::open(&path).expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let mut sequence = 4;
    let mut append = |event| {
        sequence += 1;
        store
            .append(&envelope(&id, sequence, event))
            .expect("append")
    };
    let intro = append(AppEvent::TextDelta {
        turn_id: turn.clone(),
        text: "Let me check 🌍: ".into(),
    });
    for (call, text) in [
        ("search-1", "One result. "),
        ("search-2", "The news is xyz."),
    ] {
        append(AppEvent::ToolProposed {
            mcp_source: None,
            turn_id: turn.clone(),
            call_id: call.into(),
            name: "web_search".into(),
            arguments: json!({"query":"current news"}),
        });
        append(AppEvent::ToolStarted {
            call_id: call.into(),
            name: "web_search".into(),
        });
        append(AppEvent::ToolCompleted {
            call_id: call.into(),
            success: true,
        });
        append(AppEvent::ReasoningDelta {
            turn_id: turn.clone(),
            text: "Check the sources.".into(),
        });
        let delta = append(AppEvent::TextDelta {
            turn_id: turn.clone(),
            text: text.into(),
        });
        assert_ne!(delta.timeline_item_id, intro.timeline_item_id);
        let continuation = append(AppEvent::TextDelta {
            turn_id: turn.clone(),
            text: "More. ".into(),
        });
        assert_eq!(delta.timeline_item_id, continuation.timeline_item_id);
    }
    append(AppEvent::ResponseVerified {
        turn_id: turn.clone(),
    });
    append(AppEvent::TurnCompleted { turn_id: turn });
    let before = store.thread_snapshot(&id, None, 100).expect("snapshot");
    drop(store);
    let reopened = SessionStore::open(&path).expect("reopen");
    let after = reopened.thread_snapshot(&id, None, 100).expect("snapshot");
    assert_eq!(before.items, after.items);
    let visible = after
        .items
        .iter()
        .filter(|item| item.kind != TimelineItemKind::Reasoning)
        .collect::<Vec<_>>();
    assert_eq!(
        visible.iter().map(|item| item.kind).collect::<Vec<_>>(),
        vec![
            TimelineItemKind::UserMessage,
            TimelineItemKind::AssistantMessage,
            TimelineItemKind::ToolCall,
            TimelineItemKind::AssistantMessage,
            TimelineItemKind::ToolCall,
            TimelineItemKind::AssistantMessage,
        ]
    );
    assert_eq!(visible[1].content, "Let me check 🌍: ");
    assert_eq!(visible[3].content, "One result. More. ");
    assert_eq!(visible[5].content, "The news is xyz.More. ");
    assert!(
        after
            .items
            .iter()
            .filter(|item| matches!(
                item.kind,
                TimelineItemKind::AssistantMessage | TimelineItemKind::Reasoning
            ))
            .all(|item| item.metadata["terminal_verified"] == true)
    );
    let replay = reopened.load(&id).expect("runtime projection");
    let order = replay
        .iter()
        .filter_map(|event| match &event.event {
            AppEvent::TextDelta { text, .. } => Some(text.as_str()),
            AppEvent::ToolProposed { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        vec![
            "Let me check 🌍: ",
            "search-1",
            "One result. ",
            "More. ",
            "search-2",
            "The news is xyz.",
            "More. "
        ]
    );
}

#[test]
fn tool_first_response_does_not_fill_the_pre_tool_placeholder() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn.clone(),
                call_id: "search".into(),
                name: "web_search".into(),
                arguments: json!({"query":"news"}),
            },
        ))
        .expect("tool");
    let delta = store
        .append(&envelope(
            &id,
            5,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: "Unverified partial".into(),
            },
        ))
        .expect("delta");
    store
        .append(&envelope(&id, 6, AppEvent::TurnCancelled { turn_id: turn }))
        .expect("cancel");
    let snapshot = store.thread_snapshot(&id, None, 100).expect("snapshot");
    assert_eq!(snapshot.items[1].content, "");
    assert_eq!(snapshot.items[2].kind, TimelineItemKind::ToolCall);
    assert_eq!(snapshot.items[3].content, "Unverified partial");
    assert_eq!(
        delta.timeline_item_id.as_deref(),
        Some(snapshot.items[3].id.as_str())
    );
    assert_eq!(snapshot.items[3].status, TimelineItemStatus::Cancelled);
    assert_ne!(snapshot.items[3].metadata["terminal_verified"], true);
}

#[test]
fn request_receipt_binds_initial_assistant_and_reasoning_through_restart() {
    use axiom_inference::{InvocationState, RequestUsage};
    let directory = tempdir().unwrap();
    let path = directory.path().join("state.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let mut usage = RequestUsage {
        request_id: "a".repeat(32),
        turn_id: Some(turn.to_string()),
        ..RequestUsage::default()
    };
    let mut sequence = 3;
    let mut append = |event| {
        sequence += 1;
        store.append(&envelope(&id, sequence, event)).unwrap()
    };
    append(AppEvent::RequestUsageUpdated {
        usage: usage.clone(),
    });
    append(AppEvent::ReasoningDelta {
        turn_id: turn.clone(),
        text: "Synthetic reasoning".into(),
    });
    append(AppEvent::TextDelta {
        turn_id: turn.clone(),
        text: "Synthetic reply".into(),
    });
    let before = store.thread_snapshot(&id, None, 100).unwrap();
    for item in &before.items[1..] {
        assert_eq!(item.metadata["request_id"], usage.request_id);
        assert_ne!(item.metadata["terminal_verified"], true);
    }
    usage.state = InvocationState::Completed;
    usage.response_verified = true;
    usage.finish_reason = Some("length".into());
    append(AppEvent::RequestUsageUpdated {
        usage: usage.clone(),
    });
    append(AppEvent::ResponseVerified {
        turn_id: turn.clone(),
    });
    append(AppEvent::TurnCompleted { turn_id: turn });
    drop(store);
    let reopened = SessionStore::open(&path).unwrap();
    let after = reopened.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(after.items.len(), 3);
    for item in &after.items[1..] {
        assert_eq!(item.metadata["request_id"], usage.request_id);
        assert_eq!(item.metadata["terminal_verified"], true);
        assert_eq!(item.metadata["finish_reason"], "length");
        assert_eq!(item.status, TimelineItemStatus::Completed);
    }
}

#[test]
fn later_verified_request_cannot_verify_an_earlier_partial_in_the_same_turn() {
    use axiom_inference::{InvocationPurpose, InvocationState, RequestUsage};
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let mut sequence = 3;
    let mut append = |event| {
        sequence += 1;
        store.append(&envelope(&id, sequence, event)).unwrap()
    };
    let mut first = RequestUsage {
        request_id: "a".repeat(32),
        turn_id: Some(turn.to_string()),
        ..RequestUsage::default()
    };
    append(AppEvent::RequestUsageUpdated {
        usage: first.clone(),
    });
    append(AppEvent::TextDelta {
        turn_id: turn.clone(),
        text: "Unverified partial".into(),
    });
    first.state = InvocationState::Cancelled;
    append(AppEvent::RequestUsageUpdated {
        usage: first.clone(),
    });
    let mut second = RequestUsage {
        request_id: "b".repeat(32),
        state: InvocationState::Running,
        ..first.clone()
    };
    append(AppEvent::RequestUsageUpdated {
        usage: second.clone(),
    });
    append(AppEvent::RequestUsageUpdated {
        usage: RequestUsage {
            request_id: "c".repeat(32),
            purpose: InvocationPurpose::Compaction,
            ..second.clone()
        },
    });
    append(AppEvent::RequestUsageUpdated {
        usage: RequestUsage {
            request_id: "d".repeat(32),
            turn_id: Some(TurnId::new().to_string()),
            ..second.clone()
        },
    });
    append(AppEvent::TextDelta {
        turn_id: turn.clone(),
        text: "Verified new response".into(),
    });
    append(AppEvent::ReasoningDelta {
        turn_id: turn.clone(),
        text: "Verified new reasoning".into(),
    });
    second.state = InvocationState::Completed;
    second.response_verified = true;
    append(AppEvent::RequestUsageUpdated {
        usage: second.clone(),
    });
    append(AppEvent::ResponseVerified {
        turn_id: turn.clone(),
    });
    append(AppEvent::TurnCompleted { turn_id: turn });
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(snapshot.items.len(), 4);
    assert_eq!(snapshot.items[1].content, "Unverified partial");
    assert_eq!(snapshot.items[1].metadata["request_id"], first.request_id);
    assert_ne!(snapshot.items[1].metadata["terminal_verified"], true);
    for item in &snapshot.items[2..] {
        assert_eq!(item.metadata["request_id"], second.request_id);
        assert_eq!(item.metadata["terminal_verified"], true);
    }
}

#[test]
fn verified_tool_only_request_binds_its_empty_assistant_placeholder() {
    use axiom_inference::{InvocationState, RequestUsage};
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let usage = RequestUsage {
        request_id: "a".repeat(32),
        turn_id: Some(turn.to_string()),
        ..RequestUsage::default()
    };
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::RequestUsageUpdated {
                usage: usage.clone(),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            5,
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn,
                call_id: "search".into(),
                name: "web_search".into(),
                arguments: json!({"query":"synthetic"}),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::RequestUsageUpdated {
                usage: RequestUsage {
                    state: InvocationState::Completed,
                    response_verified: true,
                    ..usage.clone()
                },
            },
        ))
        .unwrap();
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    assert_eq!(snapshot.items[1].content, "");
    assert_eq!(snapshot.items[1].metadata["request_id"], usage.request_id);
    assert_eq!(snapshot.items[1].metadata["terminal_verified"], true);
}

#[test]
fn terminal_response_verification_survives_authoritative_restart() {
    let directory = tempdir().expect("temp dir");
    let path = directory.path().join("state.sqlite3");
    let id = SessionId::new();
    let turn = TurnId::new();
    let last_thought_at;
    {
        let store = SessionStore::open(&path).expect("store");
        create(&store, &id);
        begin_turn(&store, &id, &turn, None);
        store
            .append(&envelope(
                &id,
                4,
                AppEvent::TextDelta {
                    turn_id: turn.clone(),
                    text: "verified answer".into(),
                },
            ))
            .expect("answer");
        let thought = envelope(
            &id,
            5,
            AppEvent::ReasoningDelta {
                turn_id: turn.clone(),
                text: "verified reasoning".into(),
            },
        );
        last_thought_at = thought.occurred_at;
        store.append(&thought).expect("reasoning");
        store
            .append(&envelope(
                &id,
                6,
                AppEvent::ResponseVerified {
                    turn_id: turn.clone(),
                },
            ))
            .expect("terminal verification");
        store
            .append(&envelope(
                &id,
                7,
                AppEvent::TurnCompleted {
                    turn_id: turn.clone(),
                },
            ))
            .expect("complete");
    }

    let reopened = SessionStore::open(&path).expect("reopen");
    let snapshot = reopened.thread_snapshot(&id, None, 10).expect("snapshot");
    let response_items = snapshot
        .items
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                TimelineItemKind::AssistantMessage | TimelineItemKind::Reasoning
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(response_items.len(), 2);
    let reasoning = response_items
        .iter()
        .find(|item| item.kind == TimelineItemKind::Reasoning)
        .expect("stored reasoning");
    assert_eq!(
        reasoning.metadata["last_reasoning_delta_at"],
        last_thought_at.to_rfc3339()
    );
    assert!(response_items.iter().all(|item| {
        item.status == TimelineItemStatus::Completed
            && item
                .metadata
                .get("terminal_verified")
                .and_then(Value::as_bool)
                == Some(true)
    }));
}

#[test]
fn timeline_pages_are_forward_only_and_carry_authoritative_revision() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::ReasoningDelta {
                turn_id: turn.clone(),
                text: "checking".into(),
            },
        ))
        .expect("reasoning");
    let first = store.thread_snapshot(&id, None, 2).expect("first page");
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.next_cursor, Some(2));
    let second = store
        .thread_snapshot(&id, first.next_cursor, 2)
        .expect("second page");
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].kind, TimelineItemKind::Reasoning);
    assert_eq!(second.thread.revision, first.thread.revision);
    assert_eq!(second.thread.last_timeline_sequence, 3);
}

#[test]
fn thread_catalog_search_and_cursor_are_authoritative() {
    let store = SessionStore::in_memory().expect("store");
    let mut ids = Vec::new();
    for title in ["Alpha review", "Beta review", "Gamma notes"] {
        let id = SessionId::new();
        create(&store, &id);
        store.rename(&id, title).expect("title");
        ids.push(id);
    }
    let first = store
        .thread_catalog(Some("review"), false, None, 1)
        .expect("first page");
    assert_eq!(first.threads.len(), 1);
    let cursor = first.next_cursor.expect("next cursor");
    let second = store
        .thread_catalog(Some("review"), false, Some(&cursor), 1)
        .expect("second page");
    assert_eq!(second.threads.len(), 1);
    assert_ne!(first.threads[0].id, second.threads[0].id);
    assert!(second.next_cursor.is_none());
    assert!(
        store
            .thread_catalog(None, false, Some("not-a-cursor"), 10)
            .is_err()
    );
    assert_eq!(ids.len(), 3);
}

#[test]
fn message_order_ignores_operational_updates_and_paginates_empty_threads() {
    let store = SessionStore::in_memory().expect("store");
    let older = SessionId::new();
    let newer = SessionId::new();
    let empty = SessionId::new();
    let empty_two = SessionId::new();
    for id in [&older, &newer, &empty, &empty_two] {
        create(&store, id);
    }
    let turn = TurnId::new();
    let at = |id: &SessionId, time: &str, event| {
        let mut message = envelope(id, 2, event);
        message.occurred_at = time.parse().expect("timestamp");
        store.append(&message).expect("persist")
    };
    at(
        &older,
        "2026-01-01T01:00:00Z",
        AppEvent::PromptAccepted {
            attachments: Vec::new(),
            turn_id: turn.clone(),
            text: "old".into(),
        },
    );
    at(
        &newer,
        "2026-01-01T02:00:00Z",
        AppEvent::PromptAccepted {
            attachments: Vec::new(),
            turn_id: TurnId::new(),
            text: "new".into(),
        },
    );
    store.rename(&older, "Renamed today").expect("rename");
    let folder = store
        .create_collection("Folder")
        .expect("folder")
        .collection_id
        .expect("id");
    store
        .assign_thread_collection(&older, Some(&folder))
        .expect("assign");
    at(
        &older,
        "2026-01-02T00:00:00Z",
        AppEvent::BackgroundTaskChanged {
            task_id: "preflight".into(),
            state: "completed".into(),
        },
    );
    at(
        &older,
        "2026-01-02T00:00:01Z",
        AppEvent::SessionResumed {
            cwd: PathBuf::from("/tmp"),
            origin: Origin::Test,
            profile: PermissionProfile::Confirm,
        },
    );
    at(
        &older,
        "2026-01-02T00:00:02Z",
        AppEvent::TextDelta {
            turn_id: turn.clone(),
            text: String::new(),
        },
    );
    assert_eq!(
        store.list_threads(false).expect("threads")[0].id,
        newer.to_string()
    );
    assert_eq!(
        store
            .thread_summary(&older)
            .expect("summary")
            .last_message_at
            .as_deref(),
        Some("2026-01-01T01:00:00.000Z")
    );
    let revision = at(
        &older,
        "2026-01-02T03:00:00Z",
        AppEvent::TextDelta {
            turn_id: turn.clone(),
            text: "new reply".into(),
        },
    );
    assert_eq!(
        revision.last_message_at.as_deref(),
        Some("2026-01-02T03:00:00.000Z")
    );
    assert_eq!(
        store.list_threads(false).expect("threads")[0].id,
        newer.to_string()
    );
    assert_eq!(
        revision.last_user_message_at.as_deref(),
        Some("2026-01-01T01:00:00.000Z")
    );
    at(
        &older,
        "2026-01-02T03:00:01Z",
        AppEvent::TurnCompleted { turn_id: turn },
    );
    at(
        &older,
        "2026-01-03T01:00:00Z",
        AppEvent::PromptAccepted {
            attachments: Vec::new(),
            turn_id: TurnId::new(),
            text: "follow up".into(),
        },
    );
    assert_eq!(store.list_threads(false).unwrap()[0].id, older.to_string());
    let mut cursor = None;
    let mut ids = Vec::new();
    loop {
        let page = store
            .thread_catalog(None, false, cursor.as_deref(), 1)
            .expect("page");
        ids.extend(page.threads.into_iter().map(|thread| thread.id));
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let mut empty_ids = vec![empty.to_string(), empty_two.to_string()];
    empty_ids.sort();
    assert_eq!(
        ids,
        [vec![older.to_string(), newer.to_string()], empty_ids].concat()
    );
}

#[test]
fn reopening_marks_nonterminal_turns_and_items_interrupted() {
    let directory = tempdir().expect("temp dir");
    let path = directory.path().join("state.sqlite3");
    let id = SessionId::new();
    let turn = TurnId::new();
    let message_at;
    {
        let store = SessionStore::open(&path).expect("store");
        create(&store, &id);
        begin_turn(&store, &id, &turn, None);
        store
            .append(&envelope(
                &id,
                4,
                AppEvent::TextDelta {
                    turn_id: turn,
                    text: "partial".into(),
                },
            ))
            .expect("partial output");
        message_at = store.thread_summary(&id).expect("summary").last_message_at;
    }
    let reopened = SessionStore::open(&path).expect("reopen");
    let snapshot = reopened.thread_snapshot(&id, None, 10).expect("snapshot");
    assert_eq!(
        snapshot.thread.last_message_at, message_at,
        "recovery must not look like a new message"
    );
    assert_eq!(snapshot.turns[0].status, TurnStatus::Interrupted);
    assert_eq!(snapshot.items[1].status, TimelineItemStatus::Interrupted);
    assert_eq!(snapshot.items[1].content, "partial");
    assert_eq!(
        reopened
            .recovery_status(&id)
            .expect("recovery")
            .interrupted_turns,
        1
    );
}

#[test]
fn deepseek_upgrade_waits_for_the_catalog_and_only_changes_the_pre_upgrade_default_once() {
    use axiom_inference::{ModelInfo, ReasoningEffort};
    let root = tempdir().unwrap();
    let path = root.path().join("old.sqlite3");
    let previous = ModelInfo {
        id: "deepseek-v4-1-flash-1017-abliterated".into(),
        provider_id: "near".into(),
        upstream_model: "deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated".into(),
        ..ModelInfo::default()
    };
    let latest = ModelInfo {
        id: "deepseek-v4-1-flash-1214-abliterated".into(),
        provider_id: "near".into(),
        upstream_model: "deepseek-ai/DeepSeek-V4.1-Flash-1214-abliterated".into(),
        supported_reasoning_efforts: vec![ReasoningEffort::High],
        ..ModelInfo::default()
    };
    let catalog = [previous.clone(), latest.clone()];
    let id = SessionId::new();
    {
        let store = SessionStore::open(&path).unwrap();
        create(&store, &id);
        store
            .append_all_and_set_profile_preferences(
                &[envelope(
                    &id,
                    2,
                    AppEvent::ModelChanged {
                        model: previous.id.clone(),
                    },
                )],
                &previous.id,
                ThinkingLevel::High,
            )
            .unwrap();
        store.set_custom_instructions("Keep this").unwrap();
        store.lock().unwrap().execute_batch(
            "ALTER TABLE profile_preferences DROP COLUMN deepseek_1214_pending; PRAGMA user_version=11;",
        ).unwrap();
    }
    {
        let store = SessionStore::open(&path).unwrap();
        let lookalike = ModelInfo {
            provider_id: "other".into(),
            ..latest.clone()
        };
        assert!(
            store
                .upgrade_deepseek_default(&[previous.clone(), lookalike])
                .unwrap()
                .is_none()
        );
        let initial = store.new_chat_preferences(&catalog[..1]).unwrap();
        assert_eq!(initial.model.as_ref(), Some(&previous.id));
    }
    {
        let store = SessionStore::open(&path).unwrap();
        let upgraded = store.new_chat_preferences(&catalog).unwrap();
        assert_eq!(upgraded.model.as_ref(), Some(&latest.id));
        assert_eq!(upgraded.thinking_level, ThinkingLevel::High);
        assert_eq!(upgraded.custom_instructions.as_deref(), Some("Keep this"));
        assert_eq!(
            store.thread_summary(&id).unwrap().selected_model.as_ref(),
            Some(&previous.id)
        );
        assert!(store.upgrade_deepseek_default(&catalog).unwrap().is_none());
        store
            .set_profile_preferences_full(&previous.id, ThinkingLevel::High, None)
            .unwrap();
    }
    for file in [path, root.path().join("new.sqlite3")] {
        let store = SessionStore::open(&file).unwrap();
        if store.last_used_model().unwrap().is_none() {
            store.set_last_used_model(&previous.id).unwrap();
        }
        assert_eq!(
            store.new_chat_preferences(&catalog).unwrap().model.as_ref(),
            Some(&previous.id)
        );
    }
}

#[test]
fn profile_preferences_default_to_medium_and_update_together() {
    let store = SessionStore::in_memory().expect("store");
    let defaults = store.profile_preferences().expect("defaults");
    assert_eq!(defaults.model, None);
    assert_eq!(defaults.thinking_level, ThinkingLevel::Medium);
    let updated = store
        .set_profile_preferences("near/model", ThinkingLevel::High)
        .expect("update");
    assert_eq!(updated.model.as_deref(), Some("near/model"));
    assert_eq!(updated.thinking_level, ThinkingLevel::High);

    let id = SessionId::new();
    create(&store, &id);
    let (_, preferences) = store
        .append_all_and_set_profile_preferences(
            &[
                envelope(
                    &id,
                    2,
                    AppEvent::ModelChanged {
                        model: "near/medium-only".into(),
                    },
                ),
                envelope(
                    &id,
                    3,
                    AppEvent::ThinkingLevelChanged {
                        level: ThinkingLevel::Medium,
                    },
                ),
            ],
            "near/medium-only",
            ThinkingLevel::Medium,
        )
        .expect("atomic settings update");
    let thread = store.thread_snapshot(&id, None, 1).expect("thread").thread;
    assert_eq!(thread.selected_model.as_deref(), Some("near/medium-only"));
    assert_eq!(thread.thinking_level, ThinkingLevel::Medium);
    assert_eq!(preferences.model.as_deref(), Some("near/medium-only"));
    assert_eq!(preferences.thinking_level, ThinkingLevel::Medium);
}

#[test]
fn custom_instructions_persist_independently_and_freeze_per_thread() {
    let store = SessionStore::in_memory().expect("store");
    let before_id = SessionId::new();
    create(&store, &before_id);

    // Custom instructions can be saved before any model is selected.
    let saved = store
        .set_custom_instructions("  Always explain trade-offs briefly.  ")
        .expect("save instructions");
    assert_eq!(saved.model, None);
    assert_eq!(
        saved.custom_instructions.as_deref(),
        Some("Always explain trade-offs briefly.")
    );

    // Updating model/thinking preserves saved custom instructions.
    let updated_model = store
        .set_profile_preferences("near/model", ThinkingLevel::High)
        .expect("update model");
    assert_eq!(
        updated_model.custom_instructions.as_deref(),
        Some("Always explain trade-offs briefly.")
    );

    // A new thread freezes its creation-time instructions cleanly.
    let frozen_id = SessionId::new();
    store
        .append_all(&[
            envelope(
                &frozen_id,
                1,
                AppEvent::SessionCreated {
                    cwd: PathBuf::from("/tmp/project"),
                    origin: Origin::Acp,
                    profile: PermissionProfile::Web,
                },
            ),
            envelope(
                &frozen_id,
                2,
                AppEvent::CustomInstructionsSet {
                    instructions: "Always explain trade-offs briefly.".into(),
                },
            ),
        ])
        .expect("create thread with frozen instructions");

    // Changing or clearing global custom instructions never mutates existing threads.
    let cleared = store.set_custom_instructions("   \n ").expect("clear");
    assert_eq!(cleared.custom_instructions, None);

    assert_eq!(
        store
            .thread_summary(&before_id)
            .expect("before")
            .custom_instructions,
        None
    );
    assert_eq!(
        store
            .thread_summary(&frozen_id)
            .expect("frozen")
            .custom_instructions
            .as_deref(),
        Some("Always explain trade-offs briefly.")
    );
    let projected = store.load(&frozen_id).expect("load frozen");
    assert!(projected.iter().any(|entry| matches!(
        &entry.event,
        AppEvent::CustomInstructionsSet { instructions }
            if instructions == "Always explain trade-offs briefly."
    )));

    // Reject NUL bytes and over-limit inputs.
    assert!(store.set_custom_instructions("bad\0input").is_err());
    let too_long = "a".repeat(axiom_acp_extension::MAX_CUSTOM_INSTRUCTIONS_CHARS + 1);
    assert!(store.set_custom_instructions(&too_long).is_err());
}

#[test]
fn collection_mutations_return_authoritative_state_and_bump_thread_revision() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    create(&store, &id);
    let created = store.create_collection("Work").expect("collection");
    assert_eq!(created.state.revision, 1);
    let collection_id = created.collection_id.expect("collection ID");
    let assigned = store
        .assign_thread_collection(&id, Some(&collection_id))
        .expect("assign");
    assert_eq!(assigned.state.revision, 2);
    assert_eq!(
        assigned.state.collections[0].thread_ids,
        vec![id.to_string()]
    );
    assert_eq!(store.thread_revision(&id).expect("revision").revision, 2);
    let removed = store
        .delete_collection(&collection_id)
        .expect("delete collection");
    assert_eq!(removed.state.revision, 3);
    assert!(removed.state.collections.is_empty());
    assert_eq!(store.thread_revision(&id).expect("revision").revision, 3);
}

#[test]
fn collection_moves_and_deletes_keep_positions_dense() {
    let store = SessionStore::in_memory().expect("store");
    let first = store
        .create_collection("First")
        .expect("first collection")
        .collection_id
        .expect("first ID");
    let second = store
        .create_collection("Second")
        .expect("second collection")
        .collection_id
        .expect("second ID");
    let third = store
        .create_collection("Third")
        .expect("third collection")
        .collection_id
        .expect("third ID");

    let moved = store.move_collection(&third, 0).expect("move collection");
    assert_eq!(
        moved
            .state
            .collections
            .iter()
            .map(|collection| (&collection.id, collection.position))
            .collect::<Vec<_>>(),
        vec![(&third, 0), (&first, 1), (&second, 2)]
    );
    assert!(store.move_collection(&third, 3).is_err());

    let deleted = store.delete_collection(&first).expect("delete collection");
    assert_eq!(
        deleted
            .state
            .collections
            .iter()
            .map(|collection| (&collection.id, collection.position))
            .collect::<Vec<_>>(),
        vec![(&third, 0), (&second, 1)]
    );
}

#[test]
fn runtime_projection_restores_messages_without_replaying_work() {
    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: "answer".into(),
            },
        ))
        .expect("answer");
    store
        .append(&envelope(&id, 5, AppEvent::TurnCompleted { turn_id: turn }))
        .expect("complete");
    let loaded = store.load(&id).expect("load projection");
    assert!(loaded.iter().any(|event| matches!(
        &event.event,
        AppEvent::PromptAccepted { text, .. } if text == "hello"
    )));
    assert!(loaded.iter().any(|event| matches!(
        &event.event,
        AppEvent::TextDelta { text, .. } if text == "answer"
    )));
    assert!(matches!(
        loaded.last().map(|event| &event.event),
        Some(AppEvent::TurnCompleted { .. })
    ));
}

#[cfg(unix)]
#[test]
fn unix_workspace_paths_round_trip_without_unicode_loss() {
    use std::os::unix::ffi::OsStringExt as _;

    let store = SessionStore::in_memory().expect("store");
    let id = SessionId::new();
    let path = PathBuf::from(OsString::from_vec(b"/tmp/axiom-\xff".to_vec()));
    store
        .append(&envelope(
            &id,
            1,
            AppEvent::SessionCreated {
                cwd: path.clone(),
                origin: Origin::Test,
                profile: PermissionProfile::Confirm,
            },
        ))
        .expect("create");
    assert_eq!(store.thread_summary(&id).expect("thread").cwd, path);
}

#[test]
fn attachments_survive_reopen_and_revision_and_are_deleted_with_their_message() {
    let (_root, store) = routed_store();
    store.activate_account("a").unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    let files = vec![axiom_inference::PromptAttachment::File {
        name: "notes.txt".into(),
        file: axiom_inference::FileContent {
            name: "notes.txt".into(),
            mime_type: "text/plain".into(),
            data: "bG9jYWwgZmlsZSBjb250ZW50cw==".into(),
        },
    }];
    store
        .append_prompt_revision(
            &[envelope(
                &id,
                2,
                AppEvent::PromptAccepted {
                    turn_id: turn.clone(),
                    text: String::new(),
                    attachments: files.clone(),
                },
            )],
            Some("client-id"),
            None,
        )
        .unwrap();
    store
        .append(&envelope(&id, 3, AppEvent::TurnCompleted { turn_id: turn }))
        .unwrap();
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    let user = snapshot
        .items
        .iter()
        .find(|item| item.kind == TimelineItemKind::UserMessage)
        .unwrap();
    assert!(snapshot.thread.last_user_message_at.is_some());
    assert!(
        !serde_json::to_string(&snapshot.items)
            .unwrap()
            .contains("local file contents")
    );
    assert_eq!(store.prompt_attachments(&id, "client-id").unwrap(), files);
    store.activate_account("b").unwrap();
    assert!(store.prompt_attachments(&id, &user.id).is_err());
    store.activate_account("a").unwrap();
    assert!(store.load(&id).unwrap().iter().any(|event| matches!(&event.event, AppEvent::PromptAccepted { attachments, .. } if attachments == &files)));
    let revision = axiom_acp_extension::PromptRevision {
        user_item_id: user.id.clone(),
        expected_revision: store.thread_summary(&id).unwrap().revision,
        replace_attachments: false,
    };
    let retained = store.prompt_attachments(&id, &user.id).unwrap();
    let new_turn = TurnId::new();
    store
        .append_prompt_revision(
            &[envelope(
                &id,
                4,
                AppEvent::PromptAccepted {
                    turn_id: new_turn.clone(),
                    text: "edited".into(),
                    attachments: retained,
                },
            )],
            Some("edited-id"),
            Some(&revision),
        )
        .unwrap();
    assert!(store.prompt_attachments(&id, &user.id).is_err());
    assert_eq!(store.prompt_attachments(&id, "edited-id").unwrap(), files);
    store
        .append(&envelope(
            &id,
            5,
            AppEvent::TurnCompleted { turn_id: new_turn },
        ))
        .unwrap();
    let count: i64 = store
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM prompt_attachments", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1, "revision cascades away the replaced payload");
}

#[test]
fn version_one_store_upgrades_without_replacing_existing_history() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite3");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(SCHEMA_BASELINE).unwrap();
    drop(connection);
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let connection = store.lock().unwrap();
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    drop(connection);
    assert!(!store.load(&id).unwrap().is_empty());
}

#[test]
fn local_history_pages_bound_escaped_bytes_and_paginate_accounting_independently() {
    use axiom_inference::{InvocationState, RequestUsage};
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let mut sequence = 1;
    // Three legal 4 MiB messages expand beyond the transport's 64 MiB ceiling.
    let text = "\u{0001}".repeat(4 * 1024 * 1024);
    for _ in 0..3 {
        let turn_id = TurnId::new();
        for event in [
            AppEvent::PromptAccepted {
                turn_id: turn_id.clone(),
                text: text.clone(),
                attachments: vec![],
            },
            AppEvent::TurnStarted {
                turn_id: turn_id.clone(),
            },
            AppEvent::TurnCompleted { turn_id },
        ] {
            sequence += 1;
            store.append(&envelope(&id, sequence, event)).unwrap();
        }
    }
    for index in 0..205 {
        store
            .record_request_usage(
                &id,
                &RequestUsage {
                    request_id: format!("{index:032x}"),
                    model_id: "model".into(),
                    provider_id: "near".into(),
                    state: InvocationState::Failed,
                    ..RequestUsage::default()
                },
            )
            .unwrap();
    }
    let mut cursor = None;
    let mut usage_cursor = None;
    let mut items = vec![];
    let mut usage_ids = vec![];
    let mut page_count = 0;
    loop {
        let page = store
            .thread_page(&id, cursor, usage_cursor.as_deref(), 250)
            .unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() < 33 * 1024 * 1024);
        assert!(page.turns.is_empty());
        let more = page.next_cursor.is_some() || page.next_request_usage_cursor.is_some();
        cursor = page
            .next_cursor
            .or(Some(page.thread.last_timeline_sequence));
        usage_cursor = page
            .next_request_usage_cursor
            .or_else(|| page.request_usage.last().map(|r| r.request_id.clone()))
            .or(usage_cursor);
        items.extend(page.items);
        usage_ids.extend(page.request_usage.into_iter().map(|r| r.request_id));
        page_count += 1;
        assert!(page_count <= 4);
        if !more {
            break;
        }
    }
    assert_eq!(page_count, 3);
    assert_eq!(items.iter().filter(|item| item.content == text).count(), 3);
    assert_eq!(usage_ids.len(), 205);
    assert!(usage_ids.windows(2).all(|pair| pair[0] < pair[1]));
    // Internal recovery consumers retain their complete accounting snapshot.
    assert_eq!(
        store
            .thread_snapshot(&id, None, 1)
            .unwrap()
            .request_usage
            .len(),
        205
    );
}

#[test]
fn generated_and_edited_images_restore_from_their_owning_durable_tool_records() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let directory = tempdir().unwrap();
    let path = directory.path().join("images.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &turn, None);
    let evidence:axiom_secure_client::SecurityEvidence=serde_json::from_value(json!({
        "state":"verified","provider_id":"axiom-direct","model_id":"direct:qwen3.8-27b",
        "attestation_protocol":"synthetic-unit-fixture","e2ee_protocol":"synthetic-unit-fixture","e2ee_encryption_version":1,
        "trust_policy_version":"unit-test","verified_at_unix_seconds":1,"model_key_fingerprint":"00".repeat(32),
        "tls_spki_fingerprint":null,"checks":[],"provider_claims":[]
    })).unwrap();
    for (index, name) in [(0, "generate_image"), (1, "edit_image"), (2, "generate")] {
        let request_id = format!("{:02x}", 0x11 * (index + 1)).repeat(16);
        let raw = include_bytes!("fixtures/storage-original.png");
        let image = axiom_secure_client::GeneratedImage {
            request_id: request_id.clone(),
            data: STANDARD.encode(raw),
            mime_type: "image/png".into(),
            width: 256,
            height: 256,
            sha256: hex::encode(Sha256::digest(raw)),
            source_image_ids: if index == 0 {
                vec![]
            } else {
                vec![format!("img_{}", "11".repeat(16))]
            },
            chat_model_id: None,
            evidence: evidence.clone(),
            usage: axiom_inference::RequestUsage {
                request_id,
                provider_id: "axiom-direct".into(),
                model_id: "direct:qwen3.8-27b".into(),
                settled: true,
                response_verified: true,
                ..Default::default()
            },
        };
        let call_id = format!("image-call-{index}");
        store
            .append(&envelope(
                &id,
                10 + index * 3,
                AppEvent::ToolProposed {
                    mcp_source: None,
                    turn_id: turn.clone(),
                    call_id: call_id.clone(),
                    name: name.into(),
                    arguments: json!({"prompt":"Synthetic image"}),
                },
            ))
            .unwrap();
        store
            .append(&envelope(
                &id,
                11 + index * 3,
                AppEvent::ImageGenerated {
                    call_id: call_id.clone(),
                    image: Box::new(image),
                },
            ))
            .unwrap();
        store
            .append(&envelope(
                &id,
                12 + index * 3,
                AppEvent::ToolCompleted {
                    call_id,
                    success: true,
                },
            ))
            .unwrap();
    }
    store
        .append(&envelope(
            &id,
            20,
            AppEvent::TurnCompleted { turn_id: turn },
        ))
        .unwrap();
    drop(store);
    let reopened = SessionStore::open(&path).unwrap();
    let restored = reopened.load(&id).unwrap();
    let images = restored
        .iter()
        .filter_map(|e| {
            if let AppEvent::ImageGenerated { image, .. } = &e.event {
                Some(image)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 3);
    assert_eq!(
        images[1].source_image_ids,
        vec![format!("img_{}", "11".repeat(16))]
    );
    let catalog = crate::image_tool::ImageCatalog::default();
    for image in images {
        catalog.add_generated(image).unwrap();
    }
    assert!(catalog.resolve(&format!("img_{}", "11".repeat(16))).is_ok());
    assert!(catalog.resolve(&format!("img_{}", "22".repeat(16))).is_ok());
    assert!(
        crate::image_tool::ImageCatalog::default()
            .resolve(&format!("img_{}", "22".repeat(16)))
            .is_err()
    );
}

#[test]
fn authoritative_content_is_verbatim_while_exports_apply_redaction_and_omissions() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&store, &id);
    let text = "task-management flask-sqlalchemy sk-examplecredential123456789";
    store
        .append(&envelope(
            &id,
            2,
            AppEvent::PromptAccepted {
                turn_id: turn.clone(),
                text: text.into(),
                attachments: vec![],
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            3,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: text.into(),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn.clone(),
                call_id: "call".into(),
                name: "generate".into(),
                arguments: json!({"prompt":text}),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            5,
            AppEvent::ToolOutput {
                call_id: "call".into(),
                content: text.into(),
                truncated: false,
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::DiffAvailable {
                call_id: "call".into(),
                diff: "private-diff-payload".into(),
                truncated: false,
                files: vec![],
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    connection.execute("UPDATE timeline_items SET metadata=json_set(metadata, '$.content', json('[{\"data\":\"private-image-payload\"}]'), '$.generated_image', json('{\"data\":\"private-image-payload\"}')) WHERE kind='tool_call'", []).unwrap();
    drop(connection);
    let events = store.load(&id).unwrap();
    assert!(events.iter().any(
        |e| matches!(&e.event, AppEvent::PromptAccepted { text: saved, .. } if saved == text)
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.event, AppEvent::TextDelta { text: saved, .. } if saved == text))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.event, AppEvent::ToolOutput { content, .. } if content == text))
    );
    let full = store.export(&id).unwrap();
    assert!(!full.contains("sk-examplecredential123456789"));
    let omitted = store
        .export_with_options(
            &id,
            super::ExportOptions {
                include_tool_output: false,
                ..Default::default()
            },
        )
        .unwrap();
    for payload in ["private-image-payload", "private-diff-payload"] {
        assert!(!omitted.contains(payload));
    }
    let omitted: Value = serde_json::from_str(
        &store
            .export_with_options(
                &id,
                super::ExportOptions {
                    include_prompts: false,
                    ..Default::default()
                },
            )
            .unwrap(),
    )
    .unwrap();
    let prompt = omitted["timeline_items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "user_message")
        .unwrap();
    assert_eq!(prompt["content"], "[omitted by export policy]");
    assert_eq!(prompt["metadata"], json!({}));
    let tool = omitted["timeline_items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "tool_call")
        .unwrap();
    assert!(tool["metadata"].get("arguments").is_none());
}

#[test]
fn two_clients_preserve_live_turns_reject_conflicts_and_route_exact_turns() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let first = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    let turn = TurnId::new();
    create(&first, &id);
    begin_turn(&first, &id, &turn, None);
    for _ in 0..6 {
        let probe = SessionStore::open(&path).unwrap();
        let snapshot = probe.thread_snapshot(&id, None, 100).unwrap();
        assert_eq!(snapshot.thread.lifecycle, ThreadLifecycle::Running);
        assert_eq!(probe.recovery_status(&id).unwrap().interrupted_turns, 0);
        assert!(probe.claim_context_operation(&id).is_err());
    }
    let second = SessionStore::open(&path).unwrap();
    assert_eq!(
        second.thread_summary(&id).unwrap().lifecycle,
        ThreadLifecycle::Running
    );
    assert_eq!(second.recovery_status(&id).unwrap().interrupted_turns, 0);
    assert!(
        second
            .append(&envelope(
                &id,
                4,
                AppEvent::PromptAccepted {
                    turn_id: TurnId::new(),
                    text: "conflict".into(),
                    attachments: vec![]
                }
            ))
            .is_err()
    );
    let mut stale = envelope(
        &id,
        5,
        AppEvent::ToolOutput {
            call_id: "stale".into(),
            content: "wrong".into(),
            truncated: false,
        },
    );
    stale.turn_id = Some(TurnId::new());
    assert!(first.append(&stale).is_err());
    first
        .append(&envelope(
            &id,
            6,
            AppEvent::TurnCompleted {
                turn_id: turn.clone(),
            },
        ))
        .unwrap();
    let next = TurnId::new();
    begin_turn(&second, &id, &next, None);
    let mut late = envelope(
        &id,
        7,
        AppEvent::UsageUpdated {
            input_tokens: 900,
            output_tokens: 100,
        },
    );
    late.turn_id = Some(turn);
    assert!(second.append(&late).is_err());
    assert_eq!(
        second
            .thread_snapshot(&id, None, 100)
            .unwrap()
            .turns
            .last()
            .unwrap()
            .input_tokens,
        0
    );
}

#[test]
#[ignore = "subprocess fixture invoked by crash recovery regression"]
fn execution_lock_child_worker() {
    let Some(path) = std::env::var_os("AXIOM_W02_CRASH_DB") else {
        return;
    };
    let store = SessionStore::open(path).unwrap();
    let id: SessionId = std::env::var("AXIOM_W02_CRASH_THREAD")
        .unwrap()
        .parse()
        .unwrap();
    begin_turn(&store, &id, &TurnId::new(), None);
    std::fs::write(std::env::var_os("AXIOM_W02_CRASH_READY").unwrap(), b"ready").unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn killed_owner_is_recovered_without_interrupting_its_healthy_process() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let ready = root.path().join("ready");
    let store = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "session::tests::execution_lock_child_worker",
            "--ignored",
        ])
        .env("AXIOM_W02_CRASH_DB", &path)
        .env("AXIOM_W02_CRASH_THREAD", id.to_string())
        .env("AXIOM_W02_CRASH_READY", &ready)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !ready.exists() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("child did not acquire execution");
    }
    let observer = SessionStore::open(&path).unwrap();
    assert_eq!(observer.recovery_status(&id).unwrap().interrupted_turns, 0);
    child.kill().unwrap();
    child.wait().unwrap();
    // This client opened while the owner was healthy. Claiming a new turn
    // recovers the abandoned owner without requiring another database open.
    begin_turn(&observer, &id, &TurnId::new(), None);
    assert_eq!(observer.recovery_status(&id).unwrap().interrupted_turns, 1);
    assert!(observer.load(&id).unwrap().iter().any(|e| matches!(&e.event, AppEvent::ErrorRaised { turn_id: Some(_), message } if message.contains("previous process"))));
}

#[test]
fn canonical_history_survives_timeline_damage_and_legacy_migration_is_atomic() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let turn = TurnId::new();
    begin_turn(&store, &id, &turn, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::TextDelta {
                turn_id: turn.clone(),
                text: "authoritative assistant".into(),
            },
        ))
        .unwrap();
    store
        .append(&envelope(&id, 5, AppEvent::TurnCompleted { turn_id: turn }))
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE timeline_items SET content='presentation changed'",
            [],
        )
        .unwrap();
    assert!(store.load(&id).unwrap().iter().any(|e| matches!(&e.event, AppEvent::TextDelta { text, .. } if text == "authoritative assistant")));
    // Simulate a supported pre-v6 thread; its first write adopts the compatible
    // legacy projection while later timeline modifications cannot alter it.
    store
        .lock()
        .unwrap()
        .execute_batch("DELETE FROM model_history; DELETE FROM model_history_threads;")
        .unwrap();
    let legacy = store.load(&id).unwrap();
    assert!(legacy.iter().any(
        |e| matches!(&e.event, AppEvent::TextDelta { text, .. } if text == "presentation changed")
    ));
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::ThinkingLevelChanged {
                level: ThinkingLevel::High,
            },
        ))
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute("UPDATE timeline_items SET content='later damage'", [])
        .unwrap();
    assert!(store.load(&id).unwrap().iter().any(
        |e| matches!(&e.event, AppEvent::TextDelta { text, .. } if text == "presentation changed")
    ));
    store
        .append(&envelope(
            &id,
            7,
            AppEvent::SecurityStatusChanged {
                state: crate::app::SecurityStatus::Verified,
            },
        ))
        .unwrap();
    assert!(!store.load(&id).unwrap().iter().any(|e| matches!(
        e.event,
        AppEvent::SecurityStatusChanged { .. } | AppEvent::SecurityEvidenceUpdated { .. }
    )));
    store
        .lock()
        .unwrap()
        .execute("UPDATE model_history_threads SET version=999", [])
        .unwrap();
    assert!(
        store.load(&id).is_err(),
        "unknown authoritative versions must not fall back silently"
    );
}

#[test]
fn manual_context_operations_serialize_with_other_clients_and_turns() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let first = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&first, &id);
    let second = SessionStore::open(&path).unwrap();
    let claim = first.claim_context_operation(&id).unwrap();
    for _ in 0..6 {
        let probe = SessionStore::open(&path).unwrap();
        assert!(probe.claim_context_operation(&id).is_err());
        assert_eq!(probe.recovery_status(&id).unwrap().interrupted_turns, 0);
    }
    assert!(first.claim_context_operation(&id).is_err());
    assert!(second.claim_context_operation(&id).is_err());
    let prompt = envelope(
        &id,
        2,
        AppEvent::PromptAccepted {
            turn_id: TurnId::new(),
            text: "wait".into(),
            attachments: vec![],
        },
    );
    assert!(first.append(&prompt).is_err());
    assert!(second.append(&prompt).is_err());
    drop(claim);
    second.append(&prompt).unwrap();
    assert!(first.claim_context_operation(&id).is_err());
}

#[test]
fn earlier_turn_revisions_keep_exact_checkpoints_with_deduplicated_messages() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    let first = TurnId::new();
    create(&store, &id);
    begin_turn(&store, &id, &first, None);
    let original = json!([
        {"role":"system","content":"system"},
        {"role":"user","content":"original"},
        {"role":"assistant","content":"reply","reasoning_content":"reasoning","name":"supported name"}
    ]);
    for _ in 0..2 {
        store
            .append(&envelope(
                &id,
                4,
                AppEvent::ModelHistoryCheckpoint {
                    version: 1,
                    rejected_by: None,
                    messages: original.clone(),
                },
            ))
            .unwrap();
    }
    store
        .append(&envelope(
            &id,
            5,
            AppEvent::TurnCompleted { turn_id: first },
        ))
        .unwrap();
    let second = TurnId::new();
    begin_turn(&store, &id, &second, None);
    let mut next = original.clone();
    next.as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"next"}));
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::ModelHistoryCheckpoint {
                version: 1,
                rejected_by: None,
                messages: next,
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            7,
            AppEvent::TurnCompleted { turn_id: second },
        ))
        .unwrap();
    let count: i64 = store
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM model_messages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 4);
    let snapshot = store.thread_snapshot(&id, None, 100).unwrap();
    let second_user = snapshot
        .items
        .iter()
        .filter(|i| i.kind == TimelineItemKind::UserMessage)
        .nth(1)
        .unwrap();
    let revision = axiom_acp_extension::PromptRevision {
        user_item_id: second_user.id.clone(),
        expected_revision: snapshot.thread.revision,
        replace_attachments: false,
    };
    let before = store.history_before_user_message(&id, &revision).unwrap();
    assert!(before.iter().any(|e| matches!(&e.event, AppEvent::ModelHistoryCheckpoint { messages, .. } if messages == &original)));
    store
        .truncate_before_user_message(&id, &second_user.id, revision.expected_revision)
        .unwrap();
    assert!(store.load(&id).unwrap().iter().any(|e| matches!(&e.event, AppEvent::ModelHistoryCheckpoint { messages, .. } if messages == &original)));
    let count: i64 = store
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM model_messages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 3);
}

#[test]
fn partial_legacy_history_is_retained_instead_of_adopted_as_complete() {
    let store = SessionStore::in_memory().unwrap();
    let id = SessionId::new();
    create(&store, &id);
    {
        let connection = store.lock().unwrap();
        connection
            .execute_batch("DELETE FROM model_history; DELETE FROM model_history_threads;")
            .unwrap();
        connection.execute("WITH RECURSIVE entries(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM entries WHERE n<?2) INSERT INTO timeline_items(id,thread_id,sequence,kind,status,created_at,updated_at) SELECT 'legacy-'||n,?1,n,'notice','completed','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z' FROM entries", params![id.to_string(), i64::try_from(super::MAX_TIMELINE_ITEMS_PER_LOAD + 1).unwrap()]).unwrap();
    }
    let result = store.append(&envelope(
        &id,
        2,
        AppEvent::ThinkingLevelChanged {
            level: ThinkingLevel::High,
        },
    ));
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("original records were retained")
    );
    let connection = store.lock().unwrap();
    assert!(!super::model_history::exists(&connection, &id).unwrap());
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM timeline_items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        count,
        i64::try_from(super::MAX_TIMELINE_ITEMS_PER_LOAD + 1).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn database_symlink_alias_cannot_interrupt_a_live_owner() {
    let root = tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let alias = root.path().join("alias.sqlite");
    let owner = SessionStore::open(&path).unwrap();
    let id = SessionId::new();
    create(&owner, &id);
    begin_turn(&owner, &id, &TurnId::new(), None);
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    assert!(
        SessionStore::open(&alias).is_err(),
        "protected storage refuses symlink aliases"
    );
    let observer = SessionStore::open(&path).unwrap();
    assert_eq!(
        observer.thread_summary(&id).unwrap().lifecycle,
        ThreadLifecycle::Running
    );
    assert_eq!(observer.recovery_status(&id).unwrap().interrupted_turns, 0);
}

#[test]
fn remote_mcp_authority_changes_clear_selections_and_preserve_historical_destination() {
    use axiom_acp_extension::{
        DesktopMcpServer, DesktopMcpTool, McpAuthentication, McpRemoteConnection, McpToolSource,
    };
    let (_root, store) = routed_store();
    store.activate_account("account-a").unwrap();
    let id = SessionId::new();
    create(&store, &id);
    let original = "https://original.example.com/mcp";
    let mut server = DesktopMcpServer {
        display_name: None,
        name: "remote".into(),
        command: String::new(),
        args: vec![],
        remote: Some(McpRemoteConnection {
            url: original.into(),
            auth: McpAuthentication::None,
            client_id: None,
            client_metadata_url: None,
            http_headers: std::collections::BTreeMap::new(),
            legacy_sse: false,
        }),
        enabled: true,
        environment_keys: vec![],
        credential_id: None,
        secret_header_keys: vec![],
        secret_headers_credential_id: None,
        read_only_tools: vec![],
        tool_timeout_secs: 300,
        startup_timeout_secs: 30,
        required: false,
        cwd: None,
        tools: vec![DesktopMcpTool {
            name: "mcp__remote__echo".into(),
            remote_name: None,
            description: "Echo".into(),
            schema_hash: "hash".into(),
        }],
        tool_count: 1,
        prompts: vec![],
        supports_resources: false,
        transport_used: None,
        catalog_stale: false,
        diagnostics: None,
        status: "tested".into(),
        error: None,
    };
    store
        .save_desktop_mcp(0, vec![server.clone()], None)
        .unwrap();
    store
        .save_desktop_mcp(
            1,
            vec![server.clone()],
            Some((&id, vec!["mcp__remote__echo".into()])),
        )
        .unwrap();
    let turn = TurnId::new();
    begin_turn(&store, &id, &turn, None);
    store
        .append(&envelope(
            &id,
            4,
            AppEvent::ToolProposed {
                turn_id: turn.clone(),
                call_id: "call".into(),
                name: "mcp__remote__echo".into(),
                arguments: json!({"value":"hello"}),
                mcp_source: Some(McpToolSource {
                    server: "remote".into(),
                    destination: Some(original.into()),
                }),
            },
        ))
        .unwrap();
    let pending = store.thread_snapshot(&id, None, 500).unwrap();
    let pending = pending
        .items
        .iter()
        .find(|item| item.external_id.as_deref() == Some("call"))
        .unwrap();
    assert_eq!(pending.metadata["started"], false);
    store
        .append(&envelope(
            &id,
            5,
            AppEvent::ToolStarted {
                call_id: "call".into(),
                name: "mcp__remote__echo".into(),
            },
        ))
        .unwrap();
    server.remote.as_mut().unwrap().url = "https://replacement.example.com/mcp".into();
    store.save_desktop_mcp(2, vec![server], None).unwrap();
    assert!(
        store
            .desktop_mcp_snapshot(Some(&id))
            .unwrap()
            .selected_tools
            .is_empty()
    );
    let saved = store.thread_snapshot(&id, None, 500).unwrap();
    let saved = saved
        .items
        .iter()
        .find(|item| item.external_id.as_deref() == Some("call"))
        .unwrap();
    assert_eq!(saved.metadata["mcp_source"]["destination"], original);
    assert_eq!(saved.metadata["started"], true);
    store
        .append(&envelope(
            &id,
            6,
            AppEvent::ToolProposed {
                turn_id: turn.clone(),
                call_id: "denied".into(),
                name: "mcp__remote__echo".into(),
                arguments: json!({"value":"declined"}),
                mcp_source: Some(McpToolSource {
                    server: "remote".into(),
                    destination: Some(original.into()),
                }),
            },
        ))
        .unwrap();
    store
        .append(&envelope(
            &id,
            7,
            AppEvent::ToolCompleted {
                call_id: "denied".into(),
                success: false,
            },
        ))
        .unwrap();
    store
        .append(&envelope(&id, 8, AppEvent::TurnCompleted { turn_id: turn }))
        .unwrap();
    assert!(!store.load(&id).unwrap().iter().any(
        |event| matches!(&event.event, AppEvent::ToolStarted {call_id,..} if call_id == "denied")
    ));
}

#[test]
fn a_2500_tool_catalog_paginates_and_keeps_server_selections() {
    use crate::desktop_mcp::CatalogToolEntry;
    use crate::session::mcp::DesktopMcpSelectionWrite;
    use axiom_acp_extension::{DesktopMcpServer, DesktopMcpServerSelection, DesktopMcpTool};

    let (_root, store) = routed_store();
    store.activate_account("account-scale").unwrap();
    let thread = SessionId::new();
    create(&store, &thread);

    // 1. Build a 2,500-tool catalog entry set for a single server and persist via v2 catalog writer.
    let mut catalog = Vec::with_capacity(2_500);
    for idx in 0..2_500usize {
        let remote_name = if idx == 1_337 {
            "create_github_enterprise_pull_request_review_comment_for_compliance_audit".to_owned()
        } else {
            format!("endpoint_action_{idx:04}")
        };
        let public_name = format!("mcp__mega__tool_{idx:04}");
        catalog.push(CatalogToolEntry {
            server_name: "mega".into(),
            public_name,
            remote_name,
            description: format!("Tool number {idx} for scaling test"),
            input_schema: json!({
                "type": "object",
                "properties": { "id": { "type": "string" } }
            }),
            schema_hash: format!("hash_{idx:04}"),
        });
    }
    let inline_preview: Vec<DesktopMcpTool> = catalog
        .iter()
        .take(200)
        .map(|e| DesktopMcpTool {
            name: e.public_name.clone(),
            remote_name: Some(e.remote_name.clone()),
            description: e.description.clone(),
            schema_hash: e.schema_hash.clone(),
        })
        .collect();
    let server = DesktopMcpServer {
        display_name: Some("Mega Enterprise".into()),
        remote: None,
        name: "mega".into(),
        command: "/usr/bin/true".into(),
        args: vec![],
        enabled: true,
        environment_keys: vec![],
        credential_id: None,
        secret_header_keys: vec![],
        secret_headers_credential_id: None,
        read_only_tools: vec![],
        tool_timeout_secs: 300,
        startup_timeout_secs: 15,
        required: false,
        cwd: None,
        tool_count: catalog.len(),
        tools: inline_preview,
        prompts: vec![],
        supports_resources: false,
        transport_used: Some("stdio".into()),
        catalog_stale: false,
        diagnostics: None,
        status: "tested".into(),
        error: None,
    };

    store
        .save_desktop_mcp_with_catalog(0, vec![server.clone()], Some(("mega", catalog)), None)
        .expect("save 2500-tool catalog");

    let snap = store.desktop_mcp_snapshot(Some(&thread)).unwrap();
    assert_eq!(snap.revision, 1);
    assert_eq!(snap.servers[0].tool_count, 2_500);
    assert!(
        snap.servers[0].tools.len() <= 200,
        "snapshot inline tools must remain bounded"
    );

    // 2. Paginated list_tools returns pages + search hits beyond the 200-tool inline preview.
    let page1 = store.desktop_mcp_list_tools("mega", None, 0, 50).unwrap();
    assert_eq!(page1.total, 2_500);
    assert_eq!(page1.tools.len(), 50);
    assert_eq!(page1.next_offset, Some(50));

    let searched = store
        .desktop_mcp_list_tools("mega", Some("compliance_audit"), 0, 20)
        .unwrap();
    assert_eq!(searched.total, 1);
    assert_eq!(searched.tools[0].name, "mcp__mega__tool_1337");
    assert_eq!(
        searched.tools[0].remote_name.as_deref(),
        Some("create_github_enterprise_pull_request_review_comment_for_compliance_audit")
    );

    // 3. Compact ServerSelection::All selects all 2,500 tools without serializing 2,500 strings.
    let mut sel_all = std::collections::BTreeMap::new();
    sel_all.insert("mega".into(), DesktopMcpServerSelection::All);
    store
        .save_desktop_mcp_with_catalog(
            1,
            vec![server.clone()],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(&thread, sel_all)),
        )
        .expect("save ServerSelection::All");
    let turn_all = store
        .desktop_mcp_turn_catalog(&thread, 2)
        .unwrap()
        .expect("turn catalog present");
    assert_eq!(turn_all.catalog.len(), 2_500);
    assert!(turn_all.legacy_unindexed_servers.is_empty());

    // 4. Compact ServerSelection::Exclude excludes specific tools cleanly.
    let mut sel_excl = std::collections::BTreeMap::new();
    sel_excl.insert(
        "mega".into(),
        DesktopMcpServerSelection::Exclude {
            tools: vec!["mcp__mega__tool_1337".into()],
        },
    );
    store
        .save_desktop_mcp_with_catalog(
            2,
            vec![server],
            None,
            Some(DesktopMcpSelectionWrite::ByServer(&thread, sel_excl)),
        )
        .expect("save ServerSelection::Exclude");
    let turn_excl = store
        .desktop_mcp_turn_catalog(&thread, 3)
        .unwrap()
        .expect("turn catalog present");
    assert_eq!(turn_excl.catalog.len(), 2_499);
    assert!(
        !turn_excl
            .catalog
            .iter()
            .any(|e| e.public_name == "mcp__mega__tool_1337")
    );
}
