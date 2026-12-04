import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import type { ToolActivity } from "@axiom/chat-core/viewTypes";
import { ChatHostProvider } from "@axiom/chat-ui/ChatHost";
import { ToolCallCard } from "@axiom/chat-ui/ToolCallCard";
import "../../src/renderer/src/index.css";

const id = `img_${"a".repeat(32)}`;
const tool: ToolActivity = {
  callId: "image", name: "generate_image", title: "generate_image", kind: "other",
  status: "completed", locations: [], content: [
    { type: "text", text: `Image ID: ${id}` },
    { type: "image", mimeType: "image/png", assetId: "fixture", width: 768, height: 768 },
  ],
};

function Fixture() {
  const [submitted, setSubmitted] = useState("");
  return <main className="mx-auto max-w-lg p-3"><ChatHostProvider host={{
    videoCapabilities: { enabled: true, aspectRatios: location.search === "?v2" ? ["1:1", "16:9", "9:16"] : ["1:1"], priceMicrousd: 10_000 },
    generateVideo: async (_thread, _prompt, refs, opening, ratio) => {
      setSubmitted(JSON.stringify({ refs, opening, ratio }));
      return { callId: "clip" };
    },
  }}><ToolCallCard tool={tool} threadId="thread" /></ChatHostProvider><output>{submitted}</output></main>;
}
createRoot(document.getElementById("root")!).render(<Fixture />);
