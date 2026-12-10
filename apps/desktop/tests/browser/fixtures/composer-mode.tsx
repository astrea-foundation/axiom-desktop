/** @jsxRuntime automatic */
import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { ChatLocaleProvider, ComposerModeView, type MediaGenerationResult, type MediaHistoryItem, type PromptRewriteRequest } from "@axiom/chat-ui";
import type { ProviderModel } from "@axiom/chat-core/types";
import "../../../src/renderer/src/index.css";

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

let deferredGenerate = false;
let pendingGenerate: { resolve: (value: MediaGenerationResult) => void; reject: (error: unknown) => void } | null = null;
const generateAbortCounts: boolean[] = [];
const cancelledHostIds: string[] = [];
let setHarnessHistory: ((updater: MediaHistoryItem[] | ((cur: MediaHistoryItem[]) => MediaHistoryItem[])) => void) | null = null;
let setHarnessMounted: ((mounted: boolean) => void) | null = null;
let setHarnessVisible: ((visible: boolean) => void) | null = null;
let setHarnessExtraModels: ((count: number) => void) | null = null;

(window as unknown as Record<string, unknown>).__composerTest = {
  rewrites: () => recordedRewrites,
  finishRewrite: (text: string) => {
    const finish = resolveRewrite;
    resolveRewrite = null;
    finish?.(text);
  },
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
  setHistory: (items: MediaHistoryItem[]) => setHarnessHistory?.(items),
  setMounted: (mounted: boolean) => setHarnessMounted?.(mounted),
  setVisible: (visible: boolean) => setHarnessVisible?.(visible),
  setExtraModels: (count: number) => setHarnessExtraModels?.(count),
};

function Harness() {
  const [defaultModelId] = useState("text-only:model");
  const [history, setHistory] = useState<MediaHistoryItem[]>([]);
  const [showView, setShowView] = useState(true);
  const [visible, setVisible] = useState(true);
  const [extraCount, setExtraCount] = useState(0);
  setHarnessHistory = setHistory;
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
      <div className="h-screen w-screen bg-[var(--color-bg-canvas)] text-[var(--color-text-primary)]">
        <ComposerModeView
          models={activeModels}
          defaultRewriteModelId={defaultModelId}
          history={history}
          visible={visible}
          supportedKinds={{ image: true, video: true }}
          priceLabels={{ image: "$0.008", video: "$0.05" }}
          onDismissHistoryItem={(entry) => {
            setHistory((cur) => cur.filter((item) => item.id !== entry.id));
          }}
          onCancelPendingItem={(entry) => {
            cancelledHostIds.push(entry.id);
            setHistory((cur) => cur.filter((item) => item.id !== entry.id));
          }}
          onGenerate={(request, options) => {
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
                      setHistory((cur) => [{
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
            setHistory((cur) => [{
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
