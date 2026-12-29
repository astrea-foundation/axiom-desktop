import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { TemporaryChatBadge } from "@axiom/chat-ui/TemporaryChat";
import { agentFailureReason } from "../../shared/agent-failure";
import { attachmentSummaries } from "@axiom/chat-ui/Attachments";
import { Folder, PanelLeftOpen } from "lucide-react";
import { useChatLocale } from "@axiom/chat-ui/ChatLocale";
import { clearImageBlobCache } from "@axiom/chat-ui/imageBlobCache";
import { isChatPreparation } from "@axiom/chat-core/account";
import type { CreditBalanceSummary } from "@axiom/chat-core/creditBalances";
import { clearConversationImages } from "@axiom/chat-ui/ImageToolDetails";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AnnouncementBanner, type Announcement } from "./components/AnnouncementBanner";
import type { ProviderModel } from "@axiom/chat-core/types";
import { BalanceScreen } from "./components/BalanceScreen";
import { AstreaBanner } from "./components/AstreaBanner";
import { ChatView, type ChatViewHandle } from "./components/ChatView";
import { BackToChatButton, ComposerModeView, type MediaKind } from "./components/ComposerModeView";
import { DeleteConfirmationDialog } from "./components/DeleteConfirmationDialog";
import { DismissibleNotice } from "./components/DismissibleNotice";
import {
  FeedbackDialog,
  type FeedbackCategory,
} from "./components/FeedbackDialog";
import { parseFreeTierLimitError, type FreeTierLimitInfo } from "@axiom/chat-core/replyErrors";
import { hasImmediatePlanUpgrade, useFreeLimitNotice } from "./components/FreeLimitNotice";
import { LoadProgressBar } from "./components/LoadProgressBar";
import { MessageQueue } from "./components/MessageQueue";
import { OverflowTitle } from "./components/OverflowTitle";
import { ProxyView } from "./components/ProxyView";
import { RenameDialog } from "./components/RenameDialog";
import type { SettingsCategory } from "./components/SettingsPanel";
import { SettingsSheet } from "./components/SettingsSheet";
import { Sidebar } from "./components/Sidebar";
import { SignInStatus } from "./components/SignInStatus";
import { StorageMigrationScreen } from "./components/StorageMigrationScreen";
import { TeeVerificationBadge } from "./components/TeeVerificationBadge";
import { TrafficLightGhost } from "./components/TrafficLightGhost";
import { UpdateNotice } from "./components/UpdateNotice";
import { UpdateReadyPopup } from "./components/UpdateReadyPopup";
import { UsageNudge } from "./components/UsageNudge";
import { WebConsentDialog } from "./components/WebConsentDialog";
import { WelcomeView } from "./components/WelcomeView";
import { WindowControls } from "./components/WindowControls";
import { FirstLaunchUpdate } from "./components/FirstLaunchUpdate";
import { desktopMessages } from "./lib/desktopMessages";
import { setThemePreference, useTheme } from "./lib/theme";
import { isMac, MAC_TRAFFIC_LIGHT_INSET_CLASS, useFullScreen } from "./lib/window-chrome";
import { announcementKey, formatDollars, isFreeTierBilling, nudgeKey, parseAnnouncements, readDismissed, trialMilestone, visibleAnnouncement, writeDismissed } from "./notices";
import { useDesktopUpdates } from "./useDesktopUpdates";
import { useChatFileDrop } from "./useChatFileDrop";
import { useComposerMode } from "./useComposerMode";
import { useHeaderSecurity } from "./useHeaderSecurity";

import { useConversationNavigation } from "./useConversationNavigation";
import { useConversations } from "./useConversations";
import { useDesktopState } from "./useDesktopState";
import { useModelCatalog } from "./useModelCatalog";
import { useNativeAccount } from "./useNativeAccount";
import { PROOF_IDLE_AFTER_MS } from "./privacyProof";

const SIDEBAR_WIDTH = 260;

const COMPOSER_MEDIA_MODELS: Record<MediaKind, { id: string; model: ProviderModel }> = {
  image: {
    id: "direct:image-generation",
    model: {
      id: "direct:image-generation",
      label: "Image generation · AstreaAI",
      shortLabel: "Image generation",
      providerId: "axiom-direct",
      providerLabel: "AstreaAI",
      model: "direct:image-generation",
      supportedReasoningEfforts: [],
      inputPriceMicrousdPerMillionTokens: null,
      outputPriceMicrousdPerMillionTokens: null,
      supportsImages: true,
    },
  },
  video: {
    id: "direct:video-generation",
    model: {
      id: "direct:video-generation",
      label: "Video generation · AstreaAI",
      shortLabel: "Video generation",
      providerId: "axiom-direct",
      providerLabel: "AstreaAI",
      model: "direct:video-generation",
      supportedReasoningEfforts: [],
      inputPriceMicrousdPerMillionTokens: null,
      outputPriceMicrousdPerMillionTokens: null,
      supportsImages: true,
    },
  },
};

export function App() {
  const { locale, t } = useChatLocale();
  const copy = desktopMessages[locale];
  const updates = useDesktopUpdates();
  const [dismissedUpdateVersion, setDismissedUpdateVersion] = useState<string | null>(null);
  const [settingsCategory, setSettingsCategory] = useState<SettingsCategory>("appearance");
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const fullScreen = useFullScreen();

  useTheme();

  const [accountScreen, setAccountScreen] = useState<"settings" | "balance" | "top-up" | "proxy" | null>(null);
  const accountScreenOpen = accountScreen !== null;
  const accountScreenReturnFocus = useRef<HTMLElement | null>(null);
  const [feedbackDialog, setFeedbackDialog] = useState<{
    category?: FeedbackCategory;
    errorCode?: string;
    modelId?: string;
  } | null>(null);
  const feedbackReturnFocus = useRef<HTMLElement | null>(null);
  // Composer mode takes the whole window: the sidebar slides away and the chat underneath keeps its place.
  const [composerMode, setComposerMode] = useState(false);
  const [composerMounted, setComposerMounted] = useState(false);
  const [composerKind, setComposerKind] = useState<MediaKind>("image");
  const sidebarVisible = sidebarOpen && !composerMode;
  const composerFocusTarget = useRef<string | null>(null);
  const switchComposerMode = useCallback((next: boolean) => {
    // The button that was pressed is about to become inert or unmount; hand focus to its counterpart.
    composerFocusTarget.current = next ? "[data-composer-mode-exit]" : "[data-composer-mode-toggle], [data-sidebar-open]";
    if (next) setComposerMounted(true);
    setComposerMode(next);
  }, []);
  useEffect(() => {
    const selector = composerFocusTarget.current;
    composerFocusTarget.current = null;
    if (!selector) return;
    const target = [...document.querySelectorAll<HTMLElement>(selector)].find((element) => !element.closest("[inert]"));
    target?.focus({ preventScroll: true });
  }, [composerMode]);
  const [uiError, setUiError] = useState<string | null>(null);
  const { agentState, errorRevision, connectionContext } = useDesktopState(setUiError);
  const navigation = useConversationNavigation();
  const { surface, activeThreadId } = navigation;
  const catalog = useModelCatalog(agentState, navigation, setUiError);
  const { models, unavailableModels, modelId, effectiveReasoningEffort, modelCatalogError, modelStatusLabel, updateSettings } = catalog;
  const closeAccountScreen = useCallback(() => setAccountScreen(null), []);
  const openMcpSettings = useCallback(() => {
    // The Agent dialog has closed and returned focus to its trigger.
    accountScreenReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setSettingsCategory("mcp");
    setAccountScreen("settings");
  }, []);
  useEffect(() => {
    if (accountScreenOpen) return;
    const opener = accountScreenReturnFocus.current;
    accountScreenReturnFocus.current = null;
    // The commit has removed inert from the chat before focus is restored.
    // A frame callback can run before that commit when rendering is deferred.
    if (opener?.isConnected) opener.focus({ preventScroll: true });
  }, [accountScreenOpen]);
  const account = useNativeAccount(agentState, catalog.desktopReady, catalog.refreshModels, catalog.clearModels, closeAccountScreen, setUiError);
  const { accountView, requiresSignIn, signInState, setSignInState, refreshAccount, logout, refreshBilling, cancelNativeSignIn, openSignIn, openAccountPortal } = account;
  const accountPreparing = isChatPreparation(accountView);
  const conversations = useConversations(agentState, connectionContext, navigation, catalog, requiresSignIn, openSignIn, setUiError);
  const { reviewPreparation, attachmentDraft, draft, setDraft, threadPreparation, pendingUserMessage, threadLoadError,
    deleteTarget, setDeleteTarget, renameTarget, setRenameTarget, billingAccountId, webAccess,
    threads, folders, activeThread, activeSession, agentAccountScope, agentControl, isStreaming,
    ensureThreadLoaded, loadThread, showWelcome, reviseMessage, continueReply, submitDraft, stopStream, deleteThread, deleteAllThreads,
    messageQueue, threadLoads } = conversations;
  const agentControlWithMcp = typeof window.axiomDesktop?.agent.desktopMcp === "function"
    ? { ...agentControl, onManageMcp: openMcpSettings }
    : agentControl;
  const selectedModel = modelId || models[0]?.id;
  useLayoutEffect(() => {
    window.addEventListener("pagehide", clearConversationImages);
    return () => {
      window.removeEventListener("pagehide", clearConversationImages);
      clearConversationImages();
    };
  }, [billingAccountId, agentState.account?.state, agentState.connected, agentState.runtimeInstanceId, connectionContext.revision]);
  const preparation = threadPreparation?.accountId === billingAccountId
    && threadPreparation?.runtimeId === agentState.runtimeInstanceId
    && threadPreparation?.connectionRevision === connectionContext.revision ? threadPreparation : null;
  const errorNotice = uiError ? { source: "ui", text: uiError }
    : webAccess.error ? { source: "web", text: webAccess.error }
    : agentState.error ? { source: "agent", text: agentState.error }
    : modelCatalogError ? { source: "catalog", text: modelCatalogError } : null;
  const chatViewRef = useRef<ChatViewHandle>(null);
  const fileDrop = useChatFileDrop(
    !composerMode && !accountScreenOpen && !accountPreparing && !preparation && !conversations.startingTemporary && (surface === "welcome" || (surface === "thread" && !!activeSession)) && !attachmentDraft.attachmentsBusy,
    attachmentDraft.attachmentScope + surface,
    (files) => {
      if (surface === "thread" && chatViewRef.current) chatViewRef.current.addFiles(files);
      else void attachmentDraft.addFiles(files);
    },
  );
  const composer = useComposerMode({
    active: composerMode && !accountPreparing,
    connected: agentState.connected,
    accountScope: agentAccountScope,
    defaultModelId: modelId || models[0]?.id || "",
  });
  const headerSecurity = useHeaderSecurity({
    scopeKey: `${agentAccountScope}:${agentState.runtimeInstanceId ?? ""}:${connectionContext.revision}`,
    connected: agentState.connected && agentState.account?.state === "valid" && !requiresSignIn,
  });
  const activeThreadModelId = selectedModel ?? "";
  const activeThreadModel = models.find((model) => model.id === activeThreadModelId);
  const badgeBlockedReason = !agentState.connected
    ? "Reconnect to refresh verification"
    : requiresSignIn
      ? "Sign in to refresh verification"
      : undefined;
  const headerBadge = !composerMode && !accountPreparing && surface === "thread" && !preparation && activeSession
    ? {
      session: activeSession,
      model: activeThreadModel,
      modelId: activeThreadModelId,
      webEnabled: webAccess.enabled,
      mcpServers: agentControl?.mcpServers,
      selectedMcpTools: agentControl?.selection.mcpTools,
      mcpServerSelections: agentControl?.selection.mcpServerSelections,
      disabledReason: badgeBlockedReason,
      onEnsure: async () => {
        if (!activeThreadId || !window.axiomDesktop?.agent) throw new Error("No active thread");
        await window.axiomDesktop.agent.ensureSecurity(activeThreadId);
      },
      onVerify: async () => {
        if (!activeThreadId || !window.axiomDesktop?.agent) throw new Error("No active thread");
        await window.axiomDesktop.agent.verifySecurity(activeThreadId);
      },
    }
    : !composerMode && !accountPreparing && !updates.state?.firstLaunch && surface === "welcome" && !preparation && activeThreadModelId
      ? {
        session: headerSecurity.sessionFor(activeThreadModelId, `welcome:${activeThreadModelId}`),
        model: activeThreadModel,
        modelId: activeThreadModelId,
        webEnabled: webAccess.enabled,
        mcpServers: agentControl?.mcpServers,
        selectedMcpTools: agentControl?.selection.mcpTools,
        mcpServerSelections: agentControl?.selection.mcpServerSelections,
        disabledReason: badgeBlockedReason ?? (accountScreenOpen ? "Close settings to refresh verification" : undefined),
        onEnsure: () => headerSecurity.ensure(activeThreadModelId),
        onVerify: () => headerSecurity.verify(activeThreadModelId),
      }
      : composerMode && !accountPreparing && !updates.state?.firstLaunch && composer.supportedKinds?.[composerKind] === true
        ? (() => {
          const media = COMPOSER_MEDIA_MODELS[composerKind];
          return {
            session: headerSecurity.sessionFor(media.id, `composer:${composerKind}`),
            model: media.model,
            modelId: media.id,
            webEnabled: false,
            mcpServers: undefined,
            selectedMcpTools: undefined,
            mcpServerSelections: undefined,
            disabledReason: badgeBlockedReason ?? (accountScreenOpen ? "Close settings to refresh verification" : undefined),
            onEnsure: () => headerSecurity.ensure(media.id),
            onVerify: () => headerSecurity.verify(media.id),
          };
        })()
        : null;
  const canPrewarm = !updates.state?.firstLaunch && !accountScreenOpen && !accountPreparing && !headerBadge
    && (surface === "welcome" || surface === "thread")
    && agentState.connected && agentState.account?.state === "valid" && !requiresSignIn;
  useEffect(() => {
    if (!canPrewarm || !selectedModel) return;
    let lastActivity = Date.now();
    const prewarm = () => {
      if (document.hidden || !navigator.onLine || Date.now() - lastActivity >= PROOF_IDLE_AFTER_MS) return;
      void window.axiomDesktop?.agent.prewarmSecurity?.(selectedModel).catch(() => undefined);
    };
    const activity = () => {
      const wasIdle = Date.now() - lastActivity >= PROOF_IDLE_AFTER_MS;
      lastActivity = Date.now();
      if (wasIdle) prewarm();
    };
    const wake = () => {
      if (document.hidden) return;
      lastActivity = Date.now();
      prewarm();
    };
    const initial = window.setTimeout(prewarm, 150);
    const renewal = window.setInterval(prewarm, 10_000);
    document.addEventListener("visibilitychange", wake);
    document.addEventListener("keydown", activity, true);
    document.addEventListener("pointerdown", activity, true);
    window.addEventListener("focus", wake);
    window.addEventListener("online", wake);
    return () => {
      window.clearTimeout(initial);
      window.clearInterval(renewal);
      document.removeEventListener("visibilitychange", wake);
      document.removeEventListener("keydown", activity, true);
      document.removeEventListener("pointerdown", activity, true);
      window.removeEventListener("focus", wake);
      window.removeEventListener("online", wake);
    };
  }, [canPrewarm, selectedModel, billingAccountId, agentState.runtimeInstanceId, connectionContext.revision]);
  // Operator announcements (outages/warnings/news) and free-trial usage nudges (20% / 80%).
  const [announcements, setAnnouncements] = useState<Announcement[]>([]);
  const [dismissedNotices, setDismissedNotices] = useState<Set<string>>(() => new Set());
  const [creditSummaryState, setCreditSummaryState] = useState<{ key: string; summary: CreditBalanceSummary | null } | null>(null);
  const [upgradeEligibility, setUpgradeEligibility] = useState<{ key: string; canUpgrade: boolean } | null>(null);
  const [planFrom, setPlanFrom] = useState<string>();
  const noticeOwner = billingAccountId ?? "signed-out";
  useEffect(() => { setDismissedNotices(readDismissed(noticeOwner)); }, [noticeOwner]);
  useEffect(() => { setCreditSummaryState(null); setPlanFrom(undefined); }, [billingAccountId]);
  const dismissNotice = useCallback((key: string) => {
    setDismissedNotices((previous) => {
      const next = new Set(previous);
      next.add(key);
      writeDismissed(noticeOwner, next);
      return next;
    });
  }, [noticeOwner]);
  useEffect(() => {
    const fetchAnnouncements = window.axiomDesktop?.agent.announcements;
    if (!fetchAnnouncements) return;
    let alive = true;
    let lastFetchedAt = 0;
    const poll = async (force = false) => {
      const now = Date.now();
      if (!force && now - lastFetchedAt < 60_000) return;
      lastFetchedAt = now;
      try {
        const parsed = parseAnnouncements(await fetchAnnouncements());
        if (alive && parsed !== null) setAnnouncements(parsed);
      } catch {
        // Outage/status polling fails silently so offline or degraded networks never break chat.
      }
    };
    void poll(true);
    const interval = window.setInterval(() => {
      if (!document.hidden) void poll(true);
    }, 5 * 60_000);
    const onFocus = () => {
      if (!document.hidden) void poll(false);
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      alive = false;
      window.clearInterval(interval);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
    };
  }, []);
  const wasStreamingRef = useRef(false);
  useEffect(() => {
    const wasStreaming = wasStreamingRef.current;
    wasStreamingRef.current = isStreaming;
    if (wasStreaming && !isStreaming && agentState.connected && agentState.account?.state === "valid") {
      void refreshBilling().catch(() => {});
    }
  }, [isStreaming, agentState.connected, agentState.account?.state, refreshBilling]);
  const hasCreditBilling = typeof window !== "undefined" && Boolean(window.axiomDesktop?.agent.creditBilling);
  const candidateMilestone = !accountPreparing && agentState.account?.state === "valid"
    ? trialMilestone(agentState.billing, agentState.billing?.trialGrantedMicrousd)
    : null;
  const creditCheckKey = billingAccountId && agentState.billing
    ? `${billingAccountId}:${agentState.billing.revision}`
    : null;
  const creditSummaryChecked = !hasCreditBilling || (creditCheckKey !== null && creditSummaryState?.key === creditCheckKey);
  const milestone = creditSummaryChecked && !accountPreparing && agentState.account?.state === "valid"
    ? trialMilestone(
        agentState.billing,
        agentState.billing?.trialGrantedMicrousd,
        creditSummaryState?.key === creditCheckKey ? creditSummaryState.summary : null,
      )
    : null;
  const shownNudge = milestone && !dismissedNotices.has(nudgeKey(milestone)) ? milestone : null;
  useEffect(() => {
    const api = window.axiomDesktop?.agent.creditBilling;
    if (shownNudge !== "trial-early" || planFrom || !billingAccountId || !agentState.connected || !api) return;
    let alive = true;
    void api({ kind: "plans" }, billingAccountId)
      .then((response) => {
        if (!alive || response.result.kind !== "plans") return;
        const plans = response.result.value.plans ?? [];
        const cents = Math.min(...plans.map((plan) => plan.amount_cents).filter(Number.isSafeInteger));
        if (Number.isFinite(cents)) setPlanFrom(formatDollars(cents * 10_000));
      })
      .catch(() => {});
    return () => { alive = false; };
  }, [shownNudge, planFrom, billingAccountId, agentState.connected]);
  const announcement = !accountPreparing ? visibleAnnouncement(announcements, dismissedNotices) : null;
  const usageNotice = shownNudge ? (
    <UsageNudge
      key={shownNudge}
      milestone={shownNudge}
      planFrom={planFrom}
      trialRemaining={agentState.billing ? formatDollars(agentState.billing.trialMicrousd) : undefined}
      onSeePlans={() => {
        dismissNotice(nudgeKey(shownNudge));
        accountScreenReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        setAccountScreen("balance");
      }}
      onDismiss={() => dismissNotice(nudgeKey(shownNudge))}
    />
  ) : null;
  const accountValid = agentState.account?.state === "valid";
  const openPlansFromLimit = useMemo(
    () => (accountValid
      ? () => {
        accountScreenReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        setAccountScreen("balance");
      }
      : undefined),
    [accountValid],
  );
  const openTopUpFromLimit = useMemo(
    () => (accountValid
      ? () => {
        accountScreenReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        setAccountScreen("top-up");
      }
      : undefined),
    [accountValid],
  );
  const resolvedCredits = agentState.billing?.credits
    ?? (creditSummaryState?.key === creditCheckKey ? creditSummaryState.summary : null);
  const upgradeCheckKey = billingAccountId && resolvedCredits?.subscription?.state === "active"
    && !resolvedCredits.subscription.cancel_at_period_end
    && resolvedCredits.subscription.pending_plan_key === null
    ? `${billingAccountId}:${resolvedCredits.revision}:${resolvedCredits.subscription.id ?? resolvedCredits.subscription.plan_key}`
    : null;
  const resolvedCanUpgradePlan = upgradeCheckKey !== null && upgradeEligibility?.key === upgradeCheckKey
    ? upgradeEligibility.canUpgrade
    : false;
  const { limitNotice, activeLimitId, coveredLimitKind, isLimitError, setMediaLimit, resetLimits } = useFreeLimitNotice({
    composerMode,
    session: surface === "thread" ? activeSession : null,
    error: !errorNotice ? null : errorNotice.source === "ui"
      ? { text: errorNotice.text, clear: () => setUiError(null) }
      : { text: errorNotice.text, key: JSON.stringify([errorNotice.source, errorNotice.text, errorNotice.source === "agent" ? errorRevision : 0]) },
    credits: resolvedCredits,
    canUpgradePlan: resolvedCanUpgradePlan,
    onSeePlans: openPlansFromLimit,
    onTopUp: openTopUpFromLimit,
  });
  const composerEventSeqRef = useRef(0);
  const composerLastLimitSeqRef = useRef(0);
  const composerGenerateRef = useRef(composer.onGenerate);
  composerGenerateRef.current = composer.onGenerate;
  const hasComposerGenerate = Boolean(composer.onGenerate);
  const handleComposerGenerate = useMemo(
    () => (hasComposerGenerate
      ? async (
        request: Parameters<NonNullable<typeof composer.onGenerate>>[0],
        options: Parameters<NonNullable<typeof composer.onGenerate>>[1],
      ) => {
        const startSeq = ++composerEventSeqRef.current;
        try {
          const result = await composerGenerateRef.current!(request, options);
          if (startSeq > composerLastLimitSeqRef.current) setMediaLimit(null);
          return result;
        } catch (error) {
          if (parseFreeTierLimitError(error)) {
            composerLastLimitSeqRef.current = ++composerEventSeqRef.current;
          }
          throw error;
        }
      }
      : undefined),
    [hasComposerGenerate, setMediaLimit],
  );
  const handleMediaLimitHit = useCallback((limit: FreeTierLimitInfo) => {
    composerLastLimitSeqRef.current = ++composerEventSeqRef.current;
    setMediaLimit(limit);
    if (limit.kind === "insufficient_credit" && agentState.connected && accountValid) {
      void refreshBilling().catch(() => {});
    }
  }, [setMediaLimit, agentState.connected, accountValid, refreshBilling]);
  const needsCreditSummary = Boolean(
    (candidateMilestone && !dismissedNotices.has(nudgeKey(candidateMilestone)))
    || (coveredLimitKind === "insufficient_credit" && !agentState.billing?.credits),
  );
  useEffect(() => {
    const api = window.axiomDesktop?.agent.creditBilling;
    if (!api || !billingAccountId || !agentState.connected || !creditCheckKey || !needsCreditSummary) return;
    if (creditSummaryState?.key === creditCheckKey) return;
    let alive = true;
    void api({ kind: "summary" }, billingAccountId)
      .then((response) => {
        if (!alive) return;
        const summary = response.result.kind === "summary"
          ? ((response.result.value as CreditBalanceSummary | null | undefined) ?? null)
          : null;
        setCreditSummaryState({ key: creditCheckKey, summary });
      })
      .catch((error: unknown) => {
        if (!alive) return;
        if (agentFailureReason(error) === "unsupported") {
          setCreditSummaryState({ key: creditCheckKey, summary: null });
        }
      });
    return () => { alive = false; };
  }, [billingAccountId, agentState.connected, creditCheckKey, needsCreditSummary, creditSummaryState?.key]);
  useEffect(() => {
    const api = window.axiomDesktop?.agent.creditBilling;
    if (
      !api
      || !billingAccountId
      || !agentState.connected
      || !upgradeCheckKey
      || !resolvedCredits
      || coveredLimitKind !== "insufficient_credit"
    ) return;
    if (upgradeEligibility?.key === upgradeCheckKey) return;
    let alive = true;
    void Promise.all([
      api({ kind: "plans" }, billingAccountId),
      api({ kind: "balance_plan_options" }, billingAccountId),
    ])
      .then(([plansResp, balanceResp]) => {
        if (!alive) return;
        const plans = plansResp.result.kind === "plans" && plansResp.result.value.enabled
          ? plansResp.result.value.plans
          : [];
        const balanceSubscriptionId = balanceResp.result.kind === "balance_plan_options"
          ? (balanceResp.result.value ? balanceResp.result.value.balance_subscription_id : null)
          : undefined;
        const canUpgrade = hasImmediatePlanUpgrade(
          resolvedCredits,
          plans,
          balanceSubscriptionId,
          resolvedCredits.capabilities?.card,
        );
        setUpgradeEligibility({ key: upgradeCheckKey, canUpgrade });
      })
      .catch(() => {
        if (!alive) return;
        setUpgradeEligibility({ key: upgradeCheckKey, canUpgrade: false });
      });
    return () => { alive = false; };
  }, [billingAccountId, agentState.connected, upgradeCheckKey, resolvedCredits, coveredLimitKind, upgradeEligibility?.key]);
  useEffect(() => {
    clearImageBlobCache();
    setFeedbackDialog(null);
    feedbackReturnFocus.current = null;
    setComposerMounted(false);
    setComposerMode(false);
    composerEventSeqRef.current = 0;
    composerLastLimitSeqRef.current = 0;
    resetLimits();
  }, [agentAccountScope, resetLimits]);
  useEffect(() => () => { clearImageBlobCache(); }, []);

  const showProxy = useCallback(() => {
    setAccountScreen("proxy");
  }, []);

  useEffect(() => {
    window.__axiomDemo = {
      setTheme: (theme) => setThemePreference(theme, { persist: false }),
      setSidebar: setSidebarOpen,
      showSettings: (open) => setAccountScreen(open ? "settings" : null),
      showWelcome: () => {
        setAccountScreen(null);
        showWelcome();
      },
      openModelPicker: () => {
        document.querySelector<HTMLButtonElement>('[data-model-picker-trigger]')?.click();
      },
      showProxy,
      showFolder: () => {
        setAccountScreen(null);
        for (const folder of folders) {
          if (folder.collapsed) void window.axiomDesktop?.agent.setCollectionCollapsed(folder.id, false);
        }
        const first = threads[0];
        if (first) void loadThread(first.id);
      },
      showThread: (id) => {
        setAccountScreen(null);
        const target = id && threads.some((thread) => thread.id === id) ? id : threads[0]?.id;
        if (target) void loadThread(target);
      },
      showSignIn: (open = true) => {
        document.querySelector<HTMLButtonElement>('[data-model-picker-trigger][aria-expanded="true"]')?.click();
        setAccountScreen(null);
        if (!open) {
          setSignInState({ kind: "closed" });
          return;
        }
        setSignInState({
          kind: "waiting",
          login: {
            loginId: "desktop-preview",
            userCode: "AXM7-K9Q2",
            authorizationUrl: "https://auth.ai.astrea.systems/native/authorize",
            browserOpened: true,
            expiresAt: new Date(Date.now() + 10 * 60_000).toISOString(),
          },
        });
      },
    };
    return () => { delete window.__axiomDemo; };
  }, [folders, loadThread, showProxy, showWelcome, threads]);

  const title = surface === "welcome" || !activeThread
    ? t("sidebar.newThread")
    : activeThread.title;

  const runCollectionIntent = (intent: Promise<unknown> | undefined) => {
    void intent?.catch((error: unknown) => {
      setUiError(error instanceof Error ? error.message : String(error));
    });
  };

  const macNotch = isMac && !sidebarVisible && !fullScreen;
  const windowControlsCutout = !isMac && !fullScreen;
  const updateVersion = updates.state?.release?.version ?? null;
  const showUpdateReadyPopup = !accountScreenOpen
    && !accountPreparing
    && Boolean(updateVersion)
    && (
      (updates.state?.status === "ready" && dismissedUpdateVersion !== updateVersion)
      || (updates.state?.status === "waiting" && dismissedUpdateVersion !== updateVersion)
      || (updates.state?.status === "installing" && dismissedUpdateVersion !== updateVersion)
    );

  if (updates.state?.firstLaunch) return <div className="app-canvas flex h-full overflow-hidden p-2.5 text-[var(--color-text-primary)]">
    <WindowControls />
    <div className="drag-region fixed left-0 right-[112px] top-0 h-8" aria-hidden="true" />
    <FirstLaunchUpdate updates={updates} />
  </div>;

  if (agentState.account?.storageMigration) return <div className="app-canvas flex h-full overflow-hidden p-2.5 text-[var(--color-text-primary)]">
    <TrafficLightGhost />
    {windowControlsCutout ? <WindowControls /> : null}
    <div className="drag-region fixed left-0 right-[112px] top-0 h-8" aria-hidden="true" />
    <StorageMigrationScreen progress={agentState.account.storageMigration} detail={agentState.account.detail ?? agentState.error} disconnected={!agentState.connected}
      onRetry={async () => { setSignInState({ kind: "closed" }); await refreshAccount(); }} />
  </div>;

  return (
    <div className="app-canvas flex h-full overflow-hidden p-2.5 text-[var(--color-text-primary)]">
      <TrafficLightGhost />
      {windowControlsCutout ? <WindowControls /> : null}
      {/* The canvas gutter above the stage card is still window chrome. */}
      <div
        className={`drag-region fixed left-0 top-0 z-40 h-2.5 ${windowControlsCutout ? "right-[112px]" : "right-0"}`}
        aria-hidden="true"
      />
      {/* In-flow column that collapses via the margin trick; stays mounted so
            the 300ms slide can play both ways. */}
      <div
        className="relative flex h-full w-[260px] shrink-0 flex-col transition-[margin-left,transform] duration-300 ease-[var(--ease-out-expo)]"
        // −260 keeps the card in the 10px gutter; the extra −10px transform takes
        // the wrapper (and its scrollbar) fully off-canvas without moving layout.
        style={{ marginLeft: sidebarVisible ? 0 : -SIDEBAR_WIDTH, transform: sidebarVisible ? "none" : "translateX(-10px)" }}
        inert={!sidebarVisible || accountScreenOpen}
        aria-hidden={!sidebarVisible || accountScreenOpen}
      >
        <Sidebar
          folders={folders}
          threads={threads}
          activeThreadId={surface === "thread" ? activeThreadId : null}
          proxyActive={accountScreen === "proxy"}
          welcomeActive={surface === "welcome"}
          onOpenComposer={() => switchComposerMode(true)}
          onCollapse={() => setSidebarOpen(false)}
          onNewChat={showWelcome}
          onOpenProxy={(trigger) => {
            accountScreenReturnFocus.current = trigger;
            setAccountScreen("proxy");
          }}
          onSelectThread={(id) => void loadThread(id)}
          onCreateFolder={() => runCollectionIntent(
            window.axiomDesktop?.agent.createCollection("Untitled folder"),
          )}
          onToggleFolder={(id) => {
            const folder = folders.find((candidate) => candidate.id === id);
            if (folder) runCollectionIntent(
              window.axiomDesktop?.agent.setCollectionCollapsed(id, !folder.collapsed),
            );
          }}
          onRenameFolder={(id) => {
            const folder = folders.find((candidate) => candidate.id === id);
            if (folder) setRenameTarget({ kind: "folder", id, title: folder.name });
          }}
          onRenameThread={(id) => {
            const thread = threads.find((candidate) => candidate.id === id);
            if (thread && !threadLoads.isBlocked(id)) setRenameTarget({ kind: "thread", id, title: thread.title });
          }}
          onDeleteFolder={(id) => {
            const folder = folders.find((candidate) => candidate.id === id);
            if (folder) setDeleteTarget({ kind: "folder", id, title: folder.name });
          }}
          onDeleteThread={(id) => {
            const thread = threads.find((candidate) => candidate.id === id);
            if (thread && !threadLoads.isBlocked(id)) {
              setDeleteTarget({ kind: "thread", id, title: thread.title });
            }
          }}
          onMoveThread={(threadId, folderId) => runCollectionIntent((async () => {
            if (folderId && folders.find((folder) => folder.id === folderId)?.collapsed) {
              await window.axiomDesktop?.agent.setCollectionCollapsed(folderId, false);
            }
            await window.axiomDesktop?.agent.assignThreadCollection(threadId, folderId);
          })())}
          account={accountView}
          aboveAccount={accountView.kind === "valid" && sidebarVisible ? <AstreaBanner /> : undefined}
          onSignIn={openSignIn}
          onLogout={logout}
          connected={agentState.connected}
          accountId={billingAccountId}
          billing={agentState.billing}
          onRefreshBalance={refreshBilling}
          onOpenSettings={(trigger) => {
            accountScreenReturnFocus.current = trigger;
            setSettingsCategory("appearance");
            setAccountScreen("settings");
          }}
          onOpenBalance={(trigger) => {
            accountScreenReturnFocus.current = trigger;
            setAccountScreen("balance");
          }}
          onOpenFeedback={accountView.kind === "valid" ? (trigger) => {
            feedbackReturnFocus.current = trigger;
            setFeedbackDialog({ category: "bug" });
          } : undefined}
        />
      </div>

      <div
        className="stage-frame relative min-w-0 flex-1"
        inert={accountScreenOpen || conversations.startingTemporary}
        aria-busy={conversations.startingTemporary || undefined}
        aria-hidden={accountScreenOpen}
        data-notch={macNotch}
        data-controls-cutout={windowControlsCutout}
      >
        <div className="stage-shadow pointer-events-none absolute inset-0 rounded-[22px]" aria-hidden="true" />
        <div className="stage-ring pointer-events-none absolute inset-0" aria-hidden="true" />
        <section data-chat-drop-zone {...fileDrop.handlers} className="stage-card absolute inset-px flex flex-col overflow-hidden rounded-[21px] bg-[var(--surface-stage)]">
          {fileDrop.dragging ? <div data-file-drop-overlay className="pointer-events-none absolute inset-3 z-50 flex items-center justify-center rounded-[16px] border-2 border-dashed border-[var(--color-cherry)] bg-[var(--surface-stage)]/90">
            <div className="rounded-xl bg-[var(--surface-float)] px-6 py-4 text-center text-[15px] font-medium text-[var(--color-text-primary)]">{copy.dropFiles}</div>
          </div> : null}
          <header
            className={[
              "drag-region absolute left-0 top-0 z-30 flex h-11 items-center bg-transparent",
              windowControlsCutout ? "right-[112px]" : "right-0",
              macNotch ? MAC_TRAFFIC_LIGHT_INSET_CLASS : "pl-3",
              "pr-2",
            ].join(" ")}
          >
            {composerMode ? <BackToChatButton onClick={() => switchComposerMode(false)} className="no-drag mr-2" />
              : !sidebarOpen ? <button type="button" onClick={() => setSidebarOpen(true)} data-sidebar-open className="no-drag mr-2 rounded-md p-1.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-surface-hover)]" aria-label={t("sidebar.open")}><PanelLeftOpen size={16} /></button> : null}
            <div className="flex min-w-0 flex-1 items-center gap-2 pl-1 text-[13px] font-medium tracking-tight">
              {!composerMode && !(isTemporaryThread(activeThreadId) && title === t("temporary.title")) && <OverflowTitle text={title} />}
              {!composerMode && surface === "thread" && activeThread?.folderId ? (() => {
                const folder = folders.find((entry) => entry.id === activeThread.folderId);
                return folder ? (
                  <span className="pointer-events-none inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] font-normal text-[var(--color-text-tertiary)]">
                    <Folder size={10} />
                    <span className="max-w-[10rem]"><OverflowTitle text={folder.name} /></span>
                  </span>
                ) : null;
              })() : null}
            </div>
            <div className="no-drag flex shrink-0 items-center gap-2 pr-1">
              {headerBadge ? (
                <TeeVerificationBadge
                  key={JSON.stringify([agentAccountScope, headerBadge.session.sessionId, headerBadge.modelId])}
                  session={headerBadge.session}
                  model={headerBadge.model}
                  modelId={headerBadge.modelId}
                  webEnabled={headerBadge.webEnabled}
                  mcpServers={headerBadge.mcpServers}
                  selectedMcpTools={headerBadge.selectedMcpTools}
                  mcpServerSelections={headerBadge.mcpServerSelections}
                  disabledReason={headerBadge.disabledReason}
                  onEnsure={headerBadge.onEnsure}
                  onVerify={headerBadge.onVerify}
                />
              ) : null}
              {!composerMode && !accountPreparing && !preparation && (
                surface === "thread" && activeThread && isTemporaryThread(activeThread.id)
                  ? <TemporaryChatBadge mode="active" onClick={() => setDeleteTarget({ kind: "thread", id: activeThread.id, title: activeThread.title })} />
                  : surface === "welcome" && !activeThreadId && headerBadge && catalog.desktopReady && billingAccountId
                    && <TemporaryChatBadge mode="new" onClick={() => void conversations.newTemporaryChat()} />
              )}
              <UpdateNotice
                state={updates.state}
                onOpen={(trigger) => {
                  accountScreenReturnFocus.current = trigger;
                  setSettingsCategory("updates");
                  setAccountScreen("settings");
                }}
                onReadyClick={() => setDismissedUpdateVersion(null)}
              />
            </div>
          </header>

          {announcement ? (
            <AnnouncementBanner
              key={announcementKey(announcement)}
              announcement={announcement}
              onDismiss={() => dismissNotice(announcementKey(announcement))}
            />
          ) : null}

          {signInState.kind !== "closed" && !agentState.account?.preparationPhase ? (
            <div className={`mx-5 mb-2 shrink-0 ${announcement ? "mt-2" : "mt-12"}`}>
              <SignInStatus state={signInState} onCancel={cancelNativeSignIn} onRetry={openSignIn} onLogout={logout} />
            </div>
          ) : null}

          {errorNotice && !isLimitError && !accountPreparing ? (
            <DismissibleNotice key={JSON.stringify([billingAccountId, agentState.runtimeInstanceId, errorNotice.source, errorNotice.text, errorNotice.source === "agent" ? errorRevision : 0])}
              onDismiss={errorNotice.source === "ui" ? () => setUiError(null) : undefined}
              className={`shadow-glass-pop absolute left-1/2 top-12 z-40 max-w-[80%] -translate-x-1/2 rounded-xl bg-[var(--surface-float)] px-4 py-2 text-[12.5px] ${errorNotice.source === "catalog" ? "text-[var(--color-text-secondary)]" : "text-[var(--color-danger-strong)]"} backdrop-blur`}>
              <span className="min-w-0 break-words">{errorNotice.text}</span>
            </DismissibleNotice>
          ) : null}

          {showUpdateReadyPopup && updates.state ? (
            <UpdateReadyPopup
              state={updates.state}
              error={updates.error}
              onRestart={() => void updates.install()}
              onCancel={() => void updates.cancel()}
              onDismiss={() => {
                if (updateVersion) setDismissedUpdateVersion(updateVersion);
              }}
            />
          ) : null}

          <div className="relative min-h-0 flex-1">
            {composerMounted && !accountPreparing ? (
              <div key={agentAccountScope} className={composerMode ? "contents" : "hidden"} hidden={!composerMode} aria-hidden={!composerMode || undefined}>
                <ComposerModeView
                  models={models}
                  history={composer.history}
                  historyTotal={composer.historyTotal}
                  historyLoading={composer.historyLoading}
                  historyHasMore={composer.historyHasMore}
                  historyLoadingMore={composer.historyLoadingMore}
                  onLoadMoreHistory={composer.onLoadMoreHistory}
                  onEnsureHistoryItem={composer.onEnsureHistoryItem}
                  onDismissHistoryItem={composer.onDismissHistoryItem}
                  onClearHistory={composer.onClearHistory}
                  onLoadHistoryReference={composer.onLoadHistoryReference}
                  onLoadHistoryMedia={composer.onLoadHistoryMedia}
                  onCancelPendingItem={composer.onCancelPendingItem}
                  hostManagesPending
                  visible={composerMode && !accountScreenOpen}
                  onRewritePrompt={composer.onRewritePrompt}
                  onGenerate={handleComposerGenerate}
                  limitNotice={composerMode ? limitNotice : undefined}
                  onLimitHit={handleMediaLimitHit}
                  freeTier={isFreeTierBilling(
                    agentState.billing,
                    creditSummaryState?.key === creditCheckKey ? creditSummaryState.summary : null,
                  )}
                  supportedKinds={composer.supportedKinds}
                  aspectRatios={composer.aspectRatios}
                  priceLabels={composer.priceLabels}
                  imageQualityModes={composer.imageQualityModes}
                  imageUltraEnabled={composer.imageUltraEnabled}
                  imageMicrousdPerMegapixelStep={composer.imageMicrousdPerMegapixelStep}
                  videoDurationsSeconds={composer.videoDurationsSeconds}
                  videoPriceMicrousdPerSecond={composer.videoPriceMicrousdPerSecond}
                  onKindChange={setComposerKind}
                />
              </div>
            ) : null}
            {composerMode && !accountPreparing ? null : !accountPreparing && surface === "thread" && (preparation || activeSession) ? (
              <ChatView
                controlRef={chatViewRef}
                preparation={preparation}
                attachmentPreviews={conversations.attachmentPreviews}
                onRevise={!isStreaming && agentState.account?.state === "valid" ? reviseMessage : undefined}
                onContinue={!isStreaming && activeThreadId && agentState.account?.state === "valid" ? continueReply : undefined}
                usageNotice={limitNotice ?? usageNotice}
                activeLimitId={activeLimitId}
                onUpgrade={openPlansFromLimit}
                agentControl={isTemporaryThread(activeThreadId) ? undefined : agentControlWithMcp}
                queue={<>
                  {activeThreadId && activeSession?.timeline.some(item => item.kind === "user" && attachmentSummaries(item.raw).some(file => file.kind !== "image")) && <label className="mx-3 mb-2 flex items-start gap-2 text-[12px]">
                    <input type="checkbox" className="mt-1" checked={conversations.skipFiles}
                      onChange={event => conversations.setSkipFiles(event.target.checked)} />
                    <span>{locale === "ja" ? "このメッセージでは以前のファイルを除外" : "Skip earlier files for this message"}
                      <span className="block text-[var(--color-text-secondary)]">{locale === "ja"
                        ? "以前のテキスト、画像、回答と今回の添付ファイルは含まれます。"
                        : "Earlier text, images and answers stay in context. New uploads are included."}</span></span>
                  </label>}
                  <MessageQueue coveredLimitKind={coveredLimitKind} messages={messageQueue.list(activeThreadId, billingAccountId).filter((message) => message.id !== pendingUserMessage?.id || message.status !== "sending")}
                  paused={!!activeThreadId && messageQueue.isPaused(activeThreadId)}
                  canSend={agentState.connected && !!billingAccountId && !messageQueue.isStopping(activeThreadId!)}
                  onSendNow={(id) => messageQueue?.sendNow(id)} onRemove={(id) => messageQueue?.remove(id)}
                  onResume={() => activeThreadId && messageQueue.resume(activeThreadId)} /></>}
                webEnabled={webAccess.enabled}
                webDisabled={!billingAccountId || !agentState.connected}
                onWebToggle={webAccess.toggle}
                session={activeSession}
                attachments={{ items: attachmentDraft.attachments, busy: attachmentDraft.attachmentsBusy, onAddFiles: (files) => void attachmentDraft.addFiles(files), onRemove: (index) => attachmentDraft.setAttachments(attachmentDraft.attachments.filter((_, current) => current !== index)) }}
                draft={draft}
                onDraftChange={setDraft}
                onSubmit={() => void submitDraft()}
                onStop={stopStream}
                isStreaming={isStreaming}
                isStopping={!!activeThreadId && messageQueue.isStopRequested(activeThreadId)}
                models={models}
                unavailableModels={unavailableModels}
                selectedModelId={modelId || models[0]?.id || ""}
                modelStatusLabel={modelStatusLabel}
                onModelChange={(id) => updateSettings(id, undefined)}
                requiresSignIn={requiresSignIn}
                onSignIn={openSignIn}
                reasoningEffort={effectiveReasoningEffort}
                onReasoningEffortChange={(effort) => updateSettings(undefined, effort)}
                pendingUserMessage={pendingUserMessage}
                securityScope={agentAccountScope}
                securityRefreshDisabledReason={!agentState.connected ? "Reconnect to refresh verification" : requiresSignIn ? "Sign in to refresh verification" : undefined}
                onAcceptOutdatedTee={() => conversations.acceptOutdatedTee(modelId)}
                onReportProblem={accountView.kind === "valid" ? (ctx) => {
                  feedbackReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
                  setFeedbackDialog({
                    category: "broken_feature",
                    errorCode: ctx.errorCode,
                    modelId: ctx.modelId ?? (modelId || models[0]?.id || undefined),
                  });
                } : undefined}
              />
            ) : !accountPreparing && surface === "thread" ? (
              <div className="flex h-full flex-col items-center justify-center gap-3 text-[13px] text-[var(--color-text-tertiary)]">
                {threadLoadError?.id === activeThreadId ? (
                  <>
                    <p role="alert">{copy.threadOpenFailed} {threadLoadError.detail}</p>
                    <div className="flex gap-3">
                      <button type="button" className="rounded-md bg-[var(--wash-row)] px-3 py-2" onClick={() => {
                        if (activeThreadId) void ensureThreadLoaded(activeThreadId, true);
                      }}>{copy.retry}</button>
                      <button type="button" className="rounded-md bg-[var(--wash-row)] px-3 py-2" onClick={showWelcome}>{t("sidebar.newThread")}</button>
                    </div>
                  </>
                ) : (
                  // One native load request; no partial counts exist, so the bar stays indeterminate.
                  <div className="w-full max-w-[280px] px-6">
                    <p className="mb-3 text-center">{copy.loadingThread}</p>
                    <LoadProgressBar label={copy.loadingThreadLabel} />
                  </div>
                )}
              </div>
            ) : (
              <WelcomeView
                savedMessages={<MessageQueue messages={messageQueue.preparations(billingAccountId)} paused canSend={agentState.connected && !draft.trim()}
                  onSendNow={(id) => void reviewPreparation(id)} onRemove={(id) => messageQueue?.remove(id)} />}
                usageNotice={limitNotice ?? usageNotice}
                agentControl={agentControlWithMcp}
                webEnabled={webAccess.enabled}
                webDisabled={!billingAccountId || !agentState.connected}
                onWebToggle={webAccess.toggle}
                attachments={{ items: attachmentDraft.attachments, busy: attachmentDraft.attachmentsBusy, onAddFiles: (files) => void attachmentDraft.addFiles(files), onRemove: (index) => attachmentDraft.setAttachments(attachmentDraft.attachments.filter((_, current) => current !== index)) }}
                draft={draft}
                onDraftChange={setDraft}
                onSubmit={() => void submitDraft()}
                models={models}
                unavailableModels={unavailableModels}
                selectedModelId={modelId || models[0]?.id || ""}
                modelStatusLabel={modelStatusLabel}
                onModelChange={catalog.selectNewModel}
                account={accountPreparing && accountView.kind === "unavailable" && errorNotice
                  ? { ...accountView, technicalDetails: [...new Set([accountView.technicalDetails, errorNotice.text].filter(Boolean))].join("\n\n") }
                  : accountView}
                signInActive={signInState.kind !== "closed" && !agentState.account?.preparationPhase}
                onSignIn={openSignIn}
                onLogout={logout}
                onRefreshAccount={refreshAccount}
                onOpenSettings={trigger => {
                  accountScreenReturnFocus.current = trigger;
                  setSettingsCategory("account");
                  setAccountScreen("settings");
                }}
                reasoningEffort={effectiveReasoningEffort}
                onReasoningEffortChange={catalog.selectNewThinking}
              />
            )}
          </div>
        </section>
      </div>
      {webAccess.warning ? <WebConsentDialog onCancel={webAccess.cancel} onConfirm={webAccess.confirm} /> : null}
      {renameTarget ? <RenameDialog
        key={`${renameTarget.kind}:${renameTarget.id}`}
        kind={renameTarget.kind}
        title={renameTarget.title}
        onCancel={() => setRenameTarget(null)}
        onSave={async (name) => {
          const api = window.axiomDesktop?.agent;
          if (!api) throw new Error("The desktop service is unavailable. Please try again.");
          return renameTarget.kind === "thread"
            ? api.renameThread(renameTarget.id, name)
            : api.renameCollection(renameTarget.id, name);
        }}
      /> : null}
      {deleteTarget ? (
        <DeleteConfirmationDialog
          kind={deleteTarget.kind === "thread" && isTemporaryThread(deleteTarget.id) ? "temporary" : deleteTarget.kind}
          title={deleteTarget.title}
          onCancel={() => setDeleteTarget(null)}
          onConfirm={() => {
            setDeleteTarget(null);
            if (deleteTarget.kind === "thread") void deleteThread(deleteTarget.id);
            else runCollectionIntent(window.axiomDesktop?.agent.deleteCollection(deleteTarget.id));
          }}
        />
      ) : null}
      {feedbackDialog && accountView.kind === "valid" && billingAccountId ? (
        <FeedbackDialog
          key={billingAccountId}
          initialCategory={feedbackDialog.category}
          diagnostics={{
            appVersion: updates.state?.currentVersion,
            os: updates.state?.platform ?? undefined,
            arch: updates.state?.arch ?? undefined,
            locale,
            modelId: feedbackDialog.modelId,
            errorCode: feedbackDialog.errorCode,
          }}
          onCancel={() => {
            setFeedbackDialog(null);
            requestAnimationFrame(() => {
              const opener = feedbackReturnFocus.current;
              feedbackReturnFocus.current = null;
              if (opener?.isConnected && !opener.closest("[inert]")) {
                opener.focus({ preventScroll: true });
              } else {
                document.querySelector<HTMLTextAreaElement>("[data-chat-input]")?.focus({ preventScroll: true });
              }
            });
          }}
          onSubmit={async (payload) => {
            const submit = window.axiomDesktop?.agent.submitFeedback;
            if (!submit) {
              return { ok: false, code: "unavailable" };
            }
            return submit(payload, billingAccountId);
          }}
        />
      ) : null}
      {accountScreen === "settings" ? (
        <SettingsSheet
          initialCategory={settingsCategory}
          updates={updates}
          chats={{
            count: threads.length,
            unavailableReason: !agentState.connected || !billingAccountId ? "Sign in and connect to clear your chats." : undefined,
            onClear: deleteAllThreads,
          }}
          customInstructions={{
            value: agentState.preferences?.customInstructions ?? "",
            unavailableReason: !agentState.connected || !billingAccountId
              ? copy.customInstructionsUnavailable
              : typeof window.axiomDesktop?.agent.setCustomInstructions !== "function"
                ? "Restart AstreaAI to save custom instructions."
                : undefined,
            onSave: async (instructions) => {
              const save = window.axiomDesktop?.agent.setCustomInstructions;
              if (!save) throw new Error("Restart AstreaAI to save custom instructions.");
              const response = await save(instructions);
              return response.preferences.customInstructions ?? "";
            },
          }}
          runtimeInstanceId={agentState.runtimeInstanceId}
          onClose={closeAccountScreen}
          connected={agentState.connected}
          account={agentState.account}
          onRefreshAccount={() => {
            void refreshAccount();
          }}
          onLogin={openSignIn}
          onManageAccount={openAccountPortal}
          onLogout={logout}
        />
      ) : null}
      {accountScreen === "balance" || accountScreen === "top-up" ? (
        <BalanceScreen
          topUpFirst={accountScreen === "top-up"}
          onClose={closeAccountScreen}
          connected={agentState.connected}
          account={agentState.account}
          billing={agentState.billing}
          onRefreshBilling={refreshBilling}
          onLogin={openSignIn}
          onLogout={logout}
        />
      ) : null}
      {accountScreen === "proxy" ? (
        <ProxyView
          onClose={closeAccountScreen}
          accountId={agentState.connected ? billingAccountId : null}
          runtimeId={agentState.runtimeInstanceId}
        />
      ) : null}
    </div>
  );
}
