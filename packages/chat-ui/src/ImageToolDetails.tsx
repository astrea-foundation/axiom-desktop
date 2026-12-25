/** @jsxRuntime automatic */
import { LoaderCircle } from "lucide-react";
import { Fragment, useEffect, useState, type ReactNode } from "react";
import { useChatLocale } from "./ChatLocale";
import { useChatHost, type ChatHost } from "./ChatHost";
import { ImagePreviewDialog } from "./ImagePreviewDialog";
import { useImageBlobUrl } from "./imageBlobCache";
import { generatedMediaFilename, uploadedImageFilename } from "./mediaFilename";
import type { ImageRequestSummary, VideoRequestSummary, ViewedVideoFramesSummary } from "./toolPresentation";

type ResolvedImage = { mimeType: string; data: string; name: string; origin: string; saveName: string };

const MIME = /^image\/(?:png|jpeg|webp|gif)$/;
const ORIGIN_LABELS: Record<string, string> = { uploaded: "Uploaded image", generated: "Generated image", edited: "Edited image" };
// Resolved images are immutable for a thread-local ID, so expanding the same
// card again (or another card showing the same reference) reuses the bytes.
const MAX_CACHED_IMAGES = 12;
const retirePreviews = new Set<() => void>();
let cache = new Map<string, Promise<ResolvedImage>>();

/** Forget decrypted previews, e.g. when a web vault locks or changes account. */
export function clearConversationImages(): void {
  cache.clear();
  cache = new Map();
  for (const retire of retirePreviews) retire();
  retirePreviews.clear();
}

function resolveCached(host: ChatHost, threadId: string, imageId: string): Promise<ResolvedImage> {
  const key = `${threadId}\0${imageId}`;
  const cached = cache.get(key);
  if (cached) {
    cache.delete(key);
    cache.set(key, cached);
    return cached;
  }
  const owner = cache;
  const pending = host.resolveImage!(threadId, imageId).then((image) => {
    if (owner !== cache) throw new Error("Conversation image owner changed");
    if (image.imageId !== imageId || !MIME.test(image.mimeType) || typeof image.data !== "string") {
      throw new Error("Conversation image identity differs");
    }
    return { mimeType: image.mimeType, data: image.data, name: image.name, origin: image.origin,
      saveName: image.origin === "uploaded" && image.name ? uploadedImageFilename(image.name, image.mimeType)
        : generatedMediaFilename("image", imageId, image.mimeType) };
  });
  cache.set(key, pending);
  pending.catch(() => { if (cache.get(key) === pending) cache.delete(key); });
  while (cache.size > MAX_CACHED_IMAGES) cache.delete(cache.keys().next().value!);
  return pending;
}

function useConversationImage(threadId: string | undefined, imageId: string) {
  const host = useChatHost();
  const [state, setState] = useState<{ image: ResolvedImage | null; error: string }>({ image: null, error: "" });
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setState({ image: null, error: "" });
    if (!threadId || !host.resolveImage) {
      setState({ image: null, error: "Image previews are unavailable." });
      return;
    }
    const retire = () => {
      active = false;
      setState({ image: null, error: "Image previews are unavailable." });
    };
    retirePreviews.add(retire);
    void resolveCached(host, threadId, imageId).then(
      (image) => { if (active) setState({ image, error: "" }); },
      () => { if (active) setState({ image: null, error: "Couldn’t load this image." }); },
    );
    return () => { active = false; retirePreviews.delete(retire); };
  }, [threadId, imageId, attempt, host.resolveImage]);
  return { ...state, retry: () => setAttempt((value) => value + 1) };
}

function ImageId({ id }: { id: string }) {
  return <code title={id} className="min-w-0 truncate rounded-md bg-[var(--wash-chip)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--color-text-secondary)]">{id}</code>;
}

function ImageSlot({ image, error, retry, alt, label, className }: {
  image: ResolvedImage | null; error: string; retry: () => void; alt: string; label: string; className: string;
}) {
  const [preview, setPreview] = useState(false);
  // Chromium drops image addresses over 2 MB, which left large images without a right-click menu.
  const url = useImageBlobUrl(image);
  if (image && url) return <>
    <button type="button" aria-label={label} aria-haspopup="dialog" data-preserve-follow onClick={() => setPreview(true)}
      className={`${className} block cursor-zoom-in overflow-hidden focus-visible:outline-2 focus-visible:outline-offset-2`}>
      <img src={url} alt={alt} data-save-name={image.saveName} decoding="async" draggable={false} className="h-full w-full object-contain" />
    </button>
    {preview ? <ImagePreviewDialog name={image.origin === "uploaded" && image.name ? image.name : alt} src={url} saveName={image.saveName}
      onClose={() => setPreview(false)} /> : null}
  </>;
  return <div className={`${className} flex items-center justify-center text-[var(--color-text-tertiary)]`}>
    {error ? <div role="alert" className="px-2 text-center text-[11.5px]">
      <p>{error}</p>
      <button type="button" className="mt-1 underline hover:text-[var(--color-text-secondary)]" onClick={retry}>Retry</button>
    </div> : <span role="status" aria-label="Loading image"><LoaderCircle size={16} className="animate-spin motion-reduce:animate-none" /></span>}
  </div>;
}

/** Expanded `view_image` details: the image the model inspected and its ID. */
export function ViewedImageDetails({ threadId, imageId }: { threadId?: string; imageId: string }) {
  const { image, error, retry } = useConversationImage(threadId, imageId);
  const origin = image ? ORIGIN_LABELS[image.origin] ?? "Image" : null;
  return <figure className="py-1.5" data-viewed-image={imageId}>
    <ImageSlot image={image} error={error} retry={retry} alt={`Image ${imageId}`} label={`View image ${imageId}`}
      className="h-56 w-full max-w-[22rem] rounded-xl bg-[var(--surface-track)]" />
    <figcaption className="mt-2 flex min-w-0 max-w-[22rem] flex-wrap items-center gap-x-2 gap-y-1">
      <ImageId id={imageId} />
      {origin ? <span className="min-w-0 truncate text-[11.5px] text-[var(--color-text-tertiary)]"
        title={image?.origin === "uploaded" && image.name ? `${origin}: ${image.name}` : origin}>
        {origin}{image?.origin === "uploaded" && image.name ? `: ${image.name}` : ""}
      </span> : null}
    </figcaption>
  </figure>;
}

/** `number` is the 1-based position the prompt's token refers to. */
function ReferenceImageCard({ threadId, imageId, number, token }: {
  threadId?: string; imageId: string; number: number; token: string;
}) {
  const { image, error, retry } = useConversationImage(threadId, imageId);
  return <li data-reference-image={imageId}
    className="w-36 min-w-0 shrink-0 overflow-hidden rounded-[12px] border border-[var(--color-border)] bg-[var(--wash-chip)]">
    <ImageSlot image={image} error={error} retry={retry} alt={`Reference image ${number}`}
      label={`View reference image ${number}`} className="h-24 w-full bg-[var(--surface-track)]" />
    <div className="flex flex-col gap-1 px-2 py-1.5">
      <span className="text-[11.5px] font-medium text-[var(--color-text-primary)]">{token}</span>
      <ImageId id={imageId} />
    </div>
  </li>;
}

function Section({ label, children }: { label: string; children: ReactNode }) {
  return <section className="min-w-0">
    <h4 className="mb-1 text-[11.5px] font-medium text-[var(--color-text-tertiary)]">{label}</h4>
    {children}
  </section>;
}

// Image prompts name references `<image1>`; video prompts name them `<Picture 1>`.
const REFERENCE_TOKENS = { image: /(<image[1-9]\d?>)/, video: /(<Picture [1-9]\d?>)/ } as const;

/** Show reference tokens in the prompt as the same labels the cards use. */
function PromptText({ text, kind }: { text: string; kind: keyof typeof REFERENCE_TOKENS }) {
  // Splitting on a capturing pattern puts every token at an odd index.
  const parts = text.split(REFERENCE_TOKENS[kind]);
  return <p className="max-h-60 overflow-y-auto whitespace-pre-wrap break-words text-[12.5px] leading-5 text-[var(--color-text-primary)]">
    {parts.map((part, index) => index % 2
      ? <span key={index} className="whitespace-nowrap rounded bg-[var(--wash-chip)] px-1 py-px font-medium">{part}</span>
      : <Fragment key={index}>{part}</Fragment>)}
  </p>;
}

function Value({ children }: { children: ReactNode }) {
  return <p className="text-[12.5px] tabular-nums text-[var(--color-text-primary)]">{children}</p>;
}

/** Expanded image-request details, shown above the resulting image. */
export function ImageRequestDetails({ threadId, request, outputSize }: {
  threadId?: string; request: ImageRequestSummary; outputSize?: { width: number; height: number } | null;
}) {
  const aspect = request.aspectRatio
    ?? (request.references.length ? "Same as <image1>" : "Default");
  return <div className="flex min-w-0 flex-col gap-3 py-1.5" data-image-request-details>
    <Section label="Prompt"><PromptText text={request.prompt} kind="image" /></Section>
    <div className="flex flex-wrap gap-x-8 gap-y-3">
      <Section label="Aspect ratio"><Value>{aspect}</Value></Section>
      {outputSize ? <Section label="Size"><Value>{outputSize.width} × {outputSize.height}</Value></Section> : null}
    </div>
    {request.references.length ? <Section label={request.references.length === 1 ? "Reference image" : "Reference images"}>
      <ul className="flex max-w-full flex-wrap gap-2">
        {request.references.map((id, index) => <ReferenceImageCard key={id} threadId={threadId} imageId={id}
          number={index + 1} token={`<image${index + 1}>`} />)}
      </ul>
    </Section> : null}
  </div>;
}

function seconds(value: number): string {
  // 124 frames at 24 fps is 5.17 s; one decimal is enough for a clip length.
  const rounded = Math.round(value * 10) / 10;
  return `${Number.isInteger(rounded) ? rounded : rounded.toFixed(1)} sec`;
}

/** Expanded video-request details, shown above the resulting clip. */
export function VideoRequestDetails({ threadId, request, output }: {
  threadId?: string; request: VideoRequestSummary;
  /** The finished clip, which settles the real size and length. */
  output?: { width: number; height: number; lengthSeconds: number | null } | null;
}) {
  const length = output?.lengthSeconds ?? request.durationSeconds;
  return <div className="flex min-w-0 flex-col gap-3 py-1.5" data-video-request-details>
    <Section label="Prompt"><PromptText text={request.prompt} kind="video" /></Section>
    <div className="flex flex-wrap gap-x-8 gap-y-3">
      {/* Both video tools fill in a square clip when the call names no ratio. */}
      <Section label="Aspect ratio"><Value>{request.aspectRatio ?? "1:1 (default)"}</Value></Section>
      {length !== null ? <Section label="Length"><Value>{seconds(length)}</Value></Section> : null}
      {output ? <Section label="Size"><Value>{output.width} × {output.height}</Value></Section> : null}
    </div>
    {request.references.length ? <Section label={request.references.length === 1 ? "Reference image" : "Reference images"}>
      <ul className="flex max-w-full flex-wrap gap-2">
        {request.references.map((reference) => <ReferenceImageCard key={reference.number} threadId={threadId}
          imageId={reference.id} number={reference.number} token={`<Picture ${reference.number}>`} />)}
      </ul>
    </Section> : null}
  </div>;
}

/** Expanded `view_video_frames` details: verified video ID and inspected frame timestamps/indices. */
export function ViewedVideoFramesDetails({ summary }: { summary: ViewedVideoFramesSummary }) {
  const { t } = useChatLocale();
  const selectionLabels: string[] = [];
  if (summary.requestedFrameIndices?.length) {
    selectionLabels.push(...summary.requestedFrameIndices.map((idx) => `#${idx}`));
  } else if (summary.requestedTimestampsSeconds?.length) {
    selectionLabels.push(...summary.requestedTimestampsSeconds.map((ts) => `${ts.toFixed(2)}s`));
  } else if (summary.requestedCount !== null || summary.startSeconds !== null || summary.endSeconds !== null) {
    const count = summary.requestedCount ?? 4;
    const countLabel = count === 1 ? t("tool.videoFrameOne") : t("tool.videoFramesCount", { count });
    const range = summary.startSeconds !== null || summary.endSeconds !== null
      ? ` (${(summary.startSeconds ?? 0).toFixed(2)}s–${summary.endSeconds !== null ? `${summary.endSeconds.toFixed(2)}s` : "end"})`
      : "";
    selectionLabels.push(`${countLabel}${range}`);
  }
  return <div className="flex min-w-0 flex-col gap-3 py-1.5" data-viewed-video-frames={summary.videoId ?? ""}>
    {summary.videoId ? <Section label={t("tool.videoFrameDetailsVideo")}>
      <div className="flex flex-wrap items-center gap-2">
        <ImageId id={summary.videoId} />
        {summary.width && summary.height && summary.fps ? <span className="text-[11.5px] tabular-nums text-[var(--color-text-tertiary)]">
          {summary.width} × {summary.height} · {summary.fps} fps
        </span> : null}
      </div>
    </Section> : null}
    {summary.frames.length ? <Section label={t("tool.videoFrameDetailsFrames")}>
      <ul className="flex flex-wrap gap-1.5">
        {summary.frames.map((frame) => <li key={frame.frameIndex}
          className="rounded-md bg-[var(--wash-chip)] px-2 py-0.5 font-mono text-[11px] tabular-nums text-[var(--color-text-secondary)]">
          #{frame.frameIndex} ({frame.timestampSeconds.toFixed(2)}s)
        </li>)}
      </ul>
    </Section> : selectionLabels.length ? <Section label={t("tool.videoFrameDetailsRequested")}>
      <ul className="flex flex-wrap gap-1.5">
        {selectionLabels.map((entry, idx) => <li key={`${idx}:${entry}`}
          className="rounded-md bg-[var(--wash-chip)] px-2 py-0.5 font-mono text-[11px] tabular-nums text-[var(--color-text-secondary)]">
          {entry}
        </li>)}
      </ul>
    </Section> : null}
  </div>;
}
