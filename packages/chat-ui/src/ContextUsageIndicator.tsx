/** @jsxRuntime automatic */
import { ChevronRight } from "lucide-react";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";

interface ContextUsageIndicatorProps {
  usage: ClientSessionState["contextUsage"];
  requestUsage?: ClientSessionState["requestUsage"];
  activeTurnId?: string | null;
  contextWindowTokens?: number;
  autoCompactThresholdTokens?: number;
  selectedModelId?: string;
  reportedModelLabel?: string;
}

const tokens = new Intl.NumberFormat("en-US");
const percent = new Intl.NumberFormat("en-US", { maximumFractionDigits: 1 });
const validCount = (value: number | undefined): value is number =>
  value !== undefined && Number.isSafeInteger(value) && value >= 0;

export function contextUsagePresentation({ usage, contextWindowTokens, autoCompactThresholdTokens }: ContextUsageIndicatorProps) {
  // A saved request must never be divided by a subsequently selected model's
  // capacity. Reports without their own limits remain explicitly unavailable.
  const window = usage ? usage.contextWindowTokens ?? undefined : contextWindowTokens;
  const compactAt = usage ? usage.autoCompactThresholdTokens ?? undefined : autoCompactThresholdTokens;
  const capacity = validCount(window) && window > 0 ? window : null;
  const used = usage && validCount(usage.inputTokens) && validCount(usage.outputTokens)
    && Number.isSafeInteger(usage.inputTokens + usage.outputTokens) ? usage.inputTokens + usage.outputTokens : null;
  const percentage = capacity !== null && used !== null ? used / capacity * 100 : null;
  const threshold = capacity !== null && validCount(compactAt)
    && compactAt > 0 && compactAt <= capacity ? compactAt : null;
  const usageLabel = used === null ? "No usage reported yet" : `${tokens.format(used)} tokens`;
  const breakdownLabel = used !== null && usage ? `${tokens.format(usage.inputTokens)} input, ${tokens.format(usage.outputTokens)} output` : null;
  const capacityLabel = capacity === null ? "Context size unavailable" : `${tokens.format(capacity)} token context window`;
  const percentageLabel = percentage === null ? "Not available" : `${percent.format(percentage)}% used`;
  const compactionLabel = threshold === null ? "Compaction threshold unavailable"
    : `Auto-compacts at ${tokens.format(threshold)} tokens (${percent.format(threshold / capacity! * 100)}%)`;
  // One line under the bar: what is used out of what fits.
  const scaleLabel = used === null ? null : capacity === null ? usageLabel : `${tokens.format(used)} of ${tokens.format(capacity)} tokens`;
  const thresholdShare = threshold === null ? null : threshold / capacity! * 100;
  const capacityValueLabel = capacity === null ? null : `${tokens.format(capacity)} tokens`;
  // Screen readers get only what is known; unavailable parts are left out rather than read aloud.
  const spokenSummary = [used === null ? null : percentageLabel, usageLabel, capacity === null ? null : capacityLabel, threshold === null ? null : compactionLabel]
    .filter(Boolean).join(". ") + ".";
  return { percentage, usageLabel, breakdownLabel, capacityLabel, percentageLabel, compactionLabel, scaleLabel, thresholdShare, capacityValueLabel, spokenSummary };
}

type RequestUsage = NonNullable<ClientSessionState["requestUsage"]>[number];
const money = (value: bigint) => `$${value / 1000000n}.${(value % 1000000n).toString().padStart(6, "0")}`;
const duration = (ms: number) => {
  const seconds = Math.round(ms / 1000);
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
};

/** One label/value row; `sub` rows are subsets of the row above them (cached input, reasoning). */
function Row({ label, value, sub = false }: { label: ReactNode; value: ReactNode; sub?: boolean }) {
  return <><dt className={sub ? "is-sub" : undefined}>{label}</dt><dd className={sub ? "is-sub" : undefined}>{value}</dd></>;
}
const Cost = ({ value, pending }: { value: bigint; pending: boolean }) =>
  <>{money(value)}{pending ? <span className="usage-pending"> pending</span> : null}</>;

export function requestUsageTotals(records: RequestUsage[]) {
  // Snapshots replace cumulative counters; duplicate deliveries are not charges.
  const unique = [...new Map(records.map((record) => [record.requestId, record])).values()];
  // Wire pages use random request IDs as stable cursors, not chronological
  // positions. Live updates and reloads must select the same newest request.
  const timestamp = (value: string | null | undefined) => value != null && /^\d+$/.test(value) ? BigInt(value) : -1n;
  unique.sort((a, b) => {
    const start = timestamp(a.startedAtMs) - timestamp(b.startedAtMs);
    const finish = timestamp(a.finishedAtMs) - timestamp(b.finishedAtMs);
    return start < 0n ? -1 : start > 0n ? 1 : finish < 0n ? -1 : finish > 0n ? 1 : a.requestId.localeCompare(b.requestId);
  });
  const sum = (key: "inputTokens" | "outputTokens" | "costMicrousd" | "cachedInputTokens" | "reasoningTokens") =>
    unique.reduce((total, request) => total + BigInt(request[key] ?? "0"), 0n);
  const starts = unique.map((r) => Number(r.startedAtMs)).filter(Number.isFinite);
  const ends = unique.map((r) => r.state === "running" ? Date.now() : r.finishedAtMs == null ? NaN : Number(r.finishedAtMs));
  const elapsed = starts.length === unique.length && ends.every(Number.isFinite) && unique.length
    ? Math.max(0, Math.max(...ends) - Math.min(...starts)) : null;
  return { records: unique, sum, elapsed, cost: sum("costMicrousd"),
    unknown: unique.some((r) => r.inputTokens == null || r.outputTokens == null),
    pending: unique.some((r) => !r.settled || r.costMicrousd == null) };
}

export function ContextUsageIndicator(props: ContextUsageIndicatorProps) {
  const panelId = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);
  const requests = requestUsageTotals(props.requestUsage ?? []).records;
  const conversation = requests.filter((request) => request.purpose === "conversation");
  const latest = conversation.at(-1);
  const latestKnown = conversation.filter((request) => request.inputTokens != null && request.outputTokens != null).at(-1);
  const usage = latestKnown ? {
    inputTokens: Number(latestKnown.inputTokens), outputTokens: Number(latestKnown.outputTokens),
    modelId: latestKnown.modelId, reportedAt: latestKnown.finishedAtMs ?? latestKnown.startedAtMs ?? "",
    contextWindowTokens: latestKnown.contextWindowTokens ?? (latestKnown.modelId === props.usage?.modelId ? props.usage?.contextWindowTokens : undefined),
    autoCompactThresholdTokens: latestKnown.autoCompactThresholdTokens ?? (latestKnown.modelId === props.usage?.modelId ? props.usage?.autoCompactThresholdTokens : undefined),
  } : props.usage;
  const view = contextUsagePresentation({ ...props, usage });
  const turnId = props.activeTurnId ?? latest?.turnId;
  const turn = conversation.filter((request) => request.turnId === turnId && turnId != null);
  const { sum, unknown, pending, cost, elapsed } = requestUsageTotals(turn);
  const overhead = (["title", "compaction"] as const).map((purpose) => ({ purpose, ...requestUsageTotals(requests.filter((r) => r.purpose === purpose)) }));
  const contextState = latest?.state === "running" ? "Previous request (reply in progress)"
    : latest?.completeness === "partial" ? "Partial request usage"
    : latest?.completeness === "unknown" ? "Latest usage unavailable; showing previous request" : null;
  const fill = Math.min(100, Math.max(0, view.percentage ?? 0));
  return (
    <div
      ref={root}
      className="relative shrink-0"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={(event) => { if (!event.currentTarget.contains(document.activeElement)) setOpen(false); }}
      onFocus={() => setOpen(true)}
      onBlur={(event) => { if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false); }}
      onKeyDown={(event) => { if (event.key === "Escape") { trigger.current?.focus(); setOpen(false); event.stopPropagation(); } }}
    >
      <button
        ref={trigger}
        type="button"
        aria-label="Usage"
        aria-describedby={`${panelId}-summary`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={() => setOpen(true)}
        className="context-usage-button relative flex h-8 w-8 cursor-default items-center justify-center rounded-full text-[var(--color-text-tertiary)] outline-none transition-colors hover:bg-[var(--wash-chip-hover)] focus-visible:ring-2 focus-visible:ring-[var(--color-text-muted)]"
      >
        <span data-context-usage role={view.percentage === null ? "img" : "meter"} aria-label="Usage"
          aria-valuemin={view.percentage === null ? undefined : 0}
          aria-valuemax={view.percentage === null ? undefined : 100}
          aria-valuenow={view.percentage === null ? undefined : fill}
          aria-valuetext={`Usage: ${view.spokenSummary}`}
          className="flex h-full w-full items-center justify-center">
          <svg aria-hidden="true" className="absolute h-7 w-7 -rotate-90" viewBox="0 0 32 32" fill="none">
            <circle cx="16" cy="16" r="13" stroke="currentColor" strokeWidth="2.5" opacity="0.2" />
            <circle cx="16" cy="16" r="13" strokeWidth="2.5" stroke="currentColor" pathLength="100" strokeDasharray={`${fill} 100`} strokeLinecap={fill > 0 ? "round" : "butt"} />
          </svg>
          <span aria-hidden="true" className="text-[9px] font-medium tabular-nums">
            {view.percentage === null ? null : Math.floor(view.percentage)}
          </span>
        </span>
      </button>
      <span id={`${panelId}-summary`} className="sr-only">{view.spokenSummary}</span>
      {open ? (
        <div className="absolute bottom-full right-0 z-50 pb-2">
          <div id={panelId} role="dialog" aria-label="Usage" className="usage-panel glass-panel-solid shadow-glass-pop animate-pop-in origin-bottom-right">
            <div className="usage-head">
              <span className="usage-title">Usage</span>
              {view.percentage === null ? null : <span className="usage-percent">{view.percentageLabel}</span>}
            </div>
            {view.scaleLabel === null ? (
              <>
                <p className="usage-empty">Shows after the first reply.</p>
                {view.capacityValueLabel ? <dl className="usage-rows"><Row label="Context window" value={view.capacityValueLabel} /></dl> : null}
              </>
            ) : (
              <>
                {view.capacityValueLabel === null ? null : (
                  <div className="usage-bar" aria-hidden="true" data-over={(view.percentage ?? 0) > 100 || undefined}>
                    <span className="usage-bar-fill" style={{ width: fill > 0 ? `max(4px, ${fill}%)` : 0 }} />
                    {view.thresholdShare === null ? null : <span className="usage-bar-mark" style={{ left: `${view.thresholdShare}%` }} />}
                  </div>
                )}
                <p className="usage-scale">{view.scaleLabel}</p>
                {view.capacityValueLabel === null ? <p className="usage-note">{view.capacityLabel}</p> : null}
              </>
            )}
            {view.thresholdShare === null ? null : <p className="usage-note">{view.compactionLabel}</p>}
            {contextState ? <p className="usage-note">{contextState}</p> : null}
            {usage && usage.modelId !== props.selectedModelId ? (
              <p className="usage-note break-words">Reported for {usage.modelId === props.usage?.modelId ? props.reportedModelLabel ?? usage.modelId : usage.modelId}</p>
            ) : null}
            {turn.length || (view.breakdownLabel && usage) || overhead.some((item) => item.records.length) ? <details className="usage-details">
              <summary>Details<ChevronRight size={14} aria-hidden="true" /></summary>
              {turn.length ? <section className="usage-section">
                <h4>This reply</h4>
                <dl className="usage-rows">
                  {turn.length > 1 ? <Row label="Model requests" value={turn.length} /> : null}
                  <Row label="Input" value={`${unknown ? "at least " : ""}${tokens.format(sum("inputTokens"))}`} />
                  {sum("cachedInputTokens") > 0n ? <Row sub label="Cached" value={tokens.format(sum("cachedInputTokens"))} /> : null}
                  <Row label="Output" value={`${unknown ? "at least " : ""}${tokens.format(sum("outputTokens"))}`} />
                  {sum("reasoningTokens") > 0n ? <Row sub label="Reasoning" value={tokens.format(sum("reasoningTokens"))} /> : null}
                  <Row label="Cost" value={<Cost value={cost} pending={pending} />} />
                  {elapsed != null ? <Row label="Time" value={duration(elapsed)} /> : null}
                </dl>
                {unknown ? <p className="usage-note">Some token counts are unavailable.</p> : null}
                {turn.some((request) => request.errorCode === "CANCELLED_USAGE_WAIVED") ? <p className="usage-note">Cancelled requests without final usage weren’t charged.</p> : null}
              </section> : usage && view.breakdownLabel ? <section className="usage-section">
                <h4>Last request</h4>
                <dl className="usage-rows">
                  <Row label="Input" value={tokens.format(usage.inputTokens)} />
                  <Row label="Output" value={tokens.format(usage.outputTokens)} />
                </dl>
              </section> : null}
              {overhead.some((item) => item.records.length) ? <section className="usage-section">
                <h4>Other usage</h4>
                <dl className="usage-rows">
                  {overhead.filter((item) => item.records.length).map((item) => <Row key={item.purpose} label={item.purpose === "title" ? "Titles" : "Compaction"} value={<Cost value={item.cost} pending={item.pending} />} />)}
                </dl>
              </section> : null}
            </details> : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
