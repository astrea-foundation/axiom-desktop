/** @jsxRuntime automatic */
import { useChatLocale } from "./ChatLocale";
import { useLayoutEffect, useMemo, useRef, type ReactNode } from "react";
import { Clapperboard, ImagePlus, LogIn, MessageSquare, RefreshCw, ShieldAlert, ShieldCheck, Wand2 } from "lucide-react";
import { attachmentAccept } from "@axiom/chat-core/attachments";
import { AxiomMark } from "./AxiomLogo";
import { GreetingHeadline } from "./GreetingHeadline";
import { isChatPreparation, type AccountPresentation } from "@axiom/chat-core/account";
import { ChatPreparationScreen } from "./ChatPreparationScreen";
import type { ProviderModel, ReasoningEffort } from "@axiom/chat-core/types";
import type { AttachmentControl } from "./Attachments";
import { ChatComposer, type ChatComposerHandle } from "./ChatComposer";
import type { ChatMessageKey } from "./messages";
import type { AgentControlOptions } from "./AgentModeControl";

export interface WelcomeRecentThread {
  id: string;
  title: string;
  updatedAt: string;
}

type Starter = { id: "image" | "animate" | "edit"; label: ChatMessageKey; prompt: ChatMessageKey; attach: boolean };
const STARTERS: Starter[] = [
  { id: "image", label: "welcome.startImage", prompt: "welcome.startImagePrompt", attach: false },
  { id: "animate", label: "welcome.startAnimate", prompt: "welcome.startAnimatePrompt", attach: true },
  { id: "edit", label: "welcome.startEdit", prompt: "welcome.startEditPrompt", attach: true },
];
const STARTER_ICONS = { image: ImagePlus, animate: Clapperboard, edit: Wand2 } as const;

function daypart(hour: number): ChatMessageKey {
  return hour >= 5 && hour < 12 ? "welcome.morning" : hour >= 12 && hour < 18 ? "welcome.afternoon" : "welcome.evening";
}

/** "2 min. ago" style stamp in the active language; null for unparseable dates. */
function relativeTime(iso: string, locale: string, now: number): string | null {
  const then = Date.parse(iso);
  if (!Number.isFinite(then)) return null;
  const minutes = Math.max(0, Math.round((now - then) / 60000));
  const format = new Intl.RelativeTimeFormat(locale, { style: "narrow", numeric: "auto" });
  if (minutes < 60) return format.format(-minutes, "minute");
  const hours = Math.round(minutes / 60);
  if (hours < 24) return format.format(-hours, "hour");
  return format.format(-Math.round(hours / 24), "day");
}

interface WelcomeViewProps {
  attachments?: AttachmentControl;
  savedMessages?: ReactNode;
  agentControl?: AgentControlOptions;
  draft: string;
  onDraftChange: (value: string) => void;
  onSubmit: () => void;
  models: ProviderModel[];
  unavailableModels?: ProviderModel[];
  selectedModelId: string;
  modelStatusLabel: string;
  onModelChange: (modelId: string) => void;
  account: AccountPresentation;
  signInActive?: boolean;
  onSignIn: () => void;
  onRefreshAccount: () => void | Promise<unknown>;
  onOpenSettings?: (trigger: HTMLElement) => void;
  reasoningEffort: ReasoningEffort;
  onReasoningEffortChange: (effort: ReasoningEffort) => void;
  webEnabled: boolean;
  webDisabled: boolean;
  onWebToggle: () => void;
  /** First name for the time-of-day greeting; omitted when the account has none. */
  greetingName?: string;
  /** Latest threads, shown on phone-sized screens where the sidebar is hidden. */
  recentThreads?: WelcomeRecentThread[];
  onOpenThread?: (id: string) => void;
  onShowAllThreads?: () => void;
}

export function WelcomeView({
  attachments,
  savedMessages,
  agentControl,
  draft,
  onDraftChange,
  onSubmit,
  models,
  unavailableModels,
  selectedModelId,
  modelStatusLabel,
  onModelChange,
  account,
  signInActive = false,
  onSignIn,
  onRefreshAccount,
  onOpenSettings,
  reasoningEffort,
  onReasoningEffortChange,
  webEnabled,
  webDisabled,
  onWebToggle,
  greetingName,
  recentThreads,
  onOpenThread,
  onShowAllThreads,
}: WelcomeViewProps) {
  const { locale, t } = useChatLocale();
  const root = useRef<HTMLDivElement>(null);
  const composer = useRef<ChatComposerHandle>(null);
  const starterFiles = useRef<HTMLInputElement>(null);
  const now = useMemo(() => Date.now(), []);
  const greeting = t(daypart(new Date(now).getHours()));
  const kicker = greetingName ? t("welcome.greetingName", { greeting, name: greetingName }) : greeting;
  // Media starters need a model that sees images; the image and video tools are only offered to those.
  const selectedModel = models.find((model) => model.id === selectedModelId);
  const mediaModel = selectedModel?.supportsImages === true ? selectedModel : models.find((model) => model.supportsImages === true);
  const canStartMedia = account.kind === "valid" && !!mediaModel;
  const canAttachMedia = canStartMedia && !!attachments && !attachments.busy;
  const startWith = (starter: Starter) => {
    if (!mediaModel) return;
    if (mediaModel.id !== selectedModelId) onModelChange(mediaModel.id);
    const prompt = t(starter.prompt);
    // Replace an earlier starter's prefix instead of stacking them; keep what the user typed.
    const typed = STARTERS.map((item) => t(item.prompt)).reduce((text, prefix) => text.startsWith(prefix) ? text.slice(prefix.length) : text, draft);
    onDraftChange(prompt + typed);
    // The picker must open inside the tap; otherwise focus the field so the keyboard comes up.
    if (starter.attach && canAttachMedia) starterFiles.current?.click();
    else composer.current?.focus();
  };
  const prepared = useRef(false);
  const preparing = isChatPreparation(account);
  useLayoutEffect(() => { if (preparing) prepared.current = true; }, [preparing]);
  const focusComposer = !prepared.current || document.activeElement === document.body || !!root.current?.contains(document.activeElement);
  return (
    <div ref={root} className="welcome-view relative flex h-full min-h-0 w-full items-start justify-center overflow-y-auto px-4 py-16 sm:px-6">
      {/* A fixed 2000×1400 composition pinned to the view's centre: the window
          reveals more or less of it instead of moving the blooms around. */}
      <div className="pointer-events-none absolute inset-0 overflow-hidden" aria-hidden="true">
        <div className="absolute left-1/2 top-1/2 h-[1400px] w-[2000px] -translate-x-1/2 -translate-y-1/2">
          <div
            className="bg-blob"
            style={{ left: 120, top: 250, width: 780, height: 640, borderRadius: "62% 38% 55% 45% / 48% 57% 43% 52%", transform: "rotate(-14deg)" }}
          />
          <div
            className="bg-blob"
            style={{ left: 1190, top: 130, width: 720, height: 560, borderRadius: "41% 59% 47% 53% / 62% 36% 64% 38%", transform: "rotate(23deg)", opacity: 0.8 }}
          />
          <div
            className="bg-blob"
            style={{ left: 640, top: 830, width: 900, height: 620, borderRadius: "56% 44% 63% 37% / 39% 55% 45% 61%", transform: "rotate(8deg)", opacity: 0.7 }}
          />
        </div>
      </div>

      <div className="welcome-content relative z-10 my-auto flex w-full max-w-[760px] flex-col items-center animate-fade-in">
        {isChatPreparation(account) ? <ChatPreparationScreen key={agentControl?.scope} account={account} onRetry={onRefreshAccount} onOpenSettings={onOpenSettings} /> : <>
        {/* Short touch screens drop the intro while a draft is open. */}
        <div className="welcome-scroll contents">
        <div className="welcome-intro contents">
          <AxiomMark className="welcome-mark mb-7 h-10 w-auto" />
          <p className="welcome-kicker">{kicker}</p>
          <GreetingHeadline />
        </div>
        {!signInActive && account.kind !== "valid" ? (
          <div role={account.kind === "unavailable" ? "alert" : undefined} className="welcome-notice shadow-glass-card mb-3 flex w-full items-center gap-3 rounded-[14px] bg-[var(--surface-card)] px-4 py-3">
            <div
              className={[
                "flex h-9 w-9 shrink-0 items-center justify-center rounded-[10px]",
                account.kind === "unavailable"
                  ? "bg-[var(--color-warning-soft)] text-[var(--color-warning)]"
                  : "bg-[var(--wash-chip)] text-[var(--color-text-secondary)]",
              ].join(" ")}
            >
              {account.kind === "unavailable" ? <ShieldAlert size={17} /> : <LogIn size={17} />}
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-[13px] font-medium text-[var(--color-text-primary)]">{account.title}</div>
              <div className="mt-0.5 text-[11.5px] leading-relaxed text-[var(--color-text-secondary)]">{account.detail}</div>
              {account.kind === "unavailable" && account.technicalDetails ? <details className="mt-2 text-[11.5px] text-[var(--color-text-secondary)]">
                <summary className="cursor-pointer">{t("action.details")}</summary>
                <p className="mt-1 whitespace-pre-wrap break-words">{account.technicalDetails}</p>
              </details> : null}
            </div>
            <button
              type="button"
              onClick={account.kind === "unavailable" ? onRefreshAccount : onSignIn}
              className="flex shrink-0 items-center gap-1.5 rounded-full bg-[var(--color-cherry)] px-3.5 py-1.5 text-[11.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] hover:bg-[var(--color-cherry-bright)] active:scale-[0.97]"
            >
              {account.kind === "unavailable" ? <RefreshCw size={12} /> : <LogIn size={12} />}
              {account.kind === "unavailable" ? t("action.retry") : account.kind === "expired" ? t("action.signInAgain") : t("action.signIn")}
            </button>
          </div>
        ) : null}
        <div className="welcome-starters" role="group" aria-label={t("welcome.starters")}>
          {STARTERS.map((starter) => {
            const Icon = STARTER_ICONS[starter.id];
            return (
              <button key={starter.id} type="button" data-starter={starter.id} className="welcome-starter" disabled={!canStartMedia} onClick={() => startWith(starter)}>
                <span className="welcome-starter-icon" aria-hidden="true"><Icon size={20} strokeWidth={1.9} /></span>
                <span className="welcome-starter-label">{t(starter.label)}</span>
              </button>
            );
          })}
          {attachments ? <input ref={starterFiles} type="file" accept={attachmentAccept(mediaModel)} hidden aria-label={t("composer.chooseAttachments")} onChange={(event) => { const files = Array.from(event.target.files ?? []); event.target.value = ""; if (files.length) attachments.onAddFiles(files); composer.current?.focus(); }} /> : null}
        </div>
        {recentThreads?.length && onOpenThread ? (
          <section className="welcome-recent" aria-labelledby="welcome-recent-title">
            <div className="welcome-recent-head">
              <h2 id="welcome-recent-title">{t("welcome.recent")}</h2>
              {onShowAllThreads ? <button type="button" onClick={onShowAllThreads}>{t("welcome.seeAll")}</button> : null}
            </div>
            {recentThreads.map((thread) => (
              <button key={thread.id} type="button" className="welcome-recent-row" onClick={() => onOpenThread(thread.id)}>
                <span className="welcome-recent-icon" aria-hidden="true"><MessageSquare size={17} /></span>
                <span className="welcome-recent-title">{thread.title}</span>
                <span className="welcome-recent-time">{relativeTime(thread.updatedAt, locale, now)}</span>
              </button>
            ))}
          </section>
        ) : null}
        </div>
        <div className="welcome-composer w-full">
          <div className="w-full">{savedMessages}</div>
        <ChatComposer
            controlRef={composer}
            attachments={attachments}
            agentControl={agentControl}
            webEnabled={webEnabled}
            webDisabled={webDisabled}
            onWebToggle={onWebToggle}
            value={draft}
            onChange={onDraftChange}
            onSubmit={onSubmit}
            autoFocus={focusComposer}
            models={models}
            unavailableModels={unavailableModels}
            selectedModelId={selectedModelId}
            modelStatusLabel={modelStatusLabel}
            onModelChange={onModelChange}
            requiresSignIn={account.kind === "signed-out" || account.kind === "expired"}
            accountReady={account.kind === "valid"}
            onSignIn={onSignIn}
            reasoningEffort={reasoningEffort}
            onReasoningEffortChange={onReasoningEffortChange}
          />
        </div>
        <div className="welcome-encryption mt-3.5 flex items-center justify-center text-[11.5px] text-[var(--color-text-tertiary)]">
          <span className="inline-flex items-center gap-1.5" title={t("welcome.searchDisclosure")}>
            <ShieldCheck size={12} className="shrink-0 text-[var(--color-text-muted)]" />
            {t("welcome.encryption")}
          </span>
        </div>
        </>}
      </div>
    </div>
  );
}
