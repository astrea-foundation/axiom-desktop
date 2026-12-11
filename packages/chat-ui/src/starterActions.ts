import { Clapperboard, ImagePlus, Wand2, type LucideIcon } from "lucide-react";
import { CHAT_LANGUAGES, chatTranslator, type ChatLocale, type ChatMessageKey } from "./messages";

export type StarterActionId = "image" | "animate" | "edit" | "video";

export interface StarterAction {
  id: StarterActionId;
  label: ChatMessageKey;
  /** The text the model receives in front of what the user types. */
  prompt: ChatMessageKey;
  /** Composer placeholder while the pill is the whole draft. */
  hint: ChatMessageKey;
  /** Opens the file picker: the action works on the user's photo. */
  attach: boolean;
  icon: LucideIcon;
}

export const STARTER_ACTIONS: readonly StarterAction[] = [
  { id: "image", label: "welcome.startImage", prompt: "welcome.startImagePrompt", hint: "welcome.startImageHint", attach: false, icon: ImagePlus },
  { id: "animate", label: "welcome.startAnimate", prompt: "welcome.startAnimatePrompt", hint: "welcome.startAnimateHint", attach: true, icon: Clapperboard },
  { id: "edit", label: "welcome.startEdit", prompt: "welcome.startEditPrompt", hint: "welcome.startEditHint", attach: true, icon: Wand2 },
];

export const VIDEO_STARTER_ACTION: StarterAction = {
  id: "video", label: "composer.createVideo", prompt: "composer.createVideoPrompt", hint: "composer.createVideoHint", attach: false, icon: Clapperboard,
};

export const COMPOSER_MEDIA_ACTIONS: readonly StarterAction[] = [
  STARTER_ACTIONS[0]!, VIDEO_STARTER_ACTION, STARTER_ACTIONS[2]!,
];

// Every language's wording, so a message keeps its pill after the reader switches language.
// Longest first, so no prompt is cut short by another that it starts with.
const PROMPTS = [...STARTER_ACTIONS, VIDEO_STARTER_ACTION]
  .flatMap((action) => (Object.keys(CHAT_LANGUAGES) as ChatLocale[]).map((locale) => ({ action, prompt: chatTranslator(locale)(action.prompt) })))
  .sort((a, b) => b.prompt.length - a.prompt.length);

export interface StarterSplit {
  action: StarterAction;
  /** The exact prompt text at the start of the message. */
  prefix: string;
  /** What the user typed after it. */
  rest: string;
}

/**
 * The pill is only a view of the prompt text: a draft or message that starts with a
 * starter's prompt shows that prompt as a pill, and the model still receives the text.
 */
export function splitStarterAction(text: string): StarterSplit | null {
  for (const { action, prompt } of PROMPTS) {
    if (text.startsWith(prompt)) return { action, prefix: prompt, rest: text.slice(prompt.length) };
  }
  // A message sent with only a photo may have lost the prompt's trailing space.
  for (const { action, prompt } of PROMPTS) {
    if (text === prompt.trimEnd()) return { action, prefix: text, rest: "" };
  }
  return null;
}
