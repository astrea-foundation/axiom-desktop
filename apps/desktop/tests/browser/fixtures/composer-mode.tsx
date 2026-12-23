/** @jsxRuntime automatic */
import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { ChatLocaleProvider, ComposerModeView, FreeLimitNotice, type MediaGenerationResult, type MediaHistoryItem, type PromptRewriteRequest } from "@axiom/chat-ui";
import type { FreeTierLimitInfo } from "@axiom/chat-core/replyErrors";
import type { ProviderModel } from "@axiom/chat-core/types";
import "../../../src/renderer/src/index.css";

const TINY_PNG_BYTES = Uint8Array.from(
  atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="),
  (char) => char.charCodeAt(0),
);

const models: ProviderModel[] = [
  {
    id: "text-only:model",
    label: "Text Only Model",
    shortLabel: "Text Only",
    providerId: "test",
    providerLabel: "Test",
    model: "text-only",
    supportsImages: false,
    fileMimeTypes: [],
    contextWindowTokens: 128_000,
    inputPriceMicrousdPerMillionTokens: null,
    outputPriceMicrousdPerMillionTokens: null,
  },
  {
    id: "near:deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated",
    label: "DeepSeek V4.1 Flash Uncensored",
    shortLabel: "DeepSeek V4.1 Flash",
    providerId: "near",
    providerLabel: "NEAR",
    model: "deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated",
    supportsImages: true,
    fileMimeTypes: [],
    contextWindowTokens: 128_000,
    inputPriceMicrousdPerMillionTokens: null,
    outputPriceMicrousdPerMillionTokens: null,
  },
];

let resolveRewrite: ((value: string) => void) | null = null;
let rejectRewrite: ((error: Error) => void) | null = null;
const recordedKinds: string[] = [];
let nextGenerateError: string | null = null;
let plansOpened = 0;
const recordedRewrites: Array<{
  kind: PromptRewriteRequest["kind"];
  prompt: string;
  modelId: string;
  aspectRatio: string;
  referenceCount: number;
  referenceNames: string[];
  referenceTypes: string[];
  referenceByteLengths?: number[];
}> = [];
const recordedGenerateRefByteLengths: number[][] = [];
const recordedGenerates: Array<{
  kind: PromptRewriteRequest["kind"];
  prompt: string;
  aspectRatio: string;
  referenceCount: number;
}> = [];
const recordedGenerateQualities: Array<string | undefined> = [];
const recordedHistoryLoads: string[] = [];
const recordedMediaLoads: string[] = [];
const recordedEnsuredIds: string[] = [];
const pendingEnsureResolvers = new Map<string, () => void>();
const originalCreateObjectURL = URL.createObjectURL.bind(URL);
const originalRevokeObjectURL = URL.revokeObjectURL.bind(URL);
const createdObjectUrls = new Set<string>();
const revokedObjectUrls = new Set<string>();
URL.createObjectURL = (blob: Blob | MediaSource) => {
  const url = originalCreateObjectURL(blob);
  createdObjectUrls.add(url);
  return url;
};
URL.revokeObjectURL = (url: string) => {
  revokedObjectUrls.add(url);
  originalRevokeObjectURL(url);
};

let deferredGenerate = false;
let pendingGenerate: { resolve: (value: MediaGenerationResult) => void; reject: (error: unknown) => void } | null = null;
const generateAbortCounts: boolean[] = [];
const cancelledHostIds: string[] = [];
let clearHistoryCallCount = 0;
let deferredClear = false;
let resolveClear: (() => void) | null = null;
let setHarnessHistory: ((updater: MediaHistoryItem[] | ((cur: MediaHistoryItem[]) => MediaHistoryItem[])) => void) | null = null;
let setHarnessMounted: ((mounted: boolean) => void) | null = null;
let setHarnessVisible: ((visible: boolean) => void) | null = null;
let setHarnessExtraModels: ((count: number) => void) | null = null;

(window as unknown as Record<string, unknown>).__composerTest = {
  rewrites: () => recordedRewrites,
  generates: () => [...recordedGenerates],
  generateRefByteLengths: () => [...recordedGenerateRefByteLengths],
  generateQualities: () => [...recordedGenerateQualities],
  historyLoads: () => [...recordedHistoryLoads],
  mediaLoads: () => [...recordedMediaLoads],
  ensuredIds: () => [...recordedEnsuredIds],
  finishEnsure: (id: string) => {
    const resolve = pendingEnsureResolvers.get(id);
    pendingEnsureResolvers.delete(id);
    resolve?.();
  },
  finishAllEnsures: () => {
    for (const [id, resolve] of pendingEnsureResolvers) {
      pendingEnsureResolvers.delete(id);
      resolve();
    }
  },
  revokedCount: () => revokedObjectUrls.size,
  createdCount: () => createdObjectUrls.size,
  finishRewrite: (text: string) => {
    const finish = resolveRewrite;
    resolveRewrite = null;
    rejectRewrite = null;
    finish?.(text);
  },
  failRewrite: (message: string) => {
    const fail = rejectRewrite;
    resolveRewrite = null;
    rejectRewrite = null;
    fail?.(new Error(message));
  },
  kinds: () => [...recordedKinds],
  setDeferredGenerate: (enabled: boolean) => { deferredGenerate = enabled; },
  finishGenerate: (result: MediaGenerationResult) => {
    const job = pendingGenerate;
    pendingGenerate = null;
    job?.resolve(result);
  },
  failGenerate: (message: string) => {
    const job = pendingGenerate;
    pendingGenerate = null;
    job?.reject(new Error(message));
  },
  generateAborts: () => [...generateAbortCounts],
  cancelledHostIds: () => [...cancelledHostIds],
  clearHistoryCalls: () => clearHistoryCallCount,
  setDeferredClear: (enabled: boolean) => { deferredClear = enabled; },
  finishClear: () => {
    const finish = resolveClear;
    resolveClear = null;
    finish?.();
  },
  setHistory: (items: MediaHistoryItem[]) => setHarnessHistory?.(items),
  setMounted: (mounted: boolean) => setHarnessMounted?.(mounted),
  setVisible: (visible: boolean) => setHarnessVisible?.(visible),
  setExtraModels: (count: number) => setHarnessExtraModels?.(count),
  setNextGenerateError: (message: string | null) => { nextGenerateError = message; },
  plansOpenedCount: () => plansOpened,
};

function makePaginatedItem(id: string, prompt: string, createdAt: number): MediaHistoryItem {
  return {
    id,
    kind: "image",
    prompt,
    aspectRatio: "1:1",
    status: "loading",
    createdAt,
  };
}

function makeSampleSvgUrl(accentA: string, accentB: string, label: string): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="${accentA}"/><stop offset="100%" stop-color="${accentB}"/></linearGradient></defs><rect width="512" height="512" fill="url(#g)"/><circle cx="256" cy="220" r="110" fill="rgba(255,255,255,0.22)"/><text x="256" y="420" text-anchor="middle" font-family="sans-serif" font-size="28" font-weight="600" fill="#ffffff">${label}</text></svg>`;
  return URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));
}

function Harness() {
  const [defaultModelId] = useState("text-only:model");
  const search = new URLSearchParams(window.location.search);
  const paginatedMode = search.has("paginated");
  const singleHistoryMode = search.has("history");
  const showcaseMode = search.has("showcase");
  const qualityModes = search.has("qualityModes");
  const freeTier = search.has("freeTier");

  const [singleHistory, setSingleHistory] = useState<MediaHistoryItem[]>(() => {
    if (showcaseMode) {
      const now = Date.now();
      return [
        {
          id: "show-1",
          kind: "image",
          prompt: "Two chibi anime whale-maid girls holding teacups",
          aspectRatio: "1:1",
          status: "ready",
          url: makeSampleSvgUrl("#f08a6c", "#6c7be8", "Whale-maid duo"),
          createdAt: now,
        },
        {
          id: "show-2",
          kind: "image",
          prompt: "Chibi anime character sheet drinking warm soup",
          aspectRatio: "1:1",
          status: "ready",
          url: makeSampleSvgUrl("#b84b5a", "#3d2231", "Warm soup"),
          createdAt: now - 1000,
        },
        {
          id: "show-3",
          kind: "image",
          prompt: "Lantern-lit coastal cliff at golden hour",
          aspectRatio: "4:3",
          status: "ready",
          url: makeSampleSvgUrl("#e6a15c", "#325c74", "Golden coast"),
          createdAt: now - 2000,
        },
      ];
    }
    if (!singleHistoryMode) return [];
    const blobUrl = URL.createObjectURL(new Blob([TINY_PNG_BYTES], { type: "image/png" }));
    return [{
      id: "hist-1",
      kind: "image",
      prompt: "Two chibi anime whale-maid girls",
      aspectRatio: "1:1",
      status: "ready",
      url: blobUrl,
      createdAt: Date.now(),
    }];
  });

  const [paginatedHistory, setPaginatedHistory] = useState<MediaHistoryItem[]>(() => {
    if (!paginatedMode) return [];
    const now = Date.now();
    return Array.from({ length: 16 }, (_, index) =>
      makePaginatedItem(`hist-p${index + 1}`, `Loading tile ${index + 1}`, now - index * 1000),
    );
  });
  const [paginatedTotal, setPaginatedTotal] = useState(18);
  const [hasMore, setHasMore] = useState(paginatedMode);
  const [loadingMore, setLoadingMore] = useState(false);
  const [showView, setShowView] = useState(true);
  const [visible, setVisible] = useState(true);
  const [extraCount, setExtraCount] = useState(0);
  const [limit, setLimit] = useState<FreeTierLimitInfo | null>(null);

  const history = paginatedMode ? paginatedHistory : singleHistory;
  const setActiveHistory = paginatedMode ? setPaginatedHistory : setSingleHistory;
  setHarnessHistory = setActiveHistory;
  setHarnessMounted = setShowView;
  setHarnessVisible = setVisible;
  setHarnessExtraModels = setExtraCount;
  const activeModels: ProviderModel[] = extraCount > 0
    ? [
        ...models,
        ...Array.from({ length: extraCount }, (_, idx) => ({
          id: `extra:model-${idx}`,
          label: `Extra Model ${idx}`,
          shortLabel: `Extra ${idx}`,
          providerId: "test",
          providerLabel: "Test",
          model: `extra-${idx}`,
          supportsImages: false,
          fileMimeTypes: [],
          contextWindowTokens: 128_000,
          inputPriceMicrousdPerMillionTokens: null,
          outputPriceMicrousdPerMillionTokens: null,
        })),
      ]
    : models;
  if (!showView) return null;
  return (
    <ChatLocaleProvider locale="en">
      <div style={{ height: "100vh", width: "100vw", overflow: "hidden" }} className="bg-[var(--color-bg-canvas)] text-[var(--color-text-primary)]">
        <ComposerModeView
          models={activeModels}
          defaultRewriteModelId={defaultModelId}
          history={history}
          historyTotal={paginatedMode ? paginatedTotal : undefined}
          historyHasMore={paginatedMode ? hasMore : false}
          historyLoadingMore={loadingMore}
          visible={visible}
          onLoadMoreHistory={paginatedMode ? () => {
            if (!hasMore || loadingMore) return;
            setLoadingMore(true);
            setTimeout(() => {
              const now = Date.now();
              setPaginatedHistory((current) => [
                ...current,
                makePaginatedItem("hist-p17", "Page 2 tile 17", now - 16_000),
                makePaginatedItem("hist-p18", "Page 2 tile 18", now - 17_000),
              ]);
              setHasMore(false);
              setLoadingMore(false);
            }, 30);
          } : undefined}
          onEnsureHistoryItem={paginatedMode ? (itemId) => {
            recordedEnsuredIds.push(itemId);
            pendingEnsureResolvers.set(itemId, () => {
              const thumbUrl = URL.createObjectURL(new Blob([TINY_PNG_BYTES], { type: "image/jpeg" }));
              setPaginatedHistory((current) => current.map((entry) => (
                entry.id === itemId ? { ...entry, status: "ready", url: thumbUrl } : entry
              )));
            });
          } : undefined}
          onDismissHistoryItem={(item) => {
            setActiveHistory((current) => current.filter((entry) => entry.id !== item.id));
          }}
          onClearHistory={async () => {
            clearHistoryCallCount += 1;
            if (deferredClear) {
              await new Promise<void>((resolve) => { resolveClear = resolve; });
            }
            setActiveHistory((current) => current.filter((item) => item.status === "pending"));
            if (paginatedMode) {
              setPaginatedTotal(0);
              setHasMore(false);
            }
          }}
          onCancelPendingItem={(entry) => {
            cancelledHostIds.push(entry.id);
            setActiveHistory((cur) => cur.filter((item) => item.id !== entry.id));
          }}
          onLoadHistoryReference={async (item) => {
            if (!item.id.startsWith("hist-")) return null;
            recordedHistoryLoads.push(item.id);
            return new File([TINY_PNG_BYTES], `reference-${item.id}.png`, { type: "image/png" });
          }}
          onLoadHistoryMedia={async (item) => {
            recordedMediaLoads.push(item.id);
            return new File([TINY_PNG_BYTES], `axiom-${item.id}.png`, { type: "image/png" });
          }}
          supportedKinds={{ image: true, video: true }}
          imageQualityModes={qualityModes}
          imageMicrousdPerMegapixelStep={qualityModes ? 600 : undefined}
          freeTier={freeTier}
          priceLabels={{ image: "$0.008", video: "$0.05" }}
          onKindChange={(nextKind) => { recordedKinds.push(nextKind); }}
          limitNotice={limit ? (
            <FreeLimitNotice
              limit={limit}
              variant="banner"
              onSeePlans={() => { plansOpened += 1; }}
              onDismiss={() => setLimit(null)}
            />
          ) : undefined}
          onLimitHit={setLimit}
          onGenerate={async (request, options) => {
            if (nextGenerateError) {
              const message = nextGenerateError;
              nextGenerateError = null;
              throw new Error(message);
            }
            const refByteLengths = await Promise.all(
              (request.references ?? []).map(async (file) => (await file.arrayBuffer()).byteLength),
            );
            recordedGenerateRefByteLengths.push(refByteLengths);
            recordedGenerates.push({
              kind: request.kind,
              prompt: request.prompt,
              aspectRatio: request.aspectRatio,
              referenceCount: (request.references ?? []).length,
            });
            recordedGenerateQualities.push(request.imageQuality);
            const index = generateAbortCounts.length;
            generateAbortCounts.push(false);
            options?.signal?.addEventListener("abort", () => {
              generateAbortCounts[index] = true;
            }, { once: true });
            if (deferredGenerate) {
              return new Promise<MediaGenerationResult>((resolve, reject) => {
                pendingGenerate = {
                  resolve: (result) => {
                    if (result.id) {
                      setActiveHistory((cur) => [{
                        id: result.id!,
                        kind: request.kind,
                        prompt: request.prompt,
                        aspectRatio: request.aspectRatio,
                        status: "ready",
                        url: result.url,
                        createdAt: Date.now(),
                      }, ...cur]);
                    }
                    resolve(result);
                  },
                  reject,
                };
              });
            }
            const id = "img_test";
            const url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
            setActiveHistory((cur) => [{
              id,
              kind: request.kind,
              prompt: request.prompt,
              aspectRatio: request.aspectRatio,
              status: "ready",
              url,
              createdAt: Date.now(),
            }, ...cur]);
            return Promise.resolve({ id, url });
          }}
          onRewritePrompt={async (request, options) => {
            const referenceByteLengths = await Promise.all(
              (request.references ?? []).map(async (file) => (await file.arrayBuffer()).byteLength),
            );
            recordedRewrites.push({
              kind: request.kind,
              prompt: request.prompt,
              modelId: request.modelId,
              aspectRatio: request.aspectRatio,
              referenceCount: request.referenceCount,
              referenceNames: (request.references ?? []).map((file) => file.name),
              referenceTypes: (request.references ?? []).map((file) => file.type),
              referenceByteLengths,
            });
            return new Promise<string>((resolve, reject) => {
              resolveRewrite = resolve;
              rejectRewrite = reject;
              options.signal.addEventListener("abort", () => {
                resolveRewrite = null;
                rejectRewrite = null;
                reject(new DOMException("Aborted", "AbortError"));
              }, { once: true });
            });
          }}
        />
      </div>
    </ChatLocaleProvider>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><Harness /></StrictMode>);
