/** @jsxRuntime automatic */
import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { ChatLocaleProvider, ComposerModeView, FreeLimitNotice, type PromptRewriteRequest } from "@axiom/chat-ui";
import type { FreeTierLimitInfo } from "@axiom/chat-core/replyErrors";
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
}> = [];

(window as unknown as Record<string, unknown>).__composerTest = {
  rewrites: () => recordedRewrites,
  finishRewrite: (text: string) => {
    const finish = resolveRewrite;
    resolveRewrite = null;
    finish?.(text);
  },
  setNextGenerateError: (message: string | null) => { nextGenerateError = message; },
  plansOpenedCount: () => plansOpened,
};

function Harness() {
  const [defaultModelId] = useState("text-only:model");
  const [limit, setLimit] = useState<FreeTierLimitInfo | null>(null);
  return (
    <ChatLocaleProvider locale="en" onChange={() => {}}>
      <div className="h-screen w-screen bg-[var(--color-bg-canvas)] text-[var(--color-text-primary)]">
        <ComposerModeView
          models={models}
          defaultRewriteModelId={defaultModelId}
          supportedKinds={{ image: true, video: true }}
          priceLabels={{ image: "$0.008", video: "$0.05" }}
          limitNotice={limit ? (
            <FreeLimitNotice
              limit={limit}
              variant="banner"
              onSeePlans={() => { plansOpened += 1; }}
              onDismiss={() => setLimit(null)}
            />
          ) : undefined}
          onLimitHit={setLimit}
          onGenerate={async () => {
            if (nextGenerateError) {
              const message = nextGenerateError;
              nextGenerateError = null;
              throw new Error(message);
            }
            return { id: "img_test", url: "data:image/png;base64,iVBORw0KGgo=" };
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
