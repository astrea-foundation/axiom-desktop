//! Fresh schema initialization and structural checks.

use rusqlite::Connection;

use crate::storage_progress::{self, Observer, Phase};
use crate::{AxiomError, Result};

use super::SessionStore;
use super::codec::storage_error;

pub(crate) const SCHEMA_VERSION: i64 = 12;
// Clean-slate account-scoped storage contract (`AXA3`). Installation-scoped
// pre-release databases use a different application ID and are never opened.
pub(super) const APPLICATION_ID: i64 = 0x4158_4133;
pub(crate) fn needs_maintenance(connection: &Connection) -> Result<bool> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(storage_error)?;
    // A new store has no data to convert. The ordinary schema check rejects newer versions.
    if version == 0 || version > SCHEMA_VERSION {
        return Ok(false);
    }
    if version < SCHEMA_VERSION {
        return Ok(true);
    }
    connection
        .query_row(
            "SELECT purge_pending FROM asset_maintenance WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

impl SessionStore {
    pub(super) fn initialize(&self) -> Result<()> {
        self.initialize_with_progress(&|_| {})
    }

    pub(super) fn initialize_with_progress(&self, progress: &Observer<'_>) -> Result<()> {
        let mut connection = self.lock()?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;",
            )
            .map_err(storage_error)?;
        let assets = connection.assets().clone();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let version: i64 = transaction
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(storage_error)?;
        if version > SCHEMA_VERSION {
            return Err(AxiomError::Storage(format!(
                "local state schema {version} is newer than supported schema {SCHEMA_VERSION}"
            )));
        }
        if version == 0 {
            let user_tables: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage_error)?;
            if user_tables != 0 {
                return Err(AxiomError::Storage(
                    "unversioned or pre-release local state is not compatible with AstreaAI schema v1; reset the development database".into(),
                ));
            }
        }
        if version > 0 {
            let application_id: i64 = transaction
                .query_row("PRAGMA application_id", [], |row| row.get(0))
                .map_err(storage_error)?;
            if application_id != APPLICATION_ID {
                return Err(AxiomError::Storage(
                    "local state does not belong to this AstreaAI storage contract".into(),
                ));
            }
        }
        initialize_schema(&transaction, version)?;
        let application_id: i64 = transaction
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .map_err(storage_error)?;
        if application_id != APPLICATION_ID {
            return Err(AxiomError::Storage(
                "local state schema v1 does not belong to this AstreaAI storage contract; reset the development database".into(),
            ));
        }
        validate_schema(&transaction)?;
        if version < 7 {
            super::asset_migration::migrate(
                &transaction,
                &assets,
                if version > 0 { progress } else { &|_| {} },
            )?;
            if version > 0 {
                transaction
                    .execute(
                        "UPDATE asset_maintenance SET purge_pending=1 WHERE id=1",
                        [],
                    )
                    .map_err(storage_error)?;
            }
        }
        let pending: bool = transaction
            .query_row(
                "SELECT purge_pending FROM asset_maintenance WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if pending {
            assets.verify_and_clean_with_progress(&transaction, progress)?;
        } else {
            // Ordinary opens need only metadata and orphan cleanup. Each asset
            // read still checks ownership, AEAD, length and its content hash;
            // decrypting all account media here would delay unrelated chats.
            assets.clean_orphans(&transaction)?;
        }
        transaction.commit().map_err(storage_error)?;
        if pending {
            storage_progress::phase(progress, Phase::Finalizing);
            // Remove historical free-page copies as well as old WAL frames.
            // The marker survives errors/crashes and forces a retry on open.
            connection.execute_batch("VACUUM;").map_err(storage_error)?;
            let busy: i64 = connection
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
                .map_err(storage_error)?;
            if busy != 0 {
                return Err(AxiomError::Storage("Close other AstreaAI processes to finish the image storage migration; saved data was retained".into()));
            }
            connection
                .execute(
                    "UPDATE asset_maintenance SET purge_pending=0 WHERE id=1",
                    [],
                )
                .map_err(storage_error)?;
        }
        assets.collect_after_commit(&mut connection);
        connection
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
            .map_err(storage_error)?;
        Ok(())
    }
}

pub(super) fn initialize_schema(connection: &Connection, version: i64) -> Result<()> {
    if version == 0 {
        connection
            .execute_batch(SCHEMA_BASELINE)
            .map_err(storage_error)?;
    }
    if version < 2 {
        connection.execute_batch("CREATE TABLE prompt_attachments (user_item_id TEXT PRIMARY KEY REFERENCES timeline_items(id) ON DELETE CASCADE, payload TEXT NOT NULL); PRAGMA user_version=2;").map_err(storage_error)?;
    }
    if version < 3 {
        connection
            .execute_batch(
                "ALTER TABLE threads ADD COLUMN title_generation_id TEXT; PRAGMA user_version=3;",
            )
            .map_err(storage_error)?;
    }
    if version < 4 {
        connection.execute_batch("CREATE TABLE desktop_mcp_state(id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL); INSERT INTO desktop_mcp_state VALUES(1, '{\"revision\":0,\"servers\":{}}'); CREATE TABLE desktop_mcp_threads(thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE, tools TEXT NOT NULL); PRAGMA user_version=4;").map_err(storage_error)?;
    }
    if version < 5 {
        connection
            .execute_batch("ALTER TABLE turns ADD COLUMN owner_id TEXT; PRAGMA user_version=5;")
            .map_err(storage_error)?;
    }
    if version < 6 {
        connection.execute_batch("CREATE TABLE model_history_threads(thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE, version INTEGER NOT NULL); CREATE TABLE model_history(sequence INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, version INTEGER NOT NULL, turn_id TEXT, occurred_at TEXT NOT NULL, origin TEXT NOT NULL, payload TEXT NOT NULL); CREATE INDEX model_history_thread ON model_history(thread_id, sequence); CREATE TABLE model_messages(id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, digest TEXT NOT NULL, payload TEXT NOT NULL, UNIQUE(thread_id,digest)); PRAGMA user_version=6;").map_err(storage_error)?;
    }
    if version < 7 {
        connection.execute_batch("CREATE TABLE binary_assets(id TEXT PRIMARY KEY, sha256 TEXT NOT NULL UNIQUE, byte_length INTEGER NOT NULL CHECK(byte_length>=0)); CREATE TABLE asset_owners(owner TEXT NOT NULL, asset_id TEXT NOT NULL REFERENCES binary_assets(id) ON DELETE CASCADE, PRIMARY KEY(owner,asset_id)); CREATE INDEX asset_owners_asset ON asset_owners(asset_id); CREATE TABLE local_payloads(id TEXT PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE asset_maintenance(id INTEGER PRIMARY KEY CHECK(id=1), purge_pending INTEGER NOT NULL CHECK(purge_pending IN (0,1))); INSERT INTO asset_maintenance VALUES(1,0); PRAGMA user_version=7;").map_err(storage_error)?;
    }
    if version < 8 {
        connection.execute_batch("CREATE TABLE composer_items(id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('image','video')), prompt TEXT NOT NULL, aspect_ratio TEXT NOT NULL, mime_type TEXT NOT NULL, width INTEGER NOT NULL CHECK(width>0), height INTEGER NOT NULL CHECK(height>0), frames INTEGER, fps INTEGER, sha256 TEXT NOT NULL, asset_ref TEXT NOT NULL, created_at INTEGER NOT NULL); CREATE INDEX composer_items_created ON composer_items(created_at DESC); PRAGMA user_version=8;").map_err(storage_error)?;
    }
    if version < 9 {
        connection.execute_batch(
            "ALTER TABLE composer_items ADD COLUMN thumb_mime_type TEXT; \
             ALTER TABLE composer_items ADD COLUMN thumb_width INTEGER CHECK(thumb_width IS NULL OR thumb_width>0); \
             ALTER TABLE composer_items ADD COLUMN thumb_height INTEGER CHECK(thumb_height IS NULL OR thumb_height>0); \
             ALTER TABLE composer_items ADD COLUMN thumb_sha256 TEXT; \
             ALTER TABLE composer_items ADD COLUMN thumb_ref TEXT; \
             CREATE INDEX IF NOT EXISTS composer_items_created_id ON composer_items(created_at DESC, id DESC); \
             PRAGMA user_version=9;"
        ).map_err(storage_error)?;
    }
    if version < 11 {
        converge_v11(connection)?;
    }
    if version < 12 {
        // Capture eligibility once. Opening local history must not need the
        // network, and a later picker choice must never become eligible.
        connection.execute_batch(
            "ALTER TABLE profile_preferences ADD COLUMN deepseek_1214_pending INTEGER NOT NULL DEFAULT 0; \
             UPDATE profile_preferences SET deepseek_1214_pending=1 \
             WHERE selected_model='deepseek-v4-1-flash-1017-abliterated'; \
             PRAGMA user_version=12;"
        ).map_err(storage_error)?;
    }
    Ok(())
}

/// Two development builds shipped different version 10 schemas: one added the
/// MCP catalog table, the other the custom instruction columns. Version 11
/// adds whichever parts are missing, so version 9 and both version 10 variants
/// end up identical. The caller's transaction makes the step all or nothing.
fn converge_v11(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS desktop_mcp_catalog( \
               server_name TEXT NOT NULL, \
               public_name TEXT NOT NULL, \
               remote_name TEXT NOT NULL, \
               description TEXT NOT NULL, \
               input_schema TEXT NOT NULL, \
               schema_hash TEXT NOT NULL, \
               PRIMARY KEY(server_name, public_name) \
             ); \
             CREATE INDEX IF NOT EXISTS desktop_mcp_catalog_server ON desktop_mcp_catalog(server_name);",
        )
        .map_err(storage_error)?;
    for (table, column) in CUSTOM_INSTRUCTION_COLUMNS {
        if !column_exists(connection, table, column)? {
            connection
                .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT;"))
                .map_err(storage_error)?;
        }
    }
    connection
        .execute_batch("PRAGMA user_version=11;")
        .map_err(storage_error)
}

const CUSTOM_INSTRUCTION_COLUMNS: [(&str, &str); 2] = [
    ("profile_preferences", "custom_instructions"),
    ("threads", "custom_instructions"),
];

fn column_exists(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            [table, column],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(super) const SCHEMA_BASELINE: &str = include_str!("schema.sql");

pub(super) fn validate_schema(connection: &Connection) -> Result<()> {
    for table in [
        "threads",
        "desktop_mcp_state",
        "desktop_mcp_threads",
        "desktop_mcp_catalog",
        "turns",
        "timeline_items",
        "prompt_attachments",
        "collections",
        "thread_collections",
        "profile_preferences",
        "collection_state",
        "request_usage",
        "model_history",
        "model_history_threads",
        "model_messages",
        "binary_assets",
        "asset_owners",
        "local_payloads",
        "asset_maintenance",
        "composer_items",
    ] {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if !exists {
            return Err(AxiomError::Storage(format!(
                "local state schema v1 is missing required table `{table}`"
            )));
        }
    }
    for (table, column) in CUSTOM_INSTRUCTION_COLUMNS
        .into_iter()
        .chain([("profile_preferences", "deepseek_1214_pending")])
    {
        if !column_exists(connection, table, column)? {
            return Err(AxiomError::Storage(format!(
                "local state schema v1 is missing required column `{table}.{column}`"
            )));
        }
    }
    Ok(())
}
