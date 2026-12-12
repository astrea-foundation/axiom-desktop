//! Conversation-local attested video generation (reference-to-video + audio).
use crate::{
    AxiomError, Result,
    app::AppEvent,
    image_tool::valid_image_id,
    policy::{Effect, ToolAccess},
    provider::InferenceProvider,
    tools::{Tool, ToolContext, ToolResult},
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeSet, sync::Arc};
use tokio_util::sync::CancellationToken;

pub struct VideoGenerationTool {
    pub provider: Arc<dyn InferenceProvider>,
}

pub(crate) fn configure_runtime_definition(
    tool: &mut axiom_inference::ToolDefinition,
    runtime: &axiom_inference::VideoRuntimePolicy,
) {
    if tool.function.name != "generate_video" {
        return;
    }
    tool.function.parameters["properties"]["reference_image_ids"]["maxItems"] =
        json!(runtime.max_references);
    tool.function.parameters["properties"]["aspect_ratio"]["enum"] = json!(runtime.aspect_ratios());
    if let Some(seconds) = runtime.duration_seconds() {
        tool.function.parameters["properties"]["duration_seconds"] = json!({
            "type": "integer", "enum": [seconds], "default": seconds,
            "description": "Length of the video in seconds."
        });
    } else if let Some(properties) = tool.function.parameters["properties"].as_object_mut() {
        properties.remove("duration_seconds");
    }
    let price_note = runtime.price_microusd.map_or_else(String::new, |microusd| {
        let cents = microusd / 10_000;
        format!(
            " Fixed price: ${}.{:02} per clip.",
            cents / 100,
            cents % 100
        )
    });
    let ratios = runtime.aspect_ratios();
    let format = if ratios.len() > 1 {
        let choices = ratios
            .iter()
            .map(|ratio| {
                let (w, h) = ratio.dimensions();
                format!("{} ({w}×{h})", ratio.as_str())
            })
            .collect::<Vec<_>>();
        let joined = match choices.as_slice() {
            [a, b] => format!("{a} or {b}"),
            [init @ .., last] => format!("{}, or {last}", init.join(", ")),
            _ => choices.join(", "),
        };
        format!(
            "5-second video with synchronized audio. Choose {joined} to match the user's request. The default is square"
        )
    } else {
        "768×768 video with synchronized audio (124 frames at 24 fps, about 5 seconds)".into()
    };
    tool.function.description = format!(
        "Create one {format}. Use 1 to {} conversation-local reference images only when the user explicitly requests a video. Supply exact image IDs in reference_image_ids and refer to them in order as <Picture 1> and <Picture 2>.{price_note} The video appears automatically in the conversation.",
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

pub(crate) fn validate_generated_video(
    video: &axiom_secure_client::GeneratedVideo,
) -> Result<Vec<u8>> {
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

fn video_result(video: axiom_secure_client::GeneratedVideo) -> Result<ToolResult> {
    let _ = validate_generated_video(&video)?;
    let video_id = format!("vid_{}", video.request_id);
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
        let duration_seconds = runtime.duration_seconds();
        if args.duration_seconds.is_some() && args.duration_seconds != duration_seconds {
            return Err(AxiomError::Tool(
                "The requested video duration is unavailable on this worker.".into(),
            ));
        }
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
        video_result(video)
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
            configure_runtime_definition(&mut tool, &runtime);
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
            progress: None,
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
}
