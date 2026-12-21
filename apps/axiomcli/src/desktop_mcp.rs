//! Desktop-owned MCP configuration. No tool payload crosses the hosted backend.
pub(crate) mod remote;
use crate::{AxiomError, Result, app::SessionId, config::McpServerConfig, session::SessionStore};
use axiom_acp_extension::{DesktopMcpResponse, DesktopMcpServer, DesktopMcpServerInput};
pub use remote::authorize_with_store_and_opener;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const KEYRING_SERVICE: &str = "stream.axiom.desktop.mcp";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct DesktopMcpState {
    pub revision: u64,
    pub servers: BTreeMap<String, DesktopMcpServer>,
}

/// OS credential calls cannot be cancelled. Bound the wait; immutable entries
/// ensure a late write cannot change an already accepted server configuration.
pub(crate) async fn credential_task<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::task::spawn_blocking(operation),
    )
    .await
    .map_err(|_| AxiomError::Storage("MCP system credential store timed out".into()))?
    .map_err(|_| AxiomError::Storage("MCP credential operation failed".into()))?
}

#[derive(Clone, Default)]
pub struct DesktopMcpTurn {
    pub servers: Vec<McpServerConfig>,
}

pub(crate) fn validate_input(input: &DesktopMcpServerInput) -> Result<()> {
    if input.display_name.as_ref().is_some_and(|name| {
        name.trim().is_empty()
            || name.len() > 512
            || name.chars().count() > 128
            || name.chars().any(char::is_control)
    }) {
        return Err(AxiomError::Config(
            "MCP display names must contain 1–128 visible characters".into(),
        ));
    }
    if input.name.is_empty()
        || input.name.len() > 48
        || !input
            .name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        || input.name.starts_with('_')
        || input.name.ends_with('_')
    {
        return Err(AxiomError::Config(
            "MCP names must use lowercase letters, numbers and underscores (1–48 characters)"
                .into(),
        ));
    }
    if input.remote.is_none()
        && (input.command.trim().is_empty()
            || input.command.len() > 4096
            || input.command.contains(['\0', '\n', '\r'])
            || input.args.len() > 128
            || input
                .args
                .iter()
                .any(|s| s.len() > 8192 || s.contains('\0')))
    {
        return Err(AxiomError::Config(
            "invalid MCP command or arguments".into(),
        ));
    }
    if let Some(remote) = &input.remote {
        remote::validate_connection(remote)?;
        if !input.command.is_empty()
            || !input.args.is_empty()
            || input.env.as_ref().is_some_and(|e| !e.is_empty())
        {
            return Err(AxiomError::Config(
                "remote MCP connections cannot contain process commands or environment variables"
                    .into(),
            ));
        }
        if input.bearer_token.is_some()
            && remote.auth != axiom_acp_extension::McpAuthentication::Bearer
        {
            return Err(AxiomError::Config(
                "a bearer token requires bearer authentication".into(),
            ));
        }
    } else if input.bearer_token.is_some() {
        return Err(AxiomError::Config(
            "bearer tokens are only valid for remote MCP connections".into(),
        ));
    }
    if input.bearer_token.as_ref().is_some_and(|s| {
        s.len() > 16_384
            || s.chars().any(char::is_control)
            || (!s.is_empty() && s.trim().is_empty())
    }) {
        return Err(AxiomError::Config("invalid MCP bearer token".into()));
    }
    if let Some(env) = &input.env
        && (env.len() > 64
            || env.iter().any(|(name, value)| {
                name.is_empty()
                    || name.len() > 128
                    || name.as_bytes()[0].is_ascii_digit()
                    || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    || value.len() > 16_384
                    || value.contains('\0')
            }))
    {
        return Err(AxiomError::Config(
            "invalid MCP environment variables".into(),
        ));
    }
    Ok(())
}

pub(crate) fn credential_entry(store: &SessionStore, name: &str) -> Result<keyring::Entry> {
    let account_root = store.active_desktop_cwd()?;
    let scope = Sha256::digest(account_root.as_os_str().to_string_lossy().as_bytes());
    keyring::Entry::new(KEYRING_SERVICE, &format!("{scope:x}:{name}"))
        .map_err(|_| AxiomError::Storage("MCP system credential store is unavailable".into()))
}

pub(crate) fn write_environment(
    store: &SessionStore,
    name: &str,
    env: &BTreeMap<String, String>,
) -> Result<()> {
    let entry = credential_entry(store, name)?;
    if env.is_empty() {
        return match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(AxiomError::Storage(
                "could not clear MCP credentials in the system credential store".into(),
            )),
        };
    }
    entry.set_password(&serde_json::to_string(env)?)
        .map_err(|_| AxiomError::Storage("could not save MCP credentials in the system credential store; no plaintext fallback is used".into()))
}

pub(crate) fn launch_config(
    store: &SessionStore,
    server: &DesktopMcpServer,
) -> Result<McpServerConfig> {
    if server.remote.is_some() {
        return remote::launch_config(store, server);
    }
    let env = if server.environment_keys.is_empty() {
        BTreeMap::new()
    } else {
        let id = server
            .credential_id
            .as_ref()
            .ok_or_else(|| AxiomError::Storage("MCP credential reference is missing".into()))?;
        let secret = credential_entry(store, &format!("{}:{id}", server.name))?.get_password()
            .map_err(|_| AxiomError::Storage("MCP credentials are missing or locked; edit the connection and save them again".into()))?;
        let env: BTreeMap<String, String> = serde_json::from_str(&secret).map_err(|_| {
            AxiomError::Storage("invalid MCP credentials in the system credential store".into())
        })?;
        if env.keys().cloned().collect::<Vec<_>>() != server.environment_keys {
            return Err(AxiomError::Storage(
                "MCP credentials changed; save the connection again".into(),
            ));
        }
        env
    };
    Ok(McpServerConfig {
        name: server.name.clone(),
        display_name: server.display_name.clone(),
        command: server.command.clone(),
        args: server.args.clone(),
        env,
        remote: None,
        oauth_credentials: None,
        oauth_identity: None,
        bearer_token_env: None,
        read_only_tools: Vec::new(),
        tool_timeout_secs: 300,
    })
}

pub fn turn_config(
    store: &SessionStore,
    thread: &SessionId,
    expected: u64,
) -> Result<Option<DesktopMcpTurn>> {
    let response = store.desktop_mcp_snapshot(Some(thread))?;
    if response.revision != expected {
        return Err(AxiomError::InvalidTransition(
            "MCP settings changed since this message was queued. Review and resend it.".into(),
        ));
    }
    if response.selected_tools.is_empty() {
        return Ok(None);
    }
    let tools: BTreeSet<_> = response.selected_tools.into_iter().collect();
    let mut servers = Vec::new();
    for server in response.servers {
        if server.enabled && server.tools.iter().any(|tool| tools.contains(&tool.name)) {
            servers.push(launch_config(store, &server)?);
        }
    }
    if servers.is_empty() {
        return Ok(None);
    }
    Ok(Some(DesktopMcpTurn { servers }))
}

fn write_canonical_json(value: &serde_json::Value, out: &mut Vec<u8>) {
    match value {
        serde_json::Value::Object(map) => {
            out.push(b'{');
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(left, _)| *left);
            for (index, (key, entry)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                let _ = serde_json::to_writer(&mut *out, key);
                out.push(b':');
                write_canonical_json(entry, out);
            }
            out.push(b'}');
        }
        serde_json::Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out);
            }
            out.push(b']');
        }
        primitive => {
            let _ = serde_json::to_writer(out, primitive);
        }
    }
}

/// Hash a JSON schema canonically so object key order does not affect equality
/// even when workspace feature unification enables `serde_json/preserve_order`.
#[must_use]
pub fn schema_hash(value: &serde_json::Value) -> String {
    let mut canonical = Vec::new();
    write_canonical_json(value, &mut canonical);
    format!("{:x}", Sha256::digest(&canonical))
}

pub(crate) fn response(state: DesktopMcpState, selected_tools: Vec<String>) -> DesktopMcpResponse {
    DesktopMcpResponse {
        remote_supported: true,
        revision: state.revision,
        servers: state.servers.into_values().collect(),
        selected_tools,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_input_is_bounded_and_debug_omits_credentials() {
        let mut input = DesktopMcpServerInput {
            display_name: None,
            remote: None,
            bearer_token: None,
            name: "local".into(),
            command: "server".into(),
            args: vec![],
            enabled: true,
            env: Some(BTreeMap::from([(
                "TOKEN".into(),
                "secret-token-value".into(),
            )])),
        };
        validate_input(&input).unwrap();
        assert!(!format!("{input:?}").contains("secret-token-value"));
        input
            .env
            .as_mut()
            .unwrap()
            .insert("INVALID=NAME".into(), "value".into());
        assert!(validate_input(&input).is_err());
        assert!(serde_json::from_value::<DesktopMcpServerInput>(serde_json::json!({"name":"remote","url":"https://example.invalid/mcp","enabled":true})).is_err());
    }

    #[test]
    fn remote_secrets_are_write_only_and_old_saved_connections_still_load() {
        let mut remote: DesktopMcpServerInput = serde_json::from_value(serde_json::json!({
            "name":"tracker", "displayName":"Project tracker", "enabled":true,
            "remote":{"url":"https://mcp.example.com/mcp","auth":"bearer"},
            "bearerToken":"private-fixture-value",
        }))
        .unwrap();
        validate_input(&remote).unwrap();
        assert!(!format!("{remote:?}").contains("private-fixture-value"));
        remote.bearer_token = Some("   ".into());
        assert!(validate_input(&remote).is_err());
        remote.bearer_token = Some("bad\x07token".into());
        assert!(validate_input(&remote).is_err());
        remote.bearer_token = Some(String::new());
        validate_input(&remote).unwrap();
        remote.command = "unexpected-process".into();
        assert!(validate_input(&remote).is_err());
        let old: DesktopMcpServer = serde_json::from_value(serde_json::json!({
            "name":"local","command":"server","args":[],"enabled":true,
            "environmentKeys":[],"credentialId":null,"tools":[],"status":"untested","error":null,
        }))
        .unwrap();
        assert!(old.remote.is_none());
        assert!(old.display_name.is_none());
    }

    #[test]
    fn schema_hash_is_canonical_regardless_of_object_key_order() {
        let first: serde_json::Value = serde_json::from_str(
            r#"{"type":"object","properties":{"b":{"type":"string","enum":["x","y"]},"a":{"anyOf":[{"type":"number","minimum":1},{"maximum":2,"type":"integer"}]}},"required":["a"]}"#,
        )
        .unwrap();
        let reordered: serde_json::Value = serde_json::from_str(
            r#"{"required":["a"],"properties":{"a":{"anyOf":[{"minimum":1,"type":"number"},{"type":"integer","maximum":2}]},"b":{"enum":["x","y"],"type":"string"}},"type":"object"}"#,
        )
        .unwrap();
        // Workspace feature unification enables serde_json/preserve_order, so
        // plain Value::to_string() preserves insertion order and would drift.
        assert_ne!(first.to_string(), reordered.to_string());
        assert_eq!(schema_hash(&first), schema_hash(&reordered));

        // Array order and values remain semantically significant.
        let different_array_order: serde_json::Value = serde_json::from_str(
            r#"{"type":"object","properties":{"b":{"type":"string","enum":["y","x"]},"a":{"anyOf":[{"type":"number","minimum":1},{"maximum":2,"type":"integer"}]}},"required":["a"]}"#,
        )
        .unwrap();
        assert_ne!(schema_hash(&first), schema_hash(&different_array_order));
    }
}
