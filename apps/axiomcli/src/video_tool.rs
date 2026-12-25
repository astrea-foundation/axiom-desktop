//! Conversation-local attested video generation (reference-to-video + audio)
//! and in-memory frame inspection.
use crate::{
    AxiomError, Result,
    app::{AppEvent, EventEnvelope, SessionId},
    image_tool::valid_image_id,
    policy::{Effect, ToolAccess},
    provider::InferenceProvider,
    tools::{Tool, ToolContext, ToolResult},
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) const MAX_VIDEO_FRAMES_PER_CALL: usize = 6;
const MAX_FRAME_CACHE_ENTRIES: usize = 64;
const MAX_FRAME_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[must_use]
pub(crate) fn valid_video_id(id: &str) -> bool {
    id.len() == 36
        && id.starts_with("vid_")
        && id[4..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

#[derive(Clone)]
pub struct LocalVideo {
    pub id: String,
    pub position: usize,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub fps: u32,
    pub source_image_ids: Vec<String>,
    pub sha256: String,
    source: VideoSource,
}

/// A video from this process stays in memory. One from saved history is read
/// again for each inspection, so opening a chat never loads its videos.
#[derive(Clone)]
enum VideoSource {
    Memory(Arc<Zeroizing<Vec<u8>>>),
    Saved(crate::session::SavedVideo),
}

impl VideoSource {
    fn read(&self) -> Result<Arc<Zeroizing<Vec<u8>>>> {
        match self {
            Self::Memory(mp4) => Ok(Arc::clone(mp4)),
            Self::Saved(video) => Ok(Arc::new(Zeroizing::new(video.read()?))),
        }
    }
}

#[derive(Default)]
struct VideoCatalogState {
    videos: BTreeMap<String, LocalVideo>,
    frame_cache: BTreeMap<(String, String, usize), (u64, axiom_inference::ImageContent)>,
    cache_clock: u64,
    cache_bytes: usize,
}

/// Conversation-local inventory of verified generated videos (`vid_...`) plus a
/// bounded in-memory cache of decoded vision frames. Never shares assets across
/// conversations or accepts file paths / URLs.
#[derive(Clone, Default)]
pub struct VideoCatalog(Arc<Mutex<VideoCatalogState>>);

impl std::fmt::Debug for VideoCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoCatalog").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewVideoFramesArguments {
    pub video_id: String,
    #[serde(default)]
    pub frame_indices: Option<Vec<usize>>,
    #[serde(default)]
    pub timestamps_seconds: Option<Vec<f64>>,
    #[serde(default)]
    pub count: Option<usize>,
    #[serde(default)]
    pub start_seconds: Option<f64>,
    #[serde(default)]
    pub end_seconds: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct ExtractedVideoFrameMeta {
    pub frame_index: usize,
    pub timestamp_seconds: f64,
}

pub(crate) struct ViewedVideoFrames {
    pub video_id: String,
    pub width: u32,
    pub height: u32,
    pub total_frames: u32,
    pub fps: u32,
    pub duration_seconds: f64,
    pub frames: Vec<(ExtractedVideoFrameMeta, axiom_inference::ImageContent)>,
}

fn round_two_decimals(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn frame_timestamp(frame_index: usize, fps: u32) -> f64 {
    let idx = u32::try_from(frame_index).unwrap_or(u32::MAX);
    round_two_decimals(f64::from(idx) / f64::from(fps.max(1)))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn clamp_frame_index(raw: f64, min_index: usize, max_index: usize) -> usize {
    let min_f = u32::try_from(min_index).unwrap_or(u32::MAX);
    let max_f = u32::try_from(max_index).unwrap_or(u32::MAX);
    let clamped = raw.floor().clamp(f64::from(min_f), f64::from(max_f));
    clamped as usize
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn sample_evenly(start_idx: usize, end_idx: usize, count: usize) -> Vec<usize> {
    let span = end_idx.saturating_sub(start_idx);
    let n = count.min(span + 1);
    if n <= 1 {
        return vec![start_idx];
    }
    let mut indices = Vec::with_capacity(n);
    for step in 0..n {
        let offset = ((step * span) as f64 / (n - 1) as f64).round() as usize;
        indices.push(start_idx + offset);
    }
    indices.sort_unstable();
    indices.dedup();
    indices
}

pub(crate) fn select_video_frames(
    args: &ViewVideoFramesArguments,
    total_frames: u32,
    fps: u32,
) -> Result<Vec<usize>> {
    if total_frames == 0 || fps == 0 {
        return Err(AxiomError::Storage(
            "Video metadata lacks valid frame count or frame rate.".into(),
        ));
    }
    let has_indices = args.frame_indices.is_some();
    let has_timestamps = args.timestamps_seconds.is_some();
    let has_sampling =
        args.count.is_some() || args.start_seconds.is_some() || args.end_seconds.is_some();
    if (has_indices && has_timestamps) || ((has_indices || has_timestamps) && has_sampling) {
        return Err(AxiomError::Tool(
            "Provide only one selection mode: frame_indices, timestamps_seconds, or uniform sampling (count/start_seconds/end_seconds)."
                .into(),
        ));
    }

    let total = usize::try_from(total_frames)
        .map_err(|_| AxiomError::Storage("video frame count overflow".into()))?;
    let max_index = total - 1;
    let duration = f64::from(total_frames) / f64::from(fps);

    if let Some(raw_indices) = &args.frame_indices {
        if raw_indices.is_empty() || raw_indices.len() > MAX_VIDEO_FRAMES_PER_CALL {
            return Err(AxiomError::Tool(format!(
                "Select between 1 and {MAX_VIDEO_FRAMES_PER_CALL} frame_indices per call."
            )));
        }
        let mut indices = Vec::with_capacity(raw_indices.len());
        for &idx in raw_indices {
            if idx > max_index {
                return Err(AxiomError::Tool(format!(
                    "Requested frame_index {idx} is outside this video's valid range 0..={max_index}."
                )));
            }
            indices.push(idx);
        }
        indices.sort_unstable();
        indices.dedup();
        return Ok(indices);
    }

    if let Some(timestamps) = &args.timestamps_seconds {
        if timestamps.is_empty() || timestamps.len() > MAX_VIDEO_FRAMES_PER_CALL {
            return Err(AxiomError::Tool(format!(
                "Select between 1 and {MAX_VIDEO_FRAMES_PER_CALL} timestamps_seconds per call."
            )));
        }
        let mut indices = Vec::with_capacity(timestamps.len());
        for &ts in timestamps {
            if !ts.is_finite() || ts < 0.0 || ts > duration + 1e-6 {
                return Err(AxiomError::Tool(format!(
                    "Requested timestamp {ts}s is outside this video's valid range 0..={duration:.2}s.",
                )));
            }
            indices.push(clamp_frame_index(ts * f64::from(fps), 0, max_index));
        }
        indices.sort_unstable();
        indices.dedup();
        return Ok(indices);
    }

    let count = args.count.unwrap_or(4);
    if count == 0 || count > MAX_VIDEO_FRAMES_PER_CALL {
        return Err(AxiomError::Tool(format!(
            "count must be an integer between 1 and {MAX_VIDEO_FRAMES_PER_CALL}."
        )));
    }
    let start = args.start_seconds.unwrap_or(0.0);
    let end = args.end_seconds.unwrap_or(duration);
    if !start.is_finite() || !end.is_finite() || start < 0.0 || start > end || end > duration + 1e-6
    {
        return Err(AxiomError::Tool(format!(
            "start_seconds and end_seconds must satisfy 0 <= start <= end <= {duration:.2}s.",
        )));
    }
    let start_idx = clamp_frame_index(start * f64::from(fps), 0, max_index);
    let end_idx = if args.end_seconds.is_none() {
        max_index
    } else {
        clamp_frame_index(end * f64::from(fps), start_idx, max_index)
    };
    Ok(sample_evenly(start_idx, end_idx, count))
}

impl VideoCatalog {
    pub fn add_generated(&self, video: &axiom_secure_client::GeneratedVideo) -> Result<String> {
        let raw = validate_generated_video(video)?;
        self.add(video, VideoSource::Memory(Arc::new(Zeroizing::new(raw))))
    }

    fn add_saved(&self, video: &crate::session::SavedVideo) -> Result<String> {
        validate_video_record(video.record())?;
        self.add(video.record(), VideoSource::Saved(video.clone()))
    }

    fn add(
        &self,
        video: &axiom_secure_client::GeneratedVideo,
        source: VideoSource,
    ) -> Result<String> {
        let id = format!("vid_{}", video.request_id);
        let mut state = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?;
        if let Some(previous) = state.videos.get(&id) {
            if previous.sha256 != video.sha256 {
                return Err(AxiomError::Storage("video identity changed".into()));
            }
            return Ok(id);
        }
        let position = state
            .videos
            .values()
            .map(|entry| entry.position)
            .max()
            .unwrap_or(0)
            + 1;
        state.videos.insert(
            id.clone(),
            LocalVideo {
                id: id.clone(),
                position,
                width: video.width,
                height: video.height,
                frames: video.frames,
                fps: video.fps,
                source_image_ids: video.source_image_ids.clone(),
                sha256: video.sha256.clone(),
                source,
            },
        );
        Ok(id)
    }

    /// Rebuild exactly the conversation-local video catalog from verified events.
    /// Unusable saved videos are omitted with a warning, matching `ImageCatalog`.
    pub fn from_history(session_id: &SessionId, events: &[EventEnvelope]) -> Result<Self> {
        let catalog = Self::default();
        for envelope in events {
            if envelope.session_id != *session_id {
                return Err(AxiomError::Storage(
                    "video history belongs to another conversation".into(),
                ));
            }
            let added = match &envelope.event {
                AppEvent::VideoGenerated { video, .. } => catalog.add_generated(video),
                AppEvent::SavedVideoRestored { video } => catalog.add_saved(video),
                _ => continue,
            };
            if added.is_err() {
                tracing::warn!(%session_id, "unusable saved generated video omitted from runtime catalog");
            }
        }
        Ok(catalog)
    }

    pub fn is_empty(&self) -> Result<bool> {
        let state = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?;
        Ok(state.videos.is_empty())
    }

    pub fn resolve(&self, id: &str) -> Result<LocalVideo> {
        if !valid_video_id(id) {
            return Err(AxiomError::Tool(
                "Video is not available in this conversation. Use a video ID from this thread or generate a video here."
                    .into(),
            ));
        }
        self.0
            .lock()
            .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?
            .videos
            .get(id)
            .cloned()
            .ok_or_else(|| {
                AxiomError::Tool(
                    "Video is not available in this conversation. Use a video ID from this thread or generate a video here."
                        .into(),
                )
            })
    }

    pub fn manifest(&self) -> Result<String> {
        let state = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?;
        let mut ordered = state.videos.values().collect::<Vec<_>>();
        ordered.sort_by_key(|entry| entry.position);
        Ok(serde_json::to_string(
            &ordered
                .into_iter()
                .map(|entry| {
                    let duration_seconds = if entry.fps > 0 {
                        round_two_decimals(f64::from(entry.frames) / f64::from(entry.fps))
                    } else {
                        0.0
                    };
                    json!({
                        "video_id": entry.id,
                        "width": entry.width,
                        "height": entry.height,
                        "frames": entry.frames,
                        "fps": entry.fps,
                        "duration_seconds": duration_seconds,
                        "source_image_ids": entry.source_image_ids,
                    })
                })
                .collect::<Vec<_>>(),
        )?)
    }

    pub(crate) async fn view_frames(
        &self,
        args: &ViewVideoFramesArguments,
        cancellation: CancellationToken,
    ) -> Result<ViewedVideoFrames> {
        if cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        let local = self.resolve(&args.video_id)?;
        let target_indices = select_video_frames(args, local.frames, local.fps)?;

        let mut cached: BTreeMap<usize, axiom_inference::ImageContent> = BTreeMap::new();
        let mut uncached = Vec::new();
        {
            let mut state = self
                .0
                .lock()
                .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?;
            for &idx in &target_indices {
                let key = (local.id.clone(), local.sha256.clone(), idx);
                state.cache_clock = state.cache_clock.wrapping_add(1);
                let clock = state.cache_clock;
                if let Some((used, image)) = state.frame_cache.get_mut(&key) {
                    *used = clock;
                    cached.insert(idx, image.clone());
                } else {
                    uncached.push(idx);
                }
            }
        }

        if !uncached.is_empty() {
            let source = local.source.clone();
            let blocking_cancel = cancellation.child_token();
            let worker_cancel = blocking_cancel.clone();
            let handle = tokio::task::spawn_blocking(move || {
                crate::video_frames::extract_video_frames(
                    &source.read()?,
                    &uncached,
                    &worker_cancel,
                )
            });
            let decoded = tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    blocking_cancel.cancel();
                    return Err(AxiomError::Cancelled);
                }
                result = handle => {
                    result.map_err(|_| AxiomError::Tool("Could not decode frames from this video.".into()))??
                }
            };

            let mut state = self
                .0
                .lock()
                .map_err(|_| AxiomError::Storage("video catalog unavailable".into()))?;
            let still_matches = state
                .videos
                .get(&local.id)
                .is_some_and(|entry| entry.sha256 == local.sha256);
            for (idx, image) in decoded {
                let entry_bytes = image.data.len();
                if still_matches && entry_bytes <= MAX_FRAME_CACHE_BYTES {
                    let key = (local.id.clone(), local.sha256.clone(), idx);
                    if let Some((_, previous)) = state.frame_cache.remove(&key) {
                        state.cache_bytes = state.cache_bytes.saturating_sub(previous.data.len());
                    }
                    while state.cache_bytes.saturating_add(entry_bytes) > MAX_FRAME_CACHE_BYTES
                        || state.frame_cache.len() >= MAX_FRAME_CACHE_ENTRIES
                    {
                        let Some(oldest) = state
                            .frame_cache
                            .iter()
                            .min_by_key(|(_, (used, _))| *used)
                            .map(|(k, _)| k.clone())
                        else {
                            break;
                        };
                        if let Some((_, old)) = state.frame_cache.remove(&oldest) {
                            state.cache_bytes = state.cache_bytes.saturating_sub(old.data.len());
                        }
                    }
                    state.cache_clock = state.cache_clock.wrapping_add(1);
                    let clock = state.cache_clock;
                    state.cache_bytes = state.cache_bytes.saturating_add(entry_bytes);
                    state.frame_cache.insert(key, (clock, image.clone()));
                }
                cached.insert(idx, image);
            }
        }

        let mut frames = Vec::with_capacity(target_indices.len());
        for idx in target_indices {
            let image = cached
                .remove(&idx)
                .ok_or_else(|| AxiomError::Tool("Requested video frame was unavailable.".into()))?;
            frames.push((
                ExtractedVideoFrameMeta {
                    frame_index: idx,
                    timestamp_seconds: frame_timestamp(idx, local.fps),
                },
                image,
            ));
        }

        Ok(ViewedVideoFrames {
            video_id: local.id,
            width: local.width,
            height: local.height,
            total_frames: local.frames,
            fps: local.fps,
            duration_seconds: round_two_decimals(f64::from(local.frames) / f64::from(local.fps)),
            frames,
        })
    }
}

pub struct VideoGenerationTool {
    pub provider: Arc<dyn InferenceProvider>,
}

pub struct ViewVideoFramesTool;

pub(crate) fn configure_runtime_definition(
    tool: &mut axiom_inference::ToolDefinition,
    runtime: &axiom_inference::VideoRuntimePolicy,
    free_tier: bool,
) {
    if tool.function.name != "generate_video" {
        return;
    }
    tool.function.parameters["properties"]["reference_image_ids"]["maxItems"] =
        json!(runtime.max_references);
    tool.function.parameters["properties"]["aspect_ratio"]["enum"] = json!(runtime.aspect_ratios());
    let raw_durations = runtime.available_durations();
    let paid_longer_clips = free_tier && raw_durations.iter().any(|&secs| secs > 5);
    let durations: Vec<u32> = if free_tier {
        raw_durations
            .into_iter()
            .filter(|&secs| secs <= 5)
            .collect()
    } else {
        raw_durations
    };
    if !durations.is_empty() {
        let default_duration = runtime
            .duration_seconds()
            .map(|secs| if free_tier { secs.min(5) } else { secs })
            .filter(|secs| durations.contains(secs))
            .unwrap_or(durations[0]);
        tool.function.parameters["properties"]["duration_seconds"] = json!({
            "type": "integer", "enum": durations, "default": default_duration,
            "description": "Length of the video in seconds."
        });
    } else if let Some(properties) = tool.function.parameters["properties"].as_object_mut() {
        properties.remove("duration_seconds");
    }
    let price_note = if let Some(rate) = runtime.price_microusd_per_second.filter(|&r| r > 0) {
        let cents = rate / 10_000;
        format!(" Price: ${}.{:02} per second.", cents / 100, cents % 100)
    } else {
        runtime.price_microusd.map_or_else(String::new, |microusd| {
            let cents = microusd / 10_000;
            format!(
                " Fixed price: ${}.{:02} per clip.",
                cents / 100,
                cents % 100
            )
        })
    };
    let free_tier_note = if paid_longer_clips {
        " This account is on the free tier, limited to 3s and 5s clips. Longer 8s and 10s clips unlock with a paid plan or by purchasing paid credits; if the user asks for a longer clip, let them know upgrading to a paid plan or purchasing paid credits unlocks 8s and 10s clips and offer 3s or 5s instead."
    } else {
        ""
    };
    let ratios = runtime.aspect_ratios();
    let format = if ratios.len() > 1 {
        let choices = ratios
            .iter()
            .map(|ratio| {
                let (w, h) = runtime.dimensions_for(*ratio);
                format!("{} ({w}×{h})", ratio.as_str())
            })
            .collect::<Vec<_>>();
        let joined = match choices.as_slice() {
            [a, b] => format!("{a} or {b}"),
            [init @ .., last] => format!("{}, or {last}", init.join(", ")),
            _ => choices.join(", "),
        };
        let duration_label = if durations.len() > 1 {
            let list = durations
                .iter()
                .map(|s| format!("{s}s"))
                .collect::<Vec<_>>()
                .join("/");
            format!("{list} video")
        } else {
            "5-second video".into()
        };
        format!(
            "{duration_label} with synchronized audio. Choose {joined} to match the user's request. The default is square"
        )
    } else {
        "768×768 video with synchronized audio (124 frames at 24 fps, about 5 seconds)".into()
    };
    tool.function.description = format!(
        "Create one {format}. Use 1 to {} conversation-local reference images only when the user explicitly requests a video. Supply exact image IDs in reference_image_ids and refer to them in order as <Picture 1> and <Picture 2>.{price_note}{free_tier_note} The video appears automatically in the conversation.",
        runtime.max_references,
    );
}

pub(crate) fn valid_mp4_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || bytes.len() > axiom_inference::MAX_GENERATED_VIDEO_BYTES {
        return false;
    }
    if &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    box_size >= 12 && box_size <= bytes.len()
}

fn validate_video_record(video: &axiom_secure_client::GeneratedVideo) -> Result<()> {
    if video.request_id.len() != 32
        || !video
            .request_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || !video.usage.response_verified
        || !video.usage.settled
        || video.mime_type != "video/mp4"
    {
        return Err(AxiomError::Storage(
            "verified generated MP4 video required".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_generated_video(
    video: &axiom_secure_client::GeneratedVideo,
) -> Result<Vec<u8>> {
    validate_video_record(video)?;
    let raw = STANDARD
        .decode(&video.data)
        .map_err(|_| AxiomError::Storage("invalid video bytes".into()))?;
    if !valid_mp4_bytes(&raw) {
        return Err(AxiomError::Storage("invalid MP4 container".into()));
    }
    if hex::encode(Sha256::digest(&raw)) != video.sha256 {
        return Err(AxiomError::Storage("video hash differs".into()));
    }
    Ok(raw)
}

async fn report_progress(
    context: &ToolContext,
    progress: axiom_inference::VideoGenerationProgress,
    previous: &mut Option<axiom_inference::VideoGenerationProgress>,
) -> Result<()> {
    if *previous == Some(progress) {
        return Ok(());
    }
    *previous = Some(progress);
    if let Some(output) = &context.progress {
        output
            .events
            .send(AppEvent::VideoGenerationProgress {
                call_id: output.call_id.clone(),
                progress,
            })
            .await
            .map_err(|_| AxiomError::Cancelled)?;
    }
    Ok(())
}

fn video_result(
    context: &ToolContext,
    video: axiom_secure_client::GeneratedVideo,
) -> Result<ToolResult> {
    let video_id = context.videos.add_generated(&video)?;
    let mut result = ToolResult::success(format!(
        "Created one {}×{} video ({} frames at {} fps). Video ID: {video_id}. It is displayed in this conversation with audio. Cost: {} microUSD. Do not invent a download URL.",
        video.width,
        video.height,
        video.frames,
        video.fps,
        video.usage.cost_microusd.as_deref().unwrap_or("unknown"),
    ));
    result.events.push(AppEvent::RequestUsageUpdated {
        usage: video.usage.clone(),
    });
    result.events.push(AppEvent::VideoGenerated {
        call_id: String::new(),
        video: Box::new(video),
    });
    Ok(result)
}

#[async_trait]
impl Tool for ViewVideoFramesTool {
    fn name(&self) -> &'static str {
        "view_video_frames"
    }

    fn description(&self) -> &'static str {
        "Inspect up to 6 frames from a generated video in this conversation using its exact video_id. Supply frame_indices, timestamps_seconds, or uniform sampling (count with optional start_seconds/end_seconds, defaulting to 4 evenly spaced frames). This does not generate or edit a video."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "video_id": {
                    "type": "string",
                    "pattern": "^vid_[0-9a-f]{32}$",
                    "description": "Exact ID of a generated video in this conversation. Paths and URLs are not accepted."
                },
                "frame_indices": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_VIDEO_FRAMES_PER_CALL,
                    "items": { "type": "integer", "minimum": 0 },
                    "description": "Exact 0-based frame indices to inspect. Mutually exclusive with timestamps_seconds and uniform sampling."
                },
                "timestamps_seconds": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_VIDEO_FRAMES_PER_CALL,
                    "items": { "type": "number", "minimum": 0 },
                    "description": "Timestamps in seconds to inspect. Mutually exclusive with frame_indices and uniform sampling."
                },
                "count": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_VIDEO_FRAMES_PER_CALL,
                    "default": 4,
                    "description": "Number of evenly spaced frames to sample across [start_seconds, end_seconds] (defaults to 4)."
                },
                "start_seconds": {
                    "type": "number",
                    "minimum": 0,
                    "description": "Optional start time in seconds for uniform sampling."
                },
                "end_seconds": {
                    "type": "number",
                    "minimum": 0,
                    "description": "Optional end time in seconds for uniform sampling."
                }
            },
            "required": ["video_id"],
            "additionalProperties": false
        })
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Image
    }

    fn effects(&self, _: &ToolContext, _: &Value) -> Result<Vec<Effect>> {
        Ok(vec![])
    }

    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: ViewVideoFramesArguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool(
                "view_video_frames requires a valid conversation-local video_id and valid frame selection parameters."
                    .into(),
            )
        })?;
        if !valid_video_id(&args.video_id) {
            return Err(AxiomError::Tool(
                "view_video_frames requires one valid conversation-local video_id.".into(),
            ));
        }
        let viewed = context.videos.view_frames(&args, cancellation).await?;
        let metas = viewed
            .frames
            .iter()
            .map(|(meta, _)| meta.clone())
            .collect::<Vec<_>>();
        let images = viewed
            .frames
            .into_iter()
            .map(|(_, image)| image)
            .collect::<Vec<_>>();
        let legend = metas
            .iter()
            .enumerate()
            .map(|(pos, meta)| {
                format!(
                    "Frame {}/{}: frame_index={}, timestamp={:.2}s",
                    pos + 1,
                    metas.len(),
                    meta.frame_index,
                    meta.timestamp_seconds
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let payload = json!({
            "video_id": viewed.video_id,
            "width": viewed.width,
            "height": viewed.height,
            "total_frames": viewed.total_frames,
            "fps": viewed.fps,
            "duration_seconds": viewed.duration_seconds,
            "frames": metas,
            "viewed": true,
        });
        let mut result = ToolResult::success(payload.to_string());
        result.images = images;
        result.image_observation_note = Some(format!(
            "Inspected video {} ({}×{}, {} frames at {} fps, {:.2}s). Attached frames in order: {legend}",
            viewed.video_id,
            viewed.width,
            viewed.height,
            viewed.total_frames,
            viewed.fps,
            viewed.duration_seconds,
        ));
        Ok(result)
    }
}

#[async_trait]
impl Tool for VideoGenerationTool {
    fn name(&self) -> &'static str {
        "generate_video"
    }

    fn description(&self) -> &'static str {
        "Create a short video with audio from 1 or 2 conversation-local reference images when the user explicitly requests a video. Choose an available aspect_ratio and supply exact reference_image_ids in order as <Picture 1> and <Picture 2>."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "aspect_ratio": {
                    "type": "string", "enum": ["1:1"], "default": "1:1",
                    "description": "Output aspect ratio. Defaults to square."
                },
                "prompt": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 8192,
                    "description": "Describe the subject motion, camera movement, scene and audio over the shot. Refer to reference_image_ids in order as <Picture 1> and <Picture 2>. For requested dialogue, preserve quoted words and language, use stable speaker labels and mark speech, e.g. <Picture 1> (S1) says <d>[English] Good morning.</d>."
                },
                "opening_reference_id": {
                    "type": "string", "pattern": "^img_[0-9a-f]{32}$",
                    "description": "Optionally select one of reference_image_ids to guide the first frame when the shot should start from that image. Omit for equal references, including a single subject or style reference. Never assume the first image is the opening frame. The guide is center-cropped. Match its supported ratio unless the user requests reframing."
                },
                "reference_image_ids": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 2,
                    "uniqueItems": true,
                    "items": { "type": "string", "pattern": "^img_[0-9a-f]{32}$" },
                    "description": "1 or 2 distinct conversation-local image IDs. First is <Picture 1>, second is <Picture 2>."
                }
            },
            "required": ["prompt", "reference_image_ids"],
            "additionalProperties": false
        })
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Image
    }

    fn effects(&self, _: &ToolContext, _: &Value) -> Result<Vec<Effect>> {
        Ok(vec![])
    }

    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        // Absent means equal references. A supplied value must be a string.
        fn optional_id<'de, D: serde::Deserializer<'de>>(
            d: D,
        ) -> std::result::Result<Option<String>, D::Error> {
            String::deserialize(d).map(Some)
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            #[serde(default)]
            aspect_ratio: axiom_inference::VideoAspectRatio,
            duration_seconds: Option<u32>,
            prompt: String,
            reference_image_ids: Vec<String>,
            #[serde(default, deserialize_with = "optional_id")]
            opening_reference_id: Option<String>,
        }
        let args: Arguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool(
                "generate_video requires a prompt and 1 or 2 conversation-local reference_image_ids"
                    .into(),
            )
        })?;
        if args.prompt.trim().is_empty() || args.prompt.len() > 8192 {
            return Err(AxiomError::Tool(
                "Video instructions must contain 1–8192 UTF-8 bytes.".into(),
            ));
        }
        let runtime = self
            .provider
            .video_capabilities(cancellation.child_token())
            .await?;
        runtime
            .validate()
            .map_err(|e| AxiomError::Provider(e.into()))?;
        if !runtime.aspect_ratios().contains(&args.aspect_ratio) {
            let supported = runtime
                .aspect_ratios()
                .iter()
                .map(|ratio| ratio.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(AxiomError::Tool(format!(
                "Unsupported video aspect ratio. This worker supports: {supported}."
            )));
        }
        let available_durations = runtime.available_durations();
        let duration_seconds = match args.duration_seconds {
            Some(secs) => {
                if context.free_tier && secs > 5 {
                    return Err(AxiomError::Tool(
                        "Extended video durations (8s–10s) require a paid plan or paid credits; 3s and 5s clips are available on the free tier."
                            .into(),
                    ));
                }
                if !available_durations.contains(&secs) {
                    return Err(AxiomError::Tool(
                        "The requested video duration is unavailable on this worker.".into(),
                    ));
                }
                Some(secs)
            }
            None => runtime
                .duration_seconds()
                .map(|secs| if context.free_tier { secs.min(5) } else { secs }),
        };
        if args.reference_image_ids.is_empty()
            || args.reference_image_ids.len() > runtime.max_references
        {
            return Err(AxiomError::Tool(format!(
                "Provide 1 to {} reference images from this conversation.",
                runtime.max_references
            )));
        }
        let mut unique = BTreeSet::new();
        let mut sources = Vec::with_capacity(args.reference_image_ids.len());
        for id in &args.reference_image_ids {
            if !valid_image_id(id) || !unique.insert(id.as_str()) {
                return Err(AxiomError::Tool(
                    "Use distinct valid image IDs from this conversation.".into(),
                ));
            }
            sources.push(context.images.resolve(id)?);
        }
        let opening_reference_index = args
            .opening_reference_id
            .as_ref()
            .map(|opening| {
                args.reference_image_ids
                    .iter()
                    .position(|id| id == opening)
                    .and_then(|idx| u32::try_from(idx).ok())
                    .ok_or_else(|| {
                        AxiomError::Tool(
                            "opening_reference_id must be one of reference_image_ids.".into(),
                        )
                    })
            })
            .transpose()?;
        for tail in args.prompt.split("<Picture ").skip(1) {
            let Some((label, _)) = tail.split_once('>') else {
                continue;
            };
            if label.is_empty() || !label.bytes().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let index = label.parse::<usize>().unwrap_or(0);
            if index == 0 || index > sources.len() || index.to_string() != label {
                return Err(AxiomError::Tool(
                    "Each <Picture N> label must refer to the supplied reference_image_ids.".into(),
                ));
            }
        }
        let references = sources
            .iter()
            .map(|source| (source.id.as_str(), source.image.as_ref()))
            .collect::<Vec<_>>();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
        let request = axiom_inference::VideoGenerationRequest {
            aspect_ratio: args.aspect_ratio,
            duration_seconds,
            chat_model_id: &context.model_id,
            prompt: &args.prompt,
            references: &references,
            opening_reference_index,
            seed: None,
            allow_long_queue: true,
        };
        let operation =
            self.provider
                .video_request_with_progress(request, sender, cancellation.clone());
        tokio::pin!(operation);
        let mut open = true;
        let mut previous = None;
        let video = loop {
            tokio::select! {
                result = &mut operation => {
                    while let Ok(progress) = receiver.try_recv() {
                        report_progress(context, progress, &mut previous).await?;
                    }
                    break result?;
                }
                update = receiver.recv(), if open => {
                    if let Some(progress) = update {
                        report_progress(context, progress, &mut previous).await?;
                    } else {
                        open = false;
                    }
                }
            }
        };
        if video.opening_reference_id != args.opening_reference_id
            || video.source_image_ids != args.reference_image_ids
        {
            return Err(AxiomError::Protocol(
                "Video reference binding differs.".into(),
            ));
        }
        video_result(context, video)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        app::{PermissionProfile, SessionId},
        image_tool::ImageCatalog,
        provider::InferenceProvider,
    };
    use tokio::sync::mpsc;

    struct DummyVideoProvider {
        dispatched: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl InferenceProvider for DummyVideoProvider {
        async fn video_capabilities(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<axiom_inference::VideoRuntimePolicy> {
            Ok(axiom_inference::VideoRuntimePolicy::default())
        }

        async fn video_request_with_progress(
            &self,
            _request: axiom_inference::VideoGenerationRequest<'_>,
            _progress: mpsc::Sender<axiom_inference::VideoGenerationProgress>,
            _cancellation: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedVideo> {
            self.dispatched
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Err(AxiomError::Provider("unexpected dispatch".into()))
        }

        async fn stream(
            &self,
            _request: axiom_inference::InferenceRequest,
            _events: mpsc::Sender<axiom_inference::ProviderEvent>,
            _cancellation: CancellationToken,
        ) -> Result<axiom_inference::AssistantTurn> {
            Err(AxiomError::Provider("unused".into()))
        }
    }

    #[test]
    fn video_tool_advertises_only_the_active_workers_ratios() {
        let mut tools = crate::tools::ToolRegistry::new();
        tools
            .register(Arc::new(VideoGenerationTool {
                provider: Arc::new(DummyVideoProvider {
                    dispatched: Arc::default(),
                }),
            }))
            .unwrap();
        let mut tool = tools.definitions().pop().unwrap();
        let mut all_seven = axiom_inference::VideoRuntimePolicy::five_second_presets();
        all_seven.aspect_ratios = axiom_inference::VideoAspectRatio::ALL_FIVE_SECOND.to_vec();
        for (runtime, ratios) in [
            (
                all_seven,
                json!(["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3"]),
            ),
            (
                axiom_inference::VideoRuntimePolicy::five_second_presets(),
                json!(["1:1", "16:9", "9:16"]),
            ),
            (
                axiom_inference::VideoRuntimePolicy::default(),
                json!(["1:1"]),
            ),
        ] {
            configure_runtime_definition(&mut tool, &runtime, false);
            assert_eq!(
                tool.function.parameters["properties"]
                    .get("duration_seconds")
                    .map(|s| (s["enum"].clone(), s["default"].clone())),
                runtime.duration_seconds().map(|_| (json!([5]), json!(5))),
            );
            assert_eq!(
                tool.function.parameters["properties"]["aspect_ratio"]["enum"],
                ratios
            );
            assert_eq!(
                tool.function.parameters["properties"]["opening_reference_id"]["type"],
                "string"
            );
            assert_eq!(
                tool.function.parameters["required"],
                json!(["prompt", "reference_image_ids"])
            );
        }

        let mut v3 = axiom_inference::VideoRuntimePolicy::five_second_presets();
        v3.durations_seconds = vec![3, 5, 8, 10];
        v3.price_microusd_per_second = Some(10_000);
        let mut paid_tool = tools.definitions().pop().unwrap();
        configure_runtime_definition(&mut paid_tool, &v3, false);
        assert_eq!(
            paid_tool.function.parameters["properties"]["duration_seconds"]["enum"],
            json!([3, 5, 8, 10])
        );
        assert!(!paid_tool.function.description.contains("free tier"));

        let mut free_tool = tools.definitions().pop().unwrap();
        configure_runtime_definition(&mut free_tool, &v3, true);
        assert_eq!(
            free_tool.function.parameters["properties"]["duration_seconds"]["enum"],
            json!([3, 5])
        );
        assert!(free_tool.function.description.contains("free tier"));
        assert!(free_tool.function.description.contains("8s and 10s clips"));
    }

    #[test]
    fn video_result_states_the_id_that_names_the_saved_file() {
        let video = generated_fixture();
        let video_id = format!("vid_{}", video.request_id);
        let context = ToolContext {
            model_id: "chat".into(),
            session_id: crate::app::SessionId::new(),
            cwd: std::path::PathBuf::from("."),
            permission_profile: crate::app::PermissionProfile::Web,
            images: crate::image_tool::ImageCatalog::default(),
            videos: VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let result = video_result(&context, video).unwrap();
        assert!(result.content.contains(&format!("Video ID: {video_id}.")));
    }

    #[test]
    fn mp4_header_validation_accepts_ftyp_and_rejects_arbitrary_bytes() {
        let mut valid = vec![0, 0, 0, 20];
        valid.extend_from_slice(b"ftypisom\0\0\x02\0isom");
        assert!(valid_mp4_bytes(&valid));
        assert!(!valid_mp4_bytes(b"not-an-mp4-payload"));
        assert!(!valid_mp4_bytes(&valid[..8]));
    }

    #[tokio::test]
    async fn video_tool_rejects_foreign_and_duplicate_references_pre_dispatch() {
        let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tool = VideoGenerationTool {
            provider: Arc::new(DummyVideoProvider {
                dispatched: Arc::clone(&dispatched),
            }),
        };
        let context = ToolContext {
            session_id: SessionId::new(),
            model_id: "near-model".into(),
            cwd: std::env::temp_dir(),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let foreign = format!("img_{}", "aa".repeat(16));
        let own = context
            .images
            .add_generated(&crate::image_tool::tests::generated_fixture())
            .unwrap();
        for args in [
            json!({"prompt": "animate <Picture 1>", "reference_image_ids": [own], "opening_reference_id": foreign}),
            json!({"prompt": "animate <Picture 1>", "reference_image_ids": [own], "opening_reference_id": null}),
            json!({"prompt": "animate <Picture 1>", "reference_image_ids": []}),
            json!({"prompt": "animate <Picture 1>", "reference_image_ids": [foreign]}),
            json!({"prompt": "animate <Picture 1>", "reference_image_ids": [foreign, foreign]}),
        ] {
            assert!(
                tool.execute(&context, args, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
        assert!(!dispatched.load(std::sync::atomic::Ordering::SeqCst));
        let _ = tool
            .execute(
                &context,
                json!({"prompt": "animate <Picture 1>", "reference_image_ids": [own], "opening_reference_id": own}),
                CancellationToken::new(),
            )
            .await;
        assert!(dispatched.load(std::sync::atomic::Ordering::SeqCst));
    }

    pub(crate) fn generated_fixture() -> axiom_secure_client::GeneratedVideo {
        let mut mp4 = vec![0, 0, 0, 20];
        mp4.extend_from_slice(b"ftypisom\0\0\x02\0isom");
        let sha256 = hex::encode(Sha256::digest(&mp4));
        axiom_secure_client::GeneratedVideo {
            request_id: "aa".repeat(16),
            data: STANDARD.encode(&mp4),
            mime_type: "video/mp4".into(),
            width: 768,
            height: 768,
            frames: 124,
            fps: 24,
            seed: 7,
            sha256,
            source_image_ids: vec![format!("img_{}", "bb".repeat(16))],
            opening_reference_id: Some(format!("img_{}", "bb".repeat(16))),
            chat_model_id: Some("direct:qwen3.8-27b".into()),
            evidence: axiom_secure_client::SecurityEvidence {
                state: axiom_secure_client::SecurityState::Verified,
                provider_id: "axiom-direct".into(),
                model_id: "direct:video-generation".into(),
                attestation_protocol: "axiom-snp-nvidia-v1".into(),
                e2ee_protocol: "axiom-pool-v2".into(),
                e2ee_encryption_version: 1,
                trust_policy_version: "1".into(),
                verified_at_unix_seconds: 1,
                attestation_generation: Some(1),
                hard_expires_at_unix_seconds: Some(2),
                model_key_fingerprint: "cc".repeat(32),
                tls_spki_fingerprint: None,
                checks: Vec::new(),
                provider_claims: Vec::new(),
                workload_manifest: None,
            },
            usage: axiom_inference::RequestUsage {
                request_id: "aa".repeat(16),
                model_id: "direct:video-generation".into(),
                provider_id: "axiom-direct".into(),
                settled: true,
                response_verified: true,
                ..Default::default()
            },
        }
    }

    #[tokio::test]
    async fn video_storage_persists_mp4_out_of_line_and_projects_lazy_video_resource() {
        use crate::app::{AppCommand, Origin, Runtime, TurnId};
        use crate::session::SessionStore;

        let runtime = Runtime::new(64);
        let store = SessionStore::in_memory().unwrap();
        let session_id = SessionId::new();
        let turn_id = TurnId::new();
        store
            .append_all(
                &runtime
                    .dispatch(AppCommand::CreateSession {
                        session_id: session_id.clone(),
                        cwd: std::env::temp_dir(),
                        origin: Origin::Test,
                        profile: PermissionProfile::Web,
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();
        store
            .append_all(
                &runtime
                    .dispatch(AppCommand::StartVideoGeneration {
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();
        let video = generated_fixture();
        let call_id = "video_call_1".to_owned();
        let queued = axiom_inference::VideoGenerationProgress::queued(Some(
            axiom_inference::VideoQueueEstimate {
                position: 2,
                estimated_wait_seconds: Some(55),
            },
        ));
        for event in [
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn_id.clone(),
                call_id: call_id.clone(),
                name: "generate_video".into(),
                // Saved like an older chat: both the call and the clip name an opening reference.
                arguments: json!({"prompt": "animate <Picture 1>", "reference_image_ids": [format!("img_{}", "bb".repeat(16))], "opening_reference_id": format!("img_{}", "bb".repeat(16))}),
            },
            AppEvent::ToolStarted {
                call_id: call_id.clone(),
                name: "generate_video".into(),
            },
            AppEvent::VideoGenerationProgress {
                call_id: call_id.clone(),
                progress: queued,
            },
            AppEvent::VideoGenerationProgress {
                call_id: call_id.clone(),
                progress: axiom_inference::VideoGenerationProgress {
                    stage: axiom_inference::VideoGenerationStage::Generating,
                    percent: 50,
                    queue: None,
                },
            },
            AppEvent::VideoGenerated {
                call_id: call_id.clone(),
                video: Box::new(video.clone()),
            },
            AppEvent::ToolCompleted {
                call_id: call_id.clone(),
                success: true,
            },
        ] {
            let env = runtime
                .emit_for_turn(session_id.clone(), &turn_id, event)
                .await
                .unwrap();
            store.append(&env).unwrap();
            if matches!(env.event, AppEvent::VideoGenerationProgress { progress, .. } if progress == queued)
            {
                let page = store
                    .thread_page_with_image_resources(&session_id, None, None, 50)
                    .unwrap();
                let item = page
                    .items
                    .iter()
                    .find(|i| i.external_id.as_ref() == Some(&call_id))
                    .unwrap();
                assert_eq!(
                    item.metadata["video_progress"],
                    json!({"stage":"queued", "percent":0})
                );
                assert_eq!(item.metadata["video_queue"]["estimatedWaitSeconds"], 55);
                assert!(store.load(&session_id).unwrap().iter().any(|e|
                    matches!(e.event, AppEvent::VideoGenerationProgress { progress, .. } if progress == queued)));
            }
        }
        store
            .append_all(
                &runtime
                    .dispatch(AppCommand::FinishTurn {
                        session_id: session_id.clone(),
                        turn_id,
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();

        let page = store
            .thread_page_with_image_resources(&session_id, None, None, 50)
            .unwrap();
        let tool_item = page
            .items
            .iter()
            .find(|item| item.external_id.as_deref() == Some(call_id.as_str()))
            .unwrap();
        let video_block = &tool_item.metadata["content"][0]["content"];
        assert_eq!(video_block["type"], "video");
        assert!(video_block.get("data").is_none());
        assert_eq!(video_block["videoResource"]["sha256"], video.sha256);

        let loaded = store
            .generated_video(&session_id, &call_id, &video.sha256)
            .unwrap();
        assert_eq!(loaded.data, video.data);
        assert_eq!(loaded.frames, 124);
        assert_eq!(loaded.fps, 24);
        assert_eq!(loaded.opening_reference_id, video.opening_reference_id);
        assert!(
            loaded.opening_reference_id.is_some(),
            "older clips reload unchanged"
        );
        assert_eq!(
            tool_item.metadata["arguments"]["opening_reference_id"],
            json!(format!("img_{}", "bb".repeat(16)))
        );
    }

    pub(crate) fn h3_mp4_generated_fixture(
        request_suffix: u8,
    ) -> axiom_secure_client::GeneratedVideo {
        let mp4 = include_bytes!("../tests/fixtures/h3_sample_12f.mp4");
        let sha256 = hex::encode(Sha256::digest(mp4));
        let mut video = generated_fixture();
        video.request_id = format!("{request_suffix:02x}").repeat(16);
        video.data = STANDARD.encode(mp4);
        video.width = 64;
        video.height = 64;
        video.frames = 12;
        video.fps = 24;
        video.sha256 = sha256;
        video.usage.request_id = video.request_id.clone();
        video
    }

    #[test]
    fn select_video_frames_validates_modes_ranges_clamping_and_uniform_defaults() {
        let base = |override_json: Value| -> ViewVideoFramesArguments {
            let mut obj = json!({"video_id": format!("vid_{}", "11".repeat(16))});
            obj.as_object_mut()
                .unwrap()
                .extend(override_json.as_object().unwrap().clone());
            serde_json::from_value(obj).unwrap()
        };

        // 120 frames at 24 fps -> default 4 evenly spaced frames [0, 40, 79, 119].
        assert_eq!(
            select_video_frames(&base(json!({})), 120, 24).unwrap(),
            vec![0, 40, 79, 119]
        );
        // Sub-range sampling [1.0s..2.0s] -> 24..=48 with count=3 -> [24, 36, 48].
        assert_eq!(
            select_video_frames(
                &base(json!({"count": 3, "start_seconds": 1.0, "end_seconds": 2.0})),
                120,
                24
            )
            .unwrap(),
            vec![24, 36, 48]
        );
        // Timestamps clamped to max index, sorted & deduplicated.
        assert_eq!(
            select_video_frames(
                &base(json!({"timestamps_seconds": [5.0, 0.0, 2.5, 0.0]})),
                120,
                24
            )
            .unwrap(),
            vec![0, 60, 119]
        );
        // Frame indices sorted & deduplicated.
        assert_eq!(
            select_video_frames(&base(json!({"frame_indices": [11, 2, 11, 0]})), 12, 24).unwrap(),
            vec![0, 2, 11]
        );

        // Mutual exclusion & bounds failures.
        for invalid in [
            json!({"frame_indices": [0], "timestamps_seconds": [0.0]}),
            json!({"frame_indices": [0], "count": 2}),
            json!({"timestamps_seconds": [0.0], "start_seconds": 0.0}),
            json!({"frame_indices": []}),
            json!({"frame_indices": [0, 1, 2, 3, 4, 5, 6]}),
            json!({"frame_indices": [120]}),
            json!({"timestamps_seconds": [-0.1]}),
            json!({"timestamps_seconds": [5.1]}),
            json!({"count": 0}),
            json!({"count": 7}),
            json!({"start_seconds": 2.0, "end_seconds": 1.0}),
            json!({"end_seconds": 5.5}),
        ] {
            assert!(
                select_video_frames(&base(invalid.clone()), 120, 24).is_err(),
                "expected rejection for {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn view_video_frames_extracts_frames_caches_and_rejects_foreign_or_tampered_videos() {
        use crate::app::{AppCommand, Origin, Runtime, TurnId};
        use image::GenericImageView as _;

        let context = ToolContext {
            session_id: SessionId::new(),
            model_id: "vision".into(),
            cwd: std::env::temp_dir(),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let video = h3_mp4_generated_fixture(0xab);
        let video_id = context.videos.add_generated(&video).unwrap();

        let result = ViewVideoFramesTool
            .execute(
                &context,
                json!({"video_id": video_id, "frame_indices": [0, 4, 7, 11]}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.success);
        assert_eq!(result.images.len(), 4);
        assert!(result.events.is_empty());
        let parsed: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(parsed["video_id"], video_id);
        assert_eq!(parsed["total_frames"], 12);
        assert_eq!(parsed["fps"], 24);
        assert_eq!(parsed["viewed"], true);
        assert_eq!(parsed["frames"].as_array().unwrap().len(), 4);
        assert_eq!(parsed["frames"][0]["frame_index"], 0);
        assert_eq!(parsed["frames"][3]["frame_index"], 11);
        let note = result.image_observation_note.as_deref().unwrap();
        assert!(note.contains(&video_id));
        assert!(note.contains("Frame 1/4: frame_index=0"));
        assert!(note.contains("Frame 4/4: frame_index=11"));

        // Verify frame 0 is red and frame 7 is blue at (48, 48).
        let decode_pixel = |img: &axiom_inference::ImageContent| {
            let raw = STANDARD.decode(&img.data).unwrap();
            let decoded =
                image::load_from_memory_with_format(&raw, image::ImageFormat::WebP).unwrap();
            let p = decoded.get_pixel(48, 48);
            [p[0], p[1], p[2]]
        };
        let red = decode_pixel(&result.images[0]);
        assert!(red[0] > 220 && red[1] < 35 && red[2] < 35);
        let blue = decode_pixel(&result.images[2]);
        assert!(blue[0] < 35 && blue[1] < 35 && blue[2] > 220);

        // Second call hits cache and serves identical frames.
        let cached_result = ViewVideoFramesTool
            .execute(
                &context,
                json!({"video_id": video_id, "frame_indices": [0, 7]}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            cached_result.images,
            vec![result.images[0].clone(), result.images[2].clone()]
        );

        // Foreign, malformed, unknown-field, and tampered-digest checks fail cleanly.
        let foreign_id = format!("vid_{}", "ff".repeat(16));
        for bad in [
            json!({}),
            json!({"video_id": "/tmp/foo.mp4"}),
            json!({"video_id": "vid_UPPERCASE0000000000000000000000"}),
            json!({"video_id": foreign_id}),
            json!({"video_id": video_id, "unknown": true}),
            json!({"video_id": video_id, "count": 1.5}),
        ] {
            assert!(
                ViewVideoFramesTool
                    .execute(&context, bad, CancellationToken::new())
                    .await
                    .is_err()
            );
        }

        let mut tampered = video.clone();
        tampered.sha256 = "0".repeat(64);
        assert!(context.videos.add_generated(&tampered).is_err());

        // History restore omits tampered videos and restores valid ones for their owning thread only.
        let runtime = Runtime::new(64);
        let session_id = SessionId::new();
        let turn_id = TurnId::new();
        runtime
            .dispatch(AppCommand::CreateSession {
                session_id: session_id.clone(),
                cwd: std::env::temp_dir(),
                origin: Origin::Test,
                profile: PermissionProfile::Web,
            })
            .await
            .unwrap();
        runtime
            .dispatch(AppCommand::StartVideoGeneration {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
            })
            .await
            .unwrap();
        let env = runtime
            .emit_for_turn(
                session_id.clone(),
                &turn_id,
                AppEvent::VideoGenerated {
                    call_id: "c1".into(),
                    video: Box::new(video.clone()),
                },
            )
            .await
            .unwrap();
        let restored = VideoCatalog::from_history(&session_id, std::slice::from_ref(&env)).unwrap();
        assert!(!restored.is_empty().unwrap());
        assert!(VideoCatalog::from_history(&SessionId::new(), &[env]).is_err());
    }
}
