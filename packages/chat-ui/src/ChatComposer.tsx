/** @jsxRuntime automatic */
import { useChatLocale } from "./ChatLocale";
import { acceptsAttachment, attachmentAccept, extractPastedFiles } from "@axiom/chat-core/attachments";
import {
  ArrowUp,
  Check,
  ChevronDown,
  Globe2,
  Lightbulb,
  LoaderCircle,
  Paperclip,
  Plus,
  Square,
} from "lucide-react";
import { useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type ReactNode, type Ref, type RefObject } from "react";
import { createPortal } from "react-dom";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import type { ProviderModel, ReasoningEffort } from "@axiom/chat-core/types";
import { explicitReasoningEfforts, reconcileReasoningEffort } from "@axiom/chat-core/reasoningSettings";
import { ContextUsageIndicator } from "./ContextUsageIndicator";
import { ModelBrandIcon } from "./ModelBrandIcon";
import { ModelPicker } from "./ModelPicker";
import { COARSE_POINTER_QUERY, useMediaQuery } from "./useMediaQuery";
import { DraftAttachments, type AttachmentControl } from "./Attachments";
import { AgentModeControl, type AgentControlOptions } from "./AgentModeControl";
import { COMPOSER_MEDIA_ACTIONS, splitStarterAction, type StarterAction } from "./starterActions";
import { StarterPill } from "./StarterPill";

let previousComposerBounds: DOMRect | undefined;
const EMPTY_REQUEST_USAGE: NonNullable<ClientSessionState["requestUsage"]> = [];
const SUPPORTS_FIELD_SIZING =
  typeof CSS !== "undefined"
  && typeof CSS.supports === "function"
  && CSS.supports("field-sizing", "content");

export { extractPastedFiles };

type OpenMenu = "model" | "thinking" | "agent" | "plus" | null;

function ComposerAnchoredMenu({
  anchorRef,
  ariaLabel,
  ariaLabelledBy,
  ariaDescribedBy,
  className,
  children,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  ariaLabel?: string;
  ariaLabelledBy?: string;
  ariaDescribedBy?: string;
  className: string;
  children: ReactNode;
}) {
  const menuRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const update = () => {
      const anchor = anchorRef.current;
      const menu = menuRef.current;
      if (!anchor || !menu) return;
      const rect = anchor.getBoundingClientRect();
      const pad = 8;
      const topSafe = Math.max(pad, Math.min(52, rect.top));
      menu.style.maxHeight = `${Math.max(120, window.innerHeight - pad * 2)}px`;
      const menuWidth = menu.offsetWidth;
      const menuHeight = menu.offsetHeight;
      const gap = 10;
      const left = Math.max(pad, Math.min(rect.left, window.innerWidth - menuWidth - pad));
      const roomAbove = rect.top - topSafe - gap;
      const roomBelow = window.innerHeight - rect.bottom - pad - gap;
      let top: number;
      let maxHeight: number;
      if (menuHeight <= roomAbove || roomAbove >= roomBelow) {
        const upwardLimit = rect.top - pad - gap < 120 ? pad : topSafe;
        maxHeight = Math.max(120, rect.top - upwardLimit - gap);
        const effectiveHeight = Math.min(menuHeight, maxHeight);
        top = Math.max(upwardLimit, rect.top - gap - effectiveHeight);
      } else {
        maxHeight = Math.max(120, roomBelow);
        top = Math.min(rect.bottom + gap, window.innerHeight - pad - Math.min(menuHeight, maxHeight));
      }
      menu.style.left = `${left}px`;
      menu.style.top = `${top}px`;
      menu.style.maxHeight = `${maxHeight}px`;
    };
    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
    };
  }, [anchorRef]);

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      data-composer-popover
      aria-label={ariaLabel}
      aria-labelledby={ariaLabelledBy}
      aria-describedby={ariaDescribedBy}
      className={className}
    >
      {children}
    </div>,
    document.body,
  );
}

/** Lets a host isolate live keystrokes from its root component while still syncing programmatic changes. */
export interface DraftChannel {
  scope: string;
  revision: number;
  read: () => string;
  write: (value: string) => void;
}

/** Lets a host surface (welcome starters) read, update, and focus a prefilled draft. */
export interface ChatComposerHandle {
  focus(): void;
  getValue(): string;
  setValue(value: string): void;
}

interface ChatComposerProps {
  attachments?: AttachmentControl;
  agentControl?: AgentControlOptions;
  value: string;
  onChange: (value: string) => void;
  draftChannel?: DraftChannel;
  onSubmit: () => void;
  onStop?: () => void;
  placeholder?: string;
  autoFocus?: boolean;
  preparing?: boolean;
  editing?: boolean;
  disabled?: boolean;
  submitting?: boolean;
  onCancelEdit?: () => void;
  isStreaming?: boolean;
  isStopping?: boolean;
  models: ProviderModel[];
  /** Models whose provider is temporarily down; shown greyed out in the picker. */
  unavailableModels?: ProviderModel[];
  selectedModelId: string;
  modelStatusLabel: string;
  onModelChange: (modelId: string) => void;
  requiresSignIn?: boolean;
  accountReady?: boolean;
  onSignIn?: () => void;
  reasoningEffort: ReasoningEffort;
  onReasoningEffortChange: (effort: ReasoningEffort) => void;
  contextUsage?: ClientSessionState["contextUsage"];
  requestUsage?: ClientSessionState["requestUsage"];
  activeTurnId?: string | null;
  webEnabled?: boolean;
  webDisabled?: boolean;
  onWebToggle?: () => void;
  controlRef?: Ref<ChatComposerHandle>;
}

export function ChatComposer({
  attachments,
  agentControl,
  value,
  onChange,
  draftChannel,
  onSubmit,
  onStop,
  placeholder,
  autoFocus = false,
  preparing = false,
  editing = false,
  disabled = false,
  submitting = false,
  onCancelEdit,
  isStreaming = false,
  isStopping = false,
  models,
  unavailableModels,
  selectedModelId,
  modelStatusLabel,
  onModelChange,
  requiresSignIn = false,
  accountReady = true,
  onSignIn,
  reasoningEffort,
  onReasoningEffortChange,
  contextUsage = null,
  requestUsage = EMPTY_REQUEST_USAGE,
  activeTurnId,
  webEnabled = false,
  webDisabled = false,
  onWebToggle,
  controlRef,
}: ChatComposerProps) {
  const { t } = useChatLocale();
  const syncToken = draftChannel ? `${draftChannel.scope}:${draftChannel.revision}` : null;
  const [syncedToken, setSyncedToken] = useState(syncToken);
  const [localValue, setLocalValue] = useState(() => (draftChannel ? draftChannel.read() : value));
  if (syncToken !== syncedToken) {
    setSyncedToken(syncToken);
    if (draftChannel) {
      const next = draftChannel.read();
      if (next !== localValue) setLocalValue(next);
    }
  }
  const currentValue = draftChannel ? localValue : value;
  const updateValue = (next: string) => {
    if (draftChannel) {
      setLocalValue(next);
      draftChannel.write(next);
    } else {
      onChange(next);
    }
  };
  const latestValueRef = useRef(currentValue);
  latestValueRef.current = currentValue;
  const latestUpdateRef = useRef(updateValue);
  latestUpdateRef.current = updateValue;
  const composerRoot = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = composerRoot.current;
    if (!element) return;
    const current = element.getBoundingClientRect();
    const previous = previousComposerBounds;
    previousComposerBounds = undefined;
    if (previous && !matchMedia("(prefers-reduced-motion: reduce)").matches && Math.abs(previous.y - current.y) > 8) {
      element.animate([{ transform: `translate(${previous.x-current.x}px, ${previous.y-current.y}px)` }, { transform: "translate(0, 0)" }], { duration: 380, easing: "cubic-bezier(.16,1,.3,1)" });
    }
    return () => { previousComposerBounds = element.getBoundingClientRect(); };
  }, []);
  const fileInput = useRef<HTMLInputElement>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const controlsRef = useRef<HTMLDivElement>(null);
  const plusRef = useRef<HTMLDivElement>(null);
  const thinkingRef = useRef<HTMLDivElement>(null);
  const [openMenu, setOpenMenu] = useState<OpenMenu>(null);
  const [pasteNotice, setPasteNotice] = useState(false);
  // Touch keyboards have no Shift+Return, so Return adds a line there.
  const coarsePointer = useMediaQuery(COARSE_POINTER_QUERY);
  const selectedModel = models.find((model) => model.id === selectedModelId) ?? (selectedModelId ? undefined : models[0]);
  const supportedReasoningEfforts = explicitReasoningEfforts(selectedModel?.supportedReasoningEfforts ?? []);
  const showThinkingSelector = supportedReasoningEfforts.length > 0;
  const selectedThinking = reconcileReasoningEffort(reasoningEffort, supportedReasoningEfforts);
  const thinkingId = useId();
  const thinkingDisabled = selectedThinking === "disabled";
  const isBinaryThinking = supportedReasoningEfforts.every((effort) => effort === "enabled" || effort === "disabled");
  const thinkingHeading = t(isBinaryThinking ? "composer.thinkingMode" : "composer.thinking");
  const thinkingStateLabel = t(`composer.effort.${selectedThinking}`);
  const thinkingButtonLabel = t("composer.thinkingValue", { value: thinkingStateLabel });
  const canAttach = accountReady && !requiresSignIn && !!selectedModel && (selectedModel.supportsImages === true || !!selectedModel.fileMimeTypes?.length);
  const attachmentHint = !selectedModel ? t("composer.attachChooseModel") : !canAttach ? t("composer.attachSupportedModel")
    : t("composer.attachForModel", { model: selectedModel.shortLabel });
  const imageMismatch = attachments?.items.some((file) => !acceptsAttachment(selectedModel, file));
  // A starter's prompt shows as a pill in front of the field; the draft (and the message) stays plain text.
  const starter = splitStarterAction(currentValue);
  const typed = starter ? starter.rest : currentValue;
  const setTyped = (text: string) => updateValue(starter ? starter.prefix + text : text);
  const starterLabelId = useId();
  const locked = preparing || disabled || submitting;
  const canSend = !locked && (accountReady || requiresSignIn) && (Boolean(typed.trim()) || Boolean(attachments?.items.length)) && !attachments?.busy && !imageMismatch && (Boolean(selectedModel) || requiresSignIn);
  const responseActive = isStreaming || isStopping;
  const focusTextarea = () => {
    const field = ref.current;
    if (!field) return;
    field.focus();
    requestAnimationFrame(() => { const end = field.value.length; field.setSelectionRange(end, end); });
  };
  useImperativeHandle(controlRef, () => ({
    focus: focusTextarea,
    getValue: () => latestValueRef.current,
    setValue: (next: string) => latestUpdateRef.current(next),
  }), []);
  const modelSelectionLocked = locked || responseActive || (!accountReady && !requiresSignIn);
  const mediaModel = selectedModel?.supportsImages === true
    ? selectedModel
    : !modelSelectionLocked
      ? models.find((model) => model.supportsImages === true)
      : undefined;
  const canStartMedia = accountReady && !requiresSignIn && !!mediaModel;
  const canOpenPlus = !locked && !attachments?.busy && (Boolean(attachments && canAttach) || canStartMedia);
  const selectStarter = (action: StarterAction) => {
    if (!mediaModel) return;
    if (mediaModel.id !== selectedModelId) onModelChange(mediaModel.id);
    updateValue(t(action.prompt) + (splitStarterAction(currentValue)?.rest ?? currentValue));
    setOpenMenu(null);
    focusTextarea();
  };

  const lastValueRef = useRef(currentValue);
  useLayoutEffect(() => {
    if (SUPPORTS_FIELD_SIZING) return;
    const el = ref.current;
    if (!el) return;
    const prevValue = lastValueRef.current;
    lastValueRef.current = currentValue;
    if (!currentValue) {
      if (el.style.height !== "") el.style.height = "";
      return;
    }
    // Avoid collapsing to 0px (and forcing layout/ResizeObserver churn) ONLY when
    // strictly appending to the previous text on the same line, or editing while
    // already single-line with no newlines. Replacing multiline text with a longer
    // single line (e.g. "x\nx\nx\nx" -> "abcdefgh") must still measure and shrink.
    if (el.style.height && el.scrollHeight <= el.clientHeight) {
      if (currentValue.startsWith(prevValue)) return;
      if (el.clientHeight <= 28 && !currentValue.includes("\n")) return;
    }
    el.style.height = "0px";
    el.style.height = el.scrollHeight > 0 ? `${Math.min(el.scrollHeight, 240)}px` : "";
  }, [currentValue]);

  useEffect(() => {
    if (autoFocus) ref.current?.focus();
  }, [autoFocus]);

  useEffect(() => {
    setOpenMenu(null);
  }, [agentControl?.scope]);

  useEffect(() => {
    setPasteNotice(false);
  }, [canAttach, selectedModelId]);

  const hasCatalogEntries = models.length > 0 || Boolean(unavailableModels?.length);
  useEffect(() => {
    if (modelSelectionLocked || !hasCatalogEntries) {
      setOpenMenu((current) => current === "model" ? null : current);
    }
  }, [modelSelectionLocked, hasCatalogEntries]);

  useEffect(() => {
    // Agent owns its top-layer modal, including dismissal and focus.
    if (!openMenu || openMenu === "agent") return;
    const closeMenu = (event: PointerEvent) => {
      const target = event.target as Element | null;
      // Phone sheets render outside the controls and close themselves.
      if (
        !controlsRef.current?.contains(target)
        && !plusRef.current?.contains(target)
        && !thinkingRef.current?.contains(target)
        && !target?.closest?.("[data-composer-popover]")
      ) {
        setOpenMenu(null);
      }
    };
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenMenu(null);
    };
    document.addEventListener("pointerdown", closeMenu);
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("pointerdown", closeMenu);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, [openMenu]);

  const submit = () => {
    if (!canSend) return;
    onSubmit();
  };

  return (
    <div ref={composerRoot} className="composer-root group relative w-full">
      <fieldset
        disabled={locked}
        aria-busy={preparing || submitting || undefined}
        data-editing={editing || undefined}
        data-disabled={disabled || undefined}
        className="composer-shell relative flex min-w-0 flex-col rounded-[22px] pl-4 pr-2.5 pb-2 pt-3"
      >
        {attachments ? <><DraftAttachments control={attachments} /><input ref={fileInput} type="file" accept={attachmentAccept(selectedModel)} multiple hidden aria-label={t("composer.chooseAttachments")} onChange={(event) => { const files = Array.from(event.target.files ?? []); event.target.value = ""; attachments.onAddFiles(files); }} /></> : null}
        {imageMismatch ? <p role="alert" className="mb-2 text-xs text-[var(--color-warning)]">{t("composer.incompatibleFiles")}</p> : null}
        {pasteNotice && !canAttach ? <p role="alert" className="mb-2 text-xs text-[var(--color-warning)]">{t("composer.pasteUnavailable")}</p> : null}
        <div className="composer-layout">
          <div className="composer-input flex items-start gap-2.5">
            <div ref={plusRef} className="composer-plus relative shrink-0">
              <button
                type="button"
                disabled={!canOpenPlus}
                onClick={() => setOpenMenu((open) => (open === "plus" ? null : "plus"))}
                aria-label={t("composer.addMenu")}
                aria-haspopup="menu"
                aria-expanded={openMenu === "plus"}
                title={t("composer.addMenu")}
                className="composer-plus-button relative mt-[1px] flex h-[22px] w-[22px] items-center justify-center rounded-full text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-default disabled:opacity-40 disabled:hover:bg-transparent disabled:hover:text-[var(--color-text-tertiary)]"
              >
                <Plus size={15} strokeWidth={2.2} aria-hidden="true" />
              </button>
              {openMenu === "plus" ? (
                <ComposerAnchoredMenu
                  anchorRef={plusRef}
                  ariaLabel={t("composer.addMenu")}
                  className="glass-panel-solid shadow-glass-pop animate-pop-in fixed z-40 w-[216px] origin-bottom-left overflow-y-auto rounded-[12px] p-1"
                >
                  {attachments ? (
                    <>
                      <button
                        type="button"
                        role="menuitem"
                        disabled={attachments.busy || !canAttach}
                        title={attachmentHint}
                        onClick={() => {
                          setOpenMenu(null);
                          fileInput.current?.click();
                        }}
                        className="flex w-full items-center gap-2.5 rounded-[8px] px-2.5 py-2 text-left text-[12.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] disabled:cursor-default disabled:opacity-45"
                      >
                        <Paperclip size={14} className="shrink-0 text-[var(--color-text-tertiary)]" aria-hidden="true" />
                        <span>{t("composer.uploadFile")}</span>
                      </button>
                      <div role="separator" className="my-1 h-px bg-[var(--color-border)]" />
                    </>
                  ) : null}
                  {COMPOSER_MEDIA_ACTIONS.map((action) => {
                    const Icon = action.icon;
                    return (
                      <button
                        key={action.id}
                        type="button"
                        role="menuitem"
                        disabled={!canStartMedia}
                        onClick={() => selectStarter(action)}
                        className="flex w-full items-center gap-2.5 rounded-[8px] px-2.5 py-2 text-left text-[12.5px] font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] disabled:cursor-default disabled:opacity-45"
                      >
                        <Icon size={14} className="shrink-0 text-[var(--color-text-tertiary)]" aria-hidden="true" />
                        <span>{t(action.label)}</span>
                      </button>
                    );
                  })}
                </ComposerAnchoredMenu>
              ) : null}
            </div>
            {starter ? <StarterPill action={starter.action} labelId={starterLabelId} onRemove={() => { updateValue(starter.rest); ref.current?.focus(); }} /> : null}
            <textarea
              ref={ref}
              data-chat-input
              value={typed}
              aria-describedby={starter ? starterLabelId : undefined}
              onChange={(event) => setTyped(event.target.value)}
              onPaste={(event) => {
                if (!attachments) return;
                const pastedFiles = extractPastedFiles(event.clipboardData);
                if (!pastedFiles.length) return;
                const plainText = event.clipboardData?.getData("text/plain") ?? "";
                if (plainText) return;
                event.preventDefault();
                if (canAttach) {
                  setPasteNotice(false);
                  attachments.onAddFiles(pastedFiles);
                } else {
                  setPasteNotice(true);
                }
              }}
              onKeyDown={(event) => {
                // Enter can commit an IME candidate instead of submitting a message.
                // Keep the legacy 229 check for confirmation after compositionend.
                if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
                if (event.key === "Escape" && editing && onCancelEdit && !openMenu) {
                  event.preventDefault();
                  onCancelEdit();
                  return;
                }
                // Backspace at the very start removes the pill, like deleting the text it stands for.
                if (event.key === "Backspace" && starter && event.currentTarget.selectionStart === 0 && event.currentTarget.selectionEnd === 0) {
                  event.preventDefault();
                  updateValue(starter.rest);
                  return;
                }
                if (event.key === "Enter" && !event.shiftKey) {
                  // A touch keyboard's Return adds a line; a hardware keyboard can still send with Cmd/Ctrl+Return.
                  if (coarsePointer && !event.metaKey && !event.ctrlKey) return;
                  event.preventDefault();
                  submit();
                }
              }}
              enterKeyHint={coarsePointer ? "enter" : "send"}
              rows={1}
              placeholder={starter ? t(starter.action.hint) : placeholder ?? t("composer.placeholder")}
              className="w-full resize-none bg-transparent p-0 text-[14.5px] leading-6 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-muted)]"
            />
          </div>

          <div ref={controlsRef} className="composer-controls flex min-w-0 flex-wrap items-center gap-1.5">
            <div className="composer-model relative shrink-0">
              <button
                type="button"
                disabled={modelSelectionLocked || (!hasCatalogEntries && !requiresSignIn)}
                onClick={() => {
                  if (modelSelectionLocked) return;
                  if (requiresSignIn) {
                    onSignIn?.();
                    return;
                  }
                  setOpenMenu((open) => (open === "model" ? null : "model"));
                }}
                data-model-picker-trigger
                className="composer-model-button flex h-7 items-center gap-1.5 rounded-[7px] bg-[var(--wash-chip)] px-2.5 text-[12px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-default disabled:opacity-50 disabled:hover:bg-[var(--wash-chip)] disabled:hover:text-[var(--color-text-secondary)]"
                aria-haspopup="menu"
                aria-expanded={openMenu === "model" && !modelSelectionLocked}
                title={!accountReady && !requiresSignIn ? t("composer.accountWaiting") : modelSelectionLocked ? t("composer.modelLocked") : requiresSignIn ? t("composer.signInForModel") : models.length === 0 ? modelStatusLabel : t("composer.selectModel")}
              >
                {selectedModel ? (
                  <ModelBrandIcon model={selectedModel} className="h-3.5 w-3.5 shrink-0" />
                ) : (
                  <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-cherry)]" />
                )}
                <span className="composer-model-label max-w-[9rem] truncate sm:max-w-none">
                  {selectedModel?.shortLabel ?? modelStatusLabel}
                </span>
                <ChevronDown size={12} className="shrink-0 opacity-70" />
              </button>
              {openMenu === "model" && !modelSelectionLocked ? (
                <ModelPicker
                  models={models}
                  unavailableModels={unavailableModels}
                  selectedModelId={selectedModelId}
                  onSelect={(modelId) => {
                    if (modelSelectionLocked) return;
                    onModelChange(modelId);
                    setOpenMenu(null);
                  }}
                  onClose={() => setOpenMenu(null)}
                />
              ) : null}
            </div>

            {showThinkingSelector ? (
              <div ref={thinkingRef} className="relative shrink-0">
                <button
                  type="button"
                  data-thinking-trigger
                  onClick={() =>
                    setOpenMenu((open) => (open === "thinking" ? null : "thinking"))
                  }
                  className="composer-thinking flex h-7 items-center gap-1.5 rounded-[7px] bg-[var(--wash-chip)] px-2.5 text-[12px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]"
                  aria-label={thinkingButtonLabel}
                  aria-haspopup="menu"
                  aria-expanded={openMenu === "thinking"}
                  title={thinkingHeading}
                >
                  <Lightbulb
                    size={13}
                    aria-hidden="true"
                    className={`shrink-0 ${thinkingDisabled ? "text-[var(--color-text-tertiary)]" : "text-[var(--color-cherry)]"}`}
                  />
                  <span className="composer-thinking-label whitespace-nowrap">
                    {thinkingStateLabel}
                  </span>
                  <ChevronDown size={12} aria-hidden="true" className="composer-thinking-chevron shrink-0 opacity-70" />
                </button>
                {openMenu === "thinking" ? (
                  <ComposerAnchoredMenu
                    anchorRef={thinkingRef}
                    ariaLabelledBy={`${thinkingId}-title`}
                    className="glass-panel-solid shadow-glass-pop animate-pop-in fixed z-40 w-[168px] origin-bottom-left overflow-y-auto rounded-[10px] p-1"
                  >
                    <div
                      id={`${thinkingId}-title`}
                      className="px-2.5 pb-1 pt-1.5 text-[11px] font-medium text-[var(--color-text-tertiary)]"
                    >
                      {thinkingHeading}
                    </div>
                    {supportedReasoningEfforts.map((effort) => (
                      <button
                        key={effort}
                        type="button"
                        role="menuitemradio"
                        aria-checked={selectedThinking === effort}
                        onClick={() => {
                          onReasoningEffortChange(effort);
                          setOpenMenu(null);
                        }}
                        className="flex w-full items-center gap-2 rounded-[6px] px-2.5 py-1.5 text-left text-[12.5px] text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-primary)]"
                      >
                        <span className="flex h-4 w-4 shrink-0 items-center justify-center text-[var(--color-cherry)]">
                          {selectedThinking === effort ? <Check size={13} /> : null}
                        </span>
                        <span className="text-[var(--color-text-primary)]">
                          {t(`composer.effort.${effort}`)}
                        </span>
                      </button>
                    ))}
                  </ComposerAnchoredMenu>
                ) : null}
              </div>
            ) : null}
            <button
              type="button"
              data-web-toggle
              aria-label={t("composer.web")}
              aria-pressed={webEnabled}
              disabled={responseActive || webDisabled || !onWebToggle}
              onClick={() => { setOpenMenu(null); onWebToggle?.(); }}
              title={responseActive ? t("composer.webLocked") : webEnabled ? t("composer.webOff") : t("composer.webOn")}
              className={`composer-web flex h-7 shrink-0 items-center gap-1.5 rounded-[7px] px-2.5 text-[12px] font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${webEnabled ? "bg-brand text-on-brand enabled:hover:bg-brand-hover dark:bg-[var(--color-cherry)] dark:text-on-accent dark:enabled:hover:bg-[var(--color-cherry)]" : "text-[var(--color-text-tertiary)] hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)]"}`}
            >
              <Globe2 size={13} aria-hidden="true" />
              <span className="composer-web-label">{t("composer.web")}</span>
              {webEnabled ? <Check size={12} aria-hidden="true" className="composer-web-check" /> : null}
            </button>
            {agentControl ? <AgentModeControl key={agentControl.scope} options={agentControl} open={openMenu === "agent"} onOpenChange={(open) => setOpenMenu(open ? "agent" : null)} /> : null}
          </div>

          <div className="composer-actions flex shrink-0 items-center gap-2">
            <ContextUsageIndicator
              usage={contextUsage}
              requestUsage={requestUsage}
              activeTurnId={activeTurnId}
              selectedModelId={selectedModelId}
              reportedModelLabel={models.find((model) => model.id === contextUsage?.modelId)?.label}
              contextWindowTokens={selectedModel?.contextWindowTokens}
              autoCompactThresholdTokens={selectedModel?.autoCompactThresholdTokens}
            />
          </div>
          <div className="composer-submit flex shrink-0 items-center gap-2">
            {responseActive ? (
              <button
                type="button"
                onClick={onStop}
                disabled={isStopping}
                aria-busy={isStopping || undefined}
                className={`composer-send flex h-[34px] w-[34px] items-center justify-center rounded-full bg-brand text-on-brand dark:bg-[var(--color-cherry)] dark:text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] enabled:hover:bg-brand-hover dark:enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.94] disabled:cursor-wait ${isStopping ? "text-[12px] font-medium sm:w-auto sm:gap-1.5 sm:px-3" : ""}`}
                aria-label={isStopping ? t("composer.stopping") : t("composer.stop")}
              >
                {isStopping ? <><LoaderCircle size={14} aria-hidden="true" className="animate-spin motion-reduce:animate-none" /><span className="hidden sm:inline">{t("composer.stoppingLabel")}</span></> : <Square size={12} aria-hidden="true" fill="currentColor" strokeWidth={2.5} />}
              </button>
            ) : null}
            {!responseActive || currentValue.trim() || attachments?.items.length ? (
              <button
                type="button"
                onClick={submit}
                disabled={!canSend}
                title={!accountReady && !requiresSignIn ? t("composer.accountWaiting") : !selectedModel && !requiresSignIn ? modelStatusLabel : undefined}
                className="composer-send flex h-[34px] w-[34px] items-center justify-center rounded-full bg-brand text-on-brand dark:bg-[var(--color-cherry)] dark:text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] hover:bg-brand-hover dark:hover:bg-[var(--color-cherry-bright)] active:scale-[0.94] disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-brand dark:disabled:hover:bg-[var(--color-cherry)] disabled:active:scale-100"
                aria-label={requiresSignIn ? t("composer.signInToSend") : editing ? t("message.saveAndSend") : responseActive ? t("composer.queue") : t("composer.send")}
              >
                {submitting ? <LoaderCircle size={15} className="animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <ArrowUp size={15} strokeWidth={2.5} />}
              </button>
            ) : null}
          </div>
        </div>
      </fieldset>
    </div>
  );
}
