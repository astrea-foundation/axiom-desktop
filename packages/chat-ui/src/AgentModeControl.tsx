/** @jsxRuntime automatic */
import { Bot, Check, Globe2 } from "lucide-react";
import { useRef } from "react";
import { createPortal } from "react-dom";
import type { ConfigureDesktopAgentRequest, DesktopMcpServer } from "@axiom/chat-core/viewTypes";
import { AgentSettingsDialog } from "./AgentSettingsDialog";

export type AgentSelection = Pick<ConfigureDesktopAgentRequest, "enabled" | "permission" | "workingDirectory"> & { mcpTools?: string[] };
export const DEFAULT_AGENT_SELECTION: AgentSelection = { enabled: false, permission: "approve_commands", workingDirectory: null };
export interface AgentControlOptions {
  scope: string;
  selection: AgentSelection;
  defaultDirectory?: string;
  mcpServers?: DesktopMcpServer[];
  mcpError?: string;
  disabledReason?: string;
  onManageMcp?: () => void;
  onApply(selection: AgentSelection): Promise<void>;
  onChooseDirectory(current?: string): Promise<string | null>;
}

export function countEnabledMcpServers(
  servers: DesktopMcpServer[] | undefined,
  selectedTools: string[] | undefined,
): number {
  if (!selectedTools?.length) return 0;
  const selected = new Set(selectedTools);
  const enabledServers = new Set<string>();
  const coveredTools = new Set<string>();
  for (const server of servers ?? []) {
    let hasAny = false;
    for (const tool of server.tools) {
      if (selected.has(tool.name)) {
        hasAny = true;
        coveredTools.add(tool.name);
      }
    }
    if (hasAny) enabledServers.add(server.name);
  }
  for (const toolName of selected) {
    if (coveredTools.has(toolName)) continue;
    const match = /^mcp__([^_](?:.*?))__/.exec(toolName);
    enabledServers.add(match ? `unknown:${match[1]}` : `unknown:${toolName}`);
  }
  return enabledServers.size;
}

export function AgentModeControl({ options, open, onOpenChange }: {
  options: AgentControlOptions; open: boolean; onOpenChange(open: boolean): void;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  const count = countEnabledMcpServers(options.mcpServers, options.selection.mcpTools);
  const remote = options.mcpServers?.some(server => server.remote && server.tools.some(tool => options.selection.mcpTools?.includes(tool.name)));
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
