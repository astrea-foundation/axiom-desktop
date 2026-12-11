import { toText } from "hast-util-to-text";
import bash from "highlight.js/lib/languages/bash";
import css from "highlight.js/lib/languages/css";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import sql from "highlight.js/lib/languages/sql";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import { createLowlight } from "lowlight";
import { visit } from "unist-util-visit";

const LANGUAGES = { python, javascript, typescript, bash, json, sql, rust, xml, css, yaml };
const SUBSET = Object.keys(LANGUAGES);
const PLAIN_TEXT = new Set(["text", "txt", "plaintext", "log", "output"]);

let instance: ReturnType<typeof createLowlight> | undefined;
function getLowlight(): ReturnType<typeof createLowlight> {
  return (instance ??= createLowlight(LANGUAGES));
}

type CodeNode = {
  type: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: unknown[];
  value?: string;
};

function detectLanguage(classes: unknown[]): string | false | undefined {
  let name: string | undefined;
  for (const item of classes) {
    const value = String(item);
    if (value === "no-highlight" || value === "nohighlight") return false;
    if (!name && value.startsWith("lang-")) name = value.slice(5);
    if (!name && value.startsWith("language-")) name = value.slice(9);
  }
  return name;
}

export function rehypeCodeHighlight() {
  const lowlight = getLowlight();
  return (tree: unknown) => {
    // Bound repeated highlighting work during streaming. Oversized blocks stay
    // readable and selectable in full; only their token colours are omitted.
    let remaining = 100_000;
    visit(tree as Parameters<typeof visit>[0], "element", (rawNode, _index, rawParent) => {
      const node = rawNode as CodeNode;
      const parent = rawParent as CodeNode | undefined;
      if (node.tagName !== "code" || parent?.type !== "element" || parent.tagName !== "pre") return;
      const properties = (node.properties ??= {});
      const classes = Array.isArray(properties.className) ? properties.className : [];
      const lang = detectLanguage(classes);
      if (lang === false || (lang && PLAIN_TEXT.has(lang))) return;
      const text = toText(node as Parameters<typeof toText>[0], { whitespace: "pre" });
      if (text.length > Math.min(remaining, lang ? 50_000 : 10_000)) {
        properties.className = [...classes, "no-highlight"];
        return;
      }
      remaining -= text.length;
      const classList = [...classes];
      if (!classList.includes("hljs")) classList.unshift("hljs");
      properties.className = classList;
      let result: ReturnType<typeof lowlight.highlight>;
      try {
        result = lang
          ? lowlight.highlight(lang, text, { prefix: "hljs-" })
          : lowlight.highlightAuto(text, { prefix: "hljs-", subset: SUBSET });
      } catch (error) {
        if (lang && error instanceof Error && /Unknown language/.test(error.message)) return;
        throw error;
      }
      if (!lang && result.data?.language) {
        classList.push(`language-${result.data.language}`);
      }
      if (result.children.length > 0) {
        node.children = result.children;
      }
    });
  };
}
