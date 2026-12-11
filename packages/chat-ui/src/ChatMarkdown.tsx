/** @jsxRuntime automatic */
import { memo, useEffect, useMemo, useState, type ComponentProps, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { useChatLocale } from "./ChatLocale";
import { remarkCurrencyMath } from "./currencyMath";
import { CopyButton } from "./CopyButton";

type HastNode = { type: string; value?: string; tagName?: string; properties?: Record<string, unknown>; children?: HastNode[] };
type MarkdownPlugins = ComponentProps<typeof ReactMarkdown>;
type RehypePluginList = NonNullable<MarkdownPlugins["rehypePlugins"]>;
type RehypePluginEntry = RehypePluginList[number];

function hastText(node: HastNode | undefined): string {
  if (!node) return "";
  if (node.type === "text") return node.value ?? "";
  return node.children?.map(hastText).join("") ?? "";
}

function codeLanguage(pre: HastNode | undefined): string | null {
  const code = pre?.children?.find((child) => child.type === "element" && child.tagName === "code");
  const classes = code?.properties?.className;
  if (!Array.isArray(classes)) return null;
  for (const value of classes) {
    const match = typeof value === "string" ? /^(?:language|lang)-(.+)$/.exec(value) : null;
    if (match?.[1]) return match[1];
  }
  return null;
}

function CodeBlockPre({ children, node }: { children: ReactNode; node?: HastNode }) {
  const { t } = useChatLocale();
  const language = codeLanguage(node);
  return (
    <div className="code-block">
      <div className="code-block__header">
        <span className="code-block__language">{language ?? t("markdown.code")}</span>
        <CopyButton text={() => hastText(node).replace(/\n$/, "")}
          label={t("markdown.copyCode")} showLabel size={12} className="code-block__copy" />
      </div>
      <pre>{children}</pre>
    </div>
  );
}

// Keep component identities stable: chat interaction/streaming can rerender
// Markdown between pointer-down and click, and must not replace the link DOM.
const markdownComponents: Components = {
  // Fenced code gets a header with its language and a copy button. The copied
  // text is the raw source (highlighting spans flattened), read at click time.
  pre: ({ children, node }) => <CodeBlockPre node={node as HastNode | undefined}>{children}</CodeBlockPre>,
  ol: ({ start = 1, children, node }) => {
    const count = node?.children.filter((child) => child.type === "element" && child.tagName === "li").length ?? 1;
    const digits = Math.max(String(start).length, String(start + count - 1).length);
    return <ol start={start} style={{ paddingInlineStart: `max(1.5em, ${digits + 2}ch)` }}>{children}</ol>;
  },
  table: ({ children }) => <div className="markdown-table-scroll"><table>{children}</table></div>,
  // Electron blocks in-app navigation. New-window links go through main's
  // HTTP(S)-only handler and open in the default browser.
  a: ({ href, title, children }) => (
    <a href={href} title={title} target="_blank" rel="noopener noreferrer">{children}</a>
  ),
};

const KATEX_OPTIONS = {
  // Model output is untrusted. Never allow TeX to inject HTML, open
  // URLs, fetch images, or expand unbounded macros/dimensions.
  trust: false,
  strict: "ignore",
  maxExpand: 1_000,
  maxSize: 20,
  output: "htmlAndMathml",
} as const;

let cachedKatexEntry: RehypePluginEntry | undefined;
let katexLoader: Promise<RehypePluginEntry> | undefined;
let cachedHighlightEntry: RehypePluginEntry | undefined;
let highlightLoader: Promise<RehypePluginEntry> | undefined;

function loadKatexPlugin(): Promise<RehypePluginEntry> {
  if (cachedKatexEntry) return Promise.resolve(cachedKatexEntry);
  return (katexLoader ??= Promise.all([
    import("rehype-katex"),
    typeof document !== "undefined" ? import("katex/dist/katex.min.css").catch(() => {}) : Promise.resolve(),
  ]).then(([mod]) => {
    cachedKatexEntry = [mod.default, KATEX_OPTIONS];
    return cachedKatexEntry;
  }).catch((error) => {
    katexLoader = undefined;
    throw error;
  }));
}

function loadHighlightPlugin(): Promise<RehypePluginEntry> {
  if (cachedHighlightEntry) return Promise.resolve(cachedHighlightEntry);
  return (highlightLoader ??= import("./codeHighlight").then((mod) => {
    cachedHighlightEntry = mod.rehypeCodeHighlight as unknown as RehypePluginEntry;
    return cachedHighlightEntry;
  }).catch((error) => {
    highlightLoader = undefined;
    throw error;
  }));
}

/** Eagerly loads lazy math and syntax-highlighting plugins (useful in synchronous SSR tests). */
export async function preloadMarkdownPlugins(): Promise<void> {
  await Promise.all([loadKatexPlugin(), loadHighlightPlugin()]);
}

const MATH_FENCE_RE = /(?:^|\n)[ \t]*(?:```+|~~~+)[ \t]*math\b/i;
const CODE_FENCE_RE = /(?:^|\n)[ \t]*(?:```|~~~)/;

export function hasMathSyntax(text: string): boolean {
  return text.includes("$") || MATH_FENCE_RE.test(text);
}

export function hasCodeFence(text: string): boolean {
  return CODE_FENCE_RE.test(text);
}

const REMARK_PLUGINS: NonNullable<MarkdownPlugins["remarkPlugins"]> = [remarkGfm, remarkCurrencyMath];
const EMPTY_REHYPE_PLUGINS: RehypePluginList = [];

export const ChatMarkdown = memo(function ChatMarkdown({ text }: { text: string }) {
  const needsMath = hasMathSyntax(text);
  const needsCode = hasCodeFence(text);
  const [katexReady, setKatexReady] = useState(() => Boolean(cachedKatexEntry));
  const [highlightReady, setHighlightReady] = useState(() => Boolean(cachedHighlightEntry));

  useEffect(() => {
    if (!needsMath || cachedKatexEntry) return;
    let active = true;
    void loadKatexPlugin().then(() => { if (active) setKatexReady(true); }, () => {});
    return () => { active = false; };
  }, [needsMath]);

  useEffect(() => {
    if (!needsCode || cachedHighlightEntry) return;
    let active = true;
    void loadHighlightPlugin().then(() => { if (active) setHighlightReady(true); }, () => {});
    return () => { active = false; };
  }, [needsCode]);

  const rehypePlugins = useMemo<RehypePluginList>(() => {
    const plugins: RehypePluginList = [];
    if (needsMath && katexReady && cachedKatexEntry) plugins.push(cachedKatexEntry);
    if (needsCode && highlightReady && cachedHighlightEntry) plugins.push(cachedHighlightEntry);
    return plugins.length > 0 ? plugins : EMPTY_REHYPE_PLUGINS;
  }, [needsMath, needsCode, katexReady, highlightReady]);

  return (
    <div className="markdown-prose">
      <ReactMarkdown
        components={markdownComponents}
        remarkPlugins={REMARK_PLUGINS}
        rehypePlugins={rehypePlugins}
      >{text}</ReactMarkdown>
    </div>
  );
});
