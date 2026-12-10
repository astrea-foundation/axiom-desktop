/** @jsxRuntime automatic */
import { StrictMode, useMemo, useState } from "react";
import { createRoot } from "react-dom/client";
import { ChatLocaleProvider, ComposerModeView, type MediaHistoryItem, type PromptRewriteRequest } from "@axiom/chat-ui";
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
const recordedRewrites: Array<{
  kind: PromptRewriteRequest["kind"];
  prompt: string;
  modelId: string;
  aspectRatio: string;
  referenceCount: number;
  referenceNames: string[];
  referenceTypes: string[];
}> = [];
const recordedHistoryLoads: string[] = [];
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

(window as unknown as Record<string, unknown>).__composerTest = {
  rewrites: () => recordedRewrites,
  historyLoads: () => [...recordedHistoryLoads],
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
    finish?.(text);
  },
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

function Harness() {
  const [defaultModelId] = useState("text-only:model");
  const search = new URLSearchParams(window.location.search);
  const paginatedMode = search.has("paginated");
  const singleHistoryMode = search.has("history");

  const initialSingleHistory = useMemo<MediaHistoryItem[]>(() => {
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
  }, [singleHistoryMode]);

  const [paginatedHistory, setPaginatedHistory] = useState<MediaHistoryItem[]>(() => {
    if (!paginatedMode) return [];
    const now = Date.now();
    return Array.from({ length: 16 }, (_, index) =>
      makePaginatedItem(`hist-p${index + 1}`, `Loading tile ${index + 1}`, now - index * 1000),
    );
  });
  const [hasMore, setHasMore] = useState(paginatedMode);
  const [loadingMore, setLoadingMore] = useState(false);

  const history = paginatedMode ? paginatedHistory : initialSingleHistory;
  return (
    <ChatLocaleProvider locale="en">
      <div style={{ height: "100vh", width: "100vw", overflow: "hidden" }} className="bg-[var(--color-bg-canvas)] text-[var(--color-text-primary)]">
        <ComposerModeView
          models={models}
          defaultRewriteModelId={defaultModelId}
          history={history}
          historyTotal={paginatedMode ? 18 : undefined}
          historyHasMore={paginatedMode ? hasMore : false}
          historyLoadingMore={loadingMore}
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
          onDismissHistoryItem={paginatedMode ? (item) => {
            setPaginatedHistory((current) => current.filter((entry) => entry.id !== item.id));
          } : undefined}
          onLoadHistoryReference={async (item) => {
            recordedHistoryLoads.push(item.id);
            return new File([TINY_PNG_BYTES], `reference-${item.id}.png`, { type: "image/png" });
          }}
          supportedKinds={{ image: true, video: true }}
          priceLabels={{ image: "$0.008", video: "$0.05" }}
          onGenerate={async () => ({ id: "img_test", url: "data:image/png;base64,iVBORw0KGgo=" })}
          onRewritePrompt={(request, options) => {
            recordedRewrites.push({
              kind: request.kind,
              prompt: request.prompt,
              modelId: request.modelId,
              aspectRatio: request.aspectRatio,
              referenceCount: request.referenceCount,
              referenceNames: (request.references ?? []).map((file) => file.name),
              referenceTypes: (request.references ?? []).map((file) => file.type),
            });
            return new Promise<string>((resolve, reject) => {
              resolveRewrite = resolve;
              options.signal.addEventListener("abort", () => {
                resolveRewrite = null;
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
