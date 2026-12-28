import { useChatLocale } from "@axiom/chat-ui/ChatLocale";
import { desktopMessages } from "./lib/desktopMessages";
import type { ClientState, ListModelsResponse } from "@axiom/axiom-acp-client";
import { useCallback, useEffect, useRef, useState } from "react";
import { desktopErrorMessage } from "./signInFlow";
import type { ProviderModel, ReasoningEffort } from "./types";
import { compareModelPreference, preferredOffering } from "./modelPreferences";

import { explicitReasoningEfforts, isReasoningEffort, reconcileReasoningEffort } from "./reasoningSettings";

import { type useConversationNavigation } from "./useConversationNavigation";

function withoutProviderSuffix(value: string, providerId: string, providerLabel: string): string {
  const original = value.trim();
  for (const provider of new Set([providerLabel.trim(), providerId.trim()])) {
    if (!provider) continue;
    for (const suffix of [
      ` · ${provider}`,
      ` • ${provider}`,
      ` — ${provider}`,
      ` – ${provider}`,
      ` - ${provider}`,
      ` | ${provider}`,
      ` (${provider})`,
    ]) {
      if (original.toLocaleLowerCase().endsWith(suffix.toLocaleLowerCase())) {
        return original.slice(0, -suffix.length).trim() || original;
      }
    }
  }
  return original;
}

export function readModelCatalog(response: ListModelsResponse) {
  const available = response.models.map(providerModel).sort(compareModelPreference);
  const unavailable = unavailableProviderModels(response, available);
  if (!available.length && !unavailable.length) throw new Error("this account has no available models");
  return { available, unavailable };
}

/** Display-only entries for providers that are temporarily down; a malformed one is dropped. */
function unavailableProviderModels(response: ListModelsResponse, available: ProviderModel[]): ProviderModel[] {
  return (response.unavailableModels ?? []).flatMap((model) => {
    try {
      return available.some((candidate) => candidate.id === model.id) ? [] : [providerModel(model)];
    } catch {
      return [];
    }
  }).sort(compareModelPreference);
}

function providerModel(model: ListModelsResponse["models"][number]): ProviderModel {
  const providerId = model.providerId.trim();
  const providerLabel = model.providerLabel.trim();
  if (
    !model.id.trim()
    || !model.label.trim()
    || !model.shortLabel.trim()
    || !providerId
    || !providerLabel
    || !model.upstreamModel.trim()
  ) throw new Error("AstreaAI CLI returned incomplete provider model metadata");
  const label = withoutProviderSuffix(model.label, providerId, providerLabel);
  const shortLabel = withoutProviderSuffix(model.shortLabel, providerId, providerLabel);
  const inputPrice = model.inputPriceMicrousdPerMillionTokens ?? null;
  const outputPrice = model.outputPriceMicrousdPerMillionTokens ?? null;
  const validPrice = (value: number | null): boolean => value === null
    || (Number.isSafeInteger(value) && value > 0);
  if (
    !validPrice(inputPrice)
    || !validPrice(outputPrice)
    || (inputPrice === null) !== (outputPrice === null)
  ) throw new Error("AstreaAI CLI returned invalid provider pricing metadata");
  return {
    id: model.id,
    label,
    shortLabel,
    providerId,
    providerLabel,
    model: model.upstreamModel.trim(),
    supportedReasoningEfforts: explicitReasoningEfforts(model.thinkingLevels.filter(isReasoningEffort)),
    inputPriceMicrousdPerMillionTokens: inputPrice,
    outputPriceMicrousdPerMillionTokens: outputPrice,
    contextWindowTokens: model.contextWindowTokens,
    supportsImages: model.supportsImages,
    fileMimeTypes: model.fileMimeTypes,
    autoCompactThresholdTokens: model.autoCompactThresholdTokens,
    // AstreaAI CLI already validated and sorted these; the native runtime applies the uncensored tag's image policy.
    tags: (model.tags ?? []).map((tag) => ({
      id: tag.id,
      label: tag.label,
      tone: tag.tone ?? "gray",
      position: tag.position ?? 0,
    })),
  };
}

export interface CatalogFailureResolution {
  loadedScope: string;
  models: ProviderModel[];
  unavailableModels: ProviderModel[];
  error: string | null;
}

export function resolveCatalogRefreshFailure(
  current: { loadedScope: string; models: ProviderModel[]; unavailableModels: ProviderModel[] },
  scope: string,
  detail: string,
): CatalogFailureResolution {
  if (current.loadedScope === scope && (current.models.length > 0 || current.unavailableModels.length > 0)) {
    return {
      loadedScope: scope,
      models: current.models,
      unavailableModels: current.unavailableModels,
      error: null,
    };
  }
  return {
    loadedScope: "",
    models: [],
    unavailableModels: [],
    error: `Could not load models. Check your connection or refresh your account in Settings. ${detail}`,
  };
}

export function subscribeCatalogRefreshTriggers(
  target: Pick<Window, "addEventListener" | "removeEventListener">,
  isHidden: () => boolean,
  onRefresh: () => void,
  intervalMs = 45_000,
): () => void {
  const refresh = () => {
    if (!isHidden()) onRefresh();
  };
  const timer = globalThis.setInterval(refresh, intervalMs);
  target.addEventListener("focus", refresh);
  target.addEventListener("online", refresh);
  return () => {
    globalThis.clearInterval(timer);
    target.removeEventListener("focus", refresh);
    target.removeEventListener("online", refresh);
  };
}

export function useModelCatalog(agentState: ClientState, navigation: ReturnType<typeof useConversationNavigation>, setUiError: (error: string | null) => void) {
  const { surface, activeThreadId, activeThreadIdRef } = navigation;
  const [models, setModels] = useState<ProviderModel[]>([]);
  const [unavailableModels, setUnavailableModels] = useState<ProviderModel[]>([]);
  const [modelId, setModelId] = useState("");
  const [reasoningEffort, setReasoningEffort] = useState<ReasoningEffort>("provider_default");
  const [modelCatalogError, setModelCatalogError] = useState<string | null>(null);
  const [modelCatalogRefresh, setModelCatalogRefresh] = useState(0);
  const [desktopReady, setDesktopReady] = useState(false);
  const settingsGeneration = useRef(0);
  const catalogScope = useRef("");
  const catalogLoadedScope = useRef("");
  const loadedCatalog = useRef<{ models: ProviderModel[]; unavailableModels: ProviderModel[] }>({
    models: [],
    unavailableModels: [],
  });
  const preferredModelId = useRef("");
  const preferredReasoningEffort = useRef<ReasoningEffort>("provider_default");
  const pendingChoice = useRef<string | null>(null);
  const accountId = agentState.account?.account?.id;
  const selectedModel = models.find((model) => model.id === modelId) ?? (modelId ? undefined : models[0]);
  const effectiveReasoningEffort = reconcileReasoningEffort(reasoningEffort, selectedModel?.supportedReasoningEfforts ?? []);

  useEffect(() => {
    if (!selectedModel) return;
    setReasoningEffort(effectiveReasoningEffort);
    if (surface !== "thread") {
      // A new thread starts on the best provider for the chosen model; an
      // existing thread keeps the provider it started with.
      const preferred = preferredOffering(models, selectedModel.id) ?? selectedModel;
      setModelId(preferred.id);
      preferredModelId.current = preferred.id;
      preferredReasoningEffort.current = effectiveReasoningEffort;
    }
  }, [models, selectedModel, reasoningEffort, effectiveReasoningEffort, surface]);

  const activeSession = activeThreadId ? agentState.sessions[activeThreadId] ?? null : null;

  useEffect(() => {
    pendingChoice.current = null;
    if (!agentState.connected) {
      setDesktopReady(false);
      return;
    }
    const api = window.axiomDesktop?.agent;
    if (!api) return;
    let cancelled = false;
    const initialize = async () => {
      setDesktopReady(false);
      try {
        const bootstrap = await api.desktopBootstrap();
        if (cancelled) return;
        const rememberedModel = bootstrap.newThreadSettings.model === "auto" ? "" : bootstrap.newThreadSettings.model ?? "";
        const rememberedThinking = bootstrap.newThreadSettings.thinkingLevel;
        const nextThinking = isReasoningEffort(rememberedThinking) ? rememberedThinking : "provider_default";
        if (!activeThreadIdRef.current) {
          setModelId(rememberedModel);
          setReasoningEffort(nextThinking);
        }
        preferredModelId.current = rememberedModel;
        preferredReasoningEffort.current = nextThinking;
        setDesktopReady(true);
        setUiError(null);
      } catch (error) {
        if (!cancelled) setUiError(error instanceof Error ? error.message : String(error));
      }
    };
    void initialize();
    return () => { cancelled = true; };
  }, [agentState.connected, agentState.runtimeInstanceId, accountId]);

  // Discovery may upgrade the profile while an older conversation is open.
  // Only the new-chat composer should reflect that change.
  useEffect(() => {
    const profile = agentState.preferences;
    if (!desktopReady || !profile?.model || profile.model === "auto" || pendingChoice.current) return;
    if (profile.model === preferredModelId.current) return;
    preferredModelId.current = profile.model;
    preferredReasoningEffort.current = isReasoningEffort(profile.thinkingLevel) ? profile.thinkingLevel : "provider_default";
    if (!activeThreadIdRef.current) {
      setModelId(profile.model);
      setReasoningEffort(preferredReasoningEffort.current);
    }
  }, [desktopReady, agentState.preferences?.model, accountId]);

  useEffect(() => {
    const api = window.axiomDesktop?.agent;
    if (!api || !agentState.connected || !desktopReady || agentState.account?.state !== "valid") {
      catalogScope.current = "";
      catalogLoadedScope.current = "";
      loadedCatalog.current = { models: [], unavailableModels: [] };
      setModels([]);
      setUnavailableModels([]);
      setModelCatalogError(null);
      return;
    }
    let cancelled = false;
    const scope = `${agentState.runtimeInstanceId}:${agentState.account.account?.id}`;
    if (catalogScope.current !== scope) {
      catalogLoadedScope.current = "";
      loadedCatalog.current = { models: [], unavailableModels: [] };
      setModels([]);
      setUnavailableModels([]);
    }
    catalogScope.current = scope;
    setModelCatalogError(null);
    void api.listModels().then((response) => {
      if (cancelled) return;
      const { available, unavailable } = readModelCatalog(response);
      catalogLoadedScope.current = scope;
      loadedCatalog.current = { models: available, unavailableModels: unavailable };
      setModels(available);
      setUnavailableModels(unavailable);
      setModelCatalogError(null);
      // A valid outage snapshot clears selectable models without replacing
      // the user's preference. The picker can still explain the outage.
      if (!available.length) return;
      if (!activeThreadIdRef.current) {
        const rememberedModel = preferredModelId.current || available[0]!.id;
        const nextModel = preferredOffering(available, rememberedModel, { known: unavailable })?.id ?? rememberedModel;
        const thinking = reconcileReasoningEffort(preferredReasoningEffort.current, available.find((model) => model.id === nextModel)?.supportedReasoningEfforts ?? []);
        setModelId(nextModel);
        setReasoningEffort(thinking);
        preferredModelId.current = nextModel;
        preferredReasoningEffort.current = thinking;
      }
    }).catch((error: unknown) => {
      if (cancelled) return;
      const detail = desktopErrorMessage(error, "AstreaAI CLI could not load the model catalog.");
      const next = resolveCatalogRefreshFailure(
        {
          loadedScope: catalogLoadedScope.current,
          models: loadedCatalog.current.models,
          unavailableModels: loadedCatalog.current.unavailableModels,
        },
        scope,
        detail,
      );
      catalogLoadedScope.current = next.loadedScope;
      loadedCatalog.current = { models: next.models, unavailableModels: next.unavailableModels };
      setModels(next.models);
      setUnavailableModels(next.unavailableModels);
      setModelCatalogError(next.error);
    });
    return () => { cancelled = true; };
  }, [
    agentState.account?.account?.id,
    agentState.account?.state,
    agentState.connected,
    agentState.runtimeInstanceId,
    desktopReady,
    modelCatalogRefresh,
  ]);

  useEffect(() => {
    if (!agentState.connected || agentState.account?.state !== "valid") return;
    return subscribeCatalogRefreshTriggers(
      window,
      () => document.hidden,
      () => setModelCatalogRefresh((value) => value + 1),
    );
  }, [agentState.connected, agentState.account?.state]);

  useEffect(() => {
    if (!activeSession?.settings) return;
    setModelId(activeSession.settings.model);
    const level = activeSession.settings.thinkingLevel;
    setReasoningEffort(isReasoningEffort(level) ? level : "provider_default");
  }, [activeSession?.settings]);

  useEffect(() => {
    settingsGeneration.current += 1;
  }, [activeThreadId]);

  const updateSettings = (nextModel?: string, nextThinking?: ReasoningEffort) => {
    if (!activeThreadId || !activeSession || (nextModel && activeSession.running)) return;
    const api = window.axiomDesktop?.agent;
    if (!api) return;
    const generation = ++settingsGeneration.current;
    const selected = models.find((model) => model.id === (nextModel ?? modelId));
    if (!selected) return;
    const thinking = reconcileReasoningEffort(nextThinking ?? reasoningEffort, selected.supportedReasoningEfforts);
    if (nextModel) setModelId(nextModel);
    setReasoningEffort(thinking);
    void api.setSettings({
      threadId: activeThreadId,
      ...(nextModel ? { model: nextModel } : {}),
      thinkingLevel: thinking,
    }).then((result) => {
      if (generation !== settingsGeneration.current || result.threadId !== activeThreadId) return;
      const level = result.settings.thinkingLevel;
      setModelId(result.settings.model);
      setReasoningEffort(isReasoningEffort(level) ? level : "provider_default");
      setUiError(null);
    }).catch((error: unknown) => {
      if (generation !== settingsGeneration.current) return;
      if (activeSession.settings) {
        setModelId(activeSession.settings.model);
        const level = activeSession.settings.thinkingLevel;
        setReasoningEffort(isReasoningEffort(level) ? level : "provider_default");
      }
      setUiError(error instanceof Error ? error.message : String(error));
    });
  };

  const { locale, t } = useChatLocale();
  const copy = desktopMessages[locale];
  const modelStatusLabel = models.length && modelId && !selectedModel
    ? unavailableModels.some((model) => model.id === modelId) ? copy.modelTemporarilyUnavailable : copy.modelUnavailable
    : !agentState.connected || !desktopReady
    ? copy.modelStarting
    : !agentState.account || agentState.account.state === "starting"
      ? copy.modelPreparing
    : modelCatalogError || (!models.length && unavailableModels.length > 0)
      ? copy.modelsUnavailable
      : agentState.account?.state === "expired"
        ? t("action.signInAgain")
        : agentState.account?.state === "unavailable"
          ? copy.modelsUnavailable
          : agentState.account?.state === "valid"
            ? copy.modelsLoading
            : copy.signInForModels;
  const refreshModels = useCallback(() => setModelCatalogRefresh((version) => version + 1), []);
  const clearModels = useCallback(() => {
    catalogScope.current = "";
    catalogLoadedScope.current = "";
    loadedCatalog.current = { models: [], unavailableModels: [] };
    setModels([]);
    setUnavailableModels([]);
    setModelCatalogError(null);
  }, []);
  const rememberSelection = useCallback((model: string, thinking: ReasoningEffort) => {
    preferredModelId.current = model;
    preferredReasoningEffort.current = thinking;
  }, []);
  const restorePreferredSelection = useCallback(() => {
    setModelId(preferredModelId.current);
    setReasoningEffort(preferredReasoningEffort.current);
  }, []);
  const selectNewModel = (id: string) => {
    const selected = models.find((model) => model.id === id);
    if (!selected) return;
    const thinking = reconcileReasoningEffort(reasoningEffort, selected.supportedReasoningEfforts);
    setModelId(id);
    setReasoningEffort(thinking);
    rememberSelection(id, thinking);
    const api = window.axiomDesktop?.agent;
    if (!api || !accountId) return;
    pendingChoice.current = id;
    void api.setNewChatModel(accountId, id, thinking).catch((error: unknown) => {
      if (pendingChoice.current === id) setUiError(desktopErrorMessage(error, "Could not save your new-chat model."));
    }).finally(() => {
      if (pendingChoice.current === id) pendingChoice.current = null;
    });
  };
  const selectNewThinking = (effort: ReasoningEffort) => {
    const thinking = reconcileReasoningEffort(effort, selectedModel?.supportedReasoningEfforts ?? []);
    setReasoningEffort(thinking);
    preferredReasoningEffort.current = thinking;
  };
  return { models, unavailableModels, modelId, selectedModel, effectiveReasoningEffort, desktopReady, modelCatalogError, modelStatusLabel, updateSettings, refreshModels, clearModels, rememberSelection, restorePreferredSelection, selectNewModel, selectNewThinking };
}
