/** @jsxRuntime automatic */
import {
  ArrowLeft,
  Check,
  ChevronDown,
  ChevronRight,
  Clapperboard,
  CornerUpLeft,
  Download,
  EllipsisVertical,
  ImageIcon,
  ImagePlus,
  LoaderCircle,
  Lock,
  Play,
  Plus,
  Search,
  Sparkles,
  Trash2,
  TriangleAlert,
  Undo2,
  WandSparkles,
  X,
} from "lucide-react";
import {
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import { MAX_IMAGE_BYTES } from "@axiom/chat-core/attachmentValidation";
import { parseFreeTierLimitError, type FreeTierLimitInfo } from "@axiom/chat-core/replyErrors";
import { useChatLocale } from "./ChatLocale";
import { usdFromMicrousd } from "./currency";
import { ImagePreviewDialog } from "./ImagePreviewDialog";
import { generatedMediaFilename, uploadedImageFilename } from "./mediaFilename";
import type { ChatMessageKey } from "./messages";
import { ModelBrandIcon } from "./ModelBrandIcon";
import { compareModelPreference, defaultModelRank } from "./modelPreferences";
import { ComposerPendingStatus } from "./ComposerPendingStatus";
import type { MediaGenerationProgress } from "./queueWait";
import type { ProviderModel } from "./types";
import { COARSE_POINTER_QUERY, useMediaQuery } from "./useMediaQuery";

import {
  COMPOSER_AUTO_ASPECT_RATIO,
  COMPOSER_AUTO_FALLBACK_ASPECT_RATIO,
  COMPOSER_IMAGE_ASPECT_RATIOS,
  COMPOSER_VIDEO_ASPECT_RATIOS,
  ratioParts,
  ratioShape,
  resolveAutoAspectRatio,
  resolveDraftAspectRatio,
  type ReferenceDimensions,
} from "./composerAspectRatio";
import {
  DEFAULT_COMPOSER_IMAGE_QUALITY,
  estimateImageMicrousd,
  IMAGE_QUALITY_CONFIG,
  resolveComposerImageQuality,
  type ImageQuality,
} from "./composerQuality";

export {
  COMPOSER_AUTO_ASPECT_RATIO,
  COMPOSER_AUTO_FALLBACK_ASPECT_RATIO,
  COMPOSER_IMAGE_ASPECT_RATIOS,
  COMPOSER_VIDEO_ASPECT_RATIOS,
  DEFAULT_COMPOSER_IMAGE_QUALITY,
  estimateImageMicrousd,
  IMAGE_QUALITY_CONFIG,
  resolveAutoAspectRatio,
  resolveComposerImageQuality,
  resolveDraftAspectRatio,
  type ImageQuality,
  type ReferenceDimensions,
};

export type MediaKind = "image" | "video";

/** Image references are optional; video needs one or two. */
const REFERENCE_LIMITS: Record<MediaKind, { min: number; max: number }> = {
  image: { min: 0, max: 5 },
  video: { min: 1, max: 2 },
};
/** Generation references are PNG or JPEG, like chat image uploads. */
const REFERENCE_TYPES = ["image/png", "image/jpeg"];
const REFERENCE_EXTENSIONS = new Map<string, "image/png" | "image/jpeg">([
  ["png", "image/png"],
  ["jpg", "image/jpeg"],
  ["jpeg", "image/jpeg"],
]);

function inferReferenceType(file: File): "image/png" | "image/jpeg" | null {
  const rawType = file.type.toLowerCase();
  const inferred: "image/png" | "image/jpeg" | undefined =
    rawType === "image/png" ? "image/png"
      : rawType === "image/jpeg" || rawType === "image/jpg" ? "image/jpeg"
      : rawType === "" ? REFERENCE_EXTENSIONS.get(file.name.toLowerCase().split(".").at(-1) ?? "")
      : undefined;
  return inferred ?? null;
}

/**
 * Eagerly copy an attached File's bytes into memory at selection/drop/paste time so
 * later Rewrite or Generate calls cannot fail with NotReadableError if the browser/OS
 * revokes temporary picker permissions or the underlying file changes on disk.
 */
async function snapshotReferenceFile(
  file: File,
  inferred: "image/png" | "image/jpeg",
): Promise<{ ok: true; file: File } | { ok: false; reason: "tooLarge" | "unreadable" }> {
  if (file.size > MAX_IMAGE_BYTES) return { ok: false, reason: "tooLarge" };
  let buffer: ArrayBuffer;
  try {
    buffer = await file.arrayBuffer();
  } catch {
    return { ok: false, reason: "unreadable" };
  }
  if (buffer.byteLength === 0) return { ok: false, reason: "unreadable" };
  if (buffer.byteLength > MAX_IMAGE_BYTES) return { ok: false, reason: "tooLarge" };
  const fallbackName = inferred === "image/jpeg" ? "pasted-image.jpg" : "pasted-image.png";
  return {
    ok: true,
    file: new File([buffer], file.name || fallbackName, { type: inferred, lastModified: file.lastModified }),
  };
}

function clipboardFiles(data: DataTransfer | null): File[] {
  if (!data) return [];
  if (data.files && data.files.length > 0) return Array.from(data.files);
  const files: File[] = [];
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== "file") continue;
    const file = item.getAsFile();
    if (file) files.push(file);
  }
  return files;
}

export interface MediaGenerationRequest {
  kind: MediaKind;
  prompt: string;
  aspectRatio: string;
  /** In order: the prompt can refer to them as reference 1, 2, … */
  references: File[];
  imageQuality?: ImageQuality;
  videoDurationSeconds?: number;
}

export type { MediaGenerationProgress } from "./queueWait";

export interface MediaGenerationOptions {
  signal?: AbortSignal;
  onProgress?: (progress: MediaGenerationProgress) => void;
}

export interface MediaGenerationResult {
  /** Host-assigned persistent ID, when the host stores generated media in history. */
  id?: string;
  url: string;
  posterUrl?: string;
}

export interface MediaHistoryItem {
  providerId?: string;
  id: string;
  kind: MediaKind;
  prompt: string;
  aspectRatio: string;
  status: "pending" | "loading" | "ready" | "failed";
  url?: string;
  posterUrl?: string;
  progress?: MediaGenerationProgress;
  error?: string;
  createdAt: number;
}

export interface PromptRewriteRequest {
  kind: MediaKind;
  prompt: string;
  /** Exact catalog offering that rewrites the prompt. */
  modelId: string;
  aspectRatio: string;
  referenceCount: number;
  /** Attached reference images in order (1, 2, …) so vision-capable rewrite models can inspect them. */
  references?: File[];
}

export interface PromptRewriteOptions {
  signal: AbortSignal;
  /** Streams the rewrite so far into the prompt field. */
  onText: (text: string) => void;
}

export interface ComposerModeViewProps {
  /** Chat models that can rewrite a prompt. */
  models: ProviderModel[];
  /** Defaults to the preferred model: NEAR's abliterated DeepSeek when the catalog has it. */
  defaultRewriteModelId?: string;
  /** Earlier generations the host keeps; this session's generations are listed above them. */
  history?: MediaHistoryItem[];
  /** Total persisted history count across pages, if known. */
  historyTotal?: number;
  /** True while the host is loading the initial history page. */
  historyLoading?: boolean;
  /** True when additional history pages can be loaded. */
  historyHasMore?: boolean;
  /** True while an additional history page is being loaded. */
  historyLoadingMore?: boolean;
  /** Called to load the next page of history items. */
  onLoadMoreHistory?: () => void;
  /** Called when a persisted `"loading"` tile enters or approaches the viewport. */
  onEnsureHistoryItem?: (itemId: string) => void;
  /** Called when the user dismisses a persisted history item. */
  onDismissHistoryItem?: (item: MediaHistoryItem) => void | Promise<void>;
  /** Called when the user confirms deleting all Composer history items. */
  onClearHistory?: () => void | Promise<void>;
  /** Resolves verified reference image bytes for a history item without fetching blob URLs. */
  onLoadHistoryReference?: (item: MediaHistoryItem) => Promise<File | Blob | null>;
  /** Resolves full-resolution media bytes (image or video) for downloading a history item. */
  onLoadHistoryMedia?: (item: MediaHistoryItem) => Promise<File | Blob | null>;
  /** Absent until the host connects prompt rewriting; the wand is then disabled. */
  onRewritePrompt?: (request: PromptRewriteRequest, options: PromptRewriteOptions) => Promise<string>;
  /** Absent until the host connects generation; Generate is then disabled. */
  onGenerate?: (request: MediaGenerationRequest, options?: MediaGenerationOptions) => Promise<MediaGenerationResult>;
  /** Per-kind capability flags; false disables Generate on that tab with an honest notice. */
  supportedKinds?: Partial<Record<MediaKind, boolean>>;
  /** Exact price text from the host's pricing, such as "$0.50". Omitted when unknown. */
  priceLabels?: Partial<Record<MediaKind, string>>;
  aspectRatios?: Partial<Record<MediaKind, readonly string[]>>;
  imageQualityModes?: boolean;
  imageUltraEnabled?: boolean;
  imageMicrousdPerMegapixelStep?: number;
  videoDurationsSeconds?: readonly number[];
  videoPriceMicrousdPerSecond?: number;
  onKindChange?: (kind: MediaKind) => void;
  /** Whether Composer Mode is currently visible; hiding closes portalled menus and pauses playing media. */
  visible?: boolean;
  /** True when the host manages pending/failed generation items in history. */
  hostManagesPending?: boolean;
  /** Called when the user cancels a host-managed pending item in history. */
  onCancelPendingItem?: (item: MediaHistoryItem) => void;
  /** Optional non-blocking quota/plan notice displayed at the top of Composer mode. */
  limitNotice?: ReactNode;
  /** Called when generation fails due to a free-tier daily or concurrency quota. */
  onLimitHit?: (limit: FreeTierLimitInfo) => void;
  /** True when the signed-in account is on the free trial (no active plan or paid credits). */
  freeTier?: boolean;
}

interface Reference {
  id: string;
  file: File;
  url: string;
  dimensions: ReferenceDimensions | null;
}

interface Draft {
  prompt: string;
  references: Reference[];
  aspectRatio: string;
  imageQuality: ImageQuality;
  videoDurationSeconds: number;
  /** The prompt before the last rewrite, until the user edits the rewrite. */
  beforeRewrite: string | null;
  notice: ChatMessageKey | null;
}

const KIND_ICON = { image: ImageIcon, video: Clapperboard } as const;

let nextLocalId = 0;
const localId = () => (typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `cm-${Date.now()}-${++nextLocalId}`);

async function readImageDimensions(file: File): Promise<ReferenceDimensions | null> {
  if (typeof createImageBitmap === "function") {
    try {
      const bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
      try {
        if (bitmap.width > 0 && bitmap.height > 0) {
          return { width: bitmap.width, height: bitmap.height };
        }
      } finally {
        bitmap.close();
      }
    } catch {
      // Fall through to HTMLImageElement decoding when available.
    }
  }
  if (typeof Image === "function" && typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
    const url = URL.createObjectURL(file);
    try {
      const dims = await new Promise<ReferenceDimensions | null>((resolve) => {
        const img = new Image();
        img.onload = () => {
          resolve(img.naturalWidth > 0 && img.naturalHeight > 0
            ? { width: img.naturalWidth, height: img.naturalHeight }
            : null);
        };
        img.onerror = () => resolve(null);
        img.src = url;
      });
      return dims;
    } finally {
      URL.revokeObjectURL(url);
    }
  }
  return null;
}

function formatMediaPrice(microusd: number): string {
  const digits = microusd < 10_000 ? 4 : microusd % 10_000 === 0 ? 2 : 3;
  return usdFromMicrousd(microusd, digits);
}

function RatioGlyph({ ratio, size = 14 }: { ratio: string; size?: number }) {
  const [width, height] = ratioParts(ratio);
  const scale = size / Math.max(width, height);
  return (
    <span className="cm-ratio-glyph-box" style={{ width: size, height: size }} aria-hidden="true">
      <span className="cm-ratio-glyph" style={{ width: Math.max(5, width * scale), height: Math.max(5, height * scale) }} />
    </span>
  );
}

type MenuAnchor = RefObject<HTMLElement | null> | HTMLElement | null;

function resolveMenuAnchor(anchor: MenuAnchor): HTMLElement | null {
  if (!anchor) return null;
  return "current" in anchor ? anchor.current : anchor;
}

/**
 * Floating tooltip portalled to `document.body` so card `overflow: hidden`
 * never clips it, with automatic flip below when near the top edge.
 */
function ActionTooltip({
  label,
  suppressed = false,
  children,
}: {
  label: string;
  suppressed?: boolean;
  children: (props: {
    ref: (node: HTMLElement | null) => void;
    "aria-describedby"?: string;
    onMouseEnter: () => void;
    onMouseLeave: () => void;
    onFocus: () => void;
    onBlur: () => void;
    onPointerDown: () => void;
  }) => ReactNode;
}) {
  const tooltipId = useId();
  const triggerRef = useRef<HTMLElement | null>(null);
  const tipRef = useRef<HTMLDivElement>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);

  const clearDelay = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const hide = useCallback(() => {
    clearDelay();
    setOpen(false);
  }, [clearDelay]);

  useEffect(() => clearDelay, [clearDelay]);

  useEffect(() => {
    if (suppressed) hide();
  }, [suppressed, hide]);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") hide();
    };
    window.addEventListener("scroll", hide, true);
    window.addEventListener("resize", hide);
    document.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("resize", hide);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [open, hide]);

  useLayoutEffect(() => {
    if (!open || suppressed) {
      setCoords(null);
      return;
    }
    const trigger = triggerRef.current;
    const tip = tipRef.current;
    if (!trigger || !tip) return;
    const bounds = trigger.getBoundingClientRect();
    const tipRect = tip.getBoundingClientRect();
    const viewportWidth = document.documentElement.clientWidth;
    const left = Math.min(
      Math.max(8, bounds.left + bounds.width / 2 - tipRect.width / 2),
      viewportWidth - tipRect.width - 8,
    );
    const aboveTop = bounds.top - tipRect.height - 7;
    const top = aboveTop >= 8 ? aboveTop : bounds.bottom + 7;
    setCoords({ top, left });
  }, [open, suppressed, label]);

  const showDelayed = useCallback(() => {
    if (suppressed) return;
    clearDelay();
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      setOpen(true);
    }, 120);
  }, [suppressed, clearDelay]);

  const showOnFocus = useCallback(() => {
    if (suppressed) return;
    const node = triggerRef.current;
    if (node?.matches?.(":focus-visible")) {
      clearDelay();
      setOpen(true);
    }
  }, [suppressed, clearDelay]);

  return (
    <>
      {children({
        ref: (node) => { triggerRef.current = node; },
        "aria-describedby": open && !suppressed ? tooltipId : undefined,
        onMouseEnter: showDelayed,
        onMouseLeave: hide,
        onFocus: showOnFocus,
        onBlur: hide,
        onPointerDown: hide,
      })}
      {open && !suppressed
        ? createPortal(
          <div
            ref={tipRef}
            id={tooltipId}
            role="tooltip"
            className="cm-tooltip"
            style={{
              top: coords?.top ?? 0,
              left: coords?.left ?? 0,
              visibility: coords ? "visible" : "hidden",
            }}
          >
            {label}
          </div>,
          document.body,
        )
        : null}
    </>
  );
}

/**
 * A menu that floats above the stage. It is portalled and fixed so the
 * scrolling form never clips it, and it flips above its trigger when the
 * space below is short.
 */
function FloatingMenu({ anchor, label, width, align = "start", onClose, children }: {
  anchor: MenuAnchor;
  label: string;
  width: number;
  align?: "start" | "end";
  onClose: () => void;
  children: ReactNode;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ top: number; left: number; width: number; maxHeight: number } | null>(null);
  const anchorNode = resolveMenuAnchor(anchor);

  useLayoutEffect(() => {
    const measure = () => {
      const trigger = resolveMenuAnchor(anchor);
      const panel = menu.current;
      if (!trigger || !panel) return;
      const bounds = trigger.getBoundingClientRect();
      const viewportWidth = document.documentElement.clientWidth;
      const viewportHeight = window.innerHeight;
      const menuWidth = Math.min(width, viewportWidth - 16);
      const below = viewportHeight - bounds.bottom - 14;
      const above = bounds.top - 14;
      const natural = panel.scrollHeight;
      const downward = below >= Math.min(natural, 260) || below >= above;
      const maxHeight = Math.max(140, downward ? below : above);
      const preferredLeft = align === "end" ? bounds.right - menuWidth : bounds.left;
      const left = Math.min(Math.max(8, preferredLeft), viewportWidth - menuWidth - 8);
      const top = downward ? bounds.bottom + 6 : Math.max(8, bounds.top - 6 - Math.min(natural, maxHeight));
      setPlace((current) => current && current.top === top && current.left === left && current.width === menuWidth && current.maxHeight === maxHeight
        ? current : { top, left, width: menuWidth, maxHeight });
    };
    measure();
    window.addEventListener("resize", measure);
    window.addEventListener("scroll", measure, true);
    return () => {
      window.removeEventListener("resize", measure);
      window.removeEventListener("scroll", measure, true);
    };
  }, [anchor, anchorNode, width, align]);

  useEffect(() => {
    const outside = (event: PointerEvent) => {
      const target = event.target as Node;
      const trigger = resolveMenuAnchor(anchor);
      if (!menu.current?.contains(target) && !trigger?.contains(target)) onClose();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229 || event.key !== "Escape") return;
      event.stopPropagation();
      onClose();
      resolveMenuAnchor(anchor)?.focus({ preventScroll: true });
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("keydown", escape, true);
    };
  }, [anchor, onClose]);

  const placed = place !== null;
  useEffect(() => {
    if (!placed) return;
    const panel = menu.current;
    const target = panel?.querySelector<HTMLElement>("[data-autofocus]")
      ?? panel?.querySelector<HTMLElement>('[role="menuitemradio"][aria-checked="true"]')
      ?? panel?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled), [role="menuitemradio"]:not(:disabled)');
    target?.focus({ preventScroll: true });
    target?.scrollIntoView?.({ block: "nearest" });
  }, [placed]);

  const moveFocus = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (!["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    if ((event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement)
      && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    const items = Array.from(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled), [role="menuitemradio"]:not(:disabled)') ?? []);
    if (!items.length) return;
    event.preventDefault();
    const index = items.indexOf(document.activeElement as HTMLElement);
    const forward = event.key === "ArrowDown" || event.key === "ArrowRight";
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : index < 0 ? 0 : (index + (forward ? 1 : -1) + items.length) % items.length;
    items[next]?.focus();
  };

  return createPortal(
    <div
      ref={menu}
      role="menu"
      aria-label={label}
      onKeyDown={moveFocus}
      className="cm-menu glass-panel-solid shadow-glass-pop animate-pop-in"
      style={{
        top: place?.top ?? 0,
        left: place?.left ?? 0,
        width: place?.width ?? width,
        maxHeight: place?.maxHeight,
        visibility: place ? "visible" : "hidden",
      }}
    >
      {children}
    </div>,
    document.body,
  );
}

function RewriteModelMenu({ anchor, models, selectedId, onSelect, onClose }: {
  anchor: RefObject<HTMLElement | null>;
  models: ProviderModel[];
  selectedId: string;
  onSelect: (id: string) => void;
  onClose: () => void;
}) {
  const { t } = useChatLocale();
  const [query, setQuery] = useState("");
  const searchable = models.length > 8;
  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return needle ? models.filter((model) => `${model.label} ${model.providerLabel}`.toLowerCase().includes(needle)) : models;
  }, [models, query]);
  return (
    <FloatingMenu anchor={anchor} label={t("composerMode.rewriteModel")} width={300} onClose={onClose}>
      <div className="cm-menu-head">
        <span className="cm-menu-title">{t("composerMode.rewriteModel")}</span>
        <span className="cm-menu-subtitle">{t("composerMode.rewriteModelHelp")}</span>
      </div>
      {searchable ? (
        <label className="cm-menu-search">
          <Search size={13} aria-hidden="true" />
          <input data-autofocus value={query} onChange={(event) => setQuery(event.target.value)}
            placeholder={t("composerMode.searchModels")} aria-label={t("composerMode.searchModels")} />
        </label>
      ) : null}
      <div className="cm-menu-list">
        {visible.map((model) => {
          const selected = model.id === selectedId;
          return (
            <button
              key={model.id}
              type="button"
              role="menuitemradio"
              aria-checked={selected}
              className="cm-menu-item"
              onClick={() => { onSelect(model.id); onClose(); anchor.current?.focus({ preventScroll: true }); }}
            >
              <span className="cm-menu-item-icon" aria-hidden="true"><ModelBrandIcon model={model} className="h-[14px] w-[14px]" /></span>
              <span className="cm-menu-item-text">
                <span className="cm-menu-item-label inline-flex items-center gap-1.5">
                  <span className="truncate">{model.label}</span>
                  {model.supportsImages ? <ImageIcon size={12} aria-hidden="true" className="shrink-0 opacity-60" /> : null}
                </span>
                <span className="cm-menu-item-detail">
                  {model.providerLabel}
                  {defaultModelRank(model) === 0 ? <span className="cm-default-tag">{t("composerMode.default")}</span> : null}
                </span>
              </span>
              <span className="cm-menu-item-check" aria-hidden="true">{selected ? <Check size={14} /> : null}</span>
            </button>
          );
        })}
        {visible.length === 0 ? <p className="cm-menu-empty">{t("composerMode.noModels")}</p> : null}
      </div>
    </FloatingMenu>
  );
}

function AspectRatioMenu({ anchor, ratios, value, resolvedAutoRatio, onSelect, onClose }: {
  anchor: RefObject<HTMLElement | null>;
  ratios: readonly string[];
  value: string;
  resolvedAutoRatio: string;
  onSelect: (ratio: string) => void;
  onClose: () => void;
}) {
  const { t } = useChatLocale();
  const totalOptions = ratios.length + 1;
  return (
    <FloatingMenu anchor={anchor} label={t("composerMode.aspectRatio")} width={totalOptions > 4 ? 312 : 236} align="end" onClose={onClose}>
      <div className="cm-ratio-grid" data-count={totalOptions}>
        <button
          type="button"
          role="menuitemradio"
          aria-checked={value === COMPOSER_AUTO_ASPECT_RATIO}
          aria-label={t("composerMode.aspectRatioAutoLabel", { ratio: resolvedAutoRatio, shape: t(`composerMode.${ratioShape(resolvedAutoRatio)}`) })}
          className="cm-ratio-option"
          onClick={() => { onSelect(COMPOSER_AUTO_ASPECT_RATIO); onClose(); anchor.current?.focus({ preventScroll: true }); }}
        >
          <RatioGlyph ratio={resolvedAutoRatio} size={22} />
          <span className="cm-ratio-option-label">{t("composerMode.aspectRatioAuto")}</span>
          <span className="cm-ratio-option-sub">{resolvedAutoRatio}</span>
        </button>
        {ratios.map((ratio) => (
          <button
            key={ratio}
            type="button"
            role="menuitemradio"
            aria-checked={ratio === value}
            aria-label={`${ratio} ${t(`composerMode.${ratioShape(ratio)}`)}`}
            className="cm-ratio-option"
            onClick={() => { onSelect(ratio); onClose(); anchor.current?.focus({ preventScroll: true }); }}
          >
            <RatioGlyph ratio={ratio} size={22} />
            <span className="cm-ratio-option-label">{ratio}</span>
          </button>
        ))}
      </div>
    </FloatingMenu>
  );
}

function ReferencePicker({ kind, references, dragging, onAdd, onRemove, notice }: {
  kind: MediaKind;
  references: Reference[];
  dragging: boolean;
  onAdd: (files: File[]) => void | Promise<void>;
  onRemove: (id: string) => void;
  notice: ChatMessageKey | null;
}) {
  const { t } = useChatLocale();
  const input = useRef<HTMLInputElement>(null);
  const limits = REFERENCE_LIMITS[kind];
  const room = references.length < limits.max;
  const requirement = limits.min > 0 ? t("composerMode.requiredRange") : t("composerMode.optionalUpTo", { count: limits.max });
  return (
    <section className="cm-card cm-references" data-dragging={dragging && room ? "true" : undefined}
      aria-label={t("composerMode.references")}>
      <input ref={input} type="file" hidden multiple accept={REFERENCE_TYPES.join(",")} aria-label={t("composerMode.chooseReferences")}
        onChange={(event) => {
          const inputEl = event.currentTarget;
          const files = Array.from(inputEl.files ?? []);
          void Promise.resolve(onAdd(files)).finally(() => {
            inputEl.value = "";
          });
        }} />
      {references.length === 0 ? (
        <button type="button" className="cm-dropzone" onClick={() => input.current?.click()}>
          <span className="cm-dropzone-plus" aria-hidden="true"><Plus size={18} strokeWidth={2.2} /></span>
          <span className="cm-dropzone-title">{t("composerMode.addReferences")}</span>
          <span className="cm-dropzone-hint" data-required={limits.min > 0 || undefined}>{requirement}</span>
        </button>
      ) : (
        <>
          <div className="cm-card-head">
            <span className="cm-field-label">{t("composerMode.references")}</span>
            <span className="cm-field-meta" data-required={limits.min > 0 || undefined}>{references.length}/{limits.max}</span>
          </div>
          <ul className="cm-reference-grid">
            {references.map((reference, index) => (
              <li key={reference.id} className="cm-reference">
                <img src={reference.url} alt={t("composerMode.referenceLabel", { index: index + 1 })}
                  data-save-name={uploadedImageFilename(reference.file.name, reference.file.type)} draggable={false} />
                <span className="cm-reference-index" aria-hidden="true">{index + 1}</span>
                <button type="button" className="cm-reference-remove" onClick={() => onRemove(reference.id)}
                  aria-label={t("composerMode.removeReference", { index: index + 1 })} title={t("composerMode.removeReference", { index: index + 1 })}>
                  <X size={11} strokeWidth={2.6} aria-hidden="true" />
                </button>
              </li>
            ))}
            {room ? (
              <li>
                <button type="button" className="cm-reference-add" onClick={() => input.current?.click()} aria-label={t("composerMode.addMore")} title={t("composerMode.addMore")}>
                  <Plus size={16} aria-hidden="true" />
                </button>
              </li>
            ) : null}
          </ul>
        </>
      )}
      {notice ? <p className="cm-notice" role="alert"><TriangleAlert size={12} aria-hidden="true" />{t(notice, { count: limits.max })}</p> : null}
    </section>
  );
}

/** A clip shows its poster and one play button; native controls appear once it plays. */
function TileVideo({ src, poster, label }: { src: string; poster?: string; label: string }) {
  const { t } = useChatLocale();
  const video = useRef<HTMLVideoElement>(null);
  const [started, setStarted] = useState(false);
  return (
    <>
      <video ref={video} src={src} poster={poster} controls={started} loop playsInline preload="metadata" aria-label={label} />
      {!started ? (
        <button type="button" className="cm-tile-play" aria-label={t("composerMode.playVideo")}
          onClick={() => { setStarted(true); void video.current?.play().catch(() => undefined); }}>
          <span className="cm-tile-play-icon" aria-hidden="true"><Play size={18} fill="currentColor" strokeWidth={0} /></span>
        </button>
      ) : null}
    </>
  );
}

function HistoryTile({
  item,
  onReuse,
  onUseAsReference,
  onOpenMenu,
  menuOpen = false,
  canOpenMenu = false,
  onCancel,
  onOpen,
  onEnsure,
  canUseLoadingAsReference = false,
}: {
  item: MediaHistoryItem;
  onReuse: (item: MediaHistoryItem) => void;
  onUseAsReference?: (item: MediaHistoryItem) => void;
  onOpenMenu?: (item: MediaHistoryItem, anchor: HTMLElement) => void;
  menuOpen?: boolean;
  canOpenMenu?: boolean;
  onCancel?: (item: MediaHistoryItem) => void;
  onOpen: (item: MediaHistoryItem) => void;
  onEnsure?: (itemId: string) => void;
  canUseLoadingAsReference?: boolean;
}) {
  const { t } = useChatLocale();
  const [width, height] = ratioParts(item.aspectRatio);
  const KindIcon = KIND_ICON[item.kind];
  const tileRef = useRef<HTMLLIElement>(null);
  const onEnsureRef = useRef(onEnsure);
  onEnsureRef.current = onEnsure;
  const hasEnsure = Boolean(onEnsure);

  useEffect(() => {
    if (item.status !== "loading" || !hasEnsure || !onEnsureRef.current) return;
    if (typeof IntersectionObserver === "undefined") {
      onEnsureRef.current(item.id);
      return;
    }
    const element = tileRef.current;
    if (!element) return;
    let triggered = false;
    const trigger = () => {
      if (triggered) return;
      triggered = true;
      observer.disconnect();
      onEnsureRef.current?.(item.id);
    };
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) trigger();
      },
      { root: null, rootMargin: "300px 0px" },
    );
    observer.observe(element);
    return () => { observer.disconnect(); };
  }, [item.id, item.status, hasEnsure]);

  const canUseAsReference = Boolean(
    onUseAsReference
    && item.kind === "image"
    && (item.status === "ready" || (item.status === "loading" && canUseLoadingAsReference)),
  );

  return (
    <li ref={tileRef} className="cm-tile" data-status={item.status} data-kind={item.kind}>
      <div className="cm-tile-media" style={{ aspectRatio: `${width} / ${height}` }}>
        {item.status === "ready" && item.url ? (
          item.kind === "video" ? (
            <TileVideo src={item.url} poster={item.posterUrl} label={item.prompt} />
          ) : (
            <button type="button" className="cm-tile-open" onClick={() => onOpen(item)} aria-label={t("composerMode.openImage", { prompt: item.prompt })}>
              <img src={item.url} alt="" data-save-name={downloadFilename(item)} draggable={false} />
            </button>
          )
        ) : item.status === "loading" ? (
          <div className="cm-tile-loading" role="status" aria-label={t("composerMode.loadingTile")}>
            <span className="cm-tile-shimmer" aria-hidden="true" />
            <KindIcon size={18} aria-hidden="true" className="cm-tile-loading-icon" />
          </div>
        ) : item.status === "pending" ? (
          <ComposerPendingStatus progress={item.progress} />
        ) : (
          <div className="cm-tile-failed" role="alert">
            <TriangleAlert size={16} aria-hidden="true" />
            <span>{item.error || t("composerMode.failed")}</span>
          </div>
        )}
        <span className="cm-tile-badge" aria-hidden="true"><KindIcon size={11} />{item.aspectRatio}</span>
        {item.status === "pending" ? (
          onCancel ? (
            <ActionTooltip label={t("composerMode.cancelGeneration")}>
              {(tooltipProps) => (
                <button
                  {...tooltipProps}
                  type="button"
                  className="cm-tile-dismiss"
                  onClick={() => onCancel(item)}
                  aria-label={t("composerMode.cancelGeneration")}
                >
                  <X size={12} aria-hidden="true" />
                </button>
              )}
            </ActionTooltip>
          ) : null
        ) : onOpenMenu && canOpenMenu ? (
          <ActionTooltip label={t("composerMode.moreActions")} suppressed={menuOpen}>
            {(tooltipProps) => (
              <button
                {...tooltipProps}
                type="button"
                className="cm-tile-more"
                data-open={menuOpen || undefined}
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                aria-label={t("composerMode.moreActions")}
                onClick={(event) => onOpenMenu(item, event.currentTarget)}
              >
                <EllipsisVertical size={14} aria-hidden="true" />
              </button>
            )}
          </ActionTooltip>
        ) : null}
      </div>
      <div className="cm-tile-foot">
        <p className="cm-tile-prompt" title={item.prompt}>
          {item.providerId === "chutes" && <strong title={t("privacy.chutesScope")}>Chutes · </strong>}{item.prompt}
        </p>
        <div className="cm-tile-actions">
          <ActionTooltip label={t("composerMode.reusePrompt")}>
            {(tooltipProps) => (
              <button {...tooltipProps} type="button" className="cm-icon-button" onClick={() => onReuse(item)} aria-label={t("composerMode.reusePrompt")}>
                <CornerUpLeft size={14} aria-hidden="true" />
              </button>
            )}
          </ActionTooltip>
          {canUseAsReference ? (
            <ActionTooltip label={t("composerMode.useAsReference")}>
              {(tooltipProps) => (
                <button {...tooltipProps} type="button" className="cm-icon-button" onClick={() => onUseAsReference?.(item)} aria-label={t("composerMode.useAsReference")}>
                  <ImagePlus size={14} aria-hidden="true" />
                </button>
              )}
            </ActionTooltip>
          ) : null}
        </div>
      </div>
    </li>
  );
}

function TileActionsMenu({
  anchor,
  downloading,
  canDownload,
  canDelete,
  onDownload,
  onDelete,
  onClose,
}: {
  anchor: HTMLElement;
  downloading: boolean;
  canDownload: boolean;
  canDelete: boolean;
  onDownload: () => void;
  onDelete: () => void;
  onClose: () => void;
}) {
  const { t } = useChatLocale();
  return (
    <FloatingMenu anchor={anchor} label={t("composerMode.moreActions")} width={164} align="end" onClose={onClose}>
      <button
        type="button"
        role="menuitem"
        className="cm-menu-item cm-menu-action"
        disabled={!canDownload || downloading}
        onClick={() => { onClose(); onDownload(); }}
      >
        {downloading
          ? <LoaderCircle size={14} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
          : <Download size={14} aria-hidden="true" />}
        <span>{downloading ? t("composerMode.downloading") : t("composerMode.download")}</span>
      </button>
      {canDelete ? <div className="cm-menu-divider" role="separator" /> : null}
      {canDelete ? (
        <button
          type="button"
          role="menuitem"
          className="cm-menu-item cm-menu-action cm-menu-item-danger"
          onClick={() => { onClose(); onDelete(); }}
        >
          <Trash2 size={14} aria-hidden="true" />
          <span>{t("composerMode.delete")}</span>
        </button>
      ) : null}
    </FloatingMenu>
  );
}

function ComposerDeleteDialog({
  item,
  onCancel,
  onConfirm,
}: {
  item: MediaHistoryItem;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useChatLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const backdropPressed = useRef(false);
  const titleId = useId();
  const descriptionId = useId();
  const KindIcon = KIND_ICON[item.kind];

  useLayoutEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => { dialog?.close(); };
  }, []);

  const finish = (action: () => void) => {
    ref.current?.close();
    action();
  };

  const outside = (event: React.PointerEvent<HTMLDialogElement> | React.MouseEvent<HTMLDialogElement>) => {
    if (event.target !== event.currentTarget) return false;
    const bounds = event.currentTarget.getBoundingClientRect();
    return event.clientX < bounds.left || event.clientX > bounds.right
      || event.clientY < bounds.top || event.clientY > bounds.bottom;
  };

  return createPortal(
    <dialog
      ref={ref}
      role="alertdialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={descriptionId}
      onCancel={(event) => {
        event.preventDefault();
        finish(onCancel);
      }}
      onPointerDown={(event) => { backdropPressed.current = outside(event); }}
      onClick={(event) => { if (backdropPressed.current && outside(event)) finish(onCancel); }}
      onKeyDown={(event) => {
        if (event.key !== "Tab") return;
        const buttons = ref.current?.querySelectorAll<HTMLButtonElement>("button");
        const first = buttons?.[0];
        const last = buttons?.[buttons.length - 1];
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last?.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first?.focus();
        }
      }}
      className="no-drag glass-panel-solid shadow-glass-pop cm-delete-dialog"
    >
      <div className="cm-delete-header">
        <span className="cm-delete-icon" aria-hidden="true"><Trash2 size={16} /></span>
        <h2 id={titleId} className="cm-delete-title">
          {t(item.kind === "video" ? "composerMode.deleteVideoTitle" : "composerMode.deleteImageTitle")}
        </h2>
      </div>
      <div className="cm-delete-preview">
        <div className="cm-delete-thumb">
          {item.url ? (
            item.kind === "video"
              ? <video src={item.url} poster={item.posterUrl} muted playsInline preload="metadata" />
              : <img src={item.url} alt="" draggable={false} />
          ) : <KindIcon size={16} aria-hidden="true" />}
        </div>
        <div className="cm-delete-meta">
          <p className="cm-delete-prompt" title={item.prompt}>{item.prompt}</p>
          <span className="cm-delete-kind"><KindIcon size={11} aria-hidden="true" />{item.aspectRatio}</span>
        </div>
      </div>
      <p id={descriptionId} className="cm-delete-body">
        {t(item.kind === "video" ? "composerMode.deleteVideoBody" : "composerMode.deleteImageBody")}
      </p>
      <div className="cm-delete-actions">
        <button type="button" autoFocus onClick={() => finish(onCancel)} className="cm-dialog-cancel">
          {t("composerMode.cancel")}
        </button>
        <button type="button" onClick={() => finish(onConfirm)} className="cm-dialog-danger">
          {t(item.kind === "video" ? "composerMode.deleteVideoConfirm" : "composerMode.deleteImageConfirm")}
        </button>
      </div>
    </dialog>,
    document.body,
  );
}

function ComposerClearHistoryDialog({
  count,
  onCancel,
  onConfirm,
}: {
  count: number;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useChatLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const backdropPressed = useRef(false);
  const titleId = useId();
  const descriptionId = useId();

  useLayoutEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => { dialog?.close(); };
  }, []);

  const finish = (action: () => void) => {
    ref.current?.close();
    action();
  };

  const outside = (event: React.PointerEvent<HTMLDialogElement> | React.MouseEvent<HTMLDialogElement>) => {
    if (event.target !== event.currentTarget) return false;
    const bounds = event.currentTarget.getBoundingClientRect();
    return event.clientX < bounds.left || event.clientX > bounds.right
      || event.clientY < bounds.top || event.clientY > bounds.bottom;
  };

  return createPortal(
    <dialog
      ref={ref}
      role="alertdialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={descriptionId}
      onCancel={(event) => {
        event.preventDefault();
        finish(onCancel);
      }}
      onPointerDown={(event) => { backdropPressed.current = outside(event); }}
      onClick={(event) => { if (backdropPressed.current && outside(event)) finish(onCancel); }}
      onKeyDown={(event) => {
        if (event.key !== "Tab") return;
        const buttons = ref.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)");
        const first = buttons?.[0];
        const last = buttons?.[buttons.length - 1];
        if (!first || !last) return;
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first.focus();
        }
      }}
      className="no-drag glass-panel-solid shadow-glass-pop cm-delete-dialog"
    >
      <div className="cm-delete-header">
        <span className="cm-delete-icon" aria-hidden="true"><Trash2 size={16} /></span>
        <h2 id={titleId} className="cm-delete-title">
          {t("composerMode.deleteAllTitle")}
        </h2>
      </div>
      <p id={descriptionId} className="cm-delete-body">
        {t(count === 1 ? "composerMode.deleteAllBodyOne" : "composerMode.deleteAllBody", { count: count.toLocaleString() })}
      </p>
      <div className="cm-delete-actions">
        <button type="button" autoFocus onClick={() => finish(onCancel)} className="cm-dialog-cancel">
          {t("composerMode.cancel")}
        </button>
        <button type="button" onClick={() => finish(onConfirm)} className="cm-dialog-danger">
          {t("composerMode.deleteAllConfirm")}
        </button>
      </div>
    </dialog>,
    document.body,
  );
}

function downloadFilename(item: MediaHistoryItem, mimeType?: string): string {
  const slug = item.prompt
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-/, "")
    .slice(0, 40)
    .replace(/-$/, "");
  return generatedMediaFilename(item.kind, item.id, mimeType, slug || undefined);
}

function HistoryMoreFooter({
  hasMore,
  loadingMore,
  onLoadMore,
}: {
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore?: () => void;
}) {
  const { t } = useChatLocale();
  const sentinelRef = useRef<HTMLDivElement>(null);
  const onLoadMoreRef = useRef(onLoadMore);
  onLoadMoreRef.current = onLoadMore;
  const hasLoadMore = Boolean(onLoadMore);

  useEffect(() => {
    if (!hasMore || loadingMore || !hasLoadMore || !onLoadMoreRef.current) return;
    if (typeof IntersectionObserver === "undefined") return;
    const element = sentinelRef.current;
    if (!element) return;
    let triggered = false;
    const observer = new IntersectionObserver(
      (entries) => {
        if (triggered) return;
        if (entries.some((entry) => entry.isIntersecting)) {
          triggered = true;
          observer.disconnect();
          onLoadMoreRef.current?.();
        }
      },
      { root: null, rootMargin: "300px 0px" },
    );
    observer.observe(element);
    return () => { observer.disconnect(); };
  }, [hasMore, loadingMore, hasLoadMore]);

  return (
    <div ref={sentinelRef} className="cm-history-more">
      <button
        type="button"
        className="cm-history-more-button"
        disabled={loadingMore || !onLoadMore}
        onClick={() => onLoadMore?.()}
      >
        {loadingMore ? t("composerMode.loadingMore") : t("composerMode.loadMore")}
      </button>
    </div>
  );
}

/** Composer mode hides the chat sidebar, so the way back lives in each app's stage header. */
export function BackToChatButton({ onClick, className }: { onClick: () => void; className?: string }) {
  const { t } = useChatLocale();
  return (
    <button type="button" className={className ? `cm-exit ${className}` : "cm-exit"} onClick={onClick} data-composer-mode-exit>
      <ArrowLeft size={14} strokeWidth={2} aria-hidden="true" />
      <span>{t("composerMode.backToChat")}</span>
    </button>
  );
}

const emptyDraft = (aspectRatio: string): Draft => ({
  prompt: "",
  references: [],
  aspectRatio,
  imageQuality: DEFAULT_COMPOSER_IMAGE_QUALITY,
  videoDurationSeconds: 5,
  beforeRewrite: null,
  notice: null,
});

function cleanRewriteError(error: unknown): string | undefined {
  if (!(error instanceof Error)) return undefined;
  const cleaned = error.message
    .trim()
    .replace(/^(?:Error invoking remote method '[^']+':\s*)?(?:Error:\s*)?/i, "")
    .trim();
  if (!cleaned) return undefined;
  return cleaned.length > 240 ? `${cleaned.slice(0, 239).trimEnd()}…` : cleaned;
}

const SUPPORTS_FIELD_SIZING =
  typeof CSS !== "undefined"
  && typeof CSS.supports === "function"
  && CSS.supports("field-sizing", "content");

export const ComposerModeView = memo(function ComposerModeView({
  models,
  defaultRewriteModelId,
  history = [],
  historyTotal,
  historyLoading = false,
  historyHasMore = false,
  historyLoadingMore = false,
  onLoadMoreHistory,
  onEnsureHistoryItem,
  onDismissHistoryItem,
  onClearHistory,
  onLoadHistoryReference,
  onLoadHistoryMedia,
  onRewritePrompt,
  onGenerate,
  supportedKinds,
  priceLabels = {},
  aspectRatios = {},
  imageQualityModes = false,
  imageUltraEnabled = false,
  imageMicrousdPerMegapixelStep,
  videoDurationsSeconds,
  videoPriceMicrousdPerSecond,
  onKindChange,
  visible = true,
  hostManagesPending = false,
  onCancelPendingItem,
  limitNotice,
  onLimitHit,
  freeTier = false,
}: ComposerModeViewProps) {
  const { t } = useChatLocale();
  const idPrefix = useId();
  const coarsePointer = useMediaQuery(COARSE_POINTER_QUERY);
  const ratios: Record<MediaKind, readonly string[]> = {
    image: aspectRatios.image?.length ? aspectRatios.image : COMPOSER_IMAGE_ASPECT_RATIOS,
    video: aspectRatios.video?.length ? aspectRatios.video : COMPOSER_VIDEO_ASPECT_RATIOS,
  };
  const [kind, setKind] = useState<MediaKind>("image");
  useEffect(() => {
    onKindChange?.(kind);
  }, [kind, onKindChange]);
  const [drafts, setDrafts] = useState<Record<MediaKind, Draft>>(() => ({
    image: emptyDraft(COMPOSER_AUTO_ASPECT_RATIO),
    video: emptyDraft(COMPOSER_AUTO_ASPECT_RATIO),
  }));
  const draft = drafts[kind];
  const resolvedAutoRatio = useMemo(
    () => resolveAutoAspectRatio(
      draft.references.flatMap((reference) => (reference.dimensions ? [reference.dimensions] : [])),
      ratios[kind],
    ),
    [draft.references, ratios[kind]],
  );
  const effectiveAspectRatio = resolveDraftAspectRatio(draft.aspectRatio, draft.references, ratios[kind]);
  const isAutoAspectRatio = draft.aspectRatio === COMPOSER_AUTO_ASPECT_RATIO;
  // Reads after an await see the latest drafts, not the render that started them.
  const latestDrafts = useRef(drafts);
  latestDrafts.current = drafts;
  const updateDraft = useCallback((target: MediaKind, patch: Partial<Draft>) => {
    setDrafts((current) => ({ ...current, [target]: { ...current[target], ...patch } }));
  }, []);

  // Every preview URL this view made is released when it goes away.
  const objectUrls = useRef(new Set<string>());
  useEffect(() => () => { for (const url of objectUrls.current) URL.revokeObjectURL(url); }, []);

  const rewriteModels = useMemo(() => [...models].sort(compareModelPreference), [models]);
  const [chosenRewriteModelId, setChosenRewriteModelId] = useState<string | null>(null);
  const hasReferences = draft.references.length > 0;
  const preferredRewriteDefault = rewriteModels.find((model) => model.id === defaultRewriteModelId);
  const selectRewriteModel = (withReferences: boolean) =>
    rewriteModels.find((model) => model.id === chosenRewriteModelId)
    ?? (withReferences
      ? (preferredRewriteDefault?.supportsImages ? preferredRewriteDefault : rewriteModels.find((model) => model.supportsImages))
      : preferredRewriteDefault)
    ?? preferredRewriteDefault
    ?? rewriteModels[0];
  const rewriteModel = selectRewriteModel(hasReferences);

  const containerRef = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<"rewrite-model" | "aspect" | { kind: "tile"; itemId: string; anchor: HTMLElement } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  useEffect(() => {
    if (visible) return;
    setMenu(null);
    for (const media of containerRef.current?.querySelectorAll("video, audio") ?? []) {
      if (media instanceof HTMLMediaElement && !media.paused) {
        media.pause();
      }
    }
  }, [visible]);
  const modelMenuAnchor = useRef<HTMLButtonElement>(null);
  const aspectAnchor = useRef<HTMLButtonElement>(null);
  const promptField = useRef<HTMLTextAreaElement>(null);

  const [rewriting, setRewriting] = useState<{ kind: MediaKind; original: string; controller: AbortController } | null>(null);
  const [rewriteError, setRewriteError] = useState<{ kind: MediaKind; detail?: string } | null>(null);
  const rewritingHere = rewriting?.kind === kind;

  const [sessionItems, setSessionItems] = useState<MediaHistoryItem[]>([]);
  const [preview, setPreview] = useState<MediaHistoryItem | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<MediaHistoryItem | null>(null);
  const [confirmClearHistory, setConfirmClearHistory] = useState(false);
  const [clearingHistory, setClearingHistory] = useState(false);
  const clearingHistoryRef = useRef(false);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const downloadUrlsRef = useRef(new Map<string, string>());
  useEffect(() => () => {
    for (const url of downloadUrlsRef.current.values()) URL.revokeObjectURL(url);
    downloadUrlsRef.current.clear();
  }, []);
  const [previewFull, setPreviewFull] = useState<{ id: string; url: string; mimeType: string } | null>(null);
  const onLoadHistoryReferenceRef = useRef(onLoadHistoryReference);
  onLoadHistoryReferenceRef.current = onLoadHistoryReference;
  const hasFullReferenceLoader = Boolean(onLoadHistoryReference);
  const generationControllers = useRef(new Map<string, AbortController>());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useEffect(() => {
    const loadFull = onLoadHistoryReferenceRef.current;
    if (!preview || preview.kind !== "image" || !preview.url || !hasFullReferenceLoader || !loadFull) {
      setPreviewFull(null);
      return;
    }
    let cancelled = false;
    let createdUrl: string | null = null;
    const itemId = preview.id;
    setPreviewFull(null);
    void loadFull(preview).then((resolved) => {
      if (!resolved) return;
      const url = URL.createObjectURL(resolved);
      if (cancelled || !mounted.current) {
        URL.revokeObjectURL(url);
        return;
      }
      createdUrl = url;
      setPreviewFull({ id: itemId, url, mimeType: resolved.type });
    }).catch(() => {});
    return () => {
      cancelled = true;
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
        createdUrl = null;
      }
      setPreviewFull(null);
    };
  }, [preview?.id, preview?.url, hasFullReferenceLoader]);
  const historyIds = useMemo(() => new Set(history.map((item) => item.id)), [history]);
  useEffect(() => {
    setSessionItems((current) => (current.some((item) => item.status === "ready" && historyIds.has(item.id))
      ? current.filter((item) => !(item.status === "ready" && historyIds.has(item.id)))
      : current));
  }, [historyIds]);
  const sessionOnly = useMemo(
    () => sessionItems.filter((item) => !historyIds.has(item.id)),
    [sessionItems, historyIds],
  );
  const items = useMemo(
    () => [...sessionOnly, ...history],
    [sessionOnly, history],
  );
  const totalCount = historyTotal !== undefined
    ? Math.max(historyTotal, history.length) + sessionOnly.length
    : items.length;
  const historyNonPendingCount = useMemo(
    () => history.filter((item) => item.status !== "pending").length,
    [history],
  );
  const sessionNonPendingCount = useMemo(
    () => sessionOnly.filter((item) => item.status !== "pending").length,
    [sessionOnly],
  );
  const historyPendingCount = history.length - historyNonPendingCount;
  const clearableCount = (
    historyNonPendingCount === 0 && !historyHasMore
      ? 0
      : historyTotal !== undefined
        ? Math.max(historyTotal - historyPendingCount, historyNonPendingCount)
        : historyNonPendingCount
  ) + sessionNonPendingCount;
  useEffect(() => {
    if (confirmClearHistory && clearableCount === 0) setConfirmClearHistory(false);
  }, [confirmClearHistory, clearableCount]);

  useEffect(() => {
    if (SUPPORTS_FIELD_SIZING) return;
    const field = promptField.current;
    if (!field) return;
    field.style.height = "0px";
    field.style.height = `${Math.min(Math.max(field.scrollHeight, 112), 280)}px`;
  }, [draft.prompt, kind]);

  // Any in-flight rewrite or unmanaged generation is cancelled if the view goes away.
  const rewriteRef = useRef(rewriting);
  rewriteRef.current = rewriting;
  useEffect(() => () => {
    rewriteRef.current?.controller.abort();
    for (const controller of generationControllers.current.values()) controller.abort();
    generationControllers.current.clear();
  }, []);

  const pendingReferenceReads = useRef<Record<MediaKind, Set<Promise<void>>>>({
    image: new Set(),
    video: new Set(),
  });
  const waitForPendingReferences = async (target: MediaKind) => {
    while (pendingReferenceReads.current[target].size > 0) {
      await Promise.allSettled([...pendingReferenceReads.current[target]]);
    }
  };

  const addReferences = (target: MediaKind, files: File[]): Promise<void> => {
    if (files.length === 0) return Promise.resolve();
    const limits = REFERENCE_LIMITS[target];
    const candidates: Array<{ file: File; type: "image/png" | "image/jpeg" }> = [];
    let hadUnsupported = false;
    for (const file of files) {
      const inferred = inferReferenceType(file);
      if (!inferred) {
        hadUnsupported = true;
        continue;
      }
      candidates.push({ file, type: inferred });
    }
    const currentRoom = Math.max(0, limits.max - latestDrafts.current[target].references.length);
    const toRead = candidates.slice(0, currentRoom);
    let hadTooMany = toRead.length < candidates.length;

    const task = (async () => {
      const results = await Promise.all(toRead.map(async ({ file, type }) => {
        const snapped = await snapshotReferenceFile(file, type);
        if (!snapped.ok) return snapped;
        const dimensions = await readImageDimensions(snapped.file);
        return { ...snapped, dimensions };
      }));
      if (!mounted.current) return;
      let hadUnreadable = false;
      let hadTooLarge = false;
      const readyFiles: Array<{ file: File; dimensions: ReferenceDimensions | null }> = [];
      for (const result of results) {
        if (result.ok) readyFiles.push({ file: result.file, dimensions: result.dimensions });
        else if (result.reason === "tooLarge") hadTooLarge = true;
        else hadUnreadable = true;
      }
      const current = latestDrafts.current[target].references;
      const accepted = readyFiles.slice(0, Math.max(0, limits.max - current.length));
      if (accepted.length < readyFiles.length) hadTooMany = true;
      const notice: ChatMessageKey | null = hadUnreadable ? "composerMode.unreadableFile"
        : hadTooLarge ? "composerMode.referenceTooLarge"
        : hadUnsupported ? "composerMode.unsupportedFile"
        : hadTooMany ? "composerMode.tooManyReferences"
        : null;
      const added = accepted.map(({ file, dimensions }) => {
        const url = URL.createObjectURL(file);
        objectUrls.current.add(url);
        return { id: localId(), file, url, dimensions };
      });
      const references = [...current, ...added];
      latestDrafts.current = {
        ...latestDrafts.current,
        [target]: { ...latestDrafts.current[target], references, notice },
      };
      updateDraft(target, { references, notice });
    })();

    const bucket = pendingReferenceReads.current[target];
    bucket.add(task);
    void task.finally(() => { bucket.delete(task); });
    return task;
  };

  const removeReference = (id: string) => {
    const target = kind;
    const current = latestDrafts.current[target].references;
    const reference = current.find((entry) => entry.id === id);
    if (reference) {
      URL.revokeObjectURL(reference.url);
      objectUrls.current.delete(reference.url);
    }
    const references = current.filter((entry) => entry.id !== id);
    latestDrafts.current = {
      ...latestDrafts.current,
      [target]: { ...latestDrafts.current[target], references, notice: null },
    };
    updateDraft(target, { references, notice: null });
  };

  const stopRewrite = () => {
    if (!rewriting) return;
    rewriting.controller.abort();
    updateDraft(rewriting.kind, { prompt: rewriting.original });
    setRewriting(null);
  };

  const rewrite = async () => {
    if (rewriting) { stopRewrite(); return; }
    const target = kind;
    const original = draft.prompt;
    if (!onRewritePrompt || !rewriteModel || !original.trim()) return;
    const controller = new AbortController();
    setRewriting({ kind: target, original, controller });
    setRewriteError(null);
    setMenu(null);
    try {
      await waitForPendingReferences(target);
      if (controller.signal.aborted) return;
      const latest = latestDrafts.current[target];
      const references = latest.references.map((reference) => reference.file);
      const resolvedAspectRatio = resolveDraftAspectRatio(latest.aspectRatio, latest.references, ratios[target]);
      const selectedModel = selectRewriteModel(references.length > 0);
      if (!selectedModel) return;
      const result = await onRewritePrompt(
        {
          kind: target, prompt: original, modelId: selectedModel.id, aspectRatio: resolvedAspectRatio,
          referenceCount: references.length, references,
        },
        { signal: controller.signal, onText: (text) => { if (!controller.signal.aborted) updateDraft(target, { prompt: text }); } },
      );
      if (controller.signal.aborted) return;
      const rewritten = result.trim();
      updateDraft(target, { prompt: rewritten || original, beforeRewrite: rewritten && rewritten !== original ? original : null });
    } catch (error) {
      if (controller.signal.aborted) return;
      updateDraft(target, { prompt: original });
      const limit = parseFreeTierLimitError(error);
      if (limit && onLimitHit) {
        onLimitHit(limit);
        return;
      }
      setRewriteError({ kind: target, detail: cleanRewriteError(error) });
    } finally {
      setRewriting((current) => current?.controller === controller ? null : current);
    }
  };

  const limits = REFERENCE_LIMITS[kind];
  const kindSupported = supportedKinds?.[kind] !== false;
  const missingReference = draft.references.length < limits.min;
  const missingPrompt = !draft.prompt.trim();
  const generateBlocker = !onGenerate ? t("composerMode.generateUnavailable")
    : !kindSupported ? t(kind === "image" ? "composerMode.imageUnavailable" : "composerMode.videoUnavailable")
      : missingPrompt ? t("composerMode.needsPrompt")
        : missingReference ? t("composerMode.needsReference")
          : rewritingHere ? t("composerMode.enhancing") : null;

  const generate = async () => {
    if (generateBlocker || !onGenerate) return;
    const target = kind;
    await waitForPendingReferences(target);
    if (!mounted.current) return;
    const latest = latestDrafts.current[target];
    const prompt = latest.prompt.trim();
    const references = latest.references.map((reference) => reference.file);
    if (!prompt || references.length < REFERENCE_LIMITS[target].min) return;
    const resolvedQuality = resolveComposerImageQuality(latest.imageQuality, {
      imageQualityModes,
      freeTier,
      imageUltraEnabled,
    });
    const allowedDurations = freeTier && videoDurationsSeconds?.length
      ? videoDurationsSeconds.filter((seconds) => seconds <= 5)
      : videoDurationsSeconds;
    const resolvedDuration = allowedDurations?.length
      ? (allowedDurations.includes(latest.videoDurationSeconds)
          ? latest.videoDurationSeconds
          : (allowedDurations.includes(5) ? 5 : allowedDurations[0]!))
      : undefined;
    const resolvedAspectRatio = resolveDraftAspectRatio(latest.aspectRatio, latest.references, ratios[target]);
    const request: MediaGenerationRequest = {
      kind: target,
      prompt,
      aspectRatio: resolvedAspectRatio,
      references,
      ...(target === "image" && imageQualityModes
        ? { imageQuality: resolvedQuality }
        : {}),
      ...(target === "video" && resolvedDuration !== undefined
        ? { videoDurationSeconds: resolvedDuration }
        : {}),
    };
    updateDraft(target, { beforeRewrite: null });
    if (hostManagesPending) {
      try {
        await onGenerate(request);
      } catch (error) {
        if (!mounted.current) return;
        const limit = parseFreeTierLimitError(error);
        if (limit && onLimitHit) onLimitHit(limit);
      }
      return;
    }
    const id = localId();
    const controller = new AbortController();
    generationControllers.current.set(id, controller);
    setSessionItems((current) => [{ id, kind: target, prompt: request.prompt, aspectRatio: request.aspectRatio, status: "pending", createdAt: Date.now() }, ...current]);
    try {
      const result = await onGenerate(request, {
        signal: controller.signal,
        onProgress: (progress) => {
          if (!mounted.current || controller.signal.aborted) return;
          setSessionItems((current) => current.map((item) => item.id === id ? { ...item, progress } : item));
        },
      });
      generationControllers.current.delete(id);
      if (!mounted.current || controller.signal.aborted) return;
      setSessionItems((current) => current.map((item) => item.id === id
        ? { ...item, id: result.id ?? item.id, status: "ready", url: result.url, posterUrl: result.posterUrl, progress: undefined }
        : item));
    } catch (error) {
      generationControllers.current.delete(id);
      if (!mounted.current || controller.signal.aborted) {
        if (mounted.current) setSessionItems((current) => current.filter((item) => item.id !== id));
        return;
      }
      const limit = parseFreeTierLimitError(error);
      if (limit && onLimitHit) {
        setSessionItems((current) => current.filter((item) => item.id !== id));
        onLimitHit(limit);
        return;
      }
      const message = error instanceof Error && error.message ? error.message : undefined;
      setSessionItems((current) => current.map((item) => item.id === id ? { ...item, status: "failed", error: message, progress: undefined } : item));
    }
  };

  const reuse = (item: MediaHistoryItem) => {
    setKind(item.kind);
    updateDraft(item.kind, {
      prompt: item.prompt, beforeRewrite: null,
      ...(ratios[item.kind].includes(item.aspectRatio) ? { aspectRatio: item.aspectRatio } : {}),
    });
    requestAnimationFrame(() => promptField.current?.focus({ preventScroll: false }));
  };

  const addFromHistory = async (item: MediaHistoryItem) => {
    if (!item.url && !onLoadHistoryReference) return;
    const target = kind;
    try {
      const resolved = onLoadHistoryReference ? await onLoadHistoryReference(item) : null;
      let file: File;
      if (resolved instanceof File) {
        file = resolved;
      } else {
        const blob = resolved ?? (item.url ? await (async () => {
          const response = await fetch(item.url!);
          if (!response.ok) throw new Error("Failed to load reference image.");
          const fetched = await response.blob();
          const rawType = (fetched.type || response.headers.get("content-type")?.split(";", 1)[0]?.trim() || "").toLowerCase();
          if (!REFERENCE_TYPES.includes(rawType) || fetched.size === 0) {
            throw new Error("Unsupported reference image.");
          }
          return new Blob([fetched], { type: rawType });
        })() : null);
        if (!blob) throw new Error("History image unavailable");
        const rawType = blob.type.toLowerCase();
        if (!REFERENCE_TYPES.includes(rawType) || blob.size === 0) {
          throw new Error("Unsupported reference image.");
        }
        file = new File([blob], `reference-${item.id}.${rawType === "image/jpeg" ? "jpg" : "png"}`, { type: rawType });
      }
      if (!mounted.current) return;
      addReferences(target, [file]);
    } catch {
      if (mounted.current) updateDraft(target, { notice: "composerMode.unsupportedFile" });
    }
  };

  const downloadFromHistory = async (item: MediaHistoryItem) => {
    if (downloadingId === item.id || item.status === "failed") return;
    setDownloadingId(item.id);
    try {
      const loader = onLoadHistoryMedia ?? (item.kind === "image" ? onLoadHistoryReference : undefined);
      let resolved: File | Blob | null = null;
      if (loader) {
        resolved = await loader(item);
      }
      if (!mounted.current) return;
      let href: string | undefined;
      let filename = downloadFilename(item, resolved?.type);
      if (resolved) {
        const previousUrl = downloadUrlsRef.current.get(item.id);
        if (previousUrl) URL.revokeObjectURL(previousUrl);
        href = URL.createObjectURL(resolved);
        downloadUrlsRef.current.set(item.id, href);
        if (resolved instanceof File && resolved.name) {
          filename = downloadFilename(item, resolved.type);
        }
      } else if (item.url) {
        href = item.url;
      }
      if (!href) return;
      const link = document.createElement("a");
      link.href = href;
      link.download = filename;
      link.rel = "noopener";
      link.click();
    } catch {
      // Download failed cleanly; keep UI responsive without corrupting state.
    } finally {
      if (mounted.current) setDownloadingId((current) => (current === item.id ? null : current));
    }
  };

  const confirmDelete = (item: MediaHistoryItem) => {
    setDeleteTarget(null);
    const cachedDownloadUrl = downloadUrlsRef.current.get(item.id);
    if (cachedDownloadUrl) {
      URL.revokeObjectURL(cachedDownloadUrl);
      downloadUrlsRef.current.delete(item.id);
    }
    if (preview?.id === item.id) {
      setPreviewFull(null);
      setPreview(null);
    }
    setSessionItems((current) => current.filter((own) => own.id !== item.id));
    if (historyIds.has(item.id) && onDismissHistoryItem) {
      void onDismissHistoryItem(item);
    }
  };

  const confirmClearAll = async () => {
    setConfirmClearHistory(false);
    if (clearingHistoryRef.current) return;
    clearingHistoryRef.current = true;
    setClearingHistory(true);
    setMenu(null);
    setDeleteTarget(null);
    setPreviewFull(null);
    setPreview(null);
    for (const url of downloadUrlsRef.current.values()) URL.revokeObjectURL(url);
    downloadUrlsRef.current.clear();
    setSessionItems((current) => current.filter((item) => item.status === "pending"));
    try {
      await onClearHistory?.();
    } catch {
      // Host manages failure reconciliation; keep UI responsive.
    } finally {
      clearingHistoryRef.current = false;
      if (mounted.current) setClearingHistory(false);
    }
  };

  const activeTileMenu = useMemo(() => {
    if (!menu || typeof menu !== "object" || menu.kind !== "tile") return null;
    const item = items.find((entry) => entry.id === menu.itemId);
    if (!item || item.status === "pending") return null;
    return { item, anchor: menu.anchor };
  }, [menu, items]);

  const enhanceTitle = !onRewritePrompt ? t("composerMode.enhanceUnavailable")
    : rewritingHere ? t("composerMode.stopEnhance")
      : missingPrompt ? t("composerMode.enhanceEmpty")
        : t("composerMode.enhanceTitle", { model: rewriteModel?.label ?? "" });
  const dragDepth = useRef(0);
  const [draggingFiles, setDraggingFiles] = useState(false);
  const hasReferenceRoom = draft.references.length < limits.max;
  const resetDrag = useCallback(() => {
    dragDepth.current = 0;
    setDraggingFiles(false);
  }, []);
  useEffect(() => {
    resetDrag();
    window.addEventListener("dragend", resetDrag);
    window.addEventListener("drop", resetDrag);
    window.addEventListener("blur", resetDrag);
    return () => {
      window.removeEventListener("dragend", resetDrag);
      window.removeEventListener("drop", resetDrag);
      window.removeEventListener("blur", resetDrag);
    };
  }, [kind, preview, resetDrag]);
  const hasComposerFiles = (event: DragEvent<HTMLElement>) => !preview && !deleteTarget && !confirmClearHistory
    && event.currentTarget.contains(event.target as Node)
    && Boolean(event.dataTransfer?.types.includes("Files"));

  const KindIcon = KIND_ICON[kind];
  const panelId = `${idPrefix}-panel`;
  const shortcut = coarsePointer ? "" : typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘↵" : "Ctrl+↵";

  return (
    <div
      ref={containerRef}
      className="cm-container"
      data-has-limit={limitNotice ? "true" : undefined}
      onPlayCapture={(event) => {
        if (!visible && event.target instanceof HTMLMediaElement) {
          event.target.pause();
        }
      }}
      onDragEnterCapture={(event) => {
        if (!hasComposerFiles(event)) return;
        event.preventDefault();
        if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) {
          dragDepth.current += 1;
        }
        if (hasReferenceRoom) setDraggingFiles(true);
      }}
      onDragLeaveCapture={(event) => {
        if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
        if (event.relatedTarget instanceof Node) {
          resetDrag();
          return;
        }
        if (!hasComposerFiles(event)) return;
        dragDepth.current = Math.max(0, dragDepth.current - 1);
        if (!dragDepth.current) setDraggingFiles(false);
      }}
      onDragOverCapture={(event) => {
        if (!hasComposerFiles(event)) return;
        event.preventDefault();
        event.stopPropagation();
        event.dataTransfer.dropEffect = hasReferenceRoom ? "copy" : "none";
        if (hasReferenceRoom && !draggingFiles) setDraggingFiles(true);
      }}
      onDropCapture={(event) => {
        if (!hasComposerFiles(event)) return;
        event.preventDefault();
        event.stopPropagation();
        resetDrag();
        if (event.dataTransfer.files.length) addReferences(kind, Array.from(event.dataTransfer.files));
      }}
      onPaste={(event) => {
        if (preview || deleteTarget || confirmClearHistory) return;
        const target = event.target as HTMLElement | null;
        if (target?.closest('[role="menu"]')) return;
        const files = clipboardFiles(event.clipboardData);
        if (!files.length) return;
        event.preventDefault();
        addReferences(kind, files);
      }}
    >
      {limitNotice ? <div className="cm-limit-slot">{limitNotice}</div> : null}
      <div className="cm-scroll">
      <div className="cm-root">
        <div className="cm-form">
          <div role="tablist" aria-label={t("composerMode.mediaType")} className="cm-tabs">
            {(["image", "video"] as const).map((entry) => {
              const Icon = KIND_ICON[entry];
              return (
                <button key={entry} type="button" role="tab" id={`${idPrefix}-tab-${entry}`} aria-selected={kind === entry} aria-controls={panelId}
                  tabIndex={kind === entry ? 0 : -1} data-kind={entry} className="cm-tab"
                  onClick={() => { setKind(entry); setMenu(null); }}
                  onKeyDown={(event) => {
                    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                    event.preventDefault();
                    const next = entry === "image" ? "video" : "image";
                    setKind(next);
                    document.getElementById(`${idPrefix}-tab-${next}`)?.focus();
                  }}>
                  <Icon size={14} aria-hidden="true" />
                  {t(`composerMode.${entry}`)}
                </button>
              );
            })}
          </div>

          <div role="tabpanel" id={panelId} aria-labelledby={`${idPrefix}-tab-${kind}`} className="cm-panel">
            <div className="cm-hero" data-kind={kind}>
              <span className="cm-hero-icon" aria-hidden="true"><KindIcon size={18} /></span>
              <span className="cm-hero-text">
                <span className="cm-hero-title">{t(`composerMode.${kind}Headline`)}</span>
                <span className="cm-hero-summary">{t(`composerMode.${kind}Summary`)}</span>
              </span>
            </div>

            <ReferencePicker key={kind} kind={kind} references={draft.references} dragging={draggingFiles} notice={draft.notice}
              onAdd={(files) => addReferences(kind, files)} onRemove={removeReference} />

            <section className="cm-card cm-prompt" data-rewriting={rewritingHere || undefined}>
              <label className="cm-field-label" htmlFor={`${idPrefix}-prompt`}>{t("composerMode.prompt")}</label>
              <textarea
                ref={promptField}
                id={`${idPrefix}-prompt`}
                value={draft.prompt}
                readOnly={rewritingHere}
                aria-busy={rewritingHere || undefined}
                maxLength={8192}
                placeholder={t(`composerMode.${kind}Placeholder`)}
                onChange={(event) => { updateDraft(kind, { prompt: event.target.value, beforeRewrite: null }); if (rewriteError?.kind === kind) setRewriteError(null); }}
                onKeyDown={(event) => {
                  if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
                  if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) { event.preventDefault(); void generate(); }
                }}
                className="cm-prompt-field"
              />
              <div className="cm-prompt-foot">
                <div className="cm-wand" data-busy={rewritingHere || undefined}>
                  <button type="button" className="cm-wand-main" onClick={() => void rewrite()}
                    disabled={!onRewritePrompt || !rewriteModel || (!rewritingHere && (missingPrompt || !!rewriting))}
                    aria-label={rewritingHere ? t("composerMode.stopEnhance") : t("composerMode.enhance")} title={enhanceTitle}>
                    {rewritingHere
                      ? <LoaderCircle size={14} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
                      : <WandSparkles size={14} aria-hidden="true" />}
                    <span>{rewritingHere ? t("composerMode.enhancing") : t("composerMode.enhance")}</span>
                  </button>
                  <span className="cm-wand-divider" aria-hidden="true" />
                  <button ref={modelMenuAnchor} type="button" className="cm-wand-menu" disabled={!rewriteModels.length || rewritingHere}
                    onClick={() => setMenu((open) => open === "rewrite-model" ? null : "rewrite-model")}
                    aria-haspopup="menu" aria-expanded={menu === "rewrite-model"}
                    aria-label={t("composerMode.chooseRewriteModel")} title={rewriteModel ? `${t("composerMode.rewriteModel")}: ${rewriteModel.label}` : t("composerMode.chooseRewriteModel")}>
                    {rewriteModel ? <ModelBrandIcon model={rewriteModel} className="h-3 w-3" /> : null}
                    <ChevronDown size={12} aria-hidden="true" />
                  </button>
                </div>
                {draft.beforeRewrite !== null && !rewritingHere ? (
                  <button type="button" className="cm-undo" onClick={() => updateDraft(kind, { prompt: draft.beforeRewrite ?? "", beforeRewrite: null })}
                    title={t("composerMode.undoEnhanceLabel")} aria-label={t("composerMode.undoEnhanceLabel")}>
                    <Undo2 size={12} aria-hidden="true" />{t("composerMode.undoEnhance")}
                  </button>
                ) : null}
                <span className="cm-prompt-count" aria-hidden="true">{draft.prompt.length ? draft.prompt.length.toLocaleString() : ""}</span>
              </div>
              {rewriteError?.kind === kind ? (
                <p className="cm-notice" role="alert">
                  <TriangleAlert size={12} aria-hidden="true" />
                  {rewriteError.detail ? `${t("composerMode.enhanceFailed")} ${rewriteError.detail}` : t("composerMode.enhanceFailed")}
                </p>
              ) : null}
              {menu === "rewrite-model" ? (
                <RewriteModelMenu anchor={modelMenuAnchor} models={rewriteModels} selectedId={rewriteModel?.id ?? ""}
                  onSelect={(id) => { setChosenRewriteModelId(id); setRewriteError(null); }} onClose={closeMenu} />
              ) : null}
            </section>

            <button ref={aspectAnchor} type="button" className="cm-card cm-field-button"
              onClick={() => setMenu((open) => open === "aspect" ? null : "aspect")}
              aria-haspopup="menu" aria-expanded={menu === "aspect"}>
              <span className="cm-field-button-text">
                <span className="cm-field-label">{t("composerMode.aspectRatio")}</span>
                <span className="cm-field-value">
                  <RatioGlyph ratio={effectiveAspectRatio} />
                  {isAutoAspectRatio ? `${t("composerMode.aspectRatioAuto")} (${effectiveAspectRatio})` : effectiveAspectRatio}
                  <span className="cm-field-value-note">{t(`composerMode.${ratioShape(effectiveAspectRatio)}`)}</span>
                </span>
              </span>
              <ChevronRight size={15} aria-hidden="true" className="cm-field-button-chevron" />
            </button>
            {menu === "aspect" ? (
              <AspectRatioMenu anchor={aspectAnchor} ratios={ratios[kind]} value={draft.aspectRatio}
                resolvedAutoRatio={resolvedAutoRatio}
                onSelect={(ratio) => updateDraft(kind, { aspectRatio: ratio })} onClose={closeMenu} />
            ) : null}

            {kind === "image" && imageQualityModes ? (() => {
              const qualityOptions: readonly ImageQuality[] = imageUltraEnabled
                ? ["fast", "quality", "ultra"]
                : ["fast", "quality"];
              const selectedQuality: ImageQuality = resolveComposerImageQuality(draft.imageQuality, {
                imageQualityModes,
                freeTier,
                imageUltraEnabled,
              });
              return (
                <div className="cm-card cm-segmented-card" role="group" aria-label={t("composerMode.quality")}>
                  <span className="cm-field-label">{t("composerMode.quality")}</span>
                  <div className="cm-segmented">
                    {qualityOptions.map((option) => {
                      const locked = freeTier && option !== "fast";
                      const label = t(
                        option === "fast"
                          ? "composerMode.qualityFast"
                          : option === "quality"
                            ? "composerMode.qualityQuality"
                            : "composerMode.qualityUltra",
                      );
                      const lockedTitle = locked ? t("composerMode.paidOption", { label }) : undefined;
                      return (
                        <button
                          key={option}
                          type="button"
                          className="cm-segment"
                          data-locked={locked ? "true" : undefined}
                          aria-pressed={!locked && selectedQuality === option}
                          aria-label={lockedTitle}
                          title={lockedTitle}
                          onClick={() => {
                            if (locked) {
                              onLimitHit?.({ kind: "media_tier" });
                              return;
                            }
                            updateDraft("image", { imageQuality: option });
                          }}
                        >
                          {locked ? <Lock size={11} aria-hidden="true" className="cm-segment-lock" /> : null}
                          <span>{label}</span>
                        </button>
                      );
                    })}
                  </div>
                  {freeTier ? (
                    <p className="cm-segmented-hint">
                      {t(imageUltraEnabled ? "composerMode.freeQualityUltraHint" : "composerMode.freeQualityHint")}
                    </p>
                  ) : null}
                </div>
              );
            })() : null}

            {kind === "video" && videoDurationsSeconds && videoDurationsSeconds.length > 1 ? (() => {
              const selectableDurations = freeTier
                ? videoDurationsSeconds.filter((seconds) => seconds <= 5)
                : videoDurationsSeconds;
              const fallbackDuration = selectableDurations.includes(5)
                ? 5
                : (selectableDurations[0] ?? videoDurationsSeconds[0]!);
              const selectedDuration = selectableDurations.includes(draft.videoDurationSeconds)
                ? draft.videoDurationSeconds
                : fallbackDuration;
              const hasLockedDurations = freeTier && videoDurationsSeconds.some((seconds) => seconds > 5);
              return (
                <div className="cm-card cm-segmented-card" role="group" aria-label={t("composerMode.duration")}>
                  <span className="cm-field-label">{t("composerMode.duration")}</span>
                  <div className="cm-segmented">
                    {videoDurationsSeconds.map((seconds) => {
                      const locked = freeTier && seconds > 5;
                      const label = t("composerMode.durationSeconds", { seconds });
                      const lockedTitle = locked ? t("composerMode.paidOption", { label }) : undefined;
                      return (
                        <button
                          key={seconds}
                          type="button"
                          className="cm-segment"
                          data-locked={locked ? "true" : undefined}
                          aria-pressed={!locked && selectedDuration === seconds}
                          aria-label={lockedTitle}
                          title={lockedTitle}
                          onClick={() => {
                            if (locked) {
                              onLimitHit?.({ kind: "media_tier" });
                              return;
                            }
                            updateDraft("video", { videoDurationSeconds: seconds });
                          }}
                        >
                          {locked ? <Lock size={11} aria-hidden="true" className="cm-segment-lock" /> : null}
                          <span>{label}</span>
                        </button>
                      );
                    })}
                  </div>
                  {hasLockedDurations ? (
                    <p className="cm-segmented-hint">{t("composerMode.freeDurationHint")}</p>
                  ) : null}
                </div>
              );
            })() : null}
          </div>

          <div className="cm-generate-dock">
            {(() => {
              const activeQuality: ImageQuality = resolveComposerImageQuality(draft.imageQuality, {
                imageQualityModes,
                freeTier,
                imageUltraEnabled,
              });
              const availableDurations = freeTier && videoDurationsSeconds?.length
                ? videoDurationsSeconds.filter((seconds) => seconds <= 5)
                : videoDurationsSeconds;
              const activeDuration = availableDurations?.length
                ? (availableDurations.includes(draft.videoDurationSeconds)
                    ? draft.videoDurationSeconds
                    : (availableDurations.includes(5) ? 5 : availableDurations[0]!))
                : 5;
              const livePrice = kind === "image"
                ? (imageMicrousdPerMegapixelStep && imageMicrousdPerMegapixelStep > 0
                    ? formatMediaPrice(estimateImageMicrousd(effectiveAspectRatio, imageQualityModes ? activeQuality : "fast", imageMicrousdPerMegapixelStep))
                    : priceLabels.image)
                : (videoPriceMicrousdPerSecond && videoPriceMicrousdPerSecond > 0
                    ? formatMediaPrice(videoPriceMicrousdPerSecond * activeDuration)
                    : priceLabels.video);
              return (
                <button type="button" className="cm-generate" onClick={() => void generate()}
                  aria-disabled={generateBlocker ? true : undefined} title={generateBlocker ?? (shortcut ? `${t(`composerMode.generate${kind === "image" ? "Image" : "Video"}`)} (${shortcut})` : undefined)}>
                  <Sparkles size={16} aria-hidden="true" />
                  <span>{t(kind === "image" ? "composerMode.generateImage" : "composerMode.generateVideo")}</span>
                  {livePrice ? <span className="cm-generate-price">{livePrice}</span> : null}
                </button>
              );
            })()}
            {generateBlocker && (!onGenerate || !kindSupported || (!missingPrompt && (missingReference || !rewritingHere)))
              ? <p className="cm-generate-hint">{generateBlocker}</p> : null}
          </div>
        </div>

        <section className="cm-history" aria-labelledby={`${idPrefix}-history`}>
          <div className="cm-history-head">
            <h2 id={`${idPrefix}-history`} className="cm-history-title">{t("composerMode.history")}</h2>
            {totalCount ? <span className="cm-history-count">{totalCount}</span> : null}
            {onClearHistory && (clearableCount > 0 || clearingHistory) ? (
              <button
                type="button"
                className="cm-history-clear"
                disabled={clearingHistory}
                aria-busy={clearingHistory || undefined}
                onClick={() => {
                  if (clearingHistoryRef.current) return;
                  setMenu(null);
                  setConfirmClearHistory(true);
                }}
              >
                {clearingHistory
                  ? <LoaderCircle size={13} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
                  : <Trash2 size={13} aria-hidden="true" />}
                <span>{clearingHistory ? t("composerMode.deletingAll") : t("composerMode.deleteAll")}</span>
              </button>
            ) : null}
          </div>
          {items.length ? (
            <>
              <ul className="cm-history-grid">
                {items.map((item) => {
                  const isPersisted = historyIds.has(item.id);
                  const canDelete = isPersisted ? Boolean(onDismissHistoryItem) : true;
                  const canDownload = item.status !== "failed" && (Boolean(item.url) || Boolean(onLoadHistoryMedia) || (item.kind === "image" && Boolean(onLoadHistoryReference)));
                  const cancel = isPersisted
                    ? onCancelPendingItem
                    : (entry: MediaHistoryItem) => {
                        generationControllers.current.get(entry.id)?.abort();
                        generationControllers.current.delete(entry.id);
                        setSessionItems((current) => current.filter((own) => own.id !== entry.id));
                      };
                  return (
                    <HistoryTile
                      key={item.id}
                      item={item}
                      onReuse={reuse}
                      onOpen={setPreview}
                      onUseAsReference={(entry) => void addFromHistory(entry)}
                      canOpenMenu={canDownload || canDelete}
                      menuOpen={activeTileMenu?.item.id === item.id}
                      onOpenMenu={(entry, anchor) => {
                        setMenu((current) => (
                          current && typeof current === "object" && current.kind === "tile" && current.itemId === entry.id
                            ? null
                            : { kind: "tile", itemId: entry.id, anchor }
                        ));
                      }}
                      onCancel={cancel}
                      onEnsure={isPersisted ? onEnsureHistoryItem : undefined}
                      canUseLoadingAsReference={isPersisted && Boolean(onLoadHistoryReference)}
                    />
                  );
                })}
              </ul>
              {historyHasMore || historyLoadingMore ? (
                <HistoryMoreFooter
                  hasMore={historyHasMore}
                  loadingMore={historyLoadingMore}
                  onLoadMore={onLoadMoreHistory}
                />
              ) : null}
            </>
          ) : historyLoading ? (
            <div className="cm-history-empty" role="status">
              <LoaderCircle size={18} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
              <p className="cm-history-empty-body">{t("composerMode.loadingHistory")}</p>
            </div>
          ) : (
            <div className="cm-history-empty">
              <span className="cm-history-empty-art" aria-hidden="true">
                <span data-kind="image"><ImageIcon size={18} /></span>
                <span data-kind="video"><Clapperboard size={18} /></span>
              </span>
              <p className="cm-history-empty-title">{t("composerMode.emptyTitle")}</p>
              <p className="cm-history-empty-body">{t("composerMode.emptyBody")}</p>
            </div>
          )}
        </section>
      </div>
      </div>
      {activeTileMenu ? (
        <TileActionsMenu
          anchor={activeTileMenu.anchor}
          downloading={downloadingId === activeTileMenu.item.id}
          canDownload={
            activeTileMenu.item.status !== "failed"
            && (Boolean(activeTileMenu.item.url)
              || Boolean(onLoadHistoryMedia)
              || (activeTileMenu.item.kind === "image" && Boolean(onLoadHistoryReference)))
          }
          canDelete={historyIds.has(activeTileMenu.item.id) ? Boolean(onDismissHistoryItem) : true}
          onDownload={() => void downloadFromHistory(activeTileMenu.item)}
          onDelete={() => setDeleteTarget(activeTileMenu.item)}
          onClose={closeMenu}
        />
      ) : null}
      {deleteTarget ? (
        <ComposerDeleteDialog
          item={deleteTarget}
          onCancel={() => setDeleteTarget(null)}
          onConfirm={() => confirmDelete(deleteTarget)}
        />
      ) : null}
      {confirmClearHistory && clearableCount > 0 ? (
        <ComposerClearHistoryDialog
          count={clearableCount}
          onCancel={() => setConfirmClearHistory(false)}
          onConfirm={() => void confirmClearAll()}
        />
      ) : null}
      {preview?.url ? (
        <ImagePreviewDialog
          name={preview.prompt}
          src={previewFull?.id === preview.id ? previewFull.url : preview.url}
          saveName={downloadFilename(preview, previewFull?.id === preview.id ? previewFull.mimeType : undefined)}
          canSave={!hasFullReferenceLoader || previewFull?.id === preview.id}
          onClose={() => { setPreviewFull(null); setPreview(null); }}
        />
      ) : null}
    </div>
  );
});
