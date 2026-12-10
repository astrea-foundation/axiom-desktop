/** @jsxRuntime automatic */
import { Globe2 } from "lucide-react";
import type { DesktopMcpServer, ToolActivity } from "@axiom/chat-core/viewTypes";
import { useChatLocale } from "./ChatLocale";

export function mcpHost(destination?: string | null): string | null {
  if (!destination) return null;
  try {
    const url = new URL(destination);
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password ? url.host : null;
  } catch { return null; }
}

export function RemoteMcpNotice({ destination, compact = false }: { destination?: string | null; compact?: boolean }) {
  const { t } = useChatLocale();
  const host = mcpHost(destination);
  const body = t("mcp.remoteNoticeBodyWithHost", { host: "__HOST__" });
  const [beforeHost, afterHost] = body.split("__HOST__");
  return <div className="flex items-start gap-2.5 rounded-xl border border-warning-border bg-warning-soft p-3 text-[12px] leading-5 text-warning-strong" data-remote-mcp-notice>
    <Globe2 size={15} className="mt-0.5 shrink-0" aria-hidden="true" />
    <div>{compact ? <p>{t("mcp.remoteNoticeCompact")}</p> : <>
      <p className="font-medium">{t("mcp.remoteNoticeTitle")}</p>
      <p className="mt-1">{beforeHost}{host ? <strong className="break-all">{host}</strong> : t("mcp.remoteNoticeGenericTarget")}{afterHost ?? ""}</p>
    </>}</div>
  </div>;
}

export function McpSourceLabel({ source }: { source: NonNullable<ToolActivity["mcpSource"]> }) {
  const { t } = useChatLocale();
  const host = mcpHost(source.destination);
  return <span className="inline-flex min-w-0 items-center gap-1 text-[11px] text-[var(--color-text-tertiary)]">
    {host ? <Globe2 size={12} className="shrink-0" aria-hidden="true" /> : null}
    <span className="truncate">{host ? t("mcp.remoteAt", { host }) : t("mcp.localProcess")}</span>
  </span>;
}

export function McpPrivacyDetails({ servers = [], selectedTools = [], session }: {
  servers?: DesktopMcpServer[]; selectedTools?: string[]; session: { timeline: Array<{ tool?: ToolActivity }> };
}) {
  const { t } = useChatLocale();
  const selected = new Set(selectedTools);
  const enabled = [...new Set(servers.filter(s => s.enabled && s.remote && s.tools.some(t => selected.has(t.name)))
    .map(s => mcpHost(s.remote?.url)).filter((h): h is string => !!h))];
  const localEnabled = servers.some(s => s.enabled && !s.remote && s.tools.some(t => selected.has(t.name)));
  const used = [...new Set(session.timeline.filter(item => item.tool?.started === true || item.tool?.status === "completed")
    .map(item => mcpHost(item.tool?.mcpSource?.destination)).filter((h): h is string => !!h))];
  if (!enabled.length && !used.length && !localEnabled) return null;
  return <section aria-label={t("mcp.externalServices")} className="mt-4 rounded-xl bg-[var(--wash-row)] p-3 text-[12px] leading-5">
    <h3 className="font-medium">{t("mcp.externalServices")}</h3>
    <p className="mt-1 text-[var(--color-text-secondary)]">{t("mcp.detailsIntro")}</p>
    <p className="mt-2 break-words"><span className="text-[var(--color-text-tertiary)]">{t("mcp.enabledForChat")} </span>{enabled.join(", ") || t("mcp.none")}</p>
    <p className="mt-1 break-words"><span className="text-[var(--color-text-tertiary)]">{t("mcp.requestsAttempted")} </span>{used.join(", ") || t("mcp.noneRecorded")}</p>
    <p className="mt-2 text-[var(--color-text-tertiary)]">{t("mcp.localWarning")}</p>
  </section>;
}
