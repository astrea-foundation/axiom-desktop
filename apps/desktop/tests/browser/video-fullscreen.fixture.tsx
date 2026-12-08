import React, { useMemo, useState } from "react";
import { createRoot } from "react-dom/client";
import type { ToolActivity } from "@axiom/chat-core/viewTypes";
import { ChatHostProvider, type ChatHost } from "@axiom/chat-ui/ChatHost";
import { ToolCallCard } from "@axiom/chat-ui/ToolCallCard";
import { createDesktopChatHost } from "../../src/renderer/src/desktopHost";
import "../../src/renderer/src/index.css";

declare global {
  interface Window {
    __videoFullscreenTest?: {
      setWindowFullScreen: (value: boolean) => void;
      stats: () => { loads: number; releases: number; fullScreen: boolean };
    };
  }
}

const counters = { loads: 0, releases: 0 };

// Provide a minimal Desktop preload bridge so createDesktopChatHost exercises
// the exact Desktop production code path when window fullscreen state toggles.
(window as unknown as { axiomDesktop: unknown }).axiomDesktop = {
  agent: {
    loadGeneratedVideo: async () => {
      counters.loads += 1;
      return { videoUrl: "/fixture.mp4", width: 768, height: 768, frames: 120, fps: 24 };
    },
    releaseGeneratedVideo: () => {
      counters.releases += 1;
    },
  },
};

const clip: ToolActivity = {
  callId: "clip-fs",
  name: "generate_video",
  title: "generate_video",
  kind: "other",
  status: "completed",
  locations: [],
  content: [{ type: "video", mimeType: "video/mp4", assetId: "vid_fullscreen_test", width: 768, height: 768, frames: 120, fps: 24 }],
};

function FullscreenFixture() {
  const [fullScreen, setFullScreen] = useState(false);
  const host = useMemo<ChatHost>(() => createDesktopChatHost({
    isMac: true,
    fullScreen,
    trafficLightInsetClass: "pl-[76px]",
  }), [fullScreen]);

  window.__videoFullscreenTest = {
    setWindowFullScreen: setFullScreen,
    stats: () => ({ ...counters, fullScreen }),
  };

  return (
    <ChatHostProvider host={host}>
      <div id="scroller" className="h-screen overflow-y-auto px-6" style={{ overflowAnchor: "none" }}>
        <div className="mx-auto max-w-[760px]">
          <div className="h-[1200px]" aria-hidden="true" />
          <ToolCallCard tool={clip} threadId="thread" />
          <div className="h-[1200px]" aria-hidden="true" />
        </div>
      </div>
    </ChatHostProvider>
  );
}

createRoot(document.getElementById("root")!).render(<FullscreenFixture />);
