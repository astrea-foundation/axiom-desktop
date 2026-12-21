import type { PromptAttachment } from "./viewTypes.js";

export const MAX_PROMPT_BYTES = 4 * 1024 * 1024;
export const MAX_ATTACHMENT_BYTES = 144 * 1024 * 1024;
export const MAX_FILE_BYTES = 10 * 1024 * 1024;
export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
export const MAX_ATTACHMENTS = 10;
const bytes = (text: string) => new TextEncoder().encode(text).length;
const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;

// Avoid re-scanning multi-megabyte base64 payloads across repeated validation
// hops (revise -> submit -> reserveDurable -> reserve). Entries validate exact
// string identity so any in-place mutation immediately re-runs full checks.
const validatedAttachments = new WeakMap<object, { kind: "image" | "file"; name: string; mimeType: string; data: string }>();

function isValidBase64(data: string): boolean {
  return data.length > 0 && data.length % 4 === 0 && BASE64_PATTERN.test(data);
}

export function promptBytes(text: string, attachments: readonly PromptAttachment[]): number {
  return bytes(text) + attachments.reduce((sum, file) => sum + (file.kind === "text" ? bytes(file.text) : file.kind === "file" ? file.file.data.length : file.image.data.length), 0);
}

/** Shared renderer/main/client validation; native validation is authoritative. */
export function validatePrompt(text: unknown, attachments: unknown, allowEmpty = false): asserts attachments is PromptAttachment[] {
  if (typeof text !== "string" || bytes(text) > MAX_PROMPT_BYTES) throw new Error("Prompt text must fit within 4 MiB of UTF-8.");
  if (!Array.isArray(attachments) || attachments.length > MAX_ATTACHMENTS) throw new Error("Attach at most 10 files per message.");
  if (!allowEmpty && !text.trim() && !attachments.length) throw new Error("Write a message or attach a file.");
  let combinedText = text;
  for (const file of attachments) {
    if (!file || typeof file !== "object" || typeof file.name !== "string" || !file.name || bytes(file.name) > 512 || /[\u0000-\u001f\u007f-\u009f]/u.test(file.name)) throw new Error("Invalid attachment name.");
    if (file.kind === "text") {
      throw new Error(`${file.name}: extracted text attachments are no longer supported. Attach the original file.`);
    } else if (file.kind === "file") {
      const content = file.file;
      const cached = validatedAttachments.get(file);
      if (!(cached && cached.kind === "file" && cached.name === file.name && content?.name === file.name
        && cached.mimeType === content.mimeType && cached.data === content.data)) {
        if (!content || content.name !== file.name || !FILE_MIME_TYPES.includes(content.mimeType)
          || typeof content.data !== "string" || !content.data.length || content.data.length > Math.ceil(MAX_FILE_BYTES / 3) * 4
          || !isValidBase64(content.data)) throw new Error(`${file.name}: invalid direct file upload.`);
        const rawSize = content.data.length / 4 * 3 - (content.data.endsWith("==") ? 2 : content.data.endsWith("=") ? 1 : 0);
        if (rawSize > MAX_FILE_BYTES) throw new Error(`${file.name}: file exceeds 10 MiB.`);
        validatedAttachments.set(file, { kind: "file", name: file.name, mimeType: content.mimeType, data: content.data });
      }
    } else if (file.kind === "image") {
      const image = file.image;
      const cached = validatedAttachments.get(file);
      if (!(cached && cached.kind === "image" && cached.name === file.name
        && image && cached.mimeType === image.mimeType && cached.data === image.data)) {
        if (!image || !["image/png", "image/jpeg", "image/webp", "image/gif"].includes(image.mimeType) || typeof image.data !== "string"
          || !image.data.length || image.data.length > Math.ceil(MAX_IMAGE_BYTES / 3) * 4
          || !isValidBase64(image.data)) throw new Error(`${file.name}: use a PNG, JPEG, WebP, or GIF image up to 20 MiB.`);
        const rawSize = image.data.length / 4 * 3 - (image.data.endsWith("==") ? 2 : image.data.endsWith("=") ? 1 : 0);
        if (rawSize > MAX_IMAGE_BYTES) throw new Error(`${file.name}: image exceeds 20 MiB.`);
        validatedAttachments.set(file, { kind: "image", name: file.name, mimeType: image.mimeType, data: image.data });
      }
      combinedText += `\n[Attached image ${JSON.stringify(file.name)}]`;
    } else throw new Error("Unsupported attachment type.");
  }
  if (bytes(combinedText) > MAX_PROMPT_BYTES) throw new Error("The message and attachment names together must fit within 4 MiB.");
  if (promptBytes(text, attachments) > MAX_ATTACHMENT_BYTES) throw new Error("The message and encoded files together must fit within 144 MiB.");
}

export type { PromptAttachment } from "./viewTypes.js";

const FILE_MIME_TYPES = [
  "text/plain", "text/markdown", "text/csv", "text/html", "application/json", "application/xml", "application/pdf",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
];
