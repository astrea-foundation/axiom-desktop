/** @jsxRuntime automatic */
import { AlertTriangle, ArrowUpRight, Check, ChevronDown, ChevronRight, Globe2, LoaderCircle, Search, Terminal } from "lucide-react";
import { useEffect, useState } from "react";
import type {
  DesktopMcpServer,
  DesktopMcpServerSelection,
  DesktopMcpTool,
  DesktopMcpToolPage,
} from "@axiom/chat-core/viewTypes";
import { serverSelectionCount } from "./AgentModeControl";
import { RemoteMcpNotice, mcpHost } from "./McpPrivacy";

function McpCheckbox({
  checked,
  indeterminate = false,
  disabled = false,
  ariaLabel,
  className = "",
  onChange,
}: {
  checked: boolean;
  indeterminate?: boolean;
  disabled?: boolean;
  ariaLabel?: string;
  className?: string;
  onChange(checked: boolean): void;
}) {
  const active = checked || indeterminate;
  return (
    <span className={`relative inline-flex h-4 w-4 shrink-0 items-center justify-center ${className}`}>
      <input
        type="checkbox"
        aria-label={ariaLabel}
        disabled={disabled}
        checked={checked}
        ref={(element) => {
          if (element) element.indeterminate = indeterminate && !checked;
        }}
        onChange={(event) => onChange(event.target.checked)}
        className={`h-4 w-4 appearance-none rounded-[5px] border transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--ring-focus-visible)] disabled:cursor-not-allowed ${
          active
            ? "border-brand bg-brand dark:border-[var(--color-cherry)] dark:bg-[var(--color-cherry)]"
            : "border-[var(--color-border-strong)] bg-[var(--surface-tile)] hover:border-[var(--color-border-accent)]"
        } ${disabled ? "opacity-50" : "cursor-pointer"}`}
      />
      {checked ? (
        <Check
          size={11}
          strokeWidth={2.75}
          aria-hidden="true"
          className="pointer-events-none absolute text-on-brand dark:text-on-accent"
        />
      ) : indeterminate ? (
        <span
          aria-hidden="true"
          className="pointer-events-none absolute h-[1.75px] w-2 rounded-full bg-on-brand dark:bg-on-accent"
        />
      ) : null}
    </span>
  );
}

function serverStatusBadge(server: DesktopMcpServer, enabledToolCount: number, totalToolCount: number) {
  if (!server.enabled) {
    return (
      <span className="inline-flex shrink-0 items-center rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] font-medium text-[var(--color-text-tertiary)]">
        Disabled
      </span>
    );
  }
  if (totalToolCount > 0) {
    if (enabledToolCount <= 0) return null;
    return (
      <span className="inline-flex shrink-0 items-center rounded-full bg-brand/15 px-2 py-0.5 text-[11px] font-medium text-[var(--color-text-primary)] dark:bg-[var(--wash-chip)]">
        {enabledToolCount >= totalToolCount ? "Enabled" : `${enabledToolCount}/${totalToolCount}`}
      </span>
    );
  }
  if (server.status === "needs_auth") {
    return (
      <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-warning-soft px-2 py-0.5 text-[11px] font-medium text-warning-strong">
        <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-warning)]" aria-hidden="true" />
        {server.remote?.auth === "bearer" ? "Needs API token" : "Needs sign-in"}
      </span>
    );
  }
  if (server.status === "error") {
    return (
      <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-[var(--color-danger-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--color-danger-strong)]">
        <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-danger)]" aria-hidden="true" />
        Connection failed
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] font-medium text-[var(--color-text-tertiary)]">
      <span className="h-1.5 w-1.5 rounded-full bg-[var(--dot-idle)]" aria-hidden="true" />
      Not tested
    </span>
  );
}

function isToolChecked(
  server: DesktopMcpServer,
  toolName: string,
  selected: ReadonlySet<string>,
  serverSelections?: Record<string, DesktopMcpServerSelection>,
): boolean {
  const rule = serverSelections?.[server.name];
  if (rule) {
    if (rule.mode === "all") return true;
    if (rule.mode === "include") return rule.tools.includes(toolName);
    return !rule.tools.includes(toolName);
  }
  return selected.has(toolName);
}

function deriveBaseServerSelections(
  servers: DesktopMcpServer[],
  selected: ReadonlySet<string>,
  existing?: Record<string, DesktopMcpServerSelection>,
): Record<string, DesktopMcpServerSelection> {
  if (existing && Object.keys(existing).length > 0) {
    return { ...existing };
  }
  const derived: Record<string, DesktopMcpServerSelection> = {};
  for (const server of servers) {
    const total = server.toolCount ?? server.tools.length;
    if (total === 0) continue;
    const matched = server.tools.filter((t) => selected.has(t.name)).map((t) => t.name);
    if (matched.length === 0) continue;
    if (matched.length >= total) {
      derived[server.name] = { mode: "all" };
    } else {
      derived[server.name] = { mode: "include", tools: matched };
    }
  }
  return derived;
}

type ToolBrowserState = {
  query: string;
  tools: DesktopMcpTool[];
  total: number;
  nextOffset: number | null;
  loading: boolean;
  error: string | null;
};

export function McpToolSelection({
  servers = [],
  selected,
  serverSelections,
  v3Supported = false,
  disabled,
  error,
  onChange,
  onListTools,
  onManageConnections,
}: {
  servers?: DesktopMcpServer[];
  selected: string[];
  serverSelections?: Record<string, DesktopMcpServerSelection>;
  v3Supported?: boolean;
  disabled: boolean;
  error?: string;
  onChange(selected: string[], serverSelections?: Record<string, DesktopMcpServerSelection>): void;
  onListTools?: (serverName: string, query: string, offset: number, limit: number) => Promise<DesktopMcpToolPage | null>;
  onManageConnections?: () => void;
}) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [browsers, setBrowsers] = useState<Record<string, ToolBrowserState>>({});

  const selectedSet = new Set(selected);
  const remote = servers.filter((server) => !!server.remote);
  const local = servers.filter((server) => !server.remote);
  const hasRemote = remote.some((server) => serverSelectionCount(server, selectedSet, serverSelections).enabled > 0);
  const enabledCount = servers.filter((server) => serverSelectionCount(server, selectedSet, serverSelections).enabled > 0).length;

  useEffect(() => {
    setBrowsers((prev) => {
      const next: Record<string, ToolBrowserState> = {};
      for (const server of servers) {
        if (prev[server.name]) next[server.name] = prev[server.name]!;
      }
      return next;
    });
  }, [servers]);

  async function fetchToolPage(server: DesktopMcpServer, query: string, offset: number, append: boolean) {
    if (!onListTools) return;
    setBrowsers((prev) => ({
      ...prev,
      [server.name]: {
        query,
        tools: append ? (prev[server.name]?.tools ?? server.tools) : (prev[server.name]?.tools ?? server.tools),
        total: prev[server.name]?.total ?? (server.toolCount ?? server.tools.length),
        nextOffset: prev[server.name]?.nextOffset ?? null,
        loading: true,
        error: null,
      },
    }));
    try {
      const page = await onListTools(server.name, query, offset, 50);
      if (!page) {
        setBrowsers((prev) => prev[server.name] ? { ...prev, [server.name]: { ...prev[server.name]!, loading: false } } : prev);
        return;
      }
      setBrowsers((prev) => {
        const current = prev[server.name];
        const merged = append && current
          ? [...current.tools, ...page.tools.filter((t) => !current.tools.some((e) => e.name === t.name))]
          : page.tools;
        return {
          ...prev,
          [server.name]: {
            query,
            tools: merged,
            total: page.total,
            nextOffset: page.nextOffset ?? null,
            loading: false,
            error: null,
          },
        };
      });
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      setBrowsers((prev) => ({
        ...prev,
        [server.name]: {
          query,
          tools: prev[server.name]?.tools ?? server.tools,
          total: prev[server.name]?.total ?? (server.toolCount ?? server.tools.length),
          nextOffset: prev[server.name]?.nextOffset ?? null,
          loading: false,
          error: message,
        },
      }));
    }
  }

  function toggleServer(server: DesktopMcpServer, checked: boolean) {
    const prefix = `mcp__${server.name}__`;
    const serverInlineNames = new Set(server.tools.map((t) => t.name));
    const nextSelected = checked
      ? [...new Set([...selected, ...server.tools.map((tool) => tool.name)])]
      : selected.filter((name) => !serverInlineNames.has(name) && !name.startsWith(prefix));
    if (!v3Supported && !serverSelections) {
      onChange(nextSelected);
      return;
    }
    const nextRules = deriveBaseServerSelections(servers, selectedSet, serverSelections);
    if (checked) {
      nextRules[server.name] = { mode: "all" };
    } else {
      delete nextRules[server.name];
    }
    onChange(nextSelected, nextRules);
  }

  function toggleSingleTool(server: DesktopMcpServer, toolName: string, checked: boolean) {
    const total = server.toolCount ?? server.tools.length;
    const nextSelected = checked
      ? [...new Set([...selected, toolName])]
      : selected.filter((name) => name !== toolName);
    if (!v3Supported && !serverSelections) {
      onChange(nextSelected);
      return;
    }
    const nextRules = deriveBaseServerSelections(servers, selectedSet, serverSelections);
    const current = nextRules[server.name];
    if (!current) {
      if (checked) {
        nextRules[server.name] = total <= 1 ? { mode: "all" } : { mode: "include", tools: [toolName] };
      }
    } else if (current.mode === "all") {
      if (!checked) {
        if (total <= 1) delete nextRules[server.name];
        else nextRules[server.name] = { mode: "exclude", tools: [toolName] };
      }
    } else if (current.mode === "include") {
      const nextTools = checked
        ? [...new Set([...current.tools, toolName])]
        : current.tools.filter((name) => name !== toolName);
      if (nextTools.length === 0) delete nextRules[server.name];
      else if (total > 0 && nextTools.length >= total) nextRules[server.name] = { mode: "all" };
      else nextRules[server.name] = { mode: "include", tools: nextTools };
    } else {
      const nextExcluded = checked
        ? current.tools.filter((name) => name !== toolName)
        : [...new Set([...current.tools, toolName])];
      if (nextExcluded.length === 0) nextRules[server.name] = { mode: "all" };
      else if (total > 0 && nextExcluded.length >= total) delete nextRules[server.name];
      else nextRules[server.name] = { mode: "exclude", tools: nextExcluded };
    }
    // Keep inline `nextSelected` consistent when switching out of `all` mode.
    const ruleAfter = nextRules[server.name];
    const syncedInline = selected.filter((name) => !server.tools.some((t) => t.name === name));
    if (ruleAfter) {
      for (const t of server.tools) {
        const included = ruleAfter.mode === "all"
          || (ruleAfter.mode === "include" && ruleAfter.tools.includes(t.name))
          || (ruleAfter.mode === "exclude" && !ruleAfter.tools.includes(t.name));
        if (included) syncedInline.push(t.name);
      }
    }
    onChange(v3Supported ? syncedInline : nextSelected, nextRules);
  }

  function emptyStatus(server: DesktopMcpServer) {
    if (server.status === "needs_auth") {
      return (
        <div className="space-y-2 px-3.5 py-3 text-[12px]">
          <p className="text-[var(--color-text-secondary)]">
            {server.remote?.auth === "bearer" ? "Add an API token for this service in Settings." : "Sign in to this service in Settings."}
          </p>
          {server.error ? (
            <p className="flex items-start gap-1.5 rounded-lg border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-2.5 py-2 text-[var(--color-danger-strong)]">
              <AlertTriangle size={13} className="mt-0.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 break-words">{server.error}</span>
            </p>
          ) : null}
          {onManageConnections ? (
            <button
              type="button"
              onClick={onManageConnections}
              className="inline-flex items-center gap-1 rounded-md bg-[var(--wash-chip)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--wash-chip-hover)]"
            >
              Open MCP settings
              <ArrowUpRight size={12} aria-hidden="true" />
            </button>
          ) : null}
        </div>
      );
    }
    if (server.status === "error") {
      return (
        <div className="space-y-2 px-3.5 py-3 text-[12px]">
          <p className="flex items-start gap-1.5 rounded-lg border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-2.5 py-2 text-[var(--color-danger-strong)]">
            <AlertTriangle size={13} className="mt-0.5 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{server.error || "Connection failed. Test this connection in Settings."}</span>
          </p>
          {onManageConnections ? (
            <button
              type="button"
              onClick={onManageConnections}
              className="inline-flex items-center gap-1 rounded-md bg-[var(--wash-chip)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--wash-chip-hover)]"
            >
              Open MCP settings
              <ArrowUpRight size={12} aria-hidden="true" />
            </button>
          ) : null}
        </div>
      );
    }
    return (
      <div className="space-y-2 px-3.5 py-3 text-[12px]">
        <p className="text-[var(--color-text-tertiary)]">Test this connection in Settings to discover its tools.</p>
        {onManageConnections ? (
          <button
            type="button"
            onClick={onManageConnections}
            className="inline-flex items-center gap-1 rounded-md bg-[var(--wash-chip)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--wash-chip-hover)]"
          >
            Open MCP settings
            <ArrowUpRight size={12} aria-hidden="true" />
          </button>
        ) : null}
      </div>
    );
  }

  function connection(server: DesktopMcpServer) {
    const host = mcpHost(server.remote?.url);
    const displayName = server.displayName ?? server.name;
    const { total, enabled, allChecked, someChecked } = serverSelectionCount(server, selectedSet, serverSelections);
    const toggleDisabled = disabled || !server.enabled || total === 0;
    const isExpanded = Boolean(expanded[server.name]);
    const browser = browsers[server.name];
    const needsRemotePagination = total > server.tools.length && Boolean(onListTools);
    const query = browser?.query ?? "";
    const visibleTools = browser
      ? browser.tools
      : query.trim()
        ? server.tools.filter((tool) => {
            const needle = query.trim().toLowerCase();
            return tool.name.toLowerCase().includes(needle)
              || (tool.remoteName?.toLowerCase().includes(needle) ?? false)
              || tool.description.toLowerCase().includes(needle);
          })
        : server.tools;
    const hasFooter = Boolean(host || total === 0 || (server.enabled && total > 0));

    return (
      <div
        key={server.name}
        role="group"
        aria-label={displayName}
        className="overflow-hidden rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)]"
      >
        <div className={`flex items-start justify-between gap-3 px-3.5 py-3 ${hasFooter ? "border-b border-[var(--color-border)]" : ""}`}>
          <label className={`flex min-w-0 flex-1 items-start gap-2.5 ${toggleDisabled ? "cursor-not-allowed" : "cursor-pointer"}`}>
            <McpCheckbox
              checked={allChecked}
              indeterminate={someChecked}
              disabled={toggleDisabled}
              ariaLabel={`Use ${displayName} in this conversation`}
              onChange={(checked) => toggleServer(server, checked)}
            />
            <span className="min-w-0">
              <span className="block break-words text-[13px] font-medium leading-[18px] text-[var(--color-text-primary)]">
                {displayName}
              </span>
              <span className="mt-0.5 flex flex-wrap items-center gap-1.5 break-all text-[11px] text-[var(--color-text-tertiary)]">
                {host ? <Globe2 size={11} className="shrink-0" aria-hidden="true" /> : <Terminal size={11} className="shrink-0" aria-hidden="true" />}
                <span>{host ? `Remote · ${host}` : "Local process"}</span>
                {total > 0 ? <span>· {total} {total === 1 ? "tool" : "tools"}</span> : null}
                {server.catalogStale ? (
                  <span className="text-warning-strong">· Tools updated (re-test)</span>
                ) : null}
              </span>
            </span>
          </label>
          {serverStatusBadge(server, enabled, total)}
        </div>

        {host ? (
          <p className={`${total === 0 || (server.enabled && total > 0) ? "border-b border-[var(--color-border)] " : ""}bg-[var(--surface-track)] px-3.5 py-2 text-[11.5px] leading-4 text-[var(--color-text-secondary)]`}>
            Tool inputs are shared with this service outside AstreaAI’s attested environment.
          </p>
        ) : null}

        {server.enabled && total > 0 ? (
          <div className="bg-[var(--surface-track)]/60">
            <button
              type="button"
              disabled={disabled}
              aria-expanded={isExpanded}
              onClick={() => {
                const opening = !isExpanded;
                setExpanded((prev) => ({ ...prev, [server.name]: opening }));
                if (opening && needsRemotePagination && !browser) {
                  void fetchToolPage(server, "", 0, false);
                }
              }}
              className="flex w-full items-center justify-between gap-2 px-3.5 py-2 text-[11.5px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
            >
              <span className="inline-flex items-center gap-1.5">
                {isExpanded ? <ChevronDown size={13} aria-hidden="true" /> : <ChevronRight size={13} aria-hidden="true" />}
                <span>Customize tools</span>
              </span>
              <span className="tabular-nums text-[11px] text-[var(--color-text-tertiary)]">
                {enabled} of {total} selected
              </span>
            </button>

            {isExpanded ? (
              <div className="space-y-2 border-t border-[var(--color-border)] px-3.5 py-2.5">
                <div className="flex flex-wrap items-center gap-2">
                  <div className="relative min-w-0 flex-1">
                    <Search size={12} aria-hidden="true" className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]" />
                    <input
                      type="search"
                      disabled={disabled}
                      aria-label={`Search ${displayName} tools`}
                      placeholder={`Filter ${total} tools…`}
                      value={query}
                      onChange={(event) => {
                        const nextQuery = event.target.value;
                        if (needsRemotePagination) {
                          void fetchToolPage(server, nextQuery, 0, false);
                        } else {
                          setBrowsers((prev) => ({
                            ...prev,
                            [server.name]: {
                              query: nextQuery,
                              tools: server.tools.filter((tool) => {
                                const needle = nextQuery.trim().toLowerCase();
                                if (!needle) return true;
                                return tool.name.toLowerCase().includes(needle)
                                  || (tool.remoteName?.toLowerCase().includes(needle) ?? false)
                                  || tool.description.toLowerCase().includes(needle);
                              }),
                              total: server.tools.length,
                              nextOffset: null,
                              loading: false,
                              error: null,
                            },
                          }));
                        }
                      }}
                      className="w-full rounded-[8px] border border-[var(--color-border)] bg-[var(--wash-row)] py-1.5 pl-7 pr-2.5 text-[12px] text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-accent)]"
                    />
                  </div>
                  <button
                    type="button"
                    disabled={disabled || allChecked}
                    onClick={() => toggleServer(server, true)}
                    className="rounded-md bg-[var(--wash-chip)] px-2 py-1 text-[11px] font-medium text-[var(--color-text-secondary)] hover:bg-[var(--wash-chip-hover)] disabled:opacity-40"
                  >
                    All
                  </button>
                  <button
                    type="button"
                    disabled={disabled || enabled === 0}
                    onClick={() => toggleServer(server, false)}
                    className="rounded-md bg-[var(--wash-chip)] px-2 py-1 text-[11px] font-medium text-[var(--color-text-secondary)] hover:bg-[var(--wash-chip-hover)] disabled:opacity-40"
                  >
                    None
                  </button>
                </div>

                {browser?.error ? (
                  <p role="status" className="text-[11.5px] text-[var(--color-danger-strong)]">{browser.error}</p>
                ) : null}

                {browser?.loading && visibleTools.length === 0 ? (
                  <p className="flex items-center gap-1.5 py-2 text-[11.5px] text-[var(--color-text-tertiary)]">
                    <LoaderCircle size={12} className="animate-spin" aria-hidden="true" />
                    Loading tools…
                  </p>
                ) : visibleTools.length === 0 ? (
                  <p className="py-1.5 text-[11.5px] text-[var(--color-text-tertiary)]">No matching tools.</p>
                ) : (
                  <ul className="max-h-52 space-y-1.5 overflow-y-auto pr-1">
                    {visibleTools.map((tool) => {
                      const checked = isToolChecked(server, tool.name, selectedSet, serverSelections);
                      const toolLabel = tool.remoteName ?? tool.name;
                      return (
                        <li key={tool.name}>
                          <label className={`flex items-start gap-2 rounded-lg px-2 py-1.5 transition-colors hover:bg-[var(--wash-chip-hover)]/60 ${disabled ? "cursor-not-allowed opacity-60" : "cursor-pointer"}`}>
                            <McpCheckbox
                              checked={checked}
                              disabled={disabled}
                              ariaLabel={`Use tool ${toolLabel} from ${displayName}`}
                              className="mt-0.5"
                              onChange={(nextChecked) => toggleSingleTool(server, tool.name, nextChecked)}
                            />
                            <span className="min-w-0 flex-1">
                              <span className="block break-all font-mono text-[11.5px] text-[var(--color-text-primary)]">
                                {toolLabel}
                              </span>
                              {tool.description ? (
                                <span className="block text-[11px] leading-4 text-[var(--color-text-tertiary)]">
                                  {tool.description}
                                </span>
                              ) : null}
                            </span>
                          </label>
                        </li>
                      );
                    })}
                  </ul>
                )}

                {browser?.nextOffset != null && onListTools ? (
                  <button
                    type="button"
                    disabled={disabled || browser.loading}
                    onClick={() => void fetchToolPage(server, query, browser.nextOffset!, true)}
                    className="inline-flex items-center gap-1.5 rounded-md bg-[var(--wash-chip)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-text-primary)] hover:bg-[var(--wash-chip-hover)] disabled:opacity-50"
                  >
                    {browser.loading ? <LoaderCircle size={11} className="animate-spin" aria-hidden="true" /> : null}
                    Load more tools
                  </button>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}

        {total === 0 ? emptyStatus(server) : null}
      </div>
    );
  }

  return (
    <section aria-label="MCP connections" className="space-y-3 border-t border-[var(--color-border)] pt-5">
      <div className="flex items-start justify-between gap-3">
        <div>
          <h3 className="text-[13px] font-medium text-[var(--color-text-secondary)]">MCP connections</h3>
          <p className="mt-1 text-[12px] leading-5 text-[var(--color-text-tertiary)]">
            Choose connections or customize individual tools for this thread. Connections work with Agent mode off. With Ask for permission, calls prompt with Allow and Deny; with Full access or Agent mode off, enabled MCP tools run without routine approval prompts.
          </p>
        </div>
        {onManageConnections && servers.length > 0 ? (
          <button
            type="button"
            onClick={onManageConnections}
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[12px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]"
          >
            Manage connections
            <ArrowUpRight size={12} aria-hidden="true" />
          </button>
        ) : null}
      </div>
      {error ? <p role="status" className="text-[12px] text-[var(--color-text-secondary)]">{error}</p> : null}
      {!servers.length ? (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)] px-3.5 py-3 text-[12px]">
          <p className="text-[var(--color-text-tertiary)]">Add and test connections in Settings → MCP connections.</p>
          {onManageConnections ? (
            <button
              type="button"
              onClick={onManageConnections}
              className="inline-flex shrink-0 items-center gap-1 rounded-md bg-[var(--wash-chip)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--wash-chip-hover)]"
            >
              Open MCP settings
              <ArrowUpRight size={12} aria-hidden="true" />
            </button>
          ) : null}
        </div>
      ) : null}
      {remote.length ? (
        <section aria-label="Remote services" className="space-y-2.5">
          <h4 className="text-[12px] font-medium text-[var(--color-text-secondary)]">Remote services</h4>
          {remote.map(connection)}
        </section>
      ) : null}
      {hasRemote ? <RemoteMcpNotice compact /> : null}
      {local.length ? (
        <section aria-label="On this device" className="space-y-2.5">
          <h4 className="text-[12px] font-medium text-[var(--color-text-secondary)]">On this device</h4>
          {local.map(connection)}
          <p className="text-[12px] leading-5 text-[var(--color-text-tertiary)]">
            Local processes run with your computer’s permissions, outside the attested model environment. They can access files and the network.
          </p>
        </section>
      ) : null}
      {servers.length || enabledCount ? (
        <p className="text-[12px] text-[var(--color-text-tertiary)]">
          {enabledCount} MCP {enabledCount === 1 ? "connection" : "connections"} enabled
        </p>
      ) : null}
    </section>
  );
}
