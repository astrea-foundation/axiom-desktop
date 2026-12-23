//! Identifier-aware BM25 search engine for large deferred MCP tool catalogs
//! (2,000-8,192+ tools).
//!
//! Features:
//! - Splits camelCase/PascalCase, `snake_case`, kebab-case, dotted, and slash
//!   identifiers while retaining full compound tokens so exact qualified names
//!   (`mcp__server__create_pull_request`) and natural-language queries both hit.
//! - Multi-field IDF-weighted BM25 (`remote_name` > `server` > `param_names` > `description`)
//!   plus an exact-match fast lane so exact tool lookups can never drop out of top-K.
//! - Pagination (`offset`, `limit`, `total_matched`, `next_offset`) and per-server
//!   summary counts for `"*"` browsing.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    policy::{Effect, ToolAccess},
    tools::{Tool, ToolContext, ToolResult},
};

/// Name of the built-in read-only metadata tool used when connected MCP
/// servers advertise more tools (or schema bytes) than fit inline.
pub(crate) const SEARCH_MCP_TOOLS_NAME: &str = "search_mcp_tools";

#[derive(Clone, Debug)]
pub(crate) struct DeferredMcpEntry {
    pub public_name: String,
    pub server_display: String,
    pub server_slug: String,
    pub remote_name: String,
    pub description: String,
    pub param_names: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchMcpToolsArgs {
    query: String,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

/// Tokenize text across punctuation, delimiters (`_`, `-`, `.`, `/`), AND
/// camelCase/PascalCase boundaries while preserving lowercase compound words.
pub(crate) fn tokenize_identifier_aware(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_piece in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw_piece.is_empty() {
            continue;
        }
        let whole_lower = raw_piece.to_ascii_lowercase();
        let mut subtokens = Vec::new();
        let bytes = raw_piece.as_bytes();
        let mut start = 0usize;
        for i in 1..bytes.len() {
            let prev = bytes[i - 1];
            let curr = bytes[i];
            let next = bytes.get(i + 1).copied();
            let camel_split = prev.is_ascii_lowercase() && curr.is_ascii_uppercase();
            let acronym_split = prev.is_ascii_uppercase()
                && curr.is_ascii_uppercase()
                && next.is_some_and(|n| n.is_ascii_lowercase());
            let digit_split = (prev.is_ascii_alphabetic() && curr.is_ascii_digit())
                || (prev.is_ascii_digit() && curr.is_ascii_alphabetic());
            if camel_split || acronym_split || digit_split {
                subtokens.push(raw_piece[start..i].to_ascii_lowercase());
                start = i;
            }
        }
        if start > 0 && start < bytes.len() {
            subtokens.push(raw_piece[start..].to_ascii_lowercase());
        }
        out.push(whole_lower);
        for sub in subtokens {
            if !sub.is_empty() {
                out.push(sub);
            }
        }
    }
    out
}

/// Extract top-level parameter property names from a JSON Schema object.
pub(crate) fn extract_param_names(schema: &Value) -> Vec<String> {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| props.keys().take(64).cloned().collect())
        .unwrap_or_default()
}

struct IndexedDoc {
    entry: DeferredMcpEntry,
    remote_lower: String,
    public_lower: String,
    server_display_lower: String,
    server_slug_lower: String,
    /// Weighted term frequencies per field, combined into a BM25F pseudo-TF.
    term_weights: HashMap<String, f64>,
    doc_len: f64,
}

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
const WEIGHT_REMOTE_NAME: f64 = 4.0;
const WEIGHT_SERVER: f64 = 2.5;
const WEIGHT_PARAMS: f64 = 1.5;
const WEIGHT_DESCRIPTION: f64 = 1.0;

pub(crate) struct Bm25ToolIndex {
    docs: Vec<IndexedDoc>,
    idf: HashMap<String, f64>,
    avg_doc_len: f64,
}

impl Bm25ToolIndex {
    pub(crate) fn build(entries: Vec<DeferredMcpEntry>) -> Self {
        let doc_count = entries.len();
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut docs = Vec::with_capacity(doc_count);
        let mut total_len = 0.0_f64;

        for entry in entries {
            let mut term_weights: HashMap<String, f64> = HashMap::new();
            let mut seen_in_doc: HashSet<String> = HashSet::new();

            let mut add_field = |tokens: Vec<String>, weight: f64| {
                for token in tokens {
                    *term_weights.entry(token.clone()).or_insert(0.0) += weight;
                    seen_in_doc.insert(token);
                }
            };

            add_field(
                tokenize_identifier_aware(&entry.remote_name),
                WEIGHT_REMOTE_NAME,
            );
            add_field(
                tokenize_identifier_aware(&entry.server_display),
                WEIGHT_SERVER,
            );
            add_field(tokenize_identifier_aware(&entry.server_slug), WEIGHT_SERVER);
            for param in &entry.param_names {
                add_field(tokenize_identifier_aware(param), WEIGHT_PARAMS);
            }
            add_field(
                tokenize_identifier_aware(&entry.description),
                WEIGHT_DESCRIPTION,
            );

            for term in seen_in_doc {
                *df.entry(term).or_insert(0) += 1;
            }
            let doc_len: f64 = term_weights.values().sum::<f64>().max(1.0);
            total_len += doc_len;

            let remote_lower = entry.remote_name.to_ascii_lowercase();
            let public_lower = entry.public_name.to_ascii_lowercase();
            let server_display_lower = entry.server_display.to_ascii_lowercase();
            let server_slug_lower = entry.server_slug.to_ascii_lowercase();

            docs.push(IndexedDoc {
                entry,
                remote_lower,
                public_lower,
                server_display_lower,
                server_slug_lower,
                term_weights,
                doc_len,
            });
        }

        #[allow(clippy::cast_precision_loss)]
        let n = doc_count as f64;
        let avg_doc_len = if doc_count == 0 {
            1.0
        } else {
            (total_len / n).max(1.0)
        };
        let idf: HashMap<String, f64> = df
            .into_iter()
            .map(|(term, freq)| {
                #[allow(clippy::cast_precision_loss)]
                let f = freq as f64;
                // Standard Robertson/Sparck Jones BM25 IDF with +1 smoothing so
                // common terms stay positive while rare terms dominate.
                let score = ((n - f + 0.5) / (f + 0.5) + 1.0).ln();
                (term, score)
            })
            .collect();

        Self {
            docs,
            idf,
            avg_doc_len,
        }
    }

    pub(crate) fn search(
        &self,
        query: &str,
        server_filter: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> SearchResults<'_> {
        let query_trimmed = query.trim();
        let query_lower = query_trimmed.to_ascii_lowercase();
        let server_filter = server_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let candidates: Vec<&IndexedDoc> = self
            .docs
            .iter()
            .filter(|doc| {
                server_filter.as_deref().is_none_or(|filter| {
                    doc.server_slug_lower.contains(filter)
                        || doc.server_display_lower.contains(filter)
                })
            })
            .collect();

        if query_lower.is_empty() || query_lower == "*" {
            let mut sorted = candidates;
            sorted.sort_by(|a, b| a.entry.public_name.cmp(&b.entry.public_name));
            let total_matched = sorted.len();
            let page: Vec<&DeferredMcpEntry> = sorted
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|doc| &doc.entry)
                .collect();
            let next_offset = (offset + page.len() < total_matched).then_some(offset + page.len());
            return SearchResults {
                total_available: total_matched,
                total_matched,
                fallback_sample: false,
                next_offset,
                chosen: page,
            };
        }

        let raw_tokens = tokenize_identifier_aware(query_trimmed);
        let mut unique_tokens: Vec<String> = Vec::with_capacity(raw_tokens.len());
        let mut seen = HashSet::new();
        for tok in raw_tokens {
            if seen.insert(tok.clone()) {
                unique_tokens.push(tok);
            }
        }

        let mut scored: Vec<(f64, &IndexedDoc)> = Vec::new();
        for doc in &candidates {
            let mut score = 0.0_f64;

            // Exact-match fast lane: guarantees exact remote/public names always rank #1.
            if doc.remote_lower == query_lower || doc.public_lower == query_lower {
                score += 10_000.0;
            } else if doc.remote_lower.contains(&query_lower)
                || doc.public_lower.contains(&query_lower)
            {
                score += 250.0;
            }
            if doc.server_slug_lower == query_lower || doc.server_display_lower == query_lower {
                score += 100.0;
            }

            // IDF-weighted BM25 over identifier-aware tokens.
            for token in &unique_tokens {
                let idf = self.idf.get(token).copied().unwrap_or(0.0);
                if let Some(&tf) = doc.term_weights.get(token) {
                    let denom =
                        tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (doc.doc_len / self.avg_doc_len));
                    score += idf * ((tf * (BM25_K1 + 1.0)) / denom);
                } else if token.len() >= 3
                    && (doc.remote_lower.contains(token.as_str())
                        || doc.public_lower.contains(token.as_str()))
                {
                    // Mild substring fallback for partial identifier prefixes (e.g., "repo" -> "repositories").
                    score += 0.35 * idf.max(0.5);
                }
            }

            if score > 0.0 {
                scored.push((score, doc));
            }
        }

        scored.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| left.1.entry.public_name.cmp(&right.1.entry.public_name))
        });

        let total_available = candidates.len();
        if scored.is_empty() {
            let mut sample = candidates;
            sample.sort_by(|a, b| a.entry.public_name.cmp(&b.entry.public_name));
            let chosen: Vec<&DeferredMcpEntry> = sample
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|doc| &doc.entry)
                .collect();
            let next_offset =
                (offset + chosen.len() < total_available).then_some(offset + chosen.len());
            return SearchResults {
                total_available,
                total_matched: 0,
                fallback_sample: true,
                next_offset,
                chosen,
            };
        }

        let total_matched = scored.len();
        let chosen: Vec<&DeferredMcpEntry> = scored
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(_, doc)| &doc.entry)
            .collect();
        let next_offset = (offset + chosen.len() < total_matched).then_some(offset + chosen.len());
        SearchResults {
            total_available,
            total_matched,
            fallback_sample: false,
            next_offset,
            chosen,
        }
    }

    pub(crate) fn server_summary(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for doc in &self.docs {
            *counts.entry(doc.entry.server_display.clone()).or_insert(0) += 1;
        }
        counts
    }
}

pub(crate) struct SearchResults<'a> {
    pub total_available: usize,
    pub total_matched: usize,
    pub fallback_sample: bool,
    pub next_offset: Option<usize>,
    pub chosen: Vec<&'a DeferredMcpEntry>,
}

/// Pure local BM25 metadata search over MCP tools already enabled for this turn.
/// Matched tool names are recorded so `AgentEngine` appends their full JSON
/// schemas into the next inference request while preserving prompt-cache prefix stability.
pub(crate) struct SearchMcpTools {
    index: Arc<Bm25ToolIndex>,
    activated: Arc<std::sync::Mutex<Vec<String>>>,
}

impl SearchMcpTools {
    #[must_use]
    pub(crate) fn new(
        entries: Vec<DeferredMcpEntry>,
        activated: Arc<std::sync::Mutex<Vec<String>>>,
    ) -> Self {
        Self {
            index: Arc::new(Bm25ToolIndex::build(entries)),
            activated,
        }
    }
}

#[async_trait]
impl Tool for SearchMcpTools {
    fn name(&self) -> &'static str {
        SEARCH_MCP_TOOLS_NAME
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn description(&self) -> &'static str {
        "Search enabled MCP tools using BM25 keyword/identifier ranking or browse with query \"*\" and pagination (`offset`), loading their full schemas so you can call them directly on the next step."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 200,
                    "description": "Keywords, tool/parameter identifier, or \"*\" to browse enabled MCP tools."
                },
                "server": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Optional MCP server name to narrow the search."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 25,
                    "description": "Maximum number of matching tools to load (default 15, max 25)."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 10000,
                    "description": "Zero-based pagination offset into matching tools (default 0)."
                }
            }
        })
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        let _: SearchMcpToolsArgs = serde_json::from_value(arguments.clone()).map_err(|error| {
            AxiomError::Tool(format!("invalid search_mcp_tools arguments: {error}"))
        })?;
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: SearchMcpToolsArgs = serde_json::from_value(arguments).map_err(|error| {
            AxiomError::Tool(format!("invalid search_mcp_tools arguments: {error}"))
        })?;
        let limit = args.limit.unwrap_or(15).clamp(1, 25);
        let offset = args.offset.unwrap_or(0);
        let results = self
            .index
            .search(&args.query, args.server.as_deref(), offset, limit);

        {
            let mut active = self
                .activated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for entry in &results.chosen {
                active.push(entry.public_name.clone());
            }
        }

        let loaded_tools: Vec<Value> = results
            .chosen
            .iter()
            .map(|entry| {
                json!({
                    "name": entry.public_name,
                    "server": entry.server_display,
                    "remote_name": entry.remote_name,
                    "description": super::clean_and_truncate(&entry.description, 280),
                })
            })
            .collect();

        let mut payload = json!({
            "query": args.query.trim(),
            "total_available_tools": results.total_available,
            "matched_count": results.total_matched,
            "offset": offset,
            "loaded_count": loaded_tools.len(),
            "next_offset": results.next_offset,
            "fallback_sample": results.fallback_sample,
            "loaded_tools": loaded_tools,
            "note": if results.fallback_sample {
                "No exact keyword matches; loaded a sample of available tools. Try broader keywords, filter by `server`, or pass query \"*\" with `offset` to browse."
            } else {
                "Matched tools are now loaded with their full schemas and can be called directly in your next step."
            }
        });
        if args.query.trim() == "*" && offset == 0 {
            payload["servers"] = json!(self.index.server_summary());
        }
        Ok(ToolResult::success(serde_json::to_string_pretty(&payload)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_tokenizer_handles_camel_snake_and_qualified_names() {
        let tokens = tokenize_identifier_aware("mcp__github__createPullRequestV2");
        assert!(tokens.contains(&"mcp".to_owned()));
        assert!(tokens.contains(&"github".to_owned()));
        assert!(tokens.contains(&"createpullrequestv2".to_owned()));
        assert!(tokens.contains(&"create".to_owned()));
        assert!(tokens.contains(&"pull".to_owned()));
        assert!(tokens.contains(&"request".to_owned()));
        assert!(tokens.contains(&"v".to_owned()));
        assert!(tokens.contains(&"2".to_owned()));
    }

    #[test]
    fn bm25_ranks_rare_keyword_and_exact_match_above_2500_noisy_tools() {
        let mut entries = Vec::with_capacity(2505);
        for i in 0..2500 {
            entries.push(DeferredMcpEntry {
                public_name: format!("mcp__srv{}__get_list_item_{i}", i % 25),
                server_display: format!("Server {}", i % 25),
                server_slug: format!("srv{}", i % 25),
                remote_name: format!("get_list_item_{i}"),
                description: "Get and list generic records from the database".into(),
                param_names: vec!["id".into(), "limit".into()],
            });
        }
        entries.push(DeferredMcpEntry {
            public_name: "mcp__billing__voidInvoiceLedger".into(),
            server_display: "Billing".into(),
            server_slug: "billing".into(),
            remote_name: "voidInvoiceLedger".into(),
            description: "Get and list or void an unpaid invoice ledger entry".into(),
            param_names: vec!["invoice_id".into(), "idempotency_key".into()],
        });

        let index = Bm25ToolIndex::build(entries);

        // Rare keyword beats 2,500 tools sharing common "get" / "list" tokens.
        let r = index.search("get invoice void", None, 0, 5);
        assert_eq!(r.chosen[0].public_name, "mcp__billing__voidInvoiceLedger");

        // Exact remote_name match always ranks #1 even at 2,500+ tools.
        let exact = index.search("get_list_item_1999", None, 0, 5);
        assert_eq!(exact.chosen[0].remote_name, "get_list_item_1999");

        // Parameter-name matching works.
        let param = index.search("idempotency_key", None, 0, 5);
        assert_eq!(
            param.chosen[0].public_name,
            "mcp__billing__voidInvoiceLedger"
        );

        // Wildcard pagination traverses past 25 tools cleanly.
        let p1 = index.search("*", None, 0, 25);
        assert_eq!(p1.total_matched, 2501);
        assert_eq!(p1.chosen.len(), 25);
        assert_eq!(p1.next_offset, Some(25));
        let p2 = index.search("*", None, 25, 25);
        assert_eq!(p2.chosen.len(), 25);
        assert_ne!(p1.chosen[0].public_name, p2.chosen[0].public_name);
    }
}
