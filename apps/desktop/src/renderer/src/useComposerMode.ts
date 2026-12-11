import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { usdFromMicrousd } from "@axiom/chat-ui/currency";
import { MAX_IMAGE_BYTES } from "@axiom/chat-core/attachmentValidation";
import { parseFreeTierLimitError } from "@axiom/chat-core/replyErrors";
import type {
  MediaGenerationOptions,
  MediaGenerationProgress,
  MediaGenerationRequest,
  MediaGenerationResult,
  MediaHistoryItem,
  MediaKind,
  PromptRewriteOptions,
  PromptRewriteRequest,
} from "./components/ComposerModeView";
import type { ComposerCapabilitiesResponse, ComposerHistoryItem } from "@axiom/axiom-acp-client";

const VALID_REF_TYPES = new Set(["image/png", "image/jpeg"]);
const HISTORY_PAGE_SIZE = 24;

function preferredVariant(meta: ComposerHistoryItem): "full" | "thumbnail" {
  return meta.kind === "image" ? "thumbnail" : "full";
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}

async function encodeReferenceFile(file: File): Promise<{ name: string; mimeType: "image/png" | "image/jpeg"; data: string }> {
  if (!VALID_REF_TYPES.has(file.type)) {
    throw new Error("Use PNG or JPEG images.");
  }
  if (file.size === 0 || file.size > MAX_IMAGE_BYTES) {
    throw new Error("Reference image exceeds the 20 MB limit.");
  }
  const buffer = await file.arrayBuffer();
  const bytes = new Uint8Array(buffer);
  const data = bytesToBase64(bytes);
  bytes.fill(0);
  return {
    name: file.name || (file.type === "image/jpeg" ? "reference.jpg" : "reference.png"),
    mimeType: file.type as "image/png" | "image/jpeg",
    data,
  };
}

interface HydratedRecord {
  meta: ComposerHistoryItem;
  url?: string;
  variant?: "full" | "thumbnail";
  failed?: boolean;
}

export function useComposerMode(params: {
  active: boolean;
  connected: boolean;
  accountScope: string;
  defaultModelId: string;
}) {
  const { active, connected, accountScope, defaultModelId } = params;
  const [capabilities, setCapabilities] = useState<ComposerCapabilitiesResponse | null>(null);
  const [records, setRecords] = useState<HydratedRecord[]>([]);
  const [historyTotal, setHistoryTotal] = useState<number | undefined>(undefined);
  const [historyHasMore, setHistoryHasMore] = useState(false);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyLoadingMore, setHistoryLoadingMore] = useState(false);
  const [pendingJobs, setPendingJobs] = useState<MediaHistoryItem[]>([]);
  const loadedKeys = useRef(new Map<string, { itemId: string; sha256: string; variant: "full" | "thumbnail" }>());
  const inFlightHydrations = useRef(new Set<string>());
  const initializedRef = useRef(false);
  const nextCursorRef = useRef<string | null>(null);
  const loadingMoreRef = useRef(false);
  const jobControllers = useRef(new Map<string, AbortController>());
  const scopeRef = useRef(accountScope);
  const recordsRef = useRef<HydratedRecord[]>(records);
  recordsRef.current = records;

  const abortAllJobs = useCallback(() => {
    for (const controller of jobControllers.current.values()) controller.abort();
    jobControllers.current.clear();
    setPendingJobs([]);
  }, []);

  const releaseAll = useCallback(() => {
    const api = window.axiomDesktop?.agent;
    for (const { itemId, sha256, variant } of loadedKeys.current.values()) {
      api?.releaseComposerAsset?.(itemId, sha256, variant);
    }
    loadedKeys.current.clear();
  }, []);

  useEffect(() => {
    if (scopeRef.current !== accountScope) {
      scopeRef.current = accountScope;
      initializedRef.current = false;
      nextCursorRef.current = null;
      loadingMoreRef.current = false;
      inFlightHydrations.current.clear();
      abortAllJobs();
      releaseAll();
      setRecords([]);
      setHistoryTotal(undefined);
      setHistoryHasMore(false);
      setHistoryLoading(false);
      setHistoryLoadingMore(false);
      setCapabilities(null);
    }
  }, [accountScope, abortAllJobs, releaseAll]);

  useEffect(() => () => {
    abortAllJobs();
    releaseAll();
  }, [abortAllJobs, releaseAll]);

  const hydrateItem = useCallback(async (meta: ComposerHistoryItem, expectedScope: string) => {
    const api = window.axiomDesktop?.agent;
    if (!api?.loadComposerAsset) return undefined;
    const variant = preferredVariant(meta);
    const key = `${meta.id}:${meta.sha256}:${variant}`;
    try {
      const asset = await api.loadComposerAsset(meta.id, meta.sha256, variant);
      if (scopeRef.current !== expectedScope) {
        api.releaseComposerAsset?.(meta.id, meta.sha256, variant);
        return undefined;
      }
      if (!loadedKeys.current.has(key)) {
        loadedKeys.current.set(key, { itemId: meta.id, sha256: meta.sha256, variant });
      } else {
        api.releaseComposerAsset?.(meta.id, meta.sha256, variant);
      }
      return { url: asset.url, variant };
    } catch {
      return undefined;
    }
  }, []);

  const onEnsureHistoryItem = useCallback((itemId: string) => {
    const record = recordsRef.current.find((entry) => entry.meta.id === itemId);
    if (!record || record.url || record.failed) return;
    const expectedScope = scopeRef.current;
    const flightKey = `${expectedScope}:${record.meta.id}:${record.meta.sha256}`;
    if (inFlightHydrations.current.has(flightKey)) return;
    inFlightHydrations.current.add(flightKey);
    void hydrateItem(record.meta, expectedScope).then((loaded) => {
      if (scopeRef.current !== expectedScope) return;
      setRecords((current) => current.map((entry) => (
        entry.meta.id === record.meta.id && entry.meta.sha256 === record.meta.sha256
          ? (loaded
            ? { ...entry, url: loaded.url, variant: loaded.variant, failed: false }
            : { ...entry, failed: true })
          : entry
      )));
    }).finally(() => {
      inFlightHydrations.current.delete(flightKey);
    });
  }, [hydrateItem]);

  useEffect(() => {
    if (!active || !connected) return;
    const api = window.axiomDesktop?.agent;
    if (!api?.composerCapabilities || !api.listComposerHistory) return;
    let cancelled = false;
    const expectedScope = accountScope;

    void api.composerCapabilities().then((caps) => {
      if (!cancelled && scopeRef.current === expectedScope) setCapabilities(caps);
    }).catch(() => {});

    if (!initializedRef.current) setHistoryLoading(true);
    void api.listComposerHistory({ limit: HISTORY_PAGE_SIZE }).then((page) => {
      if (cancelled || scopeRef.current !== expectedScope) return;
      const wasInitialized = initializedRef.current;
      initializedRef.current = true;
      setHistoryTotal(page.totalCount ?? page.items.length);
      if (!wasInitialized || recordsRef.current.length <= page.items.length || page.items.length === 0) {
        nextCursorRef.current = page.items.length === 0 ? null : (page.nextCursor ?? null);
        setHistoryHasMore(page.items.length > 0 && Boolean(page.nextCursor));
      }
      setRecords((current) => {
        if (page.items.length === 0) return [];
        const byId = new Map(current.map((entry) => [entry.meta.id, entry]));
        const nextPage = page.items.map((meta) => {
          const existing = byId.get(meta.id);
          return existing && existing.meta.sha256 === meta.sha256 ? existing : { meta };
        });
        if (!wasInitialized || current.length <= page.items.length) return nextPage;
        const pageIds = new Set(page.items.map((item) => item.id));
        const cutoff = page.items.at(-1)?.createdAt ?? Number.POSITIVE_INFINITY;
        const tail = current.filter((entry) => !pageIds.has(entry.meta.id) && entry.meta.createdAt <= cutoff);
        return [...nextPage, ...tail];
      });
    }).catch(() => {}).finally(() => {
      if (!cancelled) setHistoryLoading(false);
    });

    return () => { cancelled = true; };
  }, [active, connected, accountScope]);

  const onLoadMoreHistory = useCallback(() => {
    const api = window.axiomDesktop?.agent;
    const cursor = nextCursorRef.current;
    if (!connected || !api?.listComposerHistory || loadingMoreRef.current || !cursor) return;
    const expectedScope = scopeRef.current;
    loadingMoreRef.current = true;
    setHistoryLoadingMore(true);
    void api.listComposerHistory({ limit: HISTORY_PAGE_SIZE, cursor }).then((page) => {
      if (scopeRef.current !== expectedScope) return;
      nextCursorRef.current = page.nextCursor ?? null;
      setHistoryHasMore(Boolean(page.nextCursor));
      if (typeof page.totalCount === "number") setHistoryTotal(page.totalCount);
      setRecords((current) => {
        const byId = new Set(current.map((entry) => entry.meta.id));
        const appended = page.items
          .filter((meta) => !byId.has(meta.id))
          .map((meta) => ({ meta }));
        return appended.length ? [...current, ...appended] : current;
      });
    }).catch(() => {}).finally(() => {
      if (scopeRef.current === expectedScope) {
        loadingMoreRef.current = false;
        setHistoryLoadingMore(false);
      }
    });
  }, [connected]);

  const onRewritePrompt = useCallback(async (
    request: PromptRewriteRequest,
    options: PromptRewriteOptions,
  ): Promise<string> => {
    const api = window.axiomDesktop?.agent;
    if (!api?.rewriteComposerPrompt) {
      throw new Error("Prompt rewriting isn’t available in this build.");
    }
    const requestId = crypto.randomUUID();
    const onAbort = () => { void api.cancelComposerRequest?.(requestId).catch(() => {}); };
    if (options.signal.aborted) throw new DOMException("Aborted", "AbortError");
    options.signal.addEventListener("abort", onAbort, { once: true });
    try {
      const references = await Promise.all((request.references ?? []).map(encodeReferenceFile));
      if (options.signal.aborted) throw new DOMException("Aborted", "AbortError");
      const response = await api.rewriteComposerPrompt(
        {
          requestId,
          kind: request.kind,
          prompt: request.prompt,
          modelId: request.modelId,
          aspectRatio: request.aspectRatio,
          referenceCount: references.length || request.referenceCount,
          ...(references.length ? { references } : {}),
        },
        (text) => {
          if (!options.signal.aborted) options.onText(text);
        },
      );
      if (options.signal.aborted) throw new DOMException("Aborted", "AbortError");
      return response.text;
    } finally {
      options.signal.removeEventListener("abort", onAbort);
    }
  }, []);

  const onGenerate = useCallback(async (
    request: MediaGenerationRequest,
    options?: MediaGenerationOptions,
  ): Promise<MediaGenerationResult> => {
    const api = window.axiomDesktop?.agent;
    if (!api?.generateComposerMedia) {
      throw new Error("Generating from composer mode isn’t available in this build.");
    }
    const expectedScope = scopeRef.current;
    const jobId = crypto.randomUUID();
    const requestId = crypto.randomUUID();
    const controller = new AbortController();
    const externalSignal = options?.signal;
    const onExternalAbort = () => controller.abort();
    if (externalSignal?.aborted) throw new DOMException("Aborted", "AbortError");
    externalSignal?.addEventListener("abort", onExternalAbort, { once: true });
    jobControllers.current.set(jobId, controller);
    setPendingJobs((current) => [{
      id: jobId,
      kind: request.kind,
      prompt: request.prompt,
      aspectRatio: request.aspectRatio,
      status: "pending",
      createdAt: Date.now(),
    }, ...current]);

    const onAbort = () => { void api.cancelComposerRequest?.(requestId).catch(() => {}); };
    controller.signal.addEventListener("abort", onAbort, { once: true });
    try {
      const references = await Promise.all(request.references.map(encodeReferenceFile));
      if (controller.signal.aborted) throw new DOMException("Aborted", "AbortError");
      const response = await api.generateComposerMedia(
        {
          requestId,
          kind: request.kind,
          prompt: request.prompt,
          aspectRatio: request.aspectRatio,
          references,
          ...(defaultModelId ? { modelId: defaultModelId } : {}),
        },
        (progress) => {
          if (controller.signal.aborted || scopeRef.current !== expectedScope) return;
          if (progress.stage !== "queued" && progress.stage !== "generating" && progress.stage !== "finishing") return;
          const mapped: MediaGenerationProgress = {
            stage: progress.stage,
            percent: progress.percent,
            ...(typeof progress.queuePosition === "number" ? {
              queue: {
                position: progress.queuePosition,
                ...(typeof progress.queueEstimatedWaitSeconds === "number" ? { estimatedWaitSeconds: progress.queueEstimatedWaitSeconds } : {}),
              },
            } : {}),
          };
          setPendingJobs((current) => current.map((entry) => entry.id === jobId ? { ...entry, progress: mapped } : entry));
          options?.onProgress?.(mapped);
        },
      );
      if (controller.signal.aborted) throw new DOMException("Aborted", "AbortError");
      const item = response.item;
      const loaded = await hydrateItem(item, expectedScope);
      if (!loaded) throw new Error("Couldn’t load the generated media from encrypted storage.");
      if (scopeRef.current === expectedScope) {
        setPendingJobs((current) => current.filter((entry) => entry.id !== jobId));
        setRecords((current) => [{ meta: item, url: loaded.url, variant: loaded.variant }, ...current.filter((entry) => entry.meta.id !== item.id)]);
        setHistoryTotal((current) => (current !== undefined ? current + 1 : undefined));
      }
      return { id: item.id, url: loaded.url };
    } catch (error) {
      if (controller.signal.aborted) {
        if (scopeRef.current === expectedScope) {
          setPendingJobs((current) => current.filter((entry) => entry.id !== jobId));
        }
        throw new DOMException("Aborted", "AbortError");
      }
      if (scopeRef.current === expectedScope) {
        if (parseFreeTierLimitError(error)) {
          setPendingJobs((current) => current.filter((entry) => entry.id !== jobId));
        } else {
          const message = error instanceof Error && error.message ? error.message : undefined;
          setPendingJobs((current) => current.map((entry) => entry.id === jobId
            ? { ...entry, status: "failed", error: message, progress: undefined }
            : entry));
        }
      }
      throw error;
    } finally {
      jobControllers.current.delete(jobId);
      controller.signal.removeEventListener("abort", onAbort);
      externalSignal?.removeEventListener("abort", onExternalAbort);
    }
  }, [defaultModelId, hydrateItem]);

  const onCancelPendingItem = useCallback((item: MediaHistoryItem) => {
    jobControllers.current.get(item.id)?.abort();
    jobControllers.current.delete(item.id);
    setPendingJobs((current) => current.filter((entry) => entry.id !== item.id));
  }, []);

  const onDismissHistoryItem = useCallback(async (item: MediaHistoryItem) => {
    let wasEphemeral = false;
    setPendingJobs((current) => {
      if (!current.some((entry) => entry.id === item.id)) return current;
      wasEphemeral = true;
      return current.filter((entry) => entry.id !== item.id);
    });
    if (wasEphemeral) return;
    const api = window.axiomDesktop?.agent;
    setRecords((current) => {
      const target = current.find((entry) => entry.meta.id === item.id);
      if (target) {
        const variant = target.variant ?? preferredVariant(target.meta);
        const key = `${target.meta.id}:${target.meta.sha256}:${variant}`;
        if (loadedKeys.current.delete(key)) {
          api?.releaseComposerAsset?.(target.meta.id, target.meta.sha256, variant);
        }
      }
      return current.filter((entry) => entry.meta.id !== item.id);
    });
    setHistoryTotal((current) => (current !== undefined ? Math.max(0, current - 1) : undefined));
    try {
      await api?.deleteComposerItem?.(item.id);
    } catch {
      // Deletion already reflected locally; next reload reconciles with SQLite.
    }
  }, []);

  const readFullHistoryFile = useCallback(async (item: MediaHistoryItem, prefix: string): Promise<File | null> => {
    const api = window.axiomDesktop?.agent;
    if (!api?.readComposerAssetBytes) return null;
    const record = recordsRef.current.find((entry) => entry.meta.id === item.id);
    if (!record) return null;
    const { bytes, mimeType } = await api.readComposerAssetBytes(record.meta.id, record.meta.sha256);
    const ext = mimeType === "video/mp4" ? "mp4" : mimeType === "image/jpeg" ? "jpg" : "png";
    const copy = new Uint8Array(bytes);
    return new File([copy], `${prefix}-${record.meta.id}.${ext}`, { type: mimeType });
  }, []);

  const onLoadHistoryMedia = useCallback(async (item: MediaHistoryItem): Promise<File | null> => {
    return readFullHistoryFile(item, "axiom");
  }, [readFullHistoryFile]);

  const onLoadHistoryReference = useCallback(async (item: MediaHistoryItem): Promise<File | null> => {
    const file = await readFullHistoryFile(item, "reference");
    if (!file || !VALID_REF_TYPES.has(file.type)) return null;
    return file;
  }, [readFullHistoryFile]);

  const history: MediaHistoryItem[] = useMemo(() => {
    const persisted: MediaHistoryItem[] = records.map((entry) => ({
      id: entry.meta.id,
      kind: entry.meta.kind,
      prompt: entry.meta.prompt,
      aspectRatio: entry.meta.aspectRatio,
      status: entry.url ? "ready" : entry.failed ? "failed" : "loading",
      url: entry.url,
      error: entry.failed ? "Saved media is unavailable." : undefined,
      createdAt: entry.meta.createdAt,
    }));
    const recordIds = new Set(persisted.map((entry) => entry.id));
    return [...pendingJobs.filter((entry) => !recordIds.has(entry.id)), ...persisted];
  }, [pendingJobs, records]);

  const hasBridge = Boolean(window.axiomDesktop?.agent?.generateComposerMedia);
  const supportedKinds: Partial<Record<MediaKind, boolean>> | undefined = capabilities
    ? { image: capabilities.imageGeneration, video: capabilities.videoGeneration }
    : undefined;
  const aspectRatios: Partial<Record<MediaKind, readonly string[]>> = useMemo(() => ({
    ...(capabilities?.imageAspectRatios?.length ? { image: capabilities.imageAspectRatios } : {}),
    ...(capabilities?.videoAspectRatios?.length ? { video: capabilities.videoAspectRatios } : {}),
  }), [capabilities]);
  const priceLabels: Partial<Record<MediaKind, string>> = useMemo(() => ({
    ...(capabilities?.imagePriceMicrousd ? { image: usdFromMicrousd(capabilities.imagePriceMicrousd) } : {}),
    ...(capabilities?.videoPriceMicrousd ? { video: usdFromMicrousd(capabilities.videoPriceMicrousd) } : {}),
  }), [capabilities]);

  return {
    history,
    historyTotal,
    historyLoading: historyLoading && records.length === 0 && pendingJobs.length === 0,
    historyHasMore,
    historyLoadingMore,
    onLoadMoreHistory,
    onEnsureHistoryItem,
    onDismissHistoryItem,
    onCancelPendingItem,
    onLoadHistoryReference,
    onLoadHistoryMedia,
    onRewritePrompt: connected && hasBridge ? onRewritePrompt : undefined,
    onGenerate: connected && hasBridge ? onGenerate : undefined,
    supportedKinds,
    aspectRatios,
    priceLabels,
  };
}
