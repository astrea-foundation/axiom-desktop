/** @jsxRuntime automatic */
import { McpPrivacyDetails } from "./McpPrivacy";
import type { DesktopMcpServer, DesktopMcpServerSelection } from "@axiom/chat-core/viewTypes";
import { Check, ChevronRight, CircleHelp, Copy, FileCode2, Globe2, Minus, RotateCcw, Shield, ShieldCheck, X } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import type { ProviderModel } from "@axiom/chat-core/types";
import { proofGroups, proofLabel, verificationAge, type ProofState } from "./privacyProof";
import { useChatLocale } from "./ChatLocale";
import type { ChatMessageKey } from "./messages";

const explanationKeys: Record<ProofState, ChatMessageKey> = {
  idle: "privacy.explanation.idle",
  verified: "privacy.explanation.verified",
  outdated: "privacy.explanation.outdated",
  degraded: "privacy.explanation.degraded",
  verifying: "privacy.explanation.verifying",
  failed: "privacy.explanation.failed",
  expired: "privacy.explanation.expired",
  unavailable: "privacy.explanation.unavailable",
  unverified: "privacy.explanation.unverified",
  development: "privacy.explanation.development",
};

function VerifiedStatus({ gateway = false }: { gateway?: boolean }) {
  const { t } = useChatLocale();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const dismissOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    const dismissEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
    };
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("keydown", dismissEscape, true);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("keydown", dismissEscape, true);
    };
  }, [open]);
  return <div ref={root} className="relative flex items-center gap-1.5"
    onMouseLeave={(event) => { if (!event.currentTarget.contains(document.activeElement)) setOpen(false); }}
    onBlur={(event) => { if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false); }}>
    <p role="status" className="text-[15px] font-medium">{proofLabel("verified", t)}</p>
    <button type="button" aria-label={t("privacy.tooltipTitle")} aria-describedby={open ? id : undefined}
      onMouseEnter={() => setOpen(true)} onFocus={() => setOpen(true)} onClick={() => setOpen(true)}
      className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]">
      <CircleHelp size={14} aria-hidden="true" />
    </button>
    <div id={id} role="tooltip" aria-hidden={!open}
      className={`absolute left-0 top-full z-50 w-[340px] max-w-full pt-2 transition-[opacity,transform,visibility] duration-150 motion-reduce:transition-none ${open ? "visible translate-y-0 opacity-100" : "pointer-events-none invisible -translate-y-1 opacity-0"}`}>
      <div className="glass-panel-solid shadow-glass-pop rounded-xl border border-[var(--color-border)] p-3.5 text-[12px] leading-[19px] text-[var(--color-text-secondary)]">
        <p className="mb-1 font-medium text-[var(--color-text-primary)]">{t("privacy.tooltipTitle")}</p>
        <p>{t(gateway ? "privacy.tooltipGateway" : "privacy.tooltipDirect")}</p>
      </div>
    </div>
  </div>;
}

function Disclosure({ title, value, children, verified = false }: {
  title: string; value?: string; children: ReactNode; verified?: boolean;
}) {
  return <details className="group/proof border-b border-[var(--color-border)] last:border-b-0">
    <summary className="flex cursor-pointer list-none items-center gap-2.5 rounded-lg px-3 py-3 text-[13px] transition-colors hover:bg-[var(--wash-row)] [&::-webkit-details-marker]:hidden">
      {verified ? <Check size={14} className="shrink-0 text-[var(--color-success)]" aria-hidden="true" /> : <Minus size={14} className="shrink-0 text-[var(--color-text-muted)]" aria-hidden="true" />}
      <span className="min-w-0 flex-1 font-medium">{title}</span>
      {value ? <span className="text-right text-[11.5px] text-[var(--color-text-tertiary)]">{value}</span> : null}
      <ChevronRight size={13} className="shrink-0 text-[var(--color-text-tertiary)] transition-transform group-open/proof:rotate-90 motion-reduce:transition-none" aria-hidden="true" />
    </summary>
    <div className="px-3 pb-4 pl-[38px] text-[12px] leading-[19px] text-[var(--color-text-secondary)]">{children}</div>
  </details>;
}

function Fact({ label, children, mono = false }: { label: string; children: ReactNode; mono?: boolean }) {
  return <div className="grid min-w-0 grid-cols-[100px_minmax(0,1fr)] gap-3 py-1.5">
    <dt className="text-[var(--color-text-tertiary)] [overflow-wrap:anywhere]">{label}</dt>
    <dd className={`m-0 min-w-0 select-text whitespace-pre-wrap [overflow-wrap:anywhere] ${mono ? "font-mono text-[11px]" : ""}`}>{children}</dd>
  </div>;
}

export function PrivacyProofDialog({ session, model, modelId, state, now, webEnabled, mcpServers, selectedMcpTools, mcpServerSelections, error, disabledReason, onRefresh, onClose }: {
  session: ClientSessionState;
  model?: ProviderModel;
  modelId: string;
  state: ProofState;
  now: number;
  webEnabled: boolean;
  mcpServers?: DesktopMcpServer[];
  selectedMcpTools?: string[];
  mcpServerSelections?: Record<string, DesktopMcpServerSelection>;
  error: string | null;
  disabledReason?: string;
  onRefresh: () => void;
  onClose: () => void;
}) {
  const { locale, t } = useChatLocale();
  const dateLocale = locale === "ja" ? "ja-JP" : undefined;
  const dialog = useRef<HTMLDialogElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const id = useId();
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const mounted = useRef(false);
  // Reports belong to one selected model. Never relabel an old model’s report.
  const evidence = session.securityEvidence?.modelId === modelId ? session.securityEvidence : null;
  const providerLabel = evidence ? model?.providerId === evidence.providerId ? model.providerLabel : evidence.providerId : model?.providerLabel;
  const gateway = evidence?.attestationProtocol === "axiom-gateway-v2";
  const verified = state === "verified";
  const groups = evidence ? proofGroups(evidence, t) : [];
  useLayoutEffect(() => {
    mounted.current = true;
    const opener = document.activeElement as HTMLElement | null;
    const element = dialog.current!;
    element.showModal();
    closeButton.current?.focus({ preventScroll: true });
    return () => {
      mounted.current = false;
      element.close();
      if (opener?.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);
  const copyReport = async () => {
    if (!evidence) return;
    setCopyError(false);
    try {
      await navigator.clipboard.writeText(JSON.stringify({
        format: "axiom-verification-report-v1", reportStateAtExport: state,
        exportedAt: new Date().toISOString(), evidence,
      }, null, 2));
      if (mounted.current) setCopied(true);
    } catch { if (mounted.current) setCopyError(true); }
  };

  return <dialog ref={dialog} aria-modal="true" aria-labelledby={`${id}-title`} aria-describedby={`${id}-description`}
    onCancel={(event) => { event.preventDefault(); onClose(); }}
    onKeyDown={(event) => {
      if (event.key !== "Tab") return;
      const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('button:not(:disabled), summary, [tabindex="0"]')]
        .filter((element) => element.getClientRects().length > 0);
      const first = controls[0];
      const last = controls.at(-1);
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
    }}
    onClick={(event) => {
      if (event.target !== event.currentTarget) return;
      const bounds = event.currentTarget.getBoundingClientRect();
      if (event.clientX < bounds.left || event.clientX > bounds.right || event.clientY < bounds.top || event.clientY > bounds.bottom) onClose();
    }}
    className="no-drag glass-panel-solid shadow-glass-pop m-auto max-h-[calc(100dvh-40px)] w-[520px] max-w-[calc(100%_-_40px)] overflow-hidden rounded-[22px] border-0 p-0 text-[var(--color-text-primary)] backdrop:bg-[var(--surface-scrim)] backdrop:backdrop-blur-[4px]">
    <div className="flex max-h-[calc(100dvh-40px)] flex-col motion-safe:animate-fade-in">
      <header className="flex shrink-0 items-center justify-between gap-3 px-6 pb-4 pt-6 sm:px-7 sm:pt-7">
        <h2 id={`${id}-title`} className="text-[20px] font-medium tracking-tight">{t("privacy.dialogTitle")}</h2>
        <button ref={closeButton} type="button" aria-label={t("privacy.close")} onClick={onClose}
          className="-mr-1 rounded-lg p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]"><X size={16} /></button>
      </header>
      <div className="min-h-0 overflow-y-auto px-6 pb-5 sm:px-7">
        <h3 className="mb-3 text-[12px] font-medium text-[var(--color-text-secondary)]">{t("privacy.sectionTitle")}</h3>
        <div className="flex items-center gap-3">
          <div className={`shadow-glass-tile flex h-10 w-10 shrink-0 items-center justify-center rounded-[13px] bg-[var(--surface-tile)] ${verified ? "text-[var(--color-success)]" : state === "failed" || state === "outdated" || state === "degraded" || state === "expired" ? "text-[var(--color-warning-strong)]" : "text-[var(--color-text-tertiary)]"}`}>
            {verified ? <ShieldCheck size={21} aria-hidden="true" /> : <Shield size={21} aria-hidden="true" />}
          </div>
          <div className="min-w-0 flex-1">
            {verified ? <VerifiedStatus gateway={gateway} /> : <p role="status" className="text-[15px] font-medium">{proofLabel(state, t)}</p>}
            <p className="mt-0.5 flex flex-wrap gap-x-3 text-[12px] text-[var(--color-text-secondary)] [overflow-wrap:anywhere]"><span>{model?.shortLabel ?? modelId}</span>{providerLabel ? <span>{providerLabel}</span> : null}</p>
          </div>
        </div>
        <p id={`${id}-description`} className="mb-2 mt-4 text-[13px] leading-[21px] text-[var(--color-text-secondary)]">{evidence?.attestationProtocol.startsWith("chutes-") && state === "verified" ? t("privacy.chutesScope") : gateway && state === "verified" ? t("privacy.gatewayVerifiedBody") : t(explanationKeys[state])}</p>
        {evidence ? <p className="mb-4 text-[11.5px] text-[var(--color-text-tertiary)]">
          {t(verified || state === "degraded" ? "privacy.reportCheckedLocal" : "privacy.reportCheckedPrev")}{" "}
          <time dateTime={new Date(evidence.verifiedAtUnixSeconds * 1000).toISOString()} title={new Date(evidence.verifiedAtUnixSeconds * 1000).toLocaleString(dateLocale)}>{verificationAge(evidence.verifiedAtUnixSeconds, now, t)}</time>
        </p> : null}
        {evidence ? <div className="-mx-3">
          {groups.map((group) => <Disclosure key={group.id} title={group.title} verified={verified && group.passed}
            value={t(group.passed ? verified ? "privacy.statusVerified" : "privacy.statusPassed" : "privacy.statusNotEstablished")}>
            <p className="mb-2">{group.explanation}</p>
            {group.checks.map((check) => <div key={check.name} className="flex items-start justify-between gap-3 py-1"><span>{check.name}</span><span className="min-w-0 text-right text-[var(--color-text-tertiary)] [overflow-wrap:anywhere]">{check.detail}</span></div>)}
            {group.id === "freshness" ? <p className="mt-2">{t(evidence.hardExpiresAtUnixSeconds * 1000 <= now ? "privacy.expiredAt" : "privacy.expiresAt", { time: new Date(evidence.hardExpiresAtUnixSeconds * 1000).toLocaleString(dateLocale) })}</p> : null}
          </Disclosure>)}
        </div> : <p className="mb-3 mt-4 rounded-[11px] bg-[var(--wash-row)] px-3 py-3 text-[12px] text-[var(--color-text-tertiary)]">{t(state === "verifying" ? "privacy.reportAppearsSoon" : "privacy.noReport")}</p>}
        {gateway ? <div className="mt-4 rounded-[11px] bg-[var(--wash-row)] p-3 text-[12px]"><strong>{t("privacy.upstreamTitle")}</strong><p className="mt-1 text-[var(--color-text-secondary)]">{t("privacy.upstreamBody", { provider: model?.providerLabel ?? t("privacy.upstreamProvider") })}</p></div> : null}
        {evidence ? <details className="group/technical mt-3 border-t border-[var(--color-border)] pt-3">
          <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg py-1.5 text-[12px] text-[var(--color-text-secondary)] [&::-webkit-details-marker]:hidden">
            <FileCode2 size={14} aria-hidden="true" /><span className="flex-1">{t("privacy.technicalDetails")}</span><ChevronRight size={13} className="transition-transform group-open/technical:rotate-90 motion-reduce:transition-none" aria-hidden="true" />
          </summary>
          <div className="mt-3 space-y-4 text-[12px] leading-[19px]">
            <dl>
              <Fact label={t("privacy.fact.model")} mono>{evidence.modelId}</Fact>
              <Fact label={t("privacy.upstreamProvider")}>{evidence.providerId}</Fact>
              <Fact label={t("privacy.fact.attestation")} mono>{evidence.attestationProtocol}</Fact>
              <Fact label={t("privacy.fact.encryption")} mono>{evidence.e2eeProtocol} (v{evidence.e2eeEncryptionVersion})</Fact>
              <Fact label={t("privacy.fact.trustPolicy")} mono>{evidence.trustPolicyVersion}</Fact>
              {evidence.attestationGeneration != null ? <Fact label={t("privacy.fact.generation")} mono>{evidence.attestationGeneration}</Fact> : null}
              <Fact label={t("privacy.fact.checked")}>{new Date(evidence.verifiedAtUnixSeconds * 1000).toLocaleString(dateLocale)}</Fact>
              <Fact label={t("privacy.fact.expires")}>{new Date(evidence.hardExpiresAtUnixSeconds * 1000).toLocaleString(dateLocale)}</Fact>
              <Fact label={t("privacy.fact.keyFingerprint")} mono>{evidence.modelKeyFingerprint}</Fact>
              {evidence.tlsSpkiFingerprint ? <Fact label={t("privacy.fact.tlsFingerprint")} mono>{evidence.tlsSpkiFingerprint}</Fact> : null}
            </dl>
            <section><h3 className="mb-1 font-medium">{t("privacy.localCheckResults")}</h3>
              <dl>{evidence.checks.filter(check => check.name !== "Signed receipt").map((check, index) => <Fact key={index} label={check.name}>{check.detail}</Fact>)}</dl>
            </section>
            {evidence.providerClaims.length ? <section><h3 className="font-medium">{t("privacy.evidenceFields")}</h3>
              <p className="mb-2 mt-1 text-[11.5px] text-[var(--color-text-tertiary)]">{t("privacy.evidenceHelp")}</p>
              <dl>{evidence.providerClaims.map((claim, index) => <Fact key={index} label={claim.name.replaceAll("_", " ")} mono>{claim.value || t("mcp.none")}</Fact>)}</dl>
            </section> : null}
            {evidence.workloadManifest ? <details><summary className="cursor-pointer py-1 font-medium">{t("privacy.workloadManifest")}</summary>
              <pre tabIndex={0} aria-label={t("privacy.workloadManifest")} className="mt-2 max-h-[240px] overflow-auto rounded-[10px] bg-[var(--wash-code)] p-3 font-mono text-[11px] leading-[18px]">{evidence.workloadManifest}</pre>
            </details> : null}
          </div>
        </details> : null}
        <McpPrivacyDetails servers={mcpServers} selectedTools={selectedMcpTools} serverSelections={mcpServerSelections} session={session} />
        {webEnabled ? <p className="mt-4 flex items-start gap-2 text-[12px] leading-[18px] text-[var(--color-text-secondary)]"><Globe2 size={13} className="mt-0.5 shrink-0" aria-hidden="true" />{t("privacy.webSearchWarning")}</p> : null}
        {error ? <p role="alert" className="mt-4 rounded-[10px] bg-[var(--color-danger-soft)] px-3 py-2.5 text-[12px] text-[var(--color-danger-strong)]">{error}</p> : null}
        {state === "failed" && session.security?.detail ? <details className="mt-3 text-[12px]"><summary className="cursor-pointer text-[var(--color-text-secondary)]">{t("privacy.failureDetails")}</summary><p className="mt-2 whitespace-pre-wrap text-[var(--color-text-tertiary)] [overflow-wrap:anywhere]">{session.security.detail}</p></details> : null}
      </div>
      <footer className="shrink-0 border-t border-[var(--color-border)] px-6 py-4 sm:px-7">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <button type="button" aria-label={t("privacy.copyReport")} disabled={!evidence} onClick={() => void copyReport()} className="flex items-center gap-2 rounded-lg py-2 text-[12px] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] disabled:opacity-40">{copied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}<span role="status">{t(copied ? "action.copied" : "privacy.copyReport")}</span></button>
          <button type="button" onClick={onRefresh} disabled={!!disabledReason} title={disabledReason} className="flex items-center gap-2 rounded-[9px] bg-[var(--wash-chip)] px-3.5 py-2 text-[12px] font-medium transition-colors hover:bg-[var(--wash-chip-hover)] disabled:opacity-40"><RotateCcw size={13} aria-hidden="true" className={state === "verifying" ? "animate-spin motion-reduce:animate-none" : ""} />{t(state === "verifying" ? "privacy.checking" : "privacy.refresh")}</button>
        </div>
        {disabledReason && state !== "verifying" ? <p className="mt-1 text-right text-[11px] text-[var(--color-text-tertiary)]">{disabledReason}</p> : null}
        {copyError ? <p role="alert" className="mt-2 text-[12px] text-[var(--color-danger-strong)]">{t("privacy.copyFailed")}</p> : null}
      </footer>
    </div>
  </dialog>;
}
