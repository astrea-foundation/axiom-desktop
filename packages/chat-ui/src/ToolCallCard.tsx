/** @jsxRuntime automatic */
import { ChevronDown, Film, Globe2, Image as ImageIcon, LoaderCircle, RotateCcw, Search, Wrench, X } from "lucide-react";
import { memo, useEffect, useId, useMemo, useRef, useState } from "react";
import { parseFreeTierLimitError } from "@axiom/chat-core/replyErrors";
import type { ToolActivity } from "@axiom/chat-core/viewTypes";
import { limitShortText } from "./FreeLimitNotice";
import { generatedMediaId, imageRequestSummary, isFetchTool, isImageGenerationTool, isLocalProcessTool, isVideoFrameInspectionTool, isVideoGenerationTool, localProcessOutput, redactToolText, toolFailed, toolImageProgress, toolLabel, toolName, toolSearchSources, toolVideoProgress, videoLengthSeconds, videoRequestSummary, viewedImageId, viewedVideoFramesSummary } from "./toolPresentation";
import { ImagePreviewDialog } from "./ImagePreviewDialog";
import { LoadProgressBar } from "./LoadProgressBar";
import { ImageRequestDetails, VideoRequestDetails, ViewedImageDetails, ViewedVideoFramesDetails } from "./ImageToolDetails";
import { acquireGeneratedPngBlob } from "./imageBlobCache";
import { generatedMediaFilename } from "./mediaFilename";
import { McpSourceLabel, mcpHost } from "./McpPrivacy";
import { useChatHost } from "./ChatHost";
import { useChatLocale } from "./ChatLocale";
import type { ChatTranslator } from "./messages";
import { classifyQueueWait } from "./queueWait";

const MAX_DETAIL_CHARS = 16_000;
const SENSITIVE_KEY = /authorization|api.?key|password|secret|token|cookie/i;

type ToolImage = {type:"image"; mimeType:"image/png"; data?:string; imageUrl?:string; assetId?:string; width?:number; height?:number; providerId?:string};
type ToolVideo = {type:"video"; mimeType:"video/mp4"; assetId?:string; width?:number; height?:number; frames?:number; fps?:number};

function videoBlock(value: unknown): ToolVideo | null {
  if (!value || typeof value !== "object") return null;
  const outer = value as Record<string, unknown>;
  const block = outer.type === "content" ? outer.content : outer;
  if (!block || typeof block !== "object") return null;
  const video = block as Record<string, unknown>;
  if (video.type !== "video" || video.mimeType !== "video/mp4") return null;
  if (typeof video.assetId !== "string" || !video.assetId.length || video.assetId.length > 128) return null;
  return video as ToolVideo;
}
function imageBlock(value: unknown): ToolImage | null {
  if (!value || typeof value !== "object") return null;
  const outer = value as Record<string,unknown>;
  const block = outer.type === "content" ? outer.content : outer;
  if (!block || typeof block !== "object") return null;
  const image = block as Record<string,unknown>;
  if (image.type !== "image" || image.mimeType !== "image/png") return null;
  if (typeof image.data === "string" && image.data.length <= 28_000_000) return image as ToolImage;
  const width = image.width, height = image.height;
  return ((typeof image.imageUrl === "string" && image.imageUrl.startsWith("blob:"))
    || (typeof image.assetId === "string" && image.assetId.length > 0 && image.assetId.length <= 128))
    && typeof width === "number" && typeof height === "number" && width >= 256 && height >= 256
    && width <= 8192 && height <= 8192 && width % 32 === 0 && height % 32 === 0 && width * height <= 2048 * 2048
    ? image as ToolImage : null;
}

function GeneratedToolImage({image, saveName, onRegenerate, regenerationDisabled}: {
  image:ToolImage;
  saveName:string;
  onRegenerate?:()=>Promise<unknown>;
  regenerationDisabled?:boolean;
}) {
  const { t } = useChatLocale();
  const {data, imageUrl, assetId, width, height} = image;
  const host = useChatHost();
  const figure = useRef<HTMLElement>(null);
  const [visible, setVisible] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [preview, setPreview] = useState<string | null>(null);
  const [regenerating, setRegenerating] = useState(false);
  const [regenerationError, setRegenerationError] = useState<{ text: string; isLimit: boolean } | null>(null);
  const [loaded, setLoaded] = useState<{identity:string;url:string;width:number;height:number} | null>(null);
  useEffect(() => {
    if (!assetId || !figure.current) return;
    if (typeof IntersectionObserver === "undefined") { setVisible(true); return; }
    const observer = new IntersectionObserver(entries => {
      setVisible(entries.some(entry => entry.isIntersecting));
    }, { rootMargin: "160px" });
    observer.observe(figure.current);
    return () => observer.disconnect();
  }, [assetId]);
  useEffect(() => {
    const controller = new AbortController();
    let releaseCachedBlob: (() => void) | null = null;
    let acquired = false;
    setLoaded(null); setLoadError("");
    if (assetId) {
      if (!visible) return;
      if (!host.loadGeneratedImage) { setLoadError(t("tool.imageLoadUnavailable")); return; }
      void host.loadGeneratedImage(assetId).then(source => {
        if (controller.signal.aborted) { host.releaseGeneratedImage?.(assetId); return; }
        acquired = true;
        setLoaded({ identity: assetId, url: source.imageUrl, width: source.width, height: source.height });
      }).catch(() => {
        if (!controller.signal.aborted) setLoadError(t("tool.imageLoadError"));
      });
    } else if (imageUrl && width && height) {
      // The document's preload owns and revokes this URL on account/runtime
      // change. Component unmount and StrictMode must not revoke shared assets.
      setLoaded({identity:imageUrl,url:imageUrl,width,height});
    } else if (data) {
      void acquireGeneratedPngBlob(data, controller.signal).then(decoded => {
        if (!decoded) return;
        if (controller.signal.aborted) { decoded.release(); return; }
        releaseCachedBlob = decoded.release;
        setLoaded({identity:data,url:decoded.url,width:decoded.width,height:decoded.height});
      });
    }
    return () => {
      controller.abort();
      if (acquired && assetId) host.releaseGeneratedImage?.(assetId);
      if (releaseCachedBlob) releaseCachedBlob();
    };
  }, [data, imageUrl, assetId, width, height, visible, loadAttempt, host.loadGeneratedImage, host.releaseGeneratedImage, t]);
  const source = (!assetId || visible) && loaded?.identity === (assetId ?? imageUrl ?? data) ? loaded : null;
  return <figure ref={figure} className="my-3 w-full max-w-[32rem]">
    {source ? <button type="button" aria-label={t("tool.viewImage")} aria-haspopup="dialog" data-preserve-follow
      onClick={() => setPreview(source.url)}
      className="block w-full cursor-zoom-in overflow-hidden rounded-xl focus-visible:outline-2 focus-visible:outline-offset-2">
      <img src={source.url} alt={t("tool.generatedImage")} data-save-name={saveName} width={source.width} height={source.height} decoding="async" loading="lazy" className="h-auto w-full" />
    </button> : <div className="flex w-full items-center justify-center overflow-hidden rounded-xl bg-[var(--wash-row)] text-[var(--color-text-tertiary)]"
      style={{ aspectRatio: `${width ?? 3} / ${height ?? 2}` }} aria-label={t("tool.generatedImage")}>
      {loadError ? <div role="alert" className="text-center text-[12px]">
        <p>{loadError}</p><button type="button" className="mt-2 underline" onClick={() => setLoadAttempt(value => value + 1)}>{t("tool.retryImage")}</button>
      </div> : visible || !assetId ? <span role="status" className="flex items-center gap-2 text-[12px]"><LoaderCircle size={16} className="animate-spin motion-reduce:animate-none" />{t("tool.loadingImage")}</span> : null}
    </div>}
    {onRegenerate ? <div className="mt-2 flex items-center justify-end">
      <button type="button" aria-label={t("tool.regenerateImage")} disabled={regenerating || regenerationDisabled}
        title={t("tool.regenerateImageTitle")}
        onClick={() => {
          if (regenerating || regenerationDisabled) return;
          setRegenerating(true); setRegenerationError(null);
          void onRegenerate().catch((error: unknown) => {
            const limit = parseFreeTierLimitError(error);
            setRegenerationError(limit
              ? { text: limitShortText(limit, t), isLimit: true }
              : { text: t("tool.regenerateImageFailed"), isLimit: false });
          }).finally(() => setRegenerating(false));
        }} className="inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-[12px] text-[var(--color-text-secondary)] hover:bg-[var(--wash-chip-hover)] disabled:opacity-40">
        {regenerating ? <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" /> : <RotateCcw size={13} />}
        {regenerating ? t("tool.regenerating") : t("message.regenerate")}
      </button>
    </div> : null}
    {regenerationError ? <p role={regenerationError.isLimit ? "status" : "alert"} className={`mt-1 text-[12px] ${regenerationError.isLimit ? "text-[var(--color-text-secondary)]" : "text-[var(--color-danger-strong)]"}`}>{regenerationError.text}</p> : null}
    <figcaption className="mt-2 flex items-center justify-between text-[11px] text-[var(--color-text-tertiary)]">
      <span>{image.providerId === "chutes" ? "Chutes" : "AstreaAI"}</span>{source ? <a href={source.url} download={saveName}
        className="hover:underline">{t("tool.saveImage")}</a> : null}
    </figcaption>
    {image.providerId === "chutes" && <p className="mt-1 text-[11px] text-[var(--color-text-secondary)]">{t("privacy.chutesScope")}</p>}
    {source && preview === source.url ? <ImagePreviewDialog name={t("tool.generatedImage")} src={source.url} saveName={saveName} onClose={() => setPreview(null)} /> : null}
  </figure>;
}

type FullscreenDocument = Document & { webkitFullscreenElement?: Element | null };
type FullscreenVideoElement = HTMLVideoElement & { webkitDisplayingFullscreen?: boolean };

function isVideoFullscreen(container: HTMLElement | null, video: HTMLVideoElement | null): boolean {
  if (typeof document !== "undefined") {
    const doc = document as FullscreenDocument;
    const active = doc.fullscreenElement ?? doc.webkitFullscreenElement ?? null;
    if (active && ((video && active === video) || (container && container.contains(active)))) {
      return true;
    }
  }
  return Boolean((video as FullscreenVideoElement | null)?.webkitDisplayingFullscreen);
}

function GeneratedToolVideo({ video, saveName }: { video: ToolVideo; saveName: string }) {
  const { t } = useChatLocale();
  const { assetId, width, height } = video;
  const host = useChatHost();
  const figure = useRef<HTMLElement>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  const [visible, setVisible] = useState(false);
  const [inFullscreen, setInFullscreen] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [loaded, setLoaded] = useState<{ identity: string; url: string; width: number; height: number } | null>(null);

  useEffect(() => {
    if (!assetId || !figure.current) return;
    const node = figure.current;
    const syncFullscreen = () => {
      setInFullscreen(isVideoFullscreen(node, videoRef.current));
    };
    const onWebkitBegin = () => setInFullscreen(true);
    const onWebkitEnd = () => syncFullscreen();
    document.addEventListener("fullscreenchange", syncFullscreen);
    document.addEventListener("webkitfullscreenchange", syncFullscreen);
    node.addEventListener("webkitbeginfullscreen", onWebkitBegin, true);
    node.addEventListener("webkitendfullscreen", onWebkitEnd, true);
    syncFullscreen();
    if (typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return () => {
        document.removeEventListener("fullscreenchange", syncFullscreen);
        document.removeEventListener("webkitfullscreenchange", syncFullscreen);
        node.removeEventListener("webkitbeginfullscreen", onWebkitBegin, true);
        node.removeEventListener("webkitendfullscreen", onWebkitEnd, true);
      };
    }
    const observer = new IntersectionObserver((entries) => {
      setVisible(entries.some((entry) => entry.isIntersecting));
      if (isVideoFullscreen(node, videoRef.current)) setInFullscreen(true);
    }, { rootMargin: "160px" });
    observer.observe(node);
    return () => {
      observer.disconnect();
      document.removeEventListener("fullscreenchange", syncFullscreen);
      document.removeEventListener("webkitfullscreenchange", syncFullscreen);
      node.removeEventListener("webkitbeginfullscreen", onWebkitBegin, true);
      node.removeEventListener("webkitendfullscreen", onWebkitEnd, true);
    };
  }, [assetId]);

  const active = visible || inFullscreen;

  useEffect(() => {
    const controller = new AbortController();
    let acquired = false;
    setLoaded(null); setLoadError("");
    if (assetId && active) {
      if (!host.loadGeneratedVideo) { setLoadError(t("tool.videoLoadUnavailable")); return; }
      void host.loadGeneratedVideo(assetId).then((source) => {
        if (controller.signal.aborted) { host.releaseGeneratedVideo?.(assetId); return; }
        acquired = true;
        setLoaded({ identity: assetId, url: source.videoUrl, width: source.width, height: source.height });
      }).catch(() => {
        if (!controller.signal.aborted) setLoadError(t("tool.videoLoadError"));
      });
    }
    return () => {
      controller.abort();
      if (acquired && assetId) host.releaseGeneratedVideo?.(assetId);
    };
  }, [assetId, active, loadAttempt, host.loadGeneratedVideo, host.releaseGeneratedVideo, t]);

  const source = assetId && active && loaded?.identity === assetId ? loaded : null;
  const dimsWidth = source?.width ?? width;
  const dimsHeight = source?.height ?? height;
  const hasDims = Boolean(dimsWidth && dimsHeight && dimsWidth > 0 && dimsHeight > 0);
  const videoMaxWidth = hasDims ? `min(32rem, calc(70dvh * ${dimsWidth} / ${dimsHeight}))` : "32rem";
  return (
    <figure ref={figure} className="my-3 w-full" style={{ maxWidth: videoMaxWidth }}>
      {/* Reserve the player's layout box so entering fullscreen (top layer) does not
          collapse <figure>, shift scroll position, or trip the IntersectionObserver. */}
      <div
        className="w-full overflow-hidden rounded-xl bg-[var(--wash-row)]"
        style={{ aspectRatio: `${dimsWidth ?? 1} / ${dimsHeight ?? 1}`, maxHeight: "70dvh" }}
      >
        {source ? (
          <video
            ref={videoRef}
            src={source.url}
            controls
            playsInline
            width={source.width}
            height={source.height}
            className="block h-full w-full bg-black object-contain"
          />
        ) : (
          <div
            className="flex h-full w-full items-center justify-center text-[var(--color-text-tertiary)]"
            aria-label={t("tool.generatedVideo")}
          >
            {loadError ? (
              <div role="alert" className="text-center text-[12px]">
                <p>{loadError}</p>
                <button type="button" className="mt-2 underline" onClick={() => setLoadAttempt((value) => value + 1)}>
                  {t("tool.retryVideo")}
                </button>
              </div>
            ) : active ? (
              <span role="status" className="flex items-center gap-2 text-[12px]">
                <LoaderCircle size={16} className="animate-spin motion-reduce:animate-none" />
                {t("tool.loadingVideo")}
              </span>
            ) : null}
          </div>
        )}
      </div>
      <figcaption className="mt-2 flex items-center justify-between text-[11px] text-[var(--color-text-tertiary)]">
        <span>AstreaAI</span>
        {source ? (
          <a
            href={source.url}
            download={saveName}
            className="hover:underline"
          >
            {t("tool.saveMp4")}
          </a>
        ) : null}
      </figcaption>
    </figure>
  );
}

function safeDetail(value: unknown, truncatedSuffix: string): string {
  const seen = new WeakSet<object>();
  const serialized = JSON.stringify(
    value,
    (key, nested) => {
      if (SENSITIVE_KEY.test(key)) return "[REDACTED]";
      if (nested && typeof nested === "object") {
        if (seen.has(nested)) return "[Circular]";
        seen.add(nested);
      }
      return nested;
    },
    2,
  ) ?? String(value);
  return boundedDetail(serialized, truncatedSuffix);
}

function boundedDetail(value: string, truncatedSuffix: string): string {
  const text = redactToolText(value);
  return text.length > MAX_DETAIL_CHARS ? `${text.slice(0, MAX_DETAIL_CHARS)}\n${truncatedSuffix}` : text;
}

function processFailureDetail(tool: ToolActivity, t: ChatTranslator): string {
  const output = localProcessOutput(tool);
  const sections: string[] = [];
  if (typeof output === "string") {
    if (output) sections.push(output);
  } else {
    if (typeof output.state === "string") sections.push(output.state);
    else if (typeof output.exit_code === "number") sections.push(t("tool.exitCode", { code: output.exit_code }));
    else if (output.exit_code === null) sections.push(t("tool.noExitCode"));
    // Background snapshots carry live stdout/stderr even if the process never returned an outcome.
    if (typeof output.stderr === "string" && output.stderr) sections.push(`${t("tool.stderr")}\n${output.stderr}`);
    if (typeof output.stdout === "string" && output.stdout) sections.push(`${t("tool.stdout")}\n${output.stdout}`);
    if (output.truncated === true) sections.push(t("tool.outputTruncated"));
  }
  return boundedDetail(sections.join("\n\n"), t("tool.truncated"));
}

function toolIcon(tool: ToolActivity) {
  if (toolFailed(tool)) return <X size={14} className="text-[var(--color-danger)]" />;
  if (tool.status !== "completed") return <LoaderCircle size={14} className="animate-spin motion-reduce:animate-none" />;
  if (isVideoGenerationTool(tool) || isVideoFrameInspectionTool(tool)) return <Film size={14} />;
  if (isImageGenerationTool(tool) || toolName(tool) === "view_image" || toolName(tool) === "read_image") return <ImageIcon size={14} />;
  if (toolName(tool) === "fetch_url" || tool.kind === "fetch" || tool.kind === "web") return <Globe2 size={14} />;
  if (toolName(tool) === "web_search" || tool.kind === "search") return <Search size={14} />;
  return <Wrench size={14} />;
}

export const ToolCallCard = memo(function ToolCallCard({ tool, threadId, responseActive = false }: { tool: ToolActivity; threadId?: string; responseActive?: boolean }) {
  const host = useChatHost();
  const { locale, t } = useChatLocale();
  const [open, setOpen] = useState(false);
  const detailsId = useId();
  const label = useMemo(() => toolLabel(tool, locale), [tool, locale]);
  const progress = toolImageProgress(tool);
  const videoProgress = toolVideoProgress(tool);
  const activeProgress = progress ?? videoProgress;
  const mediaQueued = activeProgress?.stage === "queued";
  const queueState = mediaQueued ? classifyQueueWait(activeProgress?.queue?.estimatedWaitSeconds).kind : undefined;
  const activeProgressKind = t(videoProgress ? "tool.video" : "tool.image");
  const sources = useMemo(() => toolSearchSources(tool), [tool]);
  const images = isImageGenerationTool(tool) && tool.status === "completed"
    ? tool.content.map(imageBlock).filter((image): image is NonNullable<typeof image> => image !== null) : [];
  const videos = isVideoGenerationTool(tool) && tool.status === "completed"
    ? tool.content.map(videoBlock).filter((video): video is NonNullable<typeof video> => video !== null) : [];
  const remoteHost = mcpHost(tool.mcpSource?.destination);
  // Image and video tools get purpose-built details instead of their raw
  // arguments and tool-result text. A request's prompt stays viewable even if it failed.
  const imageRequest = useMemo(() => imageRequestSummary(tool), [tool]);
  const videoRequest = useMemo(() => videoRequestSummary(tool), [tool]);
  const viewedImage = toolFailed(tool) ? null : viewedImageId(tool);
  const viewedVideoFrames = toolFailed(tool) ? null : viewedVideoFramesSummary(tool);
  const mediaDetails = imageRequest !== null || videoRequest !== null || viewedImage !== null || viewedVideoFrames !== null;
  const rawDetails = !isImageGenerationTool(tool) && !isVideoGenerationTool(tool) && !isVideoFrameInspectionTool(tool) && toolName(tool) !== "view_image";
  const failedProcess = toolFailed(tool) && isLocalProcessTool(tool);
  const hasDetails = mediaDetails || (failedProcess && tool.content.length > 0)
    || (rawDetails && !isFetchTool(tool) && (!toolFailed(tool) || !!remoteHost)
      && (tool.input != null || tool.content.length > 0 || tool.locations.length > 0));
  const details = useMemo(
    () => {
      if (!open || !hasDetails || !rawDetails || sources) return "";
      if (failedProcess) return processFailureDetail(tool, t);
      return safeDetail(
        {
          input: tool.input,
          output: tool.content.map(c => imageBlock(c) ? { type: "image", mimeType: "image/png" } : c),
          ...(tool.locations.length ? { locations: tool.locations } : {}),
        },
        t("tool.truncated"),
      );
    },
    [tool, open, hasDetails, rawDetails, sources, failedProcess, t],
  );
  const outputSize = images.find((image) => image.width && image.height);
  const outputVideo = videos.find((video) => video.width && video.height);
  const rowClass = "flex min-h-8 max-w-full items-center gap-2 rounded-md px-1.5 py-1 text-left leading-5 text-[var(--color-text-secondary)]";
  const row = <>
    <span className="shrink-0 text-[var(--color-text-tertiary)]" aria-hidden="true">{toolIcon(tool)}</span>
    <span className={mediaQueued ? "min-w-0 whitespace-normal" : "min-w-0 truncate"}>{label}</span>
    {tool.mcpSource ? <McpSourceLabel source={tool.mcpSource} /> : null}
    {sources ? <span className="shrink-0 text-[11px] text-[var(--color-text-tertiary)]">{sources.length} {t(sources.length === 1 ? "tool.sourceOne" : "tool.sourceMany")}</span> : null}
    {hasDetails ? <ChevronDown aria-hidden="true" size={12} className={`shrink-0 text-[var(--color-text-tertiary)] transition-transform ${open ? "rotate-0" : "-rotate-90"}`} /> : null}
  </>;

  return (
    <div className="min-w-0 text-[13px]" data-tool-call-id={tool.callId} data-queue-state={queueState}>
      {hasDetails ? <button
        type="button"
        onClick={() => setOpen((value) => !value)}
        className={`${rowClass} transition-colors hover:bg-[var(--color-bg-surface-hover)]`}
        aria-expanded={open}
        aria-controls={detailsId}
        aria-label={t("tool.showDetails", { label })}
        title={label}
      >
        {row}
      </button> : <div className={rowClass} title={label}>{row}</div>}
      {activeProgress?.stage === "finishing" ? <LoadProgressBar label={t("tool.progress", { kind: activeProgressKind })} valueText={t(videoProgress ? "tool.receivingVideo" : "tool.receivingImage")}
        className="mx-1.5 mt-1 max-w-[32rem]" /> : activeProgress && !mediaQueued ? <div role="progressbar" aria-label={t("tool.progress", { kind: activeProgressKind })} aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={activeProgress.percent} className="mx-1.5 mt-1 h-1 max-w-[32rem] overflow-hidden rounded-full bg-[var(--color-border)]">
        <div className="h-full rounded-full bg-[var(--color-text-secondary)] transition-[width] motion-reduce:transition-none" style={{width: `${activeProgress.percent}%`}} />
      </div> : null}
      {hasDetails && open && mediaDetails ? (
        <div id={detailsId} className="selectable ml-3.5 mt-1 border-l border-[var(--color-border)] pl-4 pr-2 text-[12px] leading-5 text-[var(--color-text-secondary)]">
          {imageRequest ? <ImageRequestDetails threadId={threadId} request={imageRequest}
            outputSize={outputSize ? { width: outputSize.width!, height: outputSize.height! } : null} />
            : videoRequest ? <VideoRequestDetails threadId={threadId} request={videoRequest}
              output={outputVideo ? { width: outputVideo.width!, height: outputVideo.height!,
                lengthSeconds: videoLengthSeconds(outputVideo.frames, outputVideo.fps) } : null} />
            : viewedImage ? <ViewedImageDetails threadId={threadId} imageId={viewedImage} />
            : viewedVideoFrames ? <ViewedVideoFramesDetails summary={viewedVideoFrames} /> : null}
        </div>
      ) : null}
      {images.map((image,index)=><GeneratedToolImage key={index} image={image}
        saveName={generatedMediaFilename("image", generatedMediaId(tool), image.mimeType)}
        regenerationDisabled={responseActive}
        onRegenerate={threadId && host.regenerateImage ? () => host.regenerateImage!(threadId, tool.callId) : undefined} />)}
      {videos.map((video, index) => <GeneratedToolVideo key={index} video={video}
        saveName={generatedMediaFilename("video", generatedMediaId(tool), video.mimeType)} />)}
      {hasDetails && open && !mediaDetails ? (
        <div id={detailsId} className="selectable ml-3.5 mt-1 max-h-80 overflow-auto border-l border-[var(--color-border)] pl-4 pr-2 text-[12px] leading-5 text-[var(--color-text-secondary)]">
          {remoteHost ? <div className="mb-2 space-y-1 pt-1 text-[12px] leading-5">
            <p className="break-all"><strong>{t("tool.destination")}</strong> {remoteHost}</p>
            <p>{t(tool.status === "completed" ? "tool.remoteSent" : tool.started === true ? "tool.remoteAttempted" : tool.started === false ? (tool.status === "pending" ? "tool.remotePending" : "tool.remoteNotStarted") : "tool.remoteUnknown")}</p>
            <p className="text-[var(--color-text-tertiary)]">{t("tool.remoteOutside")}</p>
          </div> : null}
          {sources ? (
            sources.length ? <ul className="space-y-3 py-1">
              {sources.map((source, index) => <li key={`${index}:${source.url}`} className="min-w-0 break-words">
                <a href={source.url} target="_blank" rel="noopener noreferrer" className="font-medium text-[var(--color-text-primary)] hover:underline">{source.title}</a>
                <div className="truncate text-[11px] text-[var(--color-text-tertiary)]">{source.host}</div>
                {source.snippet ? <p>{source.snippet}</p> : null}
              </li>)}
            </ul> : <p className="py-1">{t("tool.noResults")}</p>
          ) : <pre className="py-1 font-mono text-[11.5px] whitespace-pre-wrap break-words">{details}</pre>}
        </div>
      ) : null}
    </div>
  );
});
