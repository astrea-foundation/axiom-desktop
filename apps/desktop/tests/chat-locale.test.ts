import assert from "node:assert/strict";
import test from "node:test";
import { CHAT_LANGUAGES, chatMessages, type ChatLocale } from "@axiom/chat-ui/messages";

function placeholders(text: string): string[] {
  return [...text.matchAll(/\{(\w+)\}/g)].map((match) => match[1]!).sort();
}

test("all chat UI messages provide non-empty translations with matching placeholders for every supported language", () => {
  const locales = Object.keys(CHAT_LANGUAGES) as ChatLocale[];
  const entries = Object.entries(chatMessages);
  assert.ok(entries.length > 0);
  for (const [key, entry] of entries) {
    const expectedPlaceholders = placeholders(entry.en);
    for (const locale of locales) {
      const value = entry[locale];
      assert.equal(typeof value, "string", `${key} missing translation for ${locale}`);
      assert.ok(value && value.trim().length > 0, `${key} has empty translation for ${locale}`);
      assert.deepEqual(
        placeholders(value),
        expectedPlaceholders,
        `${key} (${locale}) placeholders mismatch en`,
      );
    }
  }
});
