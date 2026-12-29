/** @jsxRuntime automatic */
import { ChevronRight } from "lucide-react";
import { memo, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import { useChatLocale } from "./ChatLocale";
import { chatTranslator, type ChatLocale, type ChatTranslator } from "./messages";

interface ContextUsageIndicatorProps {
  usage: ClientSessionState["contextUsage"];
  requestUsage?: ClientSessionState["requestUsage"];
  activeTurnId?: string | null;
  contextWindowTokens?: number;
  autoCompactThresholdTokens?: number;
  selectedModelId?: string;
  reportedModelLabel?: string;
}

const validCount = (value: number | undefined): value is number =>
  value !== undefined && Number.isSafeInteger(value) && value >= 0;

const tokenFormatters = new Map<ChatLocale, Intl.NumberFormat>();
const percentFormatters = new Map<ChatLocale, Intl.NumberFormat>();

function tokenFormatter(locale: ChatLocale): Intl.NumberFormat {
  let formatter = tokenFormatters.get(locale);
  if (!formatter) {
    formatter = new Intl.NumberFormat(locale === "ja" ? "ja-JP" : "en-US");
    tokenFormatters.set(locale, formatter);
  }
  return formatter;
}

function percentFormatter(locale: ChatLocale): Intl.NumberFormat {
  let formatter = percentFormatters.get(locale);
  if (!formatter) {
    formatter = new Intl.NumberFormat(locale === "ja" ? "ja-JP" : "en-US", { maximumFractionDigits: 1 });
    percentFormatters.set(locale, formatter);
  }
  return formatter;
}

export function contextUsagePresentation(
  { usage, contextWindowTokens, autoCompactThresholdTokens }: ContextUsageIndicatorProps,
  t: ChatTranslator = chatTranslator("en"),
  locale: ChatLocale = "en",
) {
  const tokens = tokenFormatter(locale);
  const percent = percentFormatter(locale);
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
  const usageLabel = used === null ? t("context.noUsage") : t("context.tokens", { count: tokens.format(used) });
  const breakdownLabel = used !== null && usage ? t("context.breakdown", { input: tokens.format(usage.inputTokens), output: tokens.format(usage.outputTokens) }) : null;
  const capacityLabel = capacity === null ? t("context.sizeUnavailable") : t("context.window", { count: tokens.format(capacity) });
  const percentageLabel = percentage === null ? t("context.notAvailable") : t("context.percentUsed", { percent: percent.format(percentage) });
  const compactionLabel = threshold === null ? t("context.thresholdUnavailable")
    : t("context.autoCompact", { count: tokens.format(threshold), percent: percent.format(threshold / capacity! * 100) });
  // One line under the bar: what is used out of what fits.
  const scaleLabel = used === null ? null : capacity === null ? usageLabel : t("context.scaleOf", { used: tokens.format(used), capacity: tokens.format(capacity) });
  const thresholdShare = threshold === null ? null : threshold / capacity! * 100;
  const capacityValueLabel = capacity === null ? null : t("context.tokens", { count: tokens.format(capacity) });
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
const Cost = ({ value, pending }: { value: bigint; pending: boolean }) => {
  const { t } = useChatLocale();
  return <>{money(value)}{pending ? <span className="usage-pending">{t("context.pending")}</span> : null}</>;
};

export function requestUsageTotals(records: RequestUsage[], nowMs: number = Date.now()) {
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
  const ends = unique.map((r) => r.state === "running" ? nowMs : r.finishedAtMs == null ? NaN : Number(r.finishedAtMs));
  const elapsed = starts.length === unique.length && ends.every(Number.isFinite) && unique.length
    ? Math.max(0, Math.max(...ends) - Math.min(...starts)) : null;
  return { records: unique, sum, elapsed, cost: sum("costMicrousd"),
    hasRunning: unique.some((r) => r.state === "running"),
    unknown: unique.some((r) => r.inputTokens == null || r.outputTokens == null),
    pending: unique.some((r) => !r.settled || r.costMicrousd == null) };
}

export const ContextUsageIndicator = memo(function ContextUsageIndicator(props: ContextUsageIndicatorProps) {
  const { locale, t } = useChatLocale();
  const tokens = tokenFormatter(locale);
  const panelId = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [liveNowMs, setLiveNowMs] = useState(() => Date.now());
  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);
  const { requests, conversation, latest, usage } = useMemo(() => {
    const records = props.requestUsage?.length ? requestUsageTotals(props.requestUsage).records : [];
    const conv = records.filter((request) => request.purpose === "conversation");
    const latestReq = conv.at(-1);
    const latestKnown = conv.filter((request) => request.inputTokens != null && request.outputTokens != null).at(-1);
    const resolvedUsage = latestKnown ? {
      inputTokens: Number(latestKnown.inputTokens), outputTokens: Number(latestKnown.outputTokens),
      modelId: latestKnown.modelId, reportedAt: latestKnown.finishedAtMs ?? latestKnown.startedAtMs ?? "",
      contextWindowTokens: latestKnown.contextWindowTokens ?? (latestKnown.modelId === props.usage?.modelId ? props.usage?.contextWindowTokens : undefined),
      autoCompactThresholdTokens: latestKnown.autoCompactThresholdTokens ?? (latestKnown.modelId === props.usage?.modelId ? props.usage?.autoCompactThresholdTokens : undefined),
    } : props.usage;
    return { requests: records, conversation: conv, latest: latestReq, usage: resolvedUsage };
  }, [props.requestUsage, props.usage]);
  const view = useMemo(
    () => contextUsagePresentation({
      usage,
      contextWindowTokens: props.contextWindowTokens,
      autoCompactThresholdTokens: props.autoCompactThresholdTokens,
    }, t, locale),
    [usage, props.contextWindowTokens, props.autoCompactThresholdTokens, t, locale],
  );
  // Defer per-turn and overhead aggregation until the popover is actually open.
  const openDetails = useMemo(() => {
    if (!open) return null;
    const turnId = props.activeTurnId ?? latest?.turnId;
    const turn = conversation.filter((request) => request.turnId === turnId && turnId != null);
    const turnTotals = requestUsageTotals(turn);
    const overhead = (["title", "compaction"] as const).map((purpose) => ({
      purpose,
      ...requestUsageTotals(requests.filter((r) => r.purpose === purpose)),
    }));
    const contextState = latest?.state === "running" ? t("context.previousRequest")
      : latest?.completeness === "partial" ? t("context.partialUsage")
      : latest?.completeness === "unknown" ? t("context.latestUnavailable") : null;
    return { turn, ...turnTotals, overhead, contextState };
  }, [open, props.activeTurnId, latest, conversation, requests, t]);
  const hasRunningTurn = Boolean(open && openDetails?.hasRunning);
  useEffect(() => {
    if (!hasRunningTurn) return;
    setLiveNowMs(Date.now());
    const timer = window.setInterval(() => setLiveNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [hasRunningTurn]);
  const liveElapsed = openDetails
    ? (openDetails.hasRunning ? requestUsageTotals(openDetails.turn, liveNowMs).elapsed : openDetails.elapsed)
    : null;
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
        aria-label={t("context.usageTitle")}
        aria-describedby={`${panelId}-summary`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={() => setOpen(true)}
        className="context-usage-button relative flex h-8 w-8 cursor-default items-center justify-center rounded-full text-[var(--color-text-tertiary)] outline-none transition-colors hover:bg-[var(--wash-chip-hover)] focus-visible:ring-2 focus-visible:ring-[var(--color-text-muted)]"
      >
        <span data-context-usage role={view.percentage === null ? "img" : "meter"} aria-label={t("context.usageTitle")}
          aria-valuemin={view.percentage === null ? undefined : 0}
          aria-valuemax={view.percentage === null ? undefined : 100}
          aria-valuenow={view.percentage === null ? undefined : fill}
          aria-valuetext={`${t("context.usageTitle")}: ${view.spokenSummary}`}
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
      {open && openDetails ? (
        <div className="absolute bottom-full right-0 z-50 pb-2">
          <div id={panelId} role="dialog" aria-label={t("context.usageTitle")} className="usage-panel glass-panel-solid shadow-glass-pop animate-pop-in origin-bottom-right">
            <div className="usage-head">
              <span className="usage-title">{t("context.usageTitle")}</span>
              {view.percentage === null ? null : <span className="usage-percent">{view.percentageLabel}</span>}
            </div>
            {view.scaleLabel === null ? (
              <>
                <p className="usage-empty">{t("context.showsAfterReply")}</p>
                {view.capacityValueLabel ? <dl className="usage-rows"><Row label={t("context.contextWindow")} value={view.capacityValueLabel} /></dl> : null}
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
            {openDetails.contextState ? <p className="usage-note">{openDetails.contextState}</p> : null}
            {usage && usage.modelId !== props.selectedModelId ? (
              <p className="usage-note break-words">{t("context.reportedFor", { model: usage.modelId === props.usage?.modelId ? props.reportedModelLabel ?? usage.modelId : usage.modelId })}</p>
            ) : null}
            {openDetails.turn.length || (view.breakdownLabel && usage) || openDetails.overhead.some((item) => item.records.length) ? <details className="usage-details">
              <summary>{t("action.details")}<ChevronRight size={14} aria-hidden="true" /></summary>
              {openDetails.turn.length ? <section className="usage-section">
                <h4>{t("context.thisReply")}</h4>
                <dl className="usage-rows">
                  {openDetails.turn.length > 1 ? <Row label={t("context.modelRequests")} value={openDetails.turn.length} /> : null}
                  <Row label={t("context.input")} value={`${openDetails.unknown ? t("context.atLeast") : ""}${tokens.format(openDetails.sum("inputTokens"))}`} />
                  {openDetails.sum("cachedInputTokens") > 0n ? <Row sub label={t("context.cached")} value={tokens.format(openDetails.sum("cachedInputTokens"))} /> : null}
                  <Row label={t("context.output")} value={`${openDetails.unknown ? t("context.atLeast") : ""}${tokens.format(openDetails.sum("outputTokens"))}`} />
                  {openDetails.sum("reasoningTokens") > 0n ? <Row sub label={t("context.reasoning")} value={tokens.format(openDetails.sum("reasoningTokens"))} /> : null}
                  <Row label={t("context.cost")} value={<Cost value={openDetails.cost} pending={openDetails.pending} />} />
                  {liveElapsed != null ? <Row label={t("context.time")} value={duration(liveElapsed)} /> : null}
                </dl>
                {openDetails.unknown ? <p className="usage-note">{t("context.someUnavailable")}</p> : null}
                {openDetails.turn.some((request) => request.errorCode === "CANCELLED_USAGE_WAIVED") ? <p className="usage-note">{t("context.cancelledWaived")}</p> : null}
              </section> : usage && view.breakdownLabel ? <section className="usage-section">
                <h4>{t("context.lastRequest")}</h4>
                <dl className="usage-rows">
                  <Row label={t("context.input")} value={tokens.format(usage.inputTokens)} />
                  <Row label={t("context.output")} value={tokens.format(usage.outputTokens)} />
                </dl>
              </section> : null}
              {openDetails.overhead.some((item) => item.records.length) ? <section className="usage-section">
                <h4>{t("context.otherUsage")}</h4>
                <dl className="usage-rows">
                  {openDetails.overhead.filter((item) => item.records.length).map((item) => <Row key={item.purpose} label={t(item.purpose === "title" ? "context.titles" : "context.compaction")} value={<Cost value={item.cost} pending={item.pending} />} />)}
                </dl>
              </section> : null}
            </details> : null}
          </div>
        </div>
      ) : null}
    </div>
  );
});
