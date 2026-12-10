/** @jsxRuntime automatic */
import {
  Check,
  ChevronDown,
  ChevronRight,
  Clapperboard,
  CornerUpLeft,
  ImageIcon,
  ImagePlus,
  LoaderCircle,
  MessageSquare,
  Play,
  Plus,
  Search,
  Sparkles,
  TriangleAlert,
  Undo2,
  WandSparkles,
  X,
} from "lucide-react";
import {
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
import { useChatLocale } from "./ChatLocale";
import { ImagePreviewDialog } from "./ImagePreviewDialog";
import type { ChatMessageKey } from "./messages";
import { ModelBrandIcon } from "./ModelBrandIcon";
import { compareModelPreference, defaultModelRank } from "./modelPreferences";
import type { ProviderModel } from "./types";
import { COARSE_POINTER_QUERY, useMediaQuery } from "./useMediaQuery";

export type MediaKind = "image" | "video";

/** The ratios the image tool accepts today. */
export const COMPOSER_IMAGE_ASPECT_RATIOS = ["1:1", "2:3", "3:2", "3:4", "4:3", "9:16", "16:9", "1:2", "2:1", "9:21", "21:9"] as const;
/** The ratios the video tool accepts today. */
export const COMPOSER_VIDEO_ASPECT_RATIOS = ["1:1", "16:9", "9:16"] as const;

/** Image references are optional; video needs one or two. */
const REFERENCE_LIMITS: Record<MediaKind, { min: number; max: number }> = {
  image: { min: 0, max: 5 },
  video: { min: 1, max: 2 },
};
/** Generation references are PNG or JPEG, like chat image uploads. */
const REFERENCE_TYPES = ["image/png", "image/jpeg"];

export interface MediaGenerationRequest {
  kind: MediaKind;
  prompt: string;
  aspectRatio: string;
  /** In order: the prompt can refer to them as reference 1, 2, … */
  references: File[];
}

export interface MediaGenerationProgress {
  stage: "queued" | "generating" | "finishing";
  percent: number;
  queue?: { position: number; estimatedWaitSeconds?: number };
}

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
  id: string;
  kind: MediaKind;
  prompt: string;
  aspectRatio: string;
  status: "pending" | "ready" | "failed";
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
  /** True while the host is decrypting/hydrating saved composer history. */
  historyLoading?: boolean;
  /** Called when the user dismisses a persisted history item. */
  onDismissHistoryItem?: (item: MediaHistoryItem) => void | Promise<void>;
  /** Absent until the host connects prompt rewriting; the wand is then disabled. */
  onRewritePrompt?: (request: PromptRewriteRequest, options: PromptRewriteOptions) => Promise<string>;
  /** Absent until the host connects generation; Generate is then disabled. */
  onGenerate?: (request: MediaGenerationRequest, options?: MediaGenerationOptions) => Promise<MediaGenerationResult>;
  /** Per-kind capability flags; false disables Generate on that tab with an honest notice. */
  supportedKinds?: Partial<Record<MediaKind, boolean>>;
  /** Exact price text from the host's pricing, such as "$0.50". Omitted when unknown. */
  priceLabels?: Partial<Record<MediaKind, string>>;
  aspectRatios?: Partial<Record<MediaKind, readonly string[]>>;
  /** Whether Composer Mode is currently visible; hiding closes portalled menus. */
  visible?: boolean;
  /** True when the host manages pending/failed generation items in history. */
  hostManagesPending?: boolean;
  /** Called when the user cancels a host-managed pending item in history. */
  onCancelPendingItem?: (item: MediaHistoryItem) => void;
}

interface Reference {
  id: string;
  file: File;
  url: string;
}

interface Draft {
  prompt: string;
  references: Reference[];
  aspectRatio: string;
  /** The prompt before the last rewrite, until the user edits the rewrite. */
  beforeRewrite: string | null;
  notice: ChatMessageKey | null;
}

const KIND_ICON = { image: ImageIcon, video: Clapperboard } as const;

let nextLocalId = 0;
const localId = () => (typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `cm-${Date.now()}-${++nextLocalId}`);

function ratioParts(ratio: string): [number, number] {
  const [width, height] = ratio.split(":").map(Number);
  return [width || 1, height || 1];
}

function ratioShape(ratio: string): "square" | "portrait" | "landscape" {
  const [width, height] = ratioParts(ratio);
  return width === height ? "square" : width < height ? "portrait" : "landscape";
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

/**
 * A menu that floats above the stage. It is portalled and fixed so the
 * scrolling form never clips it, and it flips above its trigger when the
 * space below is short.
 */
function FloatingMenu({ anchor, label, width, align = "start", onClose, children }: {
  anchor: RefObject<HTMLElement | null>;
  label: string;
  width: number;
  align?: "start" | "end";
  onClose: () => void;
  children: ReactNode;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ top: number; left: number; width: number; maxHeight: number } | null>(null);

  useLayoutEffect(() => {
    const measure = () => {
      const trigger = anchor.current;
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
  }, [anchor, width, align]);

  useEffect(() => {
    const outside = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!menu.current?.contains(target) && !anchor.current?.contains(target)) onClose();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229 || event.key !== "Escape") return;
      event.stopPropagation();
      onClose();
      anchor.current?.focus({ preventScroll: true });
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
      ?? panel?.querySelector<HTMLElement>('[role="menuitemradio"]');
    target?.focus({ preventScroll: true });
    target?.scrollIntoView?.({ block: "nearest" });
  }, [placed]);

  const moveFocus = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (!["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    if ((event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement)
      && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    const items = Array.from(menu.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]:not(:disabled)') ?? []);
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

function AspectRatioMenu({ anchor, ratios, value, onSelect, onClose }: {
  anchor: RefObject<HTMLElement | null>;
  ratios: readonly string[];
  value: string;
  onSelect: (ratio: string) => void;
  onClose: () => void;
}) {
  const { t } = useChatLocale();
  return (
    <FloatingMenu anchor={anchor} label={t("composerMode.aspectRatio")} width={ratios.length > 4 ? 312 : 236} align="end" onClose={onClose}>
      <div className="cm-ratio-grid" data-count={ratios.length}>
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

function ReferencePicker({ kind, references, onAdd, onRemove, notice }: {
  kind: MediaKind;
  references: Reference[];
  onAdd: (files: File[]) => void;
  onRemove: (id: string) => void;
  notice: ChatMessageKey | null;
}) {
  const { t } = useChatLocale();
  const input = useRef<HTMLInputElement>(null);
  const [dragging, setDragging] = useState(false);
  const limits = REFERENCE_LIMITS[kind];
  const room = references.length < limits.max;
  const requirement = limits.min > 0 ? t("composerMode.requiredRange") : t("composerMode.optionalUpTo", { count: limits.max });
  const drop = (event: DragEvent<HTMLElement>) => {
    event.preventDefault();
    event.stopPropagation();
    setDragging(false);
    if (event.dataTransfer.files.length) onAdd(Array.from(event.dataTransfer.files));
  };
  const dragOver = (event: DragEvent<HTMLElement>) => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    event.stopPropagation();
    if (room) setDragging(true);
  };
  return (
    <section className="cm-card cm-references" data-dragging={dragging || undefined}
      onDragOver={dragOver}
      onDragLeave={(event) => {
        if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
        setDragging(false);
      }}
      onDrop={drop}
      aria-label={t("composerMode.references")}>
      <input ref={input} type="file" hidden multiple accept={REFERENCE_TYPES.join(",")} aria-label={t("composerMode.chooseReferences")}
        onChange={(event) => { const files = Array.from(event.target.files ?? []); event.target.value = ""; onAdd(files); }} />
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
                <img src={reference.url} alt={t("composerMode.referenceLabel", { index: index + 1 })} draggable={false} />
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

function HistoryTile({ item, onReuse, onUseAsReference, onDismiss, onCancel, onOpen }: {
  item: MediaHistoryItem;
  onReuse: (item: MediaHistoryItem) => void;
  onUseAsReference?: (item: MediaHistoryItem) => void;
  onDismiss?: (item: MediaHistoryItem) => void;
  onCancel?: (item: MediaHistoryItem) => void;
  onOpen: (item: MediaHistoryItem) => void;
}) {
  const { t } = useChatLocale();
  const [width, height] = ratioParts(item.aspectRatio);
  const KindIcon = KIND_ICON[item.kind];
  return (
    <li className="cm-tile" data-status={item.status} data-kind={item.kind}>
      <div className="cm-tile-media" style={{ aspectRatio: `${width} / ${height}` }}>
        {item.status === "ready" && item.url ? (
          item.kind === "video" ? (
            <TileVideo src={item.url} poster={item.posterUrl} label={item.prompt} />
          ) : (
            <button type="button" className="cm-tile-open" onClick={() => onOpen(item)} aria-label={t("composerMode.openImage", { prompt: item.prompt })}>
              <img src={item.url} alt="" draggable={false} />
            </button>
          )
        ) : item.status === "pending" ? (
          <div className="cm-tile-pending" role="status">
            <span className="cm-tile-shimmer" aria-hidden="true" />
            <LoaderCircle size={18} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
            <span>
              {item.progress?.stage === "queued"
                ? (item.progress.queue?.position
                  ? t("composerMode.queuedPosition", { position: item.progress.queue.position })
                  : t("composerMode.queued"))
                : item.progress?.stage === "finishing"
                  ? t("composerMode.finishing")
                  : item.progress?.stage === "generating" && item.progress.percent > 0
                    ? t("composerMode.generatingPercent", { percent: item.progress.percent })
                    : t("composerMode.generating")}
            </span>
          </div>
        ) : (
          <div className="cm-tile-failed" role="alert">
            <TriangleAlert size={16} aria-hidden="true" />
            <span>{item.error || t("composerMode.failed")}</span>
          </div>
        )}
        <span className="cm-tile-badge" aria-hidden="true"><KindIcon size={11} />{item.aspectRatio}</span>
        {item.status === "pending" ? (
          onCancel ? (
            <button type="button" className="cm-tile-dismiss" onClick={() => onCancel(item)} aria-label={t("composerMode.cancelGeneration")} title={t("composerMode.cancelGeneration")}>
              <X size={12} aria-hidden="true" />
            </button>
          ) : null
        ) : onDismiss ? (
          <button type="button" className="cm-tile-dismiss" onClick={() => onDismiss(item)} aria-label={t("composerMode.dismiss")} title={t("composerMode.dismiss")}>
            <X size={12} aria-hidden="true" />
          </button>
        ) : null}
      </div>
      <div className="cm-tile-foot">
        <p className="cm-tile-prompt" title={item.prompt}>{item.prompt}</p>
        <div className="cm-tile-actions">
          <button type="button" className="cm-icon-button" onClick={() => onReuse(item)} aria-label={t("composerMode.reusePrompt")} title={t("composerMode.reusePrompt")}>
            <CornerUpLeft size={14} aria-hidden="true" />
          </button>
          {onUseAsReference && item.kind === "image" && item.status === "ready" ? (
            <button type="button" className="cm-icon-button" onClick={() => onUseAsReference(item)} aria-label={t("composerMode.useAsReference")} title={t("composerMode.useAsReference")}>
              <ImagePlus size={14} aria-hidden="true" />
            </button>
          ) : null}
        </div>
      </div>
    </li>
  );
}

/** Composer mode hides the chat sidebar, so the way back lives in each app's stage header. */
export function BackToChatButton({ onClick, className }: { onClick: () => void; className?: string }) {
  const { t } = useChatLocale();
  return (
    <button type="button" className={className ? `cm-exit ${className}` : "cm-exit"} onClick={onClick} data-composer-mode-exit>
      <MessageSquare size={14} aria-hidden="true" />
      <span>{t("composerMode.backToChat")}</span>
    </button>
  );
}

const emptyDraft = (aspectRatio: string): Draft => ({ prompt: "", references: [], aspectRatio, beforeRewrite: null, notice: null });

export function ComposerModeView({
  models,
  defaultRewriteModelId,
  history = [],
  historyLoading = false,
  onDismissHistoryItem,
  onRewritePrompt,
  onGenerate,
  supportedKinds,
  priceLabels = {},
  aspectRatios = {},
  visible = true,
  hostManagesPending = false,
  onCancelPendingItem,
}: ComposerModeViewProps) {
  const { t } = useChatLocale();
  const idPrefix = useId();
  const coarsePointer = useMediaQuery(COARSE_POINTER_QUERY);
  const ratios: Record<MediaKind, readonly string[]> = {
    image: aspectRatios.image?.length ? aspectRatios.image : COMPOSER_IMAGE_ASPECT_RATIOS,
    video: aspectRatios.video?.length ? aspectRatios.video : COMPOSER_VIDEO_ASPECT_RATIOS,
  };
  const [kind, setKind] = useState<MediaKind>("image");
  const [drafts, setDrafts] = useState<Record<MediaKind, Draft>>(() => ({
    image: emptyDraft(ratios.image.includes("1:1") ? "1:1" : ratios.image[0]!),
    video: emptyDraft(ratios.video.includes("1:1") ? "1:1" : ratios.video[0]!),
  }));
  const draft = drafts[kind];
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
  const rewriteModel = rewriteModels.find((model) => model.id === chosenRewriteModelId)
    ?? (hasReferences
      ? (preferredRewriteDefault?.supportsImages ? preferredRewriteDefault : rewriteModels.find((model) => model.supportsImages))
      : preferredRewriteDefault)
    ?? preferredRewriteDefault
    ?? rewriteModels[0];

  const [menu, setMenu] = useState<"rewrite-model" | "aspect" | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  useEffect(() => {
    if (!visible) setMenu(null);
  }, [visible]);
  const modelMenuAnchor = useRef<HTMLButtonElement>(null);
  const aspectAnchor = useRef<HTMLButtonElement>(null);
  const promptField = useRef<HTMLTextAreaElement>(null);

  const [rewriting, setRewriting] = useState<{ kind: MediaKind; original: string; controller: AbortController } | null>(null);
  const [rewriteError, setRewriteError] = useState<MediaKind | null>(null);
  const rewritingHere = rewriting?.kind === kind;

  const [sessionItems, setSessionItems] = useState<MediaHistoryItem[]>([]);
  const [preview, setPreview] = useState<MediaHistoryItem | null>(null);
  const generationControllers = useRef(new Map<string, AbortController>());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const historyIds = useMemo(() => new Set(history.map((item) => item.id)), [history]);
  useEffect(() => {
    setSessionItems((current) => (current.some((item) => item.status === "ready" && historyIds.has(item.id))
      ? current.filter((item) => !(item.status === "ready" && historyIds.has(item.id)))
      : current));
  }, [historyIds]);
  const items = useMemo(
    () => [...sessionItems.filter((item) => !historyIds.has(item.id)), ...history],
    [sessionItems, history, historyIds],
  );

  useEffect(() => {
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

  const addReferences = (target: MediaKind, files: File[]) => {
    const limits = REFERENCE_LIMITS[target];
    const current = latestDrafts.current[target].references;
    const images = files.filter((file) => REFERENCE_TYPES.includes(file.type));
    const accepted = images.slice(0, Math.max(0, limits.max - current.length));
    const notice: ChatMessageKey | null = images.length < files.length ? "composerMode.unsupportedFile"
      : accepted.length < images.length ? "composerMode.tooManyReferences" : null;
    const added = accepted.map((file) => {
      const url = URL.createObjectURL(file);
      objectUrls.current.add(url);
      return { id: localId(), file, url };
    });
    const references = [...current, ...added];
    latestDrafts.current = {
      ...latestDrafts.current,
      [target]: { ...latestDrafts.current[target], references, notice },
    };
    updateDraft(target, { references, notice });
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
      const references = drafts[target].references.map((reference) => reference.file);
      const result = await onRewritePrompt(
        {
          kind: target, prompt: original, modelId: rewriteModel.id, aspectRatio: drafts[target].aspectRatio,
          referenceCount: references.length, references,
        },
        { signal: controller.signal, onText: (text) => { if (!controller.signal.aborted) updateDraft(target, { prompt: text }); } },
      );
      if (controller.signal.aborted) return;
      const rewritten = result.trim();
      updateDraft(target, { prompt: rewritten || original, beforeRewrite: rewritten && rewritten !== original ? original : null });
    } catch {
      if (controller.signal.aborted) return;
      updateDraft(target, { prompt: original });
      setRewriteError(target);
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
    const request: MediaGenerationRequest = {
      kind, prompt: draft.prompt.trim(), aspectRatio: draft.aspectRatio, references: draft.references.map((reference) => reference.file),
    };
    updateDraft(kind, { beforeRewrite: null });
    if (hostManagesPending) {
      try {
        await onGenerate(request);
      } catch {
        // The host owns pending and failed tile state in history.
      }
      return;
    }
    const id = localId();
    const controller = new AbortController();
    generationControllers.current.set(id, controller);
    setSessionItems((current) => [{ id, kind, prompt: request.prompt, aspectRatio: request.aspectRatio, status: "pending", createdAt: Date.now() }, ...current]);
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
    if (!item.url) return;
    const target = kind;
    try {
      const response = await fetch(item.url);
      if (!response.ok) throw new Error("Failed to load reference image.");
      const blob = await response.blob();
      const rawType = (blob.type || response.headers.get("content-type")?.split(";", 1)[0]?.trim() || "").toLowerCase();
      if (!REFERENCE_TYPES.includes(rawType) || blob.size === 0) {
        throw new Error("Unsupported reference image.");
      }
      if (!mounted.current) return;
      addReferences(target, [new File([blob], `reference-${item.id}.${rawType === "image/jpeg" ? "jpg" : "png"}`, { type: rawType })]);
    } catch {
      if (mounted.current) updateDraft(target, { notice: "composerMode.unsupportedFile" });
    }
  };

  const enhanceTitle = !onRewritePrompt ? t("composerMode.enhanceUnavailable")
    : rewritingHere ? t("composerMode.stopEnhance")
      : missingPrompt ? t("composerMode.enhanceEmpty")
        : t("composerMode.enhanceTitle", { model: rewriteModel?.label ?? "" });
  const KindIcon = KIND_ICON[kind];
  const panelId = `${idPrefix}-panel`;
  const shortcut = coarsePointer ? "" : typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘↵" : "Ctrl+↵";

  return (
    <div className="cm-container">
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

            <ReferencePicker key={kind} kind={kind} references={draft.references} notice={draft.notice}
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
                onChange={(event) => { updateDraft(kind, { prompt: event.target.value, beforeRewrite: null }); if (rewriteError === kind) setRewriteError(null); }}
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
              {rewriteError === kind ? <p className="cm-notice" role="alert"><TriangleAlert size={12} aria-hidden="true" />{t("composerMode.enhanceFailed")}</p> : null}
              {menu === "rewrite-model" ? (
                <RewriteModelMenu anchor={modelMenuAnchor} models={rewriteModels} selectedId={rewriteModel?.id ?? ""}
                  onSelect={setChosenRewriteModelId} onClose={closeMenu} />
              ) : null}
            </section>

            <button ref={aspectAnchor} type="button" className="cm-card cm-field-button"
              onClick={() => setMenu((open) => open === "aspect" ? null : "aspect")}
              aria-haspopup="menu" aria-expanded={menu === "aspect"}>
              <span className="cm-field-button-text">
                <span className="cm-field-label">{t("composerMode.aspectRatio")}</span>
                <span className="cm-field-value">
                  <RatioGlyph ratio={draft.aspectRatio} />
                  {draft.aspectRatio}
                  <span className="cm-field-value-note">{t(`composerMode.${ratioShape(draft.aspectRatio)}`)}</span>
                </span>
              </span>
              <ChevronRight size={15} aria-hidden="true" className="cm-field-button-chevron" />
            </button>
            {menu === "aspect" ? (
              <AspectRatioMenu anchor={aspectAnchor} ratios={ratios[kind]} value={draft.aspectRatio}
                onSelect={(ratio) => updateDraft(kind, { aspectRatio: ratio })} onClose={closeMenu} />
            ) : null}
          </div>

          <div className="cm-generate-dock">
            <button type="button" className="cm-generate" onClick={() => void generate()}
              aria-disabled={generateBlocker ? true : undefined} title={generateBlocker ?? (shortcut ? `${t(`composerMode.generate${kind === "image" ? "Image" : "Video"}`)} (${shortcut})` : undefined)}>
              <Sparkles size={16} aria-hidden="true" />
              <span>{t(kind === "image" ? "composerMode.generateImage" : "composerMode.generateVideo")}</span>
              {priceLabels[kind] ? <span className="cm-generate-price">{priceLabels[kind]}</span> : null}
            </button>
            {generateBlocker && (!onGenerate || !kindSupported || (!missingPrompt && (missingReference || !rewritingHere)))
              ? <p className="cm-generate-hint">{generateBlocker}</p> : null}
          </div>
        </div>

        <section className="cm-history" aria-labelledby={`${idPrefix}-history`}>
          <div className="cm-history-head">
            <h2 id={`${idPrefix}-history`} className="cm-history-title">{t("composerMode.history")}</h2>
            {items.length ? <span className="cm-history-count">{items.length}</span> : null}
          </div>
          {items.length ? (
            <ul className="cm-history-grid">
              {items.map((item) => {
                const isPersisted = historyIds.has(item.id);
                const dismiss = !isPersisted || onDismissHistoryItem
                  ? (entry: MediaHistoryItem) => {
                      setSessionItems((current) => current.filter((own) => own.id !== entry.id));
                      setPreview((current) => (current?.id === entry.id ? null : current));
                      if (isPersisted) void onDismissHistoryItem?.(entry);
                    }
                  : undefined;
                const cancel = isPersisted
                  ? onCancelPendingItem
                  : (entry: MediaHistoryItem) => {
                      generationControllers.current.get(entry.id)?.abort();
                      generationControllers.current.delete(entry.id);
                      setSessionItems((current) => current.filter((own) => own.id !== entry.id));
                    };
                return (
                  <HistoryTile key={item.id} item={item} onReuse={reuse} onOpen={setPreview}
                    onUseAsReference={(entry) => void addFromHistory(entry)}
                    onDismiss={dismiss}
                    onCancel={cancel} />
                );
              })}
            </ul>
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
      {preview?.url ? <ImagePreviewDialog name={preview.prompt} src={preview.url} onClose={() => setPreview(null)} /> : null}
    </div>
  );
}
