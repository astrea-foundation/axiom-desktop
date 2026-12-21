/** @jsxRuntime automatic */
import { Bot, Check, Globe2 } from "lucide-react";
import { useRef } from "react";
import { createPortal } from "react-dom";
import type {
  ConfigureDesktopAgentRequest,
  DesktopMcpServer,
  DesktopMcpServerSelection,
  DesktopMcpToolPage,
} from "@axiom/chat-core/viewTypes";
import { AgentSettingsDialog } from "./AgentSettingsDialog";

export type AgentSelection = Pick<ConfigureDesktopAgentRequest, "enabled" | "permission" | "workingDirectory"> & {
  mcpTools?: string[];
  mcpServerSelections?: Record<string, DesktopMcpServerSelection>;
};
export const DEFAULT_AGENT_SELECTION: AgentSelection = { enabled: false, permission: "approve_commands", workingDirectory: null };
export interface AgentControlOptions {
  scope: string;
  selection: AgentSelection;
  defaultDirectory?: string;
  mcpServers?: DesktopMcpServer[];
  mcpV3Supported?: boolean;
  mcpError?: string;
  disabledReason?: string;
  onManageMcp?: () => void;
  onListMcpTools?: (serverName: string, query: string, offset: number, limit: number) => Promise<DesktopMcpToolPage | null>;
  onApply(selection: AgentSelection): Promise<void>;
  onChooseDirectory(current?: string): Promise<string | null>;
}

export function serverSelectionCount(
  server: DesktopMcpServer,
  selected: ReadonlySet<string>,
  serverSelections?: Record<string, DesktopMcpServerSelection>,
): { total: number; enabled: number; allChecked: boolean; someChecked: boolean } {
  const total = server.toolCount ?? server.tools.length;
  if (total === 0) return { total: 0, enabled: 0, allChecked: false, someChecked: false };
  const rule = serverSelections?.[server.name];
  if (rule) {
    if (rule.mode === "all") return { total, enabled: total, allChecked: true, someChecked: false };
    if (rule.mode === "include") {
      const enabled = Math.min(total, rule.tools.length);
      return { total, enabled, allChecked: enabled >= total, someChecked: enabled > 0 && enabled < total };
    }
    const enabled = Math.max(0, total - rule.tools.length);
    return { total, enabled, allChecked: rule.tools.length === 0, someChecked: enabled > 0 && rule.tools.length > 0 };
  }
  const enabled = server.tools.reduce((count, tool) => count + (selected.has(tool.name) ? 1 : 0), 0);
  const allChecked = server.tools.length > 0 && enabled >= total;
  return { total, enabled, allChecked, someChecked: enabled > 0 && !allChecked };
}

export function countEnabledMcpServers(
  servers: DesktopMcpServer[] | undefined,
  selectedTools: string[] | undefined,
  serverSelections?: Record<string, DesktopMcpServerSelection>,
): number {
  const hasServerRules = !!serverSelections && Object.keys(serverSelections).length > 0;
  if (!selectedTools?.length && !hasServerRules) return 0;
  const selected = new Set(selectedTools ?? []);
  const enabledServers = new Set<string>();
  const coveredTools = new Set<string>();
  for (const server of servers ?? []) {
    const counts = serverSelectionCount(server, selected, serverSelections);
    for (const tool of server.tools) {
      if (selected.has(tool.name)) coveredTools.add(tool.name);
    }
    if (counts.enabled > 0) enabledServers.add(server.name);
  }
  for (const [serverName, rule] of Object.entries(serverSelections ?? {})) {
    if (enabledServers.has(serverName)) continue;
    if (rule.mode === "all" || (rule.mode === "include" && rule.tools.length > 0) || rule.mode === "exclude") {
      enabledServers.add(serverName);
    }
  }
  for (const toolName of selected) {
    if (coveredTools.has(toolName)) continue;
    const match = /^mcp__([^_](?:.*?))__/.exec(toolName);
    if (match && enabledServers.has(match[1]!)) continue;
    enabledServers.add(match ? `unknown:${match[1]}` : `unknown:${toolName}`);
  }
  return enabledServers.size;
}

export function AgentModeControl({ options, open, onOpenChange }: {
  options: AgentControlOptions; open: boolean; onOpenChange(open: boolean): void;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  const count = countEnabledMcpServers(options.mcpServers, options.selection.mcpTools, options.selection.mcpServerSelections);
  const selectedSet = new Set(options.selection.mcpTools ?? []);
  const remote = options.mcpServers?.some(server =>
    server.remote && serverSelectionCount(server, selectedSet, options.selection.mcpServerSelections).enabled > 0,
  );
  const description = `${count} MCP ${count === 1 ? "connection" : "connections"} enabled${remote ? ", including remote services" : ""}`;
  return <>
    <button ref={trigger} type="button" data-agent-toggle aria-label="Agent" aria-description={description} title={description} aria-haspopup="dialog" aria-expanded={open} aria-pressed={options.selection.enabled}
      onClick={() => onOpenChange(true)}
      className={"flex h-7 shrink-0 items-center gap-1.5 rounded-[7px] px-2.5 text-[12px] font-medium transition-colors " + (options.selection.enabled ? "bg-brand text-on-brand hover:bg-brand-hover dark:bg-[var(--color-cherry)] dark:text-on-accent dark:hover:bg-[var(--color-cherry)]" : "text-[var(--color-text-tertiary)] hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]")}>
      <Bot size={14} aria-hidden="true" />Agent{options.selection.enabled ? <Check size={12} aria-hidden="true" /> : null}{remote ? <Globe2 size={12} aria-hidden="true" /> : null}{count ? <span className="text-[10px]">{count}</span> : null}
    </button>
    {open ? createPortal(<AgentSettingsDialog key={options.scope} options={options} onClose={() => {
      onOpenChange(false);
      trigger.current?.focus({ preventScroll: true });
    }} />, document.body) : null}
  </>;
}
