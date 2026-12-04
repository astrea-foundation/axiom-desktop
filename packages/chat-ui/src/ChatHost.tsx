/** @jsxRuntime automatic */
import { createContext, useContext, type ReactNode } from 'react';
import type { PromptAttachment, PermissionOutcome, ElicitationOutcome, UsageSummary, UsageSummaryRequest } from '@axiom/chat-core/viewTypes';
import type { CreditUsageSummary } from '@axiom/chat-core/creditUsage';
import type { VideoAspectRatio } from '@axiom/chat-core/videoAspectRatios';

export interface ConversationImage {
  imageId: string;
  origin: string;
  name: string;
  mimeType: string;
  data: string;
}

export interface ChatHost {
  chrome?: { isMac: boolean; fullScreen: boolean; trafficLightInsetClass: string };
  videoCapabilities?: { enabled: boolean; aspectRatios?: readonly VideoAspectRatio[]; priceMicrousd?: number | null };
  getAttachments?(threadId: string, userItemId: string): Promise<{ attachments: PromptAttachment[] }>;
  regenerateImage?(threadId: string, callId: string): Promise<{ callId: string }>;
  /** Resolve a conversation-local `img_…` ID to the exact image that image tools receive. */
  resolveImage?(threadId: string, imageId: string): Promise<ConversationImage>;
  loadGeneratedImage?(assetId: string): Promise<{ imageUrl: string; width: number; height: number }>;
  releaseGeneratedImage?(assetId: string): void;
  generateVideo?(threadId: string, prompt: string, referenceImageIds: string[], openingReferenceId?: string, aspectRatio?: VideoAspectRatio): Promise<{ callId: string }>;
  regenerateVideo?(threadId: string, callId: string): Promise<{ callId: string }>;
  loadGeneratedVideo?(assetId: string): Promise<{ videoUrl: string; width: number; height: number; frames: number; fps: number }>;
  releaseGeneratedVideo?(assetId: string): void;
  usageSummary?(accountId: string, request: Pick<UsageSummaryRequest, 'period' | 'timezone'>): Promise<{ summary: UsageSummary }>;
  creditUsageSummary?(accountId: string, request: Pick<UsageSummaryRequest, 'period' | 'timezone'>): Promise<CreditUsageSummary | null>;
  resolvePermission?(interactionId: string, outcome: PermissionOutcome): Promise<unknown>;
  resolveElicitation?(interactionId: string, outcome: ElicitationOutcome): Promise<unknown>;
}
const Context = createContext<ChatHost>({});
export function ChatHostProvider({ host, children }: { host: ChatHost; children: ReactNode }) {
  return <Context.Provider value={host}>{children}</Context.Provider>;
}
export function useChatHost(): ChatHost { return useContext(Context); }
