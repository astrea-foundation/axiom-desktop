import type { ChatHost } from "@axiom/chat-ui";
import { desktopCreditUsage } from "./creditUsageHost";

// Keep host callbacks stable across window chrome changes (especially fullscreen
// transitions, which otherwise tear down active media loaders and unmount <video>).
export const DESKTOP_HOST_ACTIONS: Omit<ChatHost, "chrome"> = {
  getAttachments: async (thread, item) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.getAttachments(thread, item);
  },
  regenerateImage: async (thread, call) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.regenerateImage(thread, call);
  },
  resolveImage: async (thread, image) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.resolveImage(thread, image);
  },
  loadGeneratedImage: async (id) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.loadGeneratedImage(id);
  },
  releaseGeneratedImage: (id) => window.axiomDesktop?.agent.releaseGeneratedImage(id),
  loadGeneratedVideo: async (id) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.loadGeneratedVideo(id);
  },
  releaseGeneratedVideo: (id) => window.axiomDesktop?.agent.releaseGeneratedVideo(id),
  usageSummary: async (account, request) => {
    const api = window.axiomDesktop?.agent;
    if (!api) throw new Error("Desktop is unavailable");
    return api.usageSummary(account, request);
  },
  creditUsageSummary: (account, request) => desktopCreditUsage(window.axiomDesktop?.agent, account, request),
  resolvePermission: async (id, outcome) => window.axiomDesktop?.agent.resolvePermission(id, outcome),
  resolveElicitation: async (id, outcome) => window.axiomDesktop?.agent.resolveElicitation(id, outcome),
};

export function createDesktopChatHost(chrome: NonNullable<ChatHost["chrome"]>): ChatHost {
  return { ...DESKTOP_HOST_ACTIONS, chrome };
}
