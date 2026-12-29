/** @jsxRuntime automatic */
import { LoaderCircle, RotateCcw, Shield, ShieldCheck, ShieldX } from "lucide-react";
import { memo, useCallback, useEffect, useReducer, useRef, useState } from "react";
import type { ClientSessionState, DesktopMcpServer, DesktopMcpServerSelection } from "@axiom/chat-core/viewTypes";
import type { ProviderModel } from "@axiom/chat-core/types";
import { PROOF_IDLE_AFTER_MS, PROOF_REFRESH_MAX_RETRY_MS, PROOF_REFRESH_RETRY_MS, proofBadge, proofRefreshDue, proofState } from "./privacyProof";
import { PrivacyProofDialog } from "./PrivacyProofDialog";
import { useChatLocale } from "./ChatLocale";

type TeeVerificationBadgeProps = {
  session: ClientSessionState;
  model?: ProviderModel;
  modelId: string;
  webEnabled: boolean;
  mcpServers?: DesktopMcpServer[];
  selectedMcpTools?: string[];
  mcpServerSelections?: Record<string, DesktopMcpServerSelection>;
  disabledReason?: string;
  onVerify: () => void | Promise<unknown>;
  onEnsure?: () => void | Promise<unknown>;
};

export const TeeVerificationBadge = memo(function TeeVerificationBadge({ session, model, modelId, webEnabled, mcpServers, selectedMcpTools, mcpServerSelections, disabledReason, onVerify, onEnsure }: TeeVerificationBadgeProps) {
  const { t } = useChatLocale();
  const [open, setOpen] = useState(false);
  const [now, setNow] = useState(Date.now);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const busy = useRef(false);
  const refreshMode = useRef<"automatic" | "manual">("manual");
  const nextRefresh = useRef(0);
  const refreshFailures = useRef(0);
  const expiredAttemptedFor = useRef<number | null>(null);
  const latestEvidence = useRef(session.securityEvidence);
  latestEvidence.current = session.securityEvidence;
  const mounted = useRef(false);
  const lastActivityAt = useRef(Date.now());
  const [activityVersion, wakeActivity] = useReducer((version: number) => version + 1, 0);
  const running = useRef(session.running);
  useEffect(() => {
    // A running reply is activity, but verification/retry timers are not.
    if (session.running || running.current) lastActivityAt.current = Date.now();
    running.current = session.running;
    setNow(Date.now());
  }, [session.running]);
  useEffect(() => {
    mounted.current = true;
    const updateClock = () => {
      const time = Date.now();
      if (running.current) lastActivityAt.current = time;
      setNow(time);
    };
    const recordActivity = () => {
      const time = Date.now();
      const wasIdle = time - lastActivityAt.current >= PROOF_IDLE_AFTER_MS;
      lastActivityAt.current = time;
      if (wasIdle) { setNow(time); wakeActivity(); }
    };
    const wake = () => { recordActivity(); updateClock(); wakeActivity(); };
    const online = () => {
      nextRefresh.current = 0;
      expiredAttemptedFor.current = null;
      updateClock();
      wakeActivity();
    };
    const visibilityChanged = () => { if (!document.hidden) wake(); else updateClock(); };
    const activityEvents = ["keydown", "pointerdown", "pointermove", "wheel"] as const;
    const timer = setInterval(updateClock, 1000);
    for (const event of activityEvents) document.addEventListener(event, recordActivity, { capture: true, passive: true });
    window.addEventListener("focus", wake);
    window.addEventListener("online", online);
    document.addEventListener("visibilitychange", visibilityChanged);
    return () => {
      mounted.current = false;
      clearInterval(timer);
      for (const event of activityEvents) document.removeEventListener(event, recordActivity, true);
      window.removeEventListener("focus", wake);
      window.removeEventListener("online", online);
      document.removeEventListener("visibilitychange", visibilityChanged);
    };
  }, []);
  const reportState = proofState(session, modelId, now);
  const keepValidReport = refreshMode.current === "automatic" && (reportState === "verified" || reportState === "degraded");
  const currentProofState = refreshing && !keepValidReport ? "verifying" : reportState;
  const idle = !session.running && now - lastActivityAt.current >= PROOF_IDLE_AFTER_MS;
  const state = idle && !["development", "outdated", "degraded"].includes(currentProofState) ? "idle" : currentProofState;
  const badge = proofBadge(session, state, t);
  const verifying = currentProofState === "verifying";
  const blockedReason = disabledReason || (session.needsResync ? t("privacy.waitReconnect")
    : refreshing || verifying ? refreshMode.current === "automatic" && onEnsure
      ? t("privacy.refreshingAuto") : t("privacy.inProgress") : undefined);
  const runningReason = session.running ? onEnsure
    ? t("privacy.refreshAutoReply") : t("privacy.waitReplyFinish") : undefined;
  const reason = blockedReason || runningReason;
  const automaticReason = blockedReason || (onEnsure ? undefined : runningReason);
  const toneClasses = {
    success: "bg-[var(--privacy-pill-bg)] text-[var(--privacy-pill-ink)]",
    warning: "bg-[var(--color-warning-soft)] text-[var(--color-warning-strong)] shadow-[0_0_0_1px_var(--color-warning-border)]",
    danger: "bg-[var(--color-danger-soft)] text-[var(--color-danger-strong)]",
    muted: "bg-[var(--surface-tile)] text-[var(--color-text-secondary)] shadow-[0_0_0_1px_var(--ring-hairline),0_1px_2px_var(--shade-xs)]",
  }[badge.tone];
  const refresh = useCallback(async (mode: "automatic" | "manual" = "manual") => {
    if (!mounted.current || busy.current || (mode === "automatic" ? automaticReason : reason)) return;
    refreshMode.current = mode;
    busy.current = true; setRefreshing(true); setError(null);
    nextRefresh.current = Date.now() + PROOF_REFRESH_RETRY_MS;
    try {
      await (mode === "automatic" && onEnsure ? onEnsure() : onVerify());
      refreshFailures.current = 0;
      nextRefresh.current = Date.now() + PROOF_REFRESH_RETRY_MS;
      const expiresAt = (latestEvidence.current?.hardExpiresAtUnixSeconds ?? 0) * 1000;
      // Prewarm or cached verification can return an unchanged, still-valid report.
      // Re-read it right at its real expiry, even for leases shorter than retry delay.
      if (Number.isFinite(expiresAt) && expiresAt > Date.now()) {
        nextRefresh.current = Math.min(nextRefresh.current, expiresAt);
      }
    }
    catch {
      refreshFailures.current = Math.min(refreshFailures.current + 1, 5);
      nextRefresh.current = Date.now() + Math.min(PROOF_REFRESH_MAX_RETRY_MS,
        PROOF_REFRESH_RETRY_MS * 2 ** (refreshFailures.current - 1));
      if (mounted.current) setError(t("privacy.refreshFailed"));
    }
    finally {
      busy.current = false;
      if (mounted.current) { setRefreshing(false); setNow(Date.now()); }
    }
  }, [onVerify, onEnsure, reason, automaticReason, t]);
  useEffect(() => {
    const expiryKey = session.securityEvidence?.hardExpiresAtUnixSeconds ?? null;
    if (reportState === "verified" || reportState === "degraded"
      || (expiredAttemptedFor.current !== null && expiryKey !== expiredAttemptedFor.current)) {
      expiredAttemptedFor.current = null;
    }
    // Renew the selected environment, including managed providers, before its
    // report expires. Cache-aware renewal can run alongside image/tool turns;
    // hosts without it must finish streaming before forcing verification.
    // An outdated privacy environment still needs explicit consent, never an automatic override.
    if (!modelId || idle || automaticReason || refreshing || document.hidden || !navigator.onLine
      || currentProofState === "outdated" || (currentProofState === "failed" && !refreshFailures.current)) return;
    if (!proofRefreshDue(session, modelId, now)) return;
    // If the verification report has already fallen out of date, begin rechecking
    // immediately instead of waiting out the routine 30-second cooldown, while
    // guarding against tight loops if a host returns the same expired report.
    const expiredImmediate = reportState === "expired" && refreshFailures.current === 0
      && expiredAttemptedFor.current !== expiryKey;
    if (!expiredImmediate && now < nextRefresh.current) return;
    if (expiredImmediate) expiredAttemptedFor.current = expiryKey;
    void refresh("automatic");
  }, [modelId, idle, automaticReason, refreshing, reportState, currentProofState, session.securityEvidence, now, refresh, activityVersion]);

  return <>
    <div data-tone={badge.tone} data-state={state} className={`tee-badge inline-flex h-7 shrink-0 items-center rounded-full text-[12px] font-semibold tracking-[-0.01em] ${toneClasses}`}>
      <button type="button" onClick={() => setOpen(true)} aria-haspopup="dialog" aria-expanded={open}
        aria-label={t("privacy.viewProof", { label: badge.label })} title={t("privacy.viewProofTitle", { label: badge.label })}
        className="tee-badge-open relative inline-flex h-full items-center gap-1.5 rounded-l-full pl-2.5 pr-2 transition-colors hover:bg-black/[0.06] dark:hover:bg-white/[0.08]">
        <span className="relative flex h-4 w-4 shrink-0 items-center justify-center" aria-hidden="true">
          {verifying ? <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" />
            : badge.tone === "success" ? <ShieldCheck size={14} />
            : badge.tone === "danger" ? <ShieldX size={14} />
            : <Shield size={14} />}
        </span>
        <span aria-live="polite" className="tee-badge-label whitespace-nowrap">{badge.label}</span>
      </button>
      <span aria-hidden="true" className="tee-badge-separator h-3 w-px bg-current opacity-20" />
      <button type="button" onClick={() => void refresh()} disabled={!!reason} aria-label={t("privacy.refreshAria")} title={reason ?? t("privacy.refreshAria")}
        className="tee-badge-refresh flex h-full w-7 items-center justify-center rounded-r-full opacity-75 transition-colors hover:bg-black/[0.06] hover:opacity-100 disabled:cursor-default disabled:opacity-45 dark:hover:bg-white/[0.08]">
        <RotateCcw size={12} aria-hidden="true" className={verifying ? "animate-spin motion-reduce:animate-none" : ""} />
      </button>
    </div>
    {open ? <PrivacyProofDialog session={session} model={model} modelId={modelId} state={state} now={now} webEnabled={webEnabled} mcpServers={mcpServers} selectedMcpTools={selectedMcpTools} mcpServerSelections={mcpServerSelections}
      error={error ?? session.securityVerificationError ?? null} disabledReason={reason} onRefresh={() => void refresh()} onClose={() => setOpen(false)} /> : null}
  </>;
});
