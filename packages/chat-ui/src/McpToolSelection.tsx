/** @jsxRuntime automatic */
import { AlertTriangle, ArrowUpRight, Check, Globe2, Terminal } from "lucide-react";
import type { DesktopMcpServer } from "@axiom/chat-core/viewTypes";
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

function serverStatusBadge(server: DesktopMcpServer, selectedCount: number) {
  if (!server.enabled) {
    return (
      <span className="inline-flex shrink-0 items-center rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] font-medium text-[var(--color-text-tertiary)]">
        Disabled
      </span>
    );
  }
  if (server.tools.length > 0) {
    return (
      <span
        className={`inline-flex shrink-0 items-center rounded-full px-2 py-0.5 text-[11px] font-medium tabular-nums ${
          selectedCount > 0
            ? "bg-brand/15 text-[var(--color-text-primary)] dark:bg-[var(--wash-chip)]"
            : "bg-[var(--wash-chip)] text-[var(--color-text-tertiary)]"
        }`}
      >
        {selectedCount}/{server.tools.length}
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

export function McpToolSelection({ servers = [], selected, disabled, error, onChange, onManageConnections }: {
  servers?: DesktopMcpServer[];
  selected: string[];
  disabled: boolean;
  error?: string;
  onChange(selected: string[]): void;
  onManageConnections?: () => void;
}) {
  const remote = servers.filter(server => !!server.remote);
  const local = servers.filter(server => !server.remote);
  const hasRemote = remote.some(server => server.tools.some(tool => selected.includes(tool.name)));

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
    const allChecked = server.tools.length > 0 && server.tools.every(tool => selected.includes(tool.name));
    const someChecked = server.tools.some(tool => selected.includes(tool.name)) && !allChecked;
    const selectedCount = server.tools.filter(tool => selected.includes(tool.name)).length;
    const toggleDisabled = disabled || !server.enabled || !server.tools.length;
    const toolDisabled = disabled || !server.enabled;

    return (
      <div
        key={server.name}
        role="group"
        aria-label={displayName}
        className="overflow-hidden rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)]"
      >
        <div className={`flex items-start justify-between gap-3 px-3.5 py-3 ${server.tools.length || host || server.status !== "tested" ? "border-b border-[var(--color-border)]" : ""}`}>
          <label className={`flex min-w-0 flex-1 items-start gap-2.5 ${toggleDisabled ? "cursor-not-allowed" : "cursor-pointer"}`}>
            <McpCheckbox
              checked={allChecked}
              indeterminate={someChecked}
              disabled={toggleDisabled}
              ariaLabel={`Use ${displayName} in this conversation`}
              onChange={(checked) =>
                onChange(
                  checked
                    ? [...new Set([...selected, ...server.tools.map(tool => tool.name)])]
                    : selected.filter(name => !server.tools.some(tool => tool.name === name)),
                )
              }
            />
            <span className="min-w-0">
              <span className="block break-words text-[13px] font-medium leading-[18px] text-[var(--color-text-primary)]">
                {displayName}
              </span>
              <span className="mt-0.5 flex items-center gap-1.5 break-all text-[11px] text-[var(--color-text-tertiary)]">
                {host ? <Globe2 size={11} className="shrink-0" aria-hidden="true" /> : <Terminal size={11} className="shrink-0" aria-hidden="true" />}
                <span>{host ? `Remote · ${host}` : "Local process"}</span>
              </span>
            </span>
          </label>
          {serverStatusBadge(server, selectedCount)}
        </div>

        {host ? (
          <p className="border-b border-[var(--color-border)] bg-[var(--surface-track)] px-3.5 py-2 text-[11.5px] leading-4 text-[var(--color-text-secondary)]">
            Tool inputs are shared with this service outside Astrea’s attested environment.
          </p>
        ) : null}

        {!server.tools.length ? (
          emptyStatus(server)
        ) : (
          <div className="space-y-0.5 p-1.5">
            {server.tools.map(tool => {
              const isChecked = selected.includes(tool.name);
              return (
                <label
                  key={tool.name}
                  className={`flex items-start gap-2.5 rounded-lg px-2 py-2 text-[12px] transition-colors ${
                    toolDisabled ? "cursor-not-allowed opacity-60" : "cursor-pointer hover:bg-[var(--wash-hover)]"
                  }`}
                >
                  <McpCheckbox
                    checked={isChecked}
                    disabled={toolDisabled}
                    onChange={(checked) =>
                      onChange(
                        checked
                          ? [...new Set([...selected, tool.name])]
                          : selected.filter(name => name !== tool.name),
                      )
                    }
                  />
                  <span className="min-w-0">
                    <span className="block break-all font-medium leading-[17px] text-[var(--color-text-primary)]">
                      {tool.name.replace(`mcp__${server.name}__`, "").replaceAll("_", " ")}
                    </span>
                    {tool.description ? (
                      <span className="mt-0.5 block leading-[17px] text-[var(--color-text-tertiary)]">
                        {tool.description}
                      </span>
                    ) : null}
                  </span>
                </label>
              );
            })}
          </div>
        )}
      </div>
    );
  }

  return (
    <section aria-label="MCP connections" className="space-y-3 border-t border-[var(--color-border)] pt-5">
      <div className="flex items-start justify-between gap-3">
        <div>
          <h3 className="text-[13px] font-medium text-[var(--color-text-secondary)]">MCP connections</h3>
          <p className="mt-1 text-[12px] leading-5 text-[var(--color-text-tertiary)]">
            Choose tools for this thread. Connections work with Agent mode off. Calls ask for approval unless you grant access for this conversation.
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
      {servers.length || selected.length ? (
        <p className="text-[12px] text-[var(--color-text-tertiary)]">
          {selected.length} {selected.length === 1 ? "tool" : "tools"} selected
        </p>
      ) : null}
    </section>
  );
}
