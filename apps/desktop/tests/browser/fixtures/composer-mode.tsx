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

(window as unknown as Record<string, unknown>).__composerTest = {
  rewrites: () => recordedRewrites,
  historyLoads: () => [...recordedHistoryLoads],
  finishRewrite: (text: string) => {
    const finish = resolveRewrite;
    resolveRewrite = null;
    finish?.(text);
  },
};

function Harness() {
  const [defaultModelId] = useState("text-only:model");
  const history = useMemo<MediaHistoryItem[]>(() => {
    if (!new URLSearchParams(window.location.search).has("history")) return [];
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
  }, []);
  return (
    <ChatLocaleProvider locale="en">
      <div className="h-screen w-screen bg-[var(--color-bg-canvas)] text-[var(--color-text-primary)]">
        <ComposerModeView
          models={models}
          defaultRewriteModelId={defaultModelId}
          history={history}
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
