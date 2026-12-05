import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import type { ProviderModel } from "@axiom/chat-core/types";
import type { ToolActivity } from "@axiom/chat-core/viewTypes";
import { ChatComposer } from "@axiom/chat-ui/ChatComposer";
import { ChatHostProvider, type ChatHost } from "@axiom/chat-ui/ChatHost";
import { ToolCallCard } from "@axiom/chat-ui/ToolCallCard";
import "../../src/renderer/src/index.css";

const model: ProviderModel = {
  id: "fixture", label: "Chat", shortLabel: "Chat", model: "fixture", providerId: "fixture", providerLabel: "Fixture",
  supportedReasoningEfforts: [], inputPriceMicrousdPerMillionTokens: null, outputPriceMicrousdPerMillionTokens: null,
};
const image: ToolActivity = {
  callId: "image", name: "generate_image", title: "generate_image", kind: "other", status: "completed", locations: [],
  content: [
    { type: "text", text: `Image ID: img_${"a".repeat(32)}` },
    { type: "image", mimeType: "image/png", assetId: "image", width: 768, height: 768 },
  ],
};
const video: ToolActivity = {
  callId: "clip", name: "generate_video", title: "generate_video", kind: "other", status: "completed", locations: [],
  content: [{ type: "video", mimeType: "video/mp4", assetId: "clip", width: 768, height: 768 }],
};
// Older hosts can still supply the former actions to the shared UI.
const host = {
  videoCapabilities: { enabled: true },
  generateVideo: async () => { throw new Error("Unexpected direct video generation"); },
  regenerateVideo: async () => { throw new Error("Unexpected direct video regeneration"); },
  regenerateImage: async () => ({ callId: "new-image" }),
  loadGeneratedImage: async () => ({
    imageUrl: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=",
    width: 768, height: 768,
  }),
  loadGeneratedVideo: async () => ({ videoUrl: "/fixture.mp4", width: 768, height: 768, frames: 120, fps: 24 }),
} satisfies ChatHost & Record<string, unknown>;

function Fixture() {
  const [draft, setDraft] = useState("");
  const [submitted, setSubmitted] = useState("");
  return <ChatHostProvider host={host}><main className="mx-auto max-w-lg p-3">
    <ToolCallCard tool={image} threadId="thread" />
    <ToolCallCard tool={video} threadId="thread" />
    <ChatComposer value={draft} onChange={setDraft} onSubmit={() => setSubmitted(draft)}
      models={[model]} selectedModelId={model.id} modelStatusLabel="" onModelChange={() => {}}
      reasoningEffort="provider_default" onReasoningEffortChange={() => {}} />
    <output>{submitted}</output>
  </main></ChatHostProvider>;
}
createRoot(document.getElementById("root")!).render(<Fixture />);
