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
const park = `img_${"7".repeat(32)}`, dog = `img_${"4".repeat(32)}`;
const video: ToolActivity = {
  callId: "clip", name: "generate_video", title: "generate_video", kind: "other", status: "completed", locations: [],
  input: {
    prompt: "A sunny green park. <Picture 1> runs across the lawn toward <Picture 2> while birds sing.",
    reference_image_ids: [park, dog], opening_reference_id: park, aspect_ratio: "16:9", duration_seconds: 5,
  },
  content: [{ type: "video", mimeType: "video/mp4", assetId: "clip", width: 1024, height: 576, frames: 124, fps: 24 },
    { type: "text", text: JSON.stringify({ video_id: "vid_clip", source_image_ids: [park, dog] }) }],
};
// A call still waiting for a GPU has its request but no clip yet.
const queued: ToolActivity = {
  ...video, callId: "queued", status: "in_progress", content: [],
  input: { prompt: "Pan across <Picture 1>.", reference_image_ids: [park], duration_seconds: 5 },
  videoProgress: { stage: "queued", percent: 0, queue: { position: 2, estimatedWaitSeconds: 18 } },
};
const swatch = (color: string, label: string) => {
  const canvas = document.createElement("canvas");
  canvas.width = 320; canvas.height = 200;
  const context = canvas.getContext("2d")!;
  context.fillStyle = color; context.fillRect(0, 0, 320, 200);
  context.fillStyle = "white"; context.font = "28px sans-serif"; context.fillText(label, 24, 110);
  return canvas.toDataURL("image/png").split(",")[1]!;
};
const references: Record<string, { name: string; color: string }> = {
  [park]: { name: "park.png", color: "#15803d" }, [dog]: { name: "dog.png", color: "#b45309" },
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
  loadGeneratedVideo: async () => ({ videoUrl: "/fixture.mp4", width: 1024, height: 576, frames: 124, fps: 24 }),
  resolveImage: async (_threadId: string, imageId: string) => {
    const reference = references[imageId];
    if (!reference) throw new Error("missing image");
    return { imageId, origin: "uploaded" as const, name: reference.name, mimeType: "image/png", data: swatch(reference.color, reference.name) };
  },
} satisfies ChatHost & Record<string, unknown>;

function Fixture() {
  const [draft, setDraft] = useState("");
  const [submitted, setSubmitted] = useState("");
  return <ChatHostProvider host={host}><main className="mx-auto max-w-lg p-3">
    <ToolCallCard tool={image} threadId="thread" />
    <ToolCallCard tool={video} threadId="thread" />
    <ToolCallCard tool={queued} threadId="thread" />
    <ChatComposer value={draft} onChange={setDraft} onSubmit={() => setSubmitted(draft)}
      models={[model]} selectedModelId={model.id} modelStatusLabel="" onModelChange={() => {}}
      reasoningEffort="provider_default" onReasoningEffortChange={() => {}} />
    <output>{submitted}</output>
  </main></ChatHostProvider>;
}
createRoot(document.getElementById("root")!).render(<Fixture />);
