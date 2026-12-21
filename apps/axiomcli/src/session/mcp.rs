use std::collections::{BTreeMap, BTreeSet};

use super::{SessionStore, codec::storage_error};
use crate::{
    AxiomError, Result,
    app::SessionId,
    desktop_mcp::{CatalogToolEntry, DesktopMcpState, response},
};
use axiom_acp_extension::{
    DesktopMcpResponse, DesktopMcpServer, DesktopMcpServerSelection, DesktopMcpTool,
    DesktopMcpToolPage,
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_MCP_SERVERS: usize = 128;
pub(crate) const MAX_MCP_TOOLS_ACCOUNT: usize = 8_192;
pub(crate) const MAX_INLINE_TOOLS_PER_SERVER: usize = 200;
pub(crate) const MAX_INLINE_TOOLS_TOTAL: usize = 512;
const MAX_MCP_STATE_BYTES: usize = 4 * 1024 * 1024;
const MAX_MCP_CATALOG_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredThreadSelectionV2 {
    version: u8,
    servers: BTreeMap<String, DesktopMcpServerSelection>,
}

pub(crate) enum DesktopMcpSelectionWrite<'a> {
    Flat(&'a SessionId, Vec<String>),
    ByServer(&'a SessionId, BTreeMap<String, DesktopMcpServerSelection>),
}

pub(crate) struct ResolvedDesktopMcpTurn {
    pub servers: Vec<DesktopMcpServer>,
    pub selected_tools: BTreeSet<String>,
    pub schemas: BTreeMap<String, String>,
    pub catalog: Vec<CatalogToolEntry>,
    pub legacy_unindexed_servers: BTreeSet<String>,
}

enum ParsedThreadSelection {
    Flat(Vec<String>),
    ByServer(BTreeMap<String, DesktopMcpServerSelection>),
}

fn parse_thread_selection(raw: &str) -> Result<ParsedThreadSelection> {
    let trimmed = raw.trim();
    if trimmed.starts_with('[') {
        let flat: Vec<String> = serde_json::from_str(trimmed)?;
        Ok(ParsedThreadSelection::Flat(flat))
    } else {
        let v2: StoredThreadSelectionV2 = serde_json::from_str(trimmed)?;
        Ok(ParsedThreadSelection::ByServer(v2.servers))
    }
}

fn load_catalog_for_server(
    connection: &Connection,
    server_name: &str,
) -> Result<Vec<CatalogToolEntry>> {
    let mut stmt = connection
        .prepare(
            "SELECT server_name, public_name, remote_name, description, input_schema, schema_hash \
             FROM desktop_mcp_catalog WHERE server_name=?1 ORDER BY public_name ASC",
        )
        .map_err(storage_error)?;
    let rows = stmt
        .query_map([server_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(storage_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage_error)?;
    let mut entries = Vec::with_capacity(rows.len());
    for (server_name, public_name, remote_name, description, input_schema_raw, schema_hash) in rows
    {
        let input_schema: serde_json::Value = serde_json::from_str(&input_schema_raw)?;
        entries.push(CatalogToolEntry {
            server_name,
            public_name,
            remote_name,
            description,
            input_schema,
            schema_hash,
        });
    }
    Ok(entries)
}

fn load_catalog_counts(connection: &Connection) -> Result<BTreeMap<String, usize>> {
    let mut stmt = connection
        .prepare("SELECT server_name, COUNT(*) FROM desktop_mcp_catalog GROUP BY server_name")
        .map_err(storage_error)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(storage_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage_error)?;
    Ok(rows
        .into_iter()
        .map(|(name, count)| (name, usize::try_from(count).unwrap_or(0)))
        .collect())
}

fn load_catalog_summary_tools(
    connection: &Connection,
    server_name: &str,
    limit: usize,
) -> Result<Vec<DesktopMcpTool>> {
    let mut stmt = connection
        .prepare(
            "SELECT public_name, remote_name, description, schema_hash \
             FROM desktop_mcp_catalog WHERE server_name=?1 ORDER BY public_name ASC LIMIT ?2",
        )
        .map_err(storage_error)?;
    let rows = stmt
        .query_map(
            rusqlite::params![server_name, i64::try_from(limit).unwrap_or(i64::MAX)],
            |row| {
                Ok(DesktopMcpTool {
                    name: row.get(0)?,
                    remote_name: Some(row.get(1)?),
                    description: row.get(2)?,
                    schema_hash: row.get(3)?,
                })
            },
        )
        .map_err(storage_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage_error)?;
    Ok(rows)
}

fn server_all_tool_names(
    connection: &Connection,
    server: &DesktopMcpServer,
) -> Result<Vec<DesktopMcpTool>> {
    let mut stmt = connection
        .prepare(
            "SELECT public_name, remote_name, description, schema_hash \
             FROM desktop_mcp_catalog WHERE server_name=?1 ORDER BY public_name ASC",
        )
        .map_err(storage_error)?;
    let rows = stmt
        .query_map([&server.name], |row| {
            Ok(DesktopMcpTool {
                name: row.get(0)?,
                remote_name: Some(row.get(1)?),
                description: row.get(2)?,
                schema_hash: row.get(3)?,
            })
        })
        .map_err(storage_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage_error)?;
    if !rows.is_empty() {
        return Ok(rows);
    }
    Ok(server.tools.clone())
}

fn selection_to_server_map(
    connection: &Connection,
    state: &DesktopMcpState,
    parsed: ParsedThreadSelection,
) -> Result<(Vec<String>, BTreeMap<String, DesktopMcpServerSelection>)> {
    match parsed {
        ParsedThreadSelection::Flat(flat) => {
            let flat_set: BTreeSet<&str> = flat.iter().map(String::as_str).collect();
            let mut server_selections = BTreeMap::new();
            for server in state.servers.values() {
                if !server.enabled {
                    continue;
                }
                let all_tools = server_all_tool_names(connection, server)?;
                if all_tools.is_empty() {
                    continue;
                }
                let matched: Vec<String> = all_tools
                    .iter()
                    .filter(|t| flat_set.contains(t.name.as_str()))
                    .map(|t| t.name.clone())
                    .collect();
                if matched.is_empty() {
                    continue;
                }
                if matched.len() == all_tools.len() {
                    server_selections.insert(server.name.clone(), DesktopMcpServerSelection::All);
                } else {
                    server_selections.insert(
                        server.name.clone(),
                        DesktopMcpServerSelection::Include { tools: matched },
                    );
                }
            }
            Ok((flat, server_selections))
        }
        ParsedThreadSelection::ByServer(server_selections) => {
            let mut flat = Vec::new();
            let mut over_inline_cap = false;
            for (server_name, rule) in &server_selections {
                let Some(server) = state.servers.get(server_name) else {
                    continue;
                };
                if !server.enabled {
                    continue;
                }
                let all_tools = server_all_tool_names(connection, server)?;
                let chosen: Vec<String> = match rule {
                    DesktopMcpServerSelection::All => {
                        all_tools.into_iter().map(|t| t.name).collect()
                    }
                    DesktopMcpServerSelection::Include { tools } => {
                        let set: BTreeSet<&str> = tools.iter().map(String::as_str).collect();
                        all_tools
                            .into_iter()
                            .filter(|t| set.contains(t.name.as_str()))
                            .map(|t| t.name)
                            .collect()
                    }
                    DesktopMcpServerSelection::Exclude { tools } => {
                        let set: BTreeSet<&str> = tools.iter().map(String::as_str).collect();
                        all_tools
                            .into_iter()
                            .filter(|t| !set.contains(t.name.as_str()))
                            .map(|t| t.name)
                            .collect()
                    }
                };
                if flat.len() + chosen.len() > MAX_INLINE_TOOLS_TOTAL {
                    over_inline_cap = true;
                }
                if !over_inline_cap {
                    flat.extend(chosen);
                }
            }
            if over_inline_cap {
                flat.truncate(MAX_INLINE_TOOLS_TOTAL);
            }
            Ok((flat, server_selections))
        }
    }
}

fn hydrate_server_summaries(connection: &Connection, state: &mut DesktopMcpState) -> Result<()> {
    let counts = load_catalog_counts(connection)?;
    let mut inline_remaining = MAX_INLINE_TOOLS_TOTAL;
    for server in state.servers.values_mut() {
        let catalog_count = counts.get(&server.name).copied().unwrap_or(0);
        if catalog_count > 0 {
            server.tool_count = catalog_count;
            let inline_cap = MAX_INLINE_TOOLS_PER_SERVER.min(inline_remaining);
            if inline_cap > 0 {
                server.tools = load_catalog_summary_tools(connection, &server.name, inline_cap)?;
                inline_remaining = inline_remaining.saturating_sub(server.tools.len());
            } else {
                server.tools.clear();
            }
        } else {
            server.tool_count = server.tools.len();
        }
    }
    Ok(())
}

impl SessionStore {
    pub fn desktop_mcp_snapshot(&self, thread: Option<&SessionId>) -> Result<DesktopMcpResponse> {
        let connection = self.lock()?;
        let text: String = connection
            .query_row(
                "SELECT payload FROM desktop_mcp_state WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let mut state: DesktopMcpState = serde_json::from_str(&text)?;
        hydrate_server_summaries(&connection, &mut state)?;
        let (selected, server_selections) = if let Some(thread) = thread {
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .map_err(storage_error)?;
            if !exists {
                return Err(AxiomError::Storage("unknown MCP thread".into()));
            }
            let raw: Option<String> = connection
                .query_row(
                    "SELECT tools FROM desktop_mcp_threads WHERE thread_id=?1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            match raw {
                Some(raw) => {
                    let parsed = parse_thread_selection(&raw)?;
                    selection_to_server_map(&connection, &state, parsed)?
                }
                None => (Vec::new(), BTreeMap::new()),
            }
        } else {
            (Vec::new(), BTreeMap::new())
        };
        Ok(response(state, selected, server_selections, None))
    }

    pub(crate) fn desktop_mcp_list_tools(
        &self,
        server_name: &str,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<DesktopMcpToolPage> {
        let connection = self.lock()?;
        let text: String = connection
            .query_row(
                "SELECT payload FROM desktop_mcp_state WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let state: DesktopMcpState = serde_json::from_str(&text)?;
        let Some(server) = state.servers.get(server_name) else {
            return Err(AxiomError::Config("unknown MCP connection".into()));
        };
        let all = server_all_tool_names(&connection, server)?;
        let query_lower = query
            .map(|q| q.trim().to_ascii_lowercase())
            .filter(|q| !q.is_empty());
        let filtered: Vec<DesktopMcpTool> = all
            .into_iter()
            .filter(|tool| {
                query_lower.as_deref().is_none_or(|q| {
                    tool.name.to_ascii_lowercase().contains(q)
                        || tool
                            .remote_name
                            .as_deref()
                            .is_some_and(|r| r.to_ascii_lowercase().contains(q))
                        || tool.description.to_ascii_lowercase().contains(q)
                })
            })
            .collect();
        let total = filtered.len();
        let bounded_limit = limit.clamp(1, 200);
        let page: Vec<DesktopMcpTool> = filtered
            .into_iter()
            .skip(offset)
            .take(bounded_limit)
            .collect();
        let next_offset = (offset + page.len() < total).then_some(offset + page.len());
        Ok(DesktopMcpToolPage {
            server_name: server_name.to_owned(),
            total,
            offset,
            next_offset,
            tools: page,
        })
    }

    pub(crate) fn desktop_mcp_turn_catalog(
        &self,
        thread: &SessionId,
        expected: u64,
    ) -> Result<Option<ResolvedDesktopMcpTurn>> {
        let connection = self.lock()?;
        let text: String = connection
            .query_row(
                "SELECT payload FROM desktop_mcp_state WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let state: DesktopMcpState = serde_json::from_str(&text)?;
        if state.revision != expected {
            return Err(AxiomError::InvalidTransition(
                "MCP settings changed since this message was queued. Review and resend it.".into(),
            ));
        }
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)",
                [thread.to_string()],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        if !exists {
            return Err(AxiomError::Storage("unknown MCP thread".into()));
        }
        let raw: Option<String> = connection
            .query_row(
                "SELECT tools FROM desktop_mcp_threads WHERE thread_id=?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let parsed = parse_thread_selection(&raw)?;
        let mut servers = Vec::new();
        let mut selected_tools = BTreeSet::new();
        let mut schemas = BTreeMap::new();
        let mut catalog = Vec::new();
        let mut legacy_unindexed_servers = BTreeSet::new();

        match parsed {
            ParsedThreadSelection::Flat(flat) => {
                if flat.is_empty() {
                    return Ok(None);
                }
                let wanted: BTreeSet<String> = flat.into_iter().collect();
                for server in state.servers.values() {
                    if !server.enabled {
                        continue;
                    }
                    let entries = load_catalog_for_server(&connection, &server.name)?;
                    if !entries.is_empty() {
                        let matched: Vec<CatalogToolEntry> = entries
                            .into_iter()
                            .filter(|e| wanted.contains(&e.public_name))
                            .collect();
                        if !matched.is_empty() {
                            for entry in matched {
                                selected_tools.insert(entry.public_name.clone());
                                schemas
                                    .insert(entry.public_name.clone(), entry.schema_hash.clone());
                                catalog.push(entry);
                            }
                            servers.push(server.clone());
                        }
                    } else if server.tools.iter().any(|t| wanted.contains(&t.name)) {
                        for t in &server.tools {
                            if wanted.contains(&t.name) {
                                selected_tools.insert(t.name.clone());
                                schemas.insert(t.name.clone(), t.schema_hash.clone());
                            }
                        }
                        legacy_unindexed_servers.insert(server.name.clone());
                        servers.push(server.clone());
                    }
                }
            }
            ParsedThreadSelection::ByServer(server_rules) => {
                if server_rules.is_empty() {
                    return Ok(None);
                }
                for (server_name, rule) in server_rules {
                    let Some(server) = state.servers.get(&server_name) else {
                        continue;
                    };
                    if !server.enabled {
                        continue;
                    }
                    let entries = load_catalog_for_server(&connection, &server.name)?;
                    if !entries.is_empty() {
                        let matched: Vec<CatalogToolEntry> = match &rule {
                            DesktopMcpServerSelection::All => entries,
                            DesktopMcpServerSelection::Include { tools } => {
                                let set: BTreeSet<&str> =
                                    tools.iter().map(String::as_str).collect();
                                entries
                                    .into_iter()
                                    .filter(|e| set.contains(e.public_name.as_str()))
                                    .collect()
                            }
                            DesktopMcpServerSelection::Exclude { tools } => {
                                let set: BTreeSet<&str> =
                                    tools.iter().map(String::as_str).collect();
                                entries
                                    .into_iter()
                                    .filter(|e| !set.contains(e.public_name.as_str()))
                                    .collect()
                            }
                        };
                        if !matched.is_empty() {
                            for entry in matched {
                                selected_tools.insert(entry.public_name.clone());
                                schemas
                                    .insert(entry.public_name.clone(), entry.schema_hash.clone());
                                catalog.push(entry);
                            }
                            servers.push(server.clone());
                        }
                    } else if !server.tools.is_empty() {
                        let matched: Vec<&DesktopMcpTool> = match &rule {
                            DesktopMcpServerSelection::All => server.tools.iter().collect(),
                            DesktopMcpServerSelection::Include { tools } => {
                                let set: BTreeSet<&str> =
                                    tools.iter().map(String::as_str).collect();
                                server
                                    .tools
                                    .iter()
                                    .filter(|t| set.contains(t.name.as_str()))
                                    .collect()
                            }
                            DesktopMcpServerSelection::Exclude { tools } => {
                                let set: BTreeSet<&str> =
                                    tools.iter().map(String::as_str).collect();
                                server
                                    .tools
                                    .iter()
                                    .filter(|t| !set.contains(t.name.as_str()))
                                    .collect()
                            }
                        };
                        if !matched.is_empty() {
                            for t in matched {
                                selected_tools.insert(t.name.clone());
                                schemas.insert(t.name.clone(), t.schema_hash.clone());
                            }
                            legacy_unindexed_servers.insert(server.name.clone());
                            servers.push(server.clone());
                        }
                    }
                }
            }
        }

        if selected_tools.is_empty() {
            return Ok(None);
        }
        Ok(Some(ResolvedDesktopMcpTurn {
            servers,
            selected_tools,
            schemas,
            catalog,
            legacy_unindexed_servers,
        }))
    }

    #[cfg(test)]
    pub(crate) fn save_desktop_mcp(
        &self,
        expected: u64,
        servers: Vec<DesktopMcpServer>,
        selection: Option<(&SessionId, Vec<String>)>,
    ) -> Result<()> {
        let write = selection.map(|(id, tools)| DesktopMcpSelectionWrite::Flat(id, tools));
        self.save_desktop_mcp_with_catalog(expected, servers, None, write)
    }

    pub(crate) fn save_desktop_mcp_with_catalog(
        &self,
        expected: u64,
        mut servers: Vec<DesktopMcpServer>,
        updated_catalog: Option<(&str, Vec<CatalogToolEntry>)>,
        selection: Option<DesktopMcpSelectionWrite<'_>>,
    ) -> Result<()> {
        if servers.len() > MAX_MCP_SERVERS {
            return Err(AxiomError::Config(format!(
                "at most {MAX_MCP_SERVERS} MCP connections are supported"
            )));
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage_error)?;
        let text: String = transaction
            .query_row(
                "SELECT payload FROM desktop_mcp_state WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let mut state: DesktopMcpState = serde_json::from_str(&text)?;
        if state.revision != expected {
            return Err(AxiomError::InvalidTransition(
                "MCP settings changed; refresh before saving".into(),
            ));
        }
        state.revision = expected
            .checked_add(1)
            .ok_or_else(|| AxiomError::Storage("MCP revision overflow".into()))?;
        let previous = state.servers.clone();

        // Capture prior catalog tool names before modifying desktop_mcp_catalog so
        // refresh preservation and invalidation handle >200-tool servers accurately.
        let mut previous_tool_names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for old in previous.values() {
            let names: BTreeSet<String> = server_all_tool_names(&transaction, old)?
                .into_iter()
                .map(|t| t.name)
                .collect();
            previous_tool_names.insert(old.name.clone(), names);
        }

        // Update catalog table before validating global counts.
        let mut catalog_changed_servers: BTreeSet<String> = BTreeSet::new();
        if let Some((server_name, entries)) = updated_catalog {
            let old_hashes: BTreeMap<String, String> =
                load_catalog_for_server(&transaction, server_name)?
                    .into_iter()
                    .map(|e| (e.public_name, e.schema_hash))
                    .collect();
            let new_hashes: BTreeMap<String, String> = entries
                .iter()
                .map(|e| (e.public_name.clone(), e.schema_hash.clone()))
                .collect();
            if old_hashes != new_hashes {
                catalog_changed_servers.insert(server_name.to_owned());
            }
            transaction
                .execute(
                    "DELETE FROM desktop_mcp_catalog WHERE server_name=?1",
                    [server_name],
                )
                .map_err(storage_error)?;
            for entry in &entries {
                let schema_json = serde_json::to_string(&entry.input_schema)?;
                transaction
                    .execute(
                        "INSERT INTO desktop_mcp_catalog(server_name, public_name, remote_name, description, input_schema, schema_hash) \
                         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                        rusqlite::params![
                            entry.server_name,
                            entry.public_name,
                            entry.remote_name,
                            entry.description,
                            schema_json,
                            entry.schema_hash,
                        ],
                    )
                    .map_err(storage_error)?;
            }
            if let Some(srv) = servers.iter_mut().find(|s| s.name == server_name) {
                srv.tool_count = entries.len();
                srv.tools = entries
                    .iter()
                    .take(MAX_INLINE_TOOLS_PER_SERVER)
                    .map(|e| DesktopMcpTool {
                        name: e.public_name.clone(),
                        remote_name: Some(e.remote_name.clone()),
                        description: e.description.clone(),
                        schema_hash: e.schema_hash.clone(),
                    })
                    .collect();
            }
        }

        // Remove catalog entries for deleted or cleared servers.
        let active_names: BTreeSet<&str> = servers.iter().map(|s| s.name.as_str()).collect();
        for old_name in previous.keys() {
            let removed_or_cleared = !active_names.contains(old_name.as_str())
                || servers
                    .iter()
                    .find(|s| &s.name == old_name)
                    .is_some_and(|s| {
                        s.status != "tested" && s.tools.is_empty() && s.tool_count == 0
                    });
            if removed_or_cleared {
                transaction
                    .execute(
                        "DELETE FROM desktop_mcp_catalog WHERE server_name=?1",
                        [old_name],
                    )
                    .map_err(storage_error)?;
                catalog_changed_servers.insert(old_name.clone());
            }
        }

        // Enforce account-wide tool count and byte limits.
        let catalog_count: i64 = transaction
            .query_row("SELECT COUNT(*) FROM desktop_mcp_catalog", [], |r| r.get(0))
            .map_err(storage_error)?;
        let catalog_bytes: i64 = transaction
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(public_name)+LENGTH(remote_name)+LENGTH(description)+LENGTH(input_schema)+LENGTH(schema_hash)), 0) FROM desktop_mcp_catalog",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let legacy_tool_count: usize = servers
            .iter()
            .filter(|s| {
                let c: i64 = transaction
                    .query_row(
                        "SELECT COUNT(*) FROM desktop_mcp_catalog WHERE server_name=?1",
                        [&s.name],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                c == 0
            })
            .map(|s| s.tools.len())
            .sum();
        let total_tools = usize::try_from(catalog_count)
            .unwrap_or(usize::MAX)
            .saturating_add(legacy_tool_count);
        if total_tools > MAX_MCP_TOOLS_ACCOUNT
            || usize::try_from(catalog_bytes).unwrap_or(usize::MAX) > MAX_MCP_CATALOG_BYTES
            || serde_json::to_vec(&servers)?.len() > MAX_MCP_STATE_BYTES
        {
            return Err(AxiomError::Config(format!(
                "MCP connections exceed the account limit of {MAX_MCP_TOOLS_ACCOUNT} discovered tools or 32 MiB of catalog data"
            )));
        }

        state.servers = servers.into_iter().map(|s| (s.name.clone(), s)).collect();

        if let Some(sel) = selection {
            match sel {
                DesktopMcpSelectionWrite::Flat(thread, tools) => {
                    let mut available = BTreeSet::new();
                    for server in state.servers.values().filter(|s| s.enabled) {
                        for tool in server_all_tool_names(&transaction, server)? {
                            available.insert(tool.name);
                        }
                    }
                    if tools.len() > MAX_MCP_TOOLS_ACCOUNT
                        || tools.iter().any(|t| !available.contains(t))
                    {
                        return Err(AxiomError::Config(
                            "select only tools from enabled, tested MCP connections".into(),
                        ));
                    }
                    transaction
                        .execute(
                            "INSERT INTO desktop_mcp_threads(thread_id,tools) VALUES(?1,?2) \
                             ON CONFLICT(thread_id) DO UPDATE SET tools=excluded.tools",
                            rusqlite::params![thread.to_string(), serde_json::to_string(&tools)?],
                        )
                        .map_err(storage_error)?;
                }
                DesktopMcpSelectionWrite::ByServer(thread, server_selections) => {
                    let mut total_selected = 0usize;
                    for (server_name, rule) in &server_selections {
                        let Some(server) = state.servers.get(server_name) else {
                            return Err(AxiomError::Config(
                                "select only tools from enabled, tested MCP connections".into(),
                            ));
                        };
                        if !server.enabled {
                            return Err(AxiomError::Config(
                                "select only tools from enabled, tested MCP connections".into(),
                            ));
                        }
                        let available: BTreeSet<String> =
                            server_all_tool_names(&transaction, server)?
                                .into_iter()
                                .map(|t| t.name)
                                .collect();
                        if available.is_empty() {
                            return Err(AxiomError::Config(
                                "select only tools from enabled, tested MCP connections".into(),
                            ));
                        }
                        match rule {
                            DesktopMcpServerSelection::All => {
                                total_selected = total_selected.saturating_add(available.len());
                            }
                            DesktopMcpServerSelection::Include { tools } => {
                                if tools.iter().any(|t| !available.contains(t)) {
                                    return Err(AxiomError::Config(
                                        "select only tools from enabled, tested MCP connections"
                                            .into(),
                                    ));
                                }
                                total_selected = total_selected.saturating_add(tools.len());
                            }
                            DesktopMcpServerSelection::Exclude { tools } => {
                                if tools.iter().any(|t| !available.contains(t)) {
                                    return Err(AxiomError::Config(
                                        "select only tools from enabled, tested MCP connections"
                                            .into(),
                                    ));
                                }
                                total_selected = total_selected
                                    .saturating_add(available.len().saturating_sub(tools.len()));
                            }
                        }
                    }
                    if total_selected > MAX_MCP_TOOLS_ACCOUNT {
                        return Err(AxiomError::Config(format!(
                            "at most {MAX_MCP_TOOLS_ACCOUNT} MCP tools can be enabled per thread"
                        )));
                    }
                    let stored = StoredThreadSelectionV2 {
                        version: 2,
                        servers: server_selections,
                    };
                    transaction
                        .execute(
                            "INSERT INTO desktop_mcp_threads(thread_id,tools) VALUES(?1,?2) \
                             ON CONFLICT(thread_id) DO UPDATE SET tools=excluded.tools",
                            rusqlite::params![thread.to_string(), serde_json::to_string(&stored)?],
                        )
                        .map_err(storage_error)?;
                }
            }
        } else {
            // Authority, enablement, or credential changes (or empty/failed discovery)
            // invalidate affected thread selections. When only the discovered tool
            // catalog refreshes for an unchanged enabled server with non-empty tools,
            // preserve existing thread selections cleanly across both ByServer and Flat formats.
            let mut invalidated_servers: Vec<&DesktopMcpServer> = Vec::new();
            let mut refreshed_servers: Vec<(String, BTreeSet<String>, Vec<String>)> = Vec::new();
            for old in previous.values() {
                match state.servers.get(&old.name) {
                    Some(new)
                        if new.command == old.command
                            && new.args == old.args
                            && new.cwd == old.cwd
                            && new.remote == old.remote
                            && new.enabled == old.enabled
                            && new.credential_id == old.credential_id
                            && new.secret_headers_credential_id
                                == old.secret_headers_credential_id =>
                    {
                        let new_tools: Vec<String> = server_all_tool_names(&transaction, new)?
                            .into_iter()
                            .map(|t| t.name)
                            .collect();
                        let catalog_changed = catalog_changed_servers.contains(&old.name)
                            || new.tools != old.tools
                            || new.status != old.status;
                        if catalog_changed {
                            if new_tools.is_empty() || new.status != "tested" {
                                invalidated_servers.push(old);
                            } else if old.enabled {
                                let old_names = previous_tool_names
                                    .get(&old.name)
                                    .cloned()
                                    .unwrap_or_default();
                                if !old_names.is_empty() {
                                    refreshed_servers.push((
                                        old.name.clone(),
                                        old_names,
                                        new_tools,
                                    ));
                                }
                            }
                        }
                    }
                    _ => invalidated_servers.push(old),
                }
            }
            let invalidated_names: BTreeSet<&str> = invalidated_servers
                .iter()
                .map(|s| s.name.as_str())
                .collect();
            let invalidated_prefixes: Vec<String> = invalidated_servers
                .iter()
                .map(|s| format!("mcp__{}__", crate::mcp::sanitize_name(&s.name)))
                .collect();
            let invalidated_tool_names: BTreeSet<String> = invalidated_servers
                .iter()
                .flat_map(|s| {
                    previous_tool_names
                        .get(&s.name)
                        .into_iter()
                        .flatten()
                        .cloned()
                        .chain(s.tools.iter().map(|t| t.name.clone()))
                })
                .collect();
            let rows = {
                let mut statement = transaction
                    .prepare("SELECT thread_id, tools FROM desktop_mcp_threads")
                    .map_err(storage_error)?;
                statement
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(storage_error)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(storage_error)?
            };
            for (id, text) in rows {
                let updated_json = match parse_thread_selection(&text)? {
                    ParsedThreadSelection::Flat(mut selected) => {
                        selected.retain(|tool| {
                            !invalidated_tool_names.contains(tool)
                                && !invalidated_prefixes
                                    .iter()
                                    .any(|prefix| tool.starts_with(prefix))
                        });
                        for (server_name, old_names, new_names) in &refreshed_servers {
                            let prefix =
                                format!("mcp__{}__", crate::mcp::sanitize_name(server_name));
                            let (chosen, others): (Vec<String>, Vec<String>) =
                                selected.into_iter().partition(|tool| {
                                    old_names.contains(tool) || tool.starts_with(&prefix)
                                });
                            selected = others;
                            let chosen = BTreeSet::from_iter(chosen);
                            // Only a fully selected server gains its new tools.
                            let whole_server = chosen.is_superset(old_names);
                            selected.extend(
                                new_names
                                    .iter()
                                    .filter(|name| whole_server || chosen.contains(*name))
                                    .cloned(),
                            );
                        }
                        serde_json::to_string(&selected)?
                    }
                    ParsedThreadSelection::ByServer(mut servers_map) => {
                        servers_map.retain(|name, _| !invalidated_names.contains(name.as_str()));
                        for (server_name, _old_names, new_names) in &refreshed_servers {
                            let new_set: BTreeSet<&str> =
                                new_names.iter().map(String::as_str).collect();
                            let mut remove_server = false;
                            if let Some(rule) = servers_map.get_mut(server_name) {
                                match rule {
                                    DesktopMcpServerSelection::All => {}
                                    DesktopMcpServerSelection::Include { tools } => {
                                        tools.retain(|tool| new_set.contains(tool.as_str()));
                                        if tools.is_empty() {
                                            remove_server = true;
                                        }
                                    }
                                    DesktopMcpServerSelection::Exclude { tools } => {
                                        tools.retain(|tool| new_set.contains(tool.as_str()));
                                        if tools.is_empty() {
                                            *rule = DesktopMcpServerSelection::All;
                                        } else if tools.len() >= new_set.len() {
                                            remove_server = true;
                                        }
                                    }
                                }
                            }
                            if remove_server {
                                servers_map.remove(server_name);
                            }
                        }
                        serde_json::to_string(&StoredThreadSelectionV2 {
                            version: 2,
                            servers: servers_map,
                        })?
                    }
                };
                transaction
                    .execute(
                        "UPDATE desktop_mcp_threads SET tools=?2 WHERE thread_id=?1",
                        rusqlite::params![id, updated_json],
                    )
                    .map_err(storage_error)?;
            }
        }

        transaction
            .execute(
                "UPDATE desktop_mcp_state SET payload=?1 WHERE id=1",
                [serde_json::to_string(&state)?],
            )
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)?;
        Ok(())
    }
}
