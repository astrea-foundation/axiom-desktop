//! Synthetic regressions for image context accounting and staged compaction.
use super::*;
use axiom_inference::{ImageContent, ModelInfo, PromptAttachment};
use std::collections::VecDeque;

struct ContextProvider {
    model: ModelInfo,
    turns: Mutex<VecDeque<AssistantTurn>>,
    requests: Mutex<Vec<InferenceRequest>>,
    usage: (u64, u64),
    compaction_reasoning_tokens: u32,
}

impl ContextProvider {
    fn new(model_id: &str) -> Self {
        Self {
            model: ModelInfo {
                id: model_id.into(),
                provider_id: if model_id == "direct:qwen3.8-27b" {
                    "axiom-direct".into()
                } else {
                    String::new()
                },
                supports_images: true,
                context_window_tokens: 32_768,
                max_output_tokens: 4096,
                ..Default::default()
            },
            turns: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            usage: (8000, 100),
            compaction_reasoning_tokens: 0,
        }
    }
}

fn is_compaction(request: &InferenceRequest) -> bool {
    request.messages[0]
        .content
        .starts_with("Create a faithful successor summary")
}

#[async_trait]
impl InferenceProvider for ContextProvider {
    async fn models(&self, _: CancellationToken) -> Result<Vec<ModelInfo>> {
        Ok(vec![self.model.clone()])
    }

    async fn stream(
        &self,
        request: InferenceRequest,
        events: mpsc::Sender<ProviderEvent>,
        _: CancellationToken,
    ) -> Result<AssistantTurn> {
        request
            .validate()
            .map_err(|error| AxiomError::Provider(format!("invalid synthetic request: {error}")))?;
        assert_provider_history_shape(&request.messages);
        if self.model.provider_id == "axiom-direct" {
            assert!(request.messages.len() <= 4096);
            assert!(serialized_message_bytes(&request.messages)? < 36 * 1024 * 1024);
        }
        if self.model.provider_id == "near" {
            assert!(
                axiom_secure_client::near_request_bytes(&self.model, &request).unwrap()
                    <= axiom_secure_client::NEAR_REQUEST_BUDGET_BYTES
            );
        }
        let compacting = is_compaction(&request);
        let reasoning_exhausts_output = compacting
            && request.max_output_tokens.unwrap_or(0) <= self.compaction_reasoning_tokens;
        let fits = model_context_tokens(&self.model, &request.messages)
            + u64::from(request.max_output_tokens.unwrap_or(0))
            <= u64::from(self.model.context_window_tokens);
        self.requests.lock().await.push(request);
        if !fits {
            return Err(AxiomError::Provider(
                "synthetic provider: image inputs exceed the model context".into(),
            ));
        }
        events
            .send(ProviderEvent::Usage {
                input_tokens: self.usage.0,
                output_tokens: self.usage.1,
            })
            .await
            .unwrap();
        events
            .send(ProviderEvent::Finished(if reasoning_exhausts_output {
                axiom_inference::FinishReason::Length
            } else {
                axiom_inference::FinishReason::Stop
            }))
            .await
            .unwrap();
        Ok(if compacting {
            AssistantTurn {
                text: if reasoning_exhausts_output {
                    String::new()
                } else {
                    "Synthetic summary preserving image observations.".into()
                },
                reasoning: None,
                tool_calls: vec![],
            }
        } else {
            self.turns
                .lock()
                .await
                .pop_front()
                .unwrap_or(AssistantTurn {
                    text: "Synthetic image analysis complete.".into(),
                    reasoning: None,
                    tool_calls: vec![],
                })
        })
    }
}

fn context() -> TurnContext {
    TurnContext {
        exclude_previous_attachments: false,
        mcp: None,
        attachments: vec![],
        session_id: SessionId::new(),
        turn_id: TurnId::new(),
        cwd: PathBuf::from("."),
        permission_profile: PermissionProfile::Web,
        web_enabled: false,
        image_tools_available: false,
        free_tier: false,
        steering: None,
        approval: None,
        questions: None,
    }
}

fn image() -> ImageContent {
    ImageContent {
        mime_type: "image/png".into(),
        data: crate::image_tool::tests::generated_fixture().data,
    }
}

fn uploads(count: usize) -> Vec<PromptAttachment> {
    let image = image();
    (0..count)
        .map(|index| PromptAttachment::Image {
            name: format!("synthetic-{index}.png"),
            image: image.clone(),
        })
        .collect()
}

async fn compact_fixture(
    provider: ContextProvider,
    history: Vec<ChatMessage>,
    known_tokens: Option<u64>,
) -> (Arc<ContextProvider>, Vec<AppEvent>) {
    let provider = Arc::new(provider);
    let mut limits = AgentLimits::development(4);
    limits.max_context_tokens = provider.model.context_window_tokens as usize;
    limits.max_context_bytes = 16 * 1024 * 1024;
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        limits,
    );
    let id = SessionId::new();
    engine.histories.lock().await.insert(id.clone(), history);
    if let Some(tokens) = known_tokens {
        engine.update_context_tokens(&id, tokens).await;
    }
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    engine
        .compact(&id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = drain.await.unwrap();
    (provider, events)
}

#[tokio::test]
async fn interleaved_images_and_text_compact_in_one_native_request() {
    let mut provider = ContextProvider::new("synthetic-vision");
    provider.model.context_window_tokens = 1_048_576;
    let mut history = vec![ChatMessage::text(ChatRole::System, "original system")];
    for index in 0..14 {
        let mut message = ChatMessage::text(ChatRole::User, format!("Image marker {index}"));
        message.images.push(image());
        history.push(message);
        history.push(ChatMessage::text(
            ChatRole::Assistant,
            format!("Observation marker {index}"),
        ));
    }
    history.push(ChatMessage::text(
        ChatRole::System,
        "Historical system note",
    ));
    let original = history.clone();
    let (provider, events) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    request.validate().unwrap();
    assert_eq!(
        request
            .messages
            .iter()
            .map(|m| m.images.len())
            .sum::<usize>(),
        14
    );
    assert_eq!(
        &request.messages[1..original.len() - 1],
        &original[1..original.len() - 1]
    );
    assert_eq!(request.messages[original.len() - 1].role, ChatRole::User);
    assert!(
        request.messages[original.len() - 1]
            .content
            .contains("HISTORICAL SYSTEM NOTE")
    );
    assert!(
        request
            .messages
            .last()
            .unwrap()
            .content
            .contains("APPLICATION-GENERATED COMPACTION REQUEST")
    );
    assert!(events.iter().any(|event| matches!(event, AppEvent::CompactionProgressUpdated { progress } if progress.total == 1 && progress.completed == 1)));
    assert!(!events.iter().any(|event| matches!(
        event,
        AppEvent::TextDelta { .. } | AppEvent::ReasoningDelta { .. }
    )));
}

#[tokio::test]
async fn a_million_token_model_near_its_threshold_needs_only_one_summary_request() {
    let mut provider = ContextProvider::new("synthetic-vision");
    provider.model.context_window_tokens = 1_048_576;
    provider.model.max_output_tokens = 8192;
    let context_tokens = u64::from(provider.model.auto_compact_threshold_tokens());
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(
            ChatRole::User,
            "abcd".repeat(usize::try_from(context_tokens).unwrap()),
        ),
    ];
    let (provider, _) = compact_fixture(provider, history.clone(), Some(context_tokens)).await;
    let requests = provider.requests.lock().await;
    assert_eq!(
        requests.len(),
        1,
        "85% context fits together with summary generation space"
    );
    assert_eq!(requests[0].max_output_tokens, Some(8192));
    assert_eq!(requests[0].messages[1], history[1]);
}

#[tokio::test]
async fn single_pass_keeps_reasoning_and_refusals_as_historical_context() {
    let provider = ContextProvider::new("synthetic-vision");
    let mut assistant = ChatMessage::text(ChatRole::Assistant, "Recorded result");
    assistant.reasoning_content = Some("Historical reasoning reference: route B".into());
    assistant.refusal = Some("Historical refusal reference: request C".into());
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "Earlier request"),
        assistant,
    ];
    let (provider, _) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    let historical = &requests[0].messages[2];
    assert!(historical.reasoning_content.is_none());
    assert!(historical.refusal.is_none());
    assert!(historical.content.contains("route B"));
    assert!(historical.content.contains("request C"));
    assert!(historical.content.contains("Recorded result"));
}

#[tokio::test]
async fn token_limited_fallback_batches_interleaved_messages_into_two_requests() {
    let provider = ContextProvider::new("direct:qwen3.8-27b");
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for index in 0..30 {
        let mut message = ChatMessage::text(ChatRole::User, format!("Image marker {index}"));
        message.images.push(image());
        history.push(message);
        history.push(ChatMessage::text(
            ChatRole::Assistant,
            format!("Observation marker {index}"),
        ));
    }
    let (provider, events) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 2);
    let image_counts = requests
        .iter()
        .map(|r| r.messages.iter().map(|m| m.images.len()).sum::<usize>())
        .collect::<Vec<_>>();
    assert_eq!(image_counts.iter().sum::<usize>(), 30);
    assert!(image_counts.iter().all(|count| *count > 8));
    let transcript = requests
        .iter()
        .flat_map(|r| &r.messages)
        .map(|m| m.content.as_str())
        .collect::<String>();
    let positions = (0..30)
        .map(|i| transcript.find(&format!("Image marker {i}")).unwrap())
        .collect::<Vec<_>>();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        requests[1].messages[1]
            .content
            .contains("Synthetic summary preserving image observations.")
    );
    assert!(events.iter().any(|event| matches!(event, AppEvent::CompactionProgressUpdated { progress } if progress.total == 2 && progress.completed == 2)));
}

#[tokio::test]
async fn compaction_reserves_output_space_before_choosing_one_request() {
    let provider = ContextProvider::new("synthetic-vision");
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "a".repeat(30_000 * 4)),
    ];
    let (provider, _) = compact_fixture(provider, history, Some(30_000)).await;
    let requests = provider.requests.lock().await;
    assert!(
        requests.len() > 1,
        "summary output must fit alongside its input"
    );
    assert!(
        requests
            .iter()
            .all(|r| r.max_output_tokens.unwrap_or(0) > 1)
    );
}

#[tokio::test]
async fn provider_payload_limit_also_splits_a_token_sized_image_history() {
    use base64::Engine as _;
    let provider = ContextProvider::new("direct:qwen3.8-27b");
    let mut bytes = vec![0_u8; 4 * 1024 * 1024];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let large = ImageContent {
        mime_type: "image/png".into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    };
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for _ in 0..8 {
        let mut message = ChatMessage::text(ChatRole::User, "Encoded image fixture");
        message.images.push(large.clone());
        history.push(message);
    }
    let (provider, _) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert_eq!(
        requests.len(),
        2,
        "token and image counts fit, but the provider request payload does not"
    );
    assert_eq!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        8
    );
    for request in requests.iter() {
        assert!(compaction_request_fits(&provider.model, request).unwrap());
    }
}

#[tokio::test]
async fn restoring_images_uses_the_selected_models_visual_token_allowance() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let ctx = context();
    let journal = vec![EventEnvelope {
        schema_version: 1,
        turn_id: None,
        sequence: 1,
        occurred_at: chrono::Utc::now(),
        correlation_id: crate::app::CorrelationId::new(),
        origin: crate::app::Origin::Test,
        session_id: ctx.session_id.clone(),
        event: AppEvent::PromptAccepted {
            turn_id: ctx.turn_id.clone(),
            text: "Analyze these synthetic images".into(),
            attachments: uploads(4),
        },
    }];
    // Restore must also invalidate a previous in-memory count for this session.
    engine.update_context_tokens(&ctx.session_id, 80_000).await;
    engine
        .restore_session(&ctx.session_id, &journal)
        .await
        .unwrap();
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Describe them again".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(
        requests.len(),
        1,
        "restoration must not cause premature compaction"
    );
    assert!(!is_compaction(&requests[0]));
    assert_eq!(
        requests[0]
            .messages
            .iter()
            .map(|m| m.images.len())
            .sum::<usize>(),
        4
    );
}

#[tokio::test]
async fn context_guard_uses_the_same_visual_token_allowance_as_compaction() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let mut limits = AgentLimits::development(4);
    limits.max_context_tokens = 12_000;
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        limits,
    );
    let ctx = TurnContext {
        attachments: uploads(8),
        ..context()
    };
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Analyze the images".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    assert!(!is_compaction(&requests[0]));
}

#[tokio::test]
async fn new_uploads_compact_existing_images_when_the_token_budget_requires_it() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let ctx = TurnContext {
        attachments: uploads(10),
        ..context()
    };
    let message = axiom_inference::user_message("Analyze the earlier images", &uploads(10));
    engine.histories.lock().await.insert(
        ctx.session_id.clone(),
        vec![
            ChatMessage::text(ChatRole::System, "system"),
            message.clone(),
            message,
        ],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Analyze this new image too".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert!(is_compaction(&requests[0]));
    let final_request = requests.last().unwrap();
    assert!(!is_compaction(final_request));
    assert_eq!(
        final_request
            .messages
            .iter()
            .map(|m| m.images.len())
            .sum::<usize>(),
        10
    );
}

#[tokio::test]
async fn astreaai_reuses_an_inline_image_after_ten_uploads() {
    use crate::image_tool::{ImageCatalog, ImageGenerationTool, ViewImageTool};
    let mut provider = ContextProvider::new("direct:qwen3.8-27b");
    let catalog = ImageCatalog::default();
    let image_id = catalog
        .add_generated(&crate::image_tool::tests::generated_fixture())
        .unwrap();
    provider.turns.get_mut().push_back(AssistantTurn {
        text: String::new(),
        reasoning: None,
        tool_calls: vec![axiom_inference::ToolCall {
            id: "synthetic-view-at-limit".into(),
            kind: "function".into(),
            function: axiom_inference::FunctionCall {
                name: "view_image".into(),
                arguments: serde_json::json!({"image_id":image_id}).to_string(),
            },
        }],
    });
    let provider = Arc::new(provider);
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(ImageGenerationTool {
            provider: provider.clone(),
        }))
        .unwrap();
    tools.register(Arc::new(ViewImageTool)).unwrap();
    let engine = AgentEngine::new(provider.clone(), Arc::new(tools), &provider.model.id, 4);
    let ctx = TurnContext {
        image_tools_available: true,
        attachments: uploads(10),
        ..context()
    };
    engine
        .image_catalogs
        .lock()
        .await
        .insert(ctx.session_id.clone(), catalog);
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Inspect the earlier result".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 2);
    for (request, expected) in requests.iter().zip([10, 10]) {
        assert_eq!(
            request
                .messages
                .iter()
                .map(|message| message.images.len())
                .sum::<usize>(),
            expected
        );
    }
    let mut viewed = false;
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ToolCompleted { success, .. } = event {
            assert!(success);
            viewed = true;
        }
    }
    assert!(viewed);
}

#[tokio::test]
async fn astreaai_compaction_preserves_multiple_ten_image_messages() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let session_id = SessionId::new();
    let mut message = ChatMessage::text(ChatRole::User, "Keep these existing image observations.");
    message.images = vec![image(); 10];
    engine.histories.lock().await.insert(
        session_id.clone(),
        vec![
            ChatMessage::text(ChatRole::System, "system"),
            message.clone(),
            message,
        ],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .compact(&session_id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1, "all twenty images fit the token window");
    assert_eq!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        20
    );
    assert!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .all(|message| message.images.len() <= 10)
    );
}

#[tokio::test]
async fn one_hundred_ten_images_fit_one_summary_when_the_token_window_allows() {
    let mut provider = ContextProvider::new("direct:qwen3.8-27b");
    provider.model.context_window_tokens = 1_048_576;
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for batch in 0..11 {
        let mut message = ChatMessage::text(ChatRole::User, format!("Image batch {batch}"));
        message.images = vec![image(); 10];
        history.push(message);
    }
    let original = history.clone();
    let (provider, events) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    request.validate().unwrap();
    assert_eq!(
        request
            .messages
            .iter()
            .map(|message| message.images.len())
            .sum::<usize>(),
        110
    );
    assert_eq!(&request.messages[1..original.len()], &original[1..]);
    assert!(events.iter().any(|event| matches!(event, AppEvent::CompactionProgressUpdated { progress } if progress.total == 1 && progress.completed == 1)));
}

#[tokio::test]
async fn viewing_an_image_adds_tokens_to_the_last_provider_report() {
    use crate::image_tool::{ImageCatalog, ImageGenerationTool, ViewImageTool};
    let mut provider = ContextProvider::new("direct:qwen3.8-27b");
    provider.usage = (26_900, 200);
    let catalog = ImageCatalog::default();
    let image_id = catalog
        .add_generated(&crate::image_tool::tests::generated_fixture())
        .unwrap();
    provider.turns.get_mut().push_back(AssistantTurn {
        text: String::new(),
        reasoning: None,
        tool_calls: vec![axiom_inference::ToolCall {
            id: "synthetic-view".into(),
            kind: "function".into(),
            function: axiom_inference::FunctionCall {
                name: "view_image".into(),
                arguments: serde_json::json!({"image_id":image_id}).to_string(),
            },
        }],
    });
    let provider = Arc::new(provider);
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(ImageGenerationTool {
            provider: provider.clone(),
        }))
        .unwrap();
    tools.register(Arc::new(ViewImageTool)).unwrap();
    let engine = AgentEngine::new(provider.clone(), Arc::new(tools), &provider.model.id, 4);
    let ctx = TurnContext {
        image_tools_available: true,
        ..context()
    };
    engine
        .image_catalogs
        .lock()
        .await
        .insert(ctx.session_id.clone(), catalog);
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Inspect the synthetic image".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert!(!is_compaction(&requests[0]));
    assert!(
        is_compaction(&requests[1]),
        "the new observation crosses the compaction threshold"
    );
    assert!(!is_compaction(requests.last().unwrap()));
}

#[tokio::test]
async fn compaction_splits_image_inputs_to_leave_room_for_a_summary() {
    let provider = Arc::new(ContextProvider::new("synthetic-vision"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let session_id = SessionId::new();
    let mut message = ChatMessage::text(ChatRole::User, "Compare these synthetic images in order.");
    message.images = vec![image(); 10];
    engine.histories.lock().await.insert(
        session_id.clone(),
        vec![ChatMessage::text(ChatRole::System, "system"), message],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .compact(&session_id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert!(
        requests.len() > 1,
        "the image inputs need multiple bounded stages"
    );
    assert_eq!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        10
    );
    assert!(
        requests
            .iter()
            .all(|r| r.max_output_tokens.unwrap() > 1 && r.tools.is_empty())
    );
    let image = image();
    assert!(
        requests
            .iter()
            .all(|r| { r.messages.iter().all(|m| !m.content.contains(&image.data)) })
    );
}

#[tokio::test]
async fn image_compaction_uses_available_context_beyond_the_ordinary_text_fragment_size() {
    let mut provider = ContextProvider::new("synthetic-vision");
    provider.model.context_window_tokens = 16_384;
    provider.model.supported_reasoning_efforts = vec![axiom_inference::ReasoningEffort::Medium];
    let provider = Arc::new(provider);
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let session_id = SessionId::new();
    let mut message = ChatMessage::text(ChatRole::User, "Keep the image observation.");
    message.images.push(image());
    engine.histories.lock().await.insert(
        session_id.clone(),
        vec![ChatMessage::text(ChatRole::System, "system"), message],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .compact(&session_id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        provider
            .requests
            .lock()
            .await
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        1
    );
}

#[tokio::test]
async fn compaction_leaves_output_room_for_reasoning_before_the_visible_summary() {
    let mut provider = ContextProvider::new("direct:qwen3.8-27b");
    provider.model.supported_reasoning_efforts = vec![axiom_inference::ReasoningEffort::Medium];
    provider.model.supported_thinking_modes = vec![axiom_inference::ThinkingMode::Enabled];
    provider.compaction_reasoning_tokens = 1024;
    let provider = Arc::new(provider);
    let mut limits = AgentLimits::development(4);
    limits.max_context_bytes = 4096;
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        limits,
    );
    let session_id = SessionId::new();
    let mut message = ChatMessage::text(ChatRole::User, "Keep the image observation.");
    message.images.push(image());
    engine.histories.lock().await.insert(
        session_id.clone(),
        vec![ChatMessage::text(ChatRole::System, "system"), message],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .compact(&session_id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert!(requests.iter().all(|r| r.max_output_tokens.unwrap() > 1024));
}

#[tokio::test]
async fn compaction_honors_advertised_output_limits_when_normal_requests_use_a_default() {
    let mut provider = ContextProvider::new("synthetic-tinfoil-vision");
    provider.model.provider_id = "tinfoil".into();
    provider.model.max_output_tokens = 512;
    provider.model.supported_reasoning_efforts = vec![axiom_inference::ReasoningEffort::Medium];
    let provider = Arc::new(provider);
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let session_id = SessionId::new();
    let mut message = ChatMessage::text(ChatRole::User, "Keep the image observation.");
    message.images.push(image());
    engine.histories.lock().await.insert(
        session_id.clone(),
        vec![ChatMessage::text(ChatRole::System, "system"), message],
    );
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .compact(&session_id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        provider
            .requests
            .lock()
            .await
            .iter()
            .all(|r| r.max_output_tokens.unwrap() <= 512)
    );
}

#[tokio::test]
async fn encoded_image_bytes_never_trigger_compaction_below_the_token_threshold() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let mut limits = AgentLimits::development(4);
    limits.max_context_bytes = 128 * 1024;
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        limits,
    );
    let ctx = context();
    let message = axiom_inference::user_message("Analyze the synthetic images", &uploads(4));
    engine.histories.lock().await.insert(
        ctx.session_id.clone(),
        vec![ChatMessage::text(ChatRole::System, "system"), message],
    );
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            ctx,
            "Continue the analysis".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    assert!(!is_compaction(&requests[0]));
    assert!(!is_compaction(requests.last().unwrap()));
    assert_eq!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        4
    );
    let mut reports = vec![];
    let mut compacted = false;
    while let Ok(event) = rx.try_recv() {
        match event {
            AppEvent::ContextCompacted { .. } => compacted = true,
            AppEvent::ContextUsageUpdated { usage } => reports.push(usage),
            _ => {}
        }
    }
    assert!(!compacted);
    assert_eq!(
        reports.len(),
        1,
        "summary requests must not replace conversation usage"
    );
    assert_eq!(reports[0].input_tokens, 8000);
}

#[test]
fn compaction_bounds_encoded_attachments_including_summary_request_overhead() {
    use base64::Engine as _;
    let model = ContextProvider::new("direct:qwen3.8-27b").model;
    let mut bytes = vec![0_u8; 12 * 1024 * 1024 - 256];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let image = ImageContent {
        mime_type: "image/png".into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    };
    let mut message = ChatMessage::text(ChatRole::User, "Inspect these synthetic images.");
    message.images = vec![image; 9];
    InferenceRequest::streaming(model.id.clone(), vec![message.clone()], vec![])
        .validate()
        .unwrap();
    let overhead = "s".repeat(32 * 1024);
    let parts =
        compaction_inputs(&model, &[message], 16 * 1024, 1_000_000, overhead.len()).unwrap();
    assert!(
        parts.len() > 1,
        "summary metadata requires splitting nearly-full image inputs"
    );
    assert_eq!(parts.iter().map(|p| p.images.len()).sum::<usize>(), 9);
    for part in parts {
        let mut input = ChatMessage::text(ChatRole::User, format!("{overhead}{}", part.transcript));
        input.images = part.images;
        InferenceRequest::streaming(model.id.clone(), vec![input], vec![])
            .validate()
            .unwrap();
    }
}

#[test]
fn compaction_text_stays_within_the_message_limit_after_summary_overhead() {
    let model = ContextProvider::new("synthetic-vision").model;
    let message = ChatMessage::text(
        ChatRole::User,
        "x".repeat(axiom_inference::MAX_MESSAGE_TEXT_BYTES),
    );
    let overhead = "s".repeat(64 * 1024);
    let parts = compaction_inputs(
        &model,
        &[message],
        16 * 1024 * 1024,
        4 * 1024 * 1024,
        overhead.len(),
    )
    .unwrap();
    assert!(parts.len() > 1);
    for part in parts {
        let input = ChatMessage::text(ChatRole::User, format!("{overhead}{}", part.transcript));
        InferenceRequest::streaming(model.id.clone(), vec![input], vec![])
            .validate()
            .unwrap();
    }
}

#[test]
fn attachment_compaction_keeps_text_order_and_bounds_each_stage() {
    use base64::Engine as _;
    let model = ContextProvider::new("synthetic-vision").model;
    let mut message = ChatMessage::text(ChatRole::User, "synthetic 字😀 ".repeat(4000));
    message.images = (0..3)
        .map(|index| ImageContent {
            mime_type: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(
                [
                    b"\x89PNG\r\n\x1a\n".as_slice(),
                    format!("fixture-{index}").as_bytes(),
                ]
                .concat(),
            ),
        })
        .collect();
    message.files = (0..2)
        .map(|index| axiom_inference::FileContent {
            name: format!("synthetic-{index}.txt"),
            mime_type: "text/plain".into(),
            data: "aGVsbG8=".into(),
        })
        .collect();
    let parts = compaction_inputs(&model, &[message.clone()], 4096, 10_000, 1024).unwrap();
    assert_eq!(
        parts
            .iter()
            .flat_map(|p| &p.images)
            .cloned()
            .collect::<Vec<_>>(),
        message.images
    );
    assert_eq!(
        parts
            .iter()
            .flat_map(|p| &p.files)
            .cloned()
            .collect::<Vec<_>>(),
        message.files
    );
    let transcript = parts
        .iter()
        .map(|p| {
            assert!(p.transcript.len() <= 4096);
            assert!(
                p.transcript.len().div_ceil(COMPACTION_BYTES_PER_TOKEN)
                    + p.images.len() * 8192
                    + p.files.len() * 8192
                    <= 10_000
            );
            if p.transcript.starts_with("Native attachments") {
                p.transcript.split_once('\n').unwrap().1
            } else {
                p.transcript.as_str()
            }
        })
        .collect::<String>();
    let mut text_message = message;
    text_message.images.clear();
    text_message.files.clear();
    assert_eq!(transcript, serde_json::to_string(&[text_message]).unwrap());
}

/// Provider-side contract checks are intentionally independent of preparation.
/// The pinned Qwen template (SHA-256 c3cf9e34abf4f9e36c2d72165aa9c132d3e2a725b6c2586aaa3a8af9d7a81041)
/// rejects every noninitial system role; NEAR rejects empty assistant bodies
/// without refusal/tool calls, even if `reasoning_content` is present.
fn assert_provider_history_shape(messages: &[ChatMessage]) {
    assert!(!messages.is_empty());
    for (index, message) in messages.iter().enumerate() {
        assert!(message.role != ChatRole::System || index == 0);
        if message.role == ChatRole::Assistant {
            assert!(
                !message.content.is_empty()
                    || message.refusal.is_some()
                    || !message.tool_calls.is_empty()
            );
        }
    }
}

#[test]
fn request_projection_keeps_recovery_data_out_of_system_policy() {
    let mut unknown = tool_error_message(
        "side-effect".into(),
        "write_file",
        "Outcome unknown after a crash. Do not retry side effects without checking what completed.",
    );
    unknown.content.push_str(" preserved result");
    let mut batch = ChatMessage::text(ChatRole::Assistant, "");
    batch.tool_calls.push(crate::provider::ToolCall {
        id: "side-effect".into(),
        kind: "function".into(),
        function: crate::provider::FunctionCall {
            name: "write_file".into(),
            arguments: "{}".into(),
        },
    });
    let history = vec![
        ChatMessage::text(ChatRole::System, "application policy"),
        ChatMessage::text(ChatRole::User, "original request"),
        batch.clone(),
        unknown.clone(),
        interrupted_turn_context(),
        ChatMessage::text(ChatRole::User, "continue"),
    ];
    let original = history.clone();
    let model = ModelInfo {
        id: "direct:qwen3.8-27b".into(),
        ..Default::default()
    };
    let request = inference_request_for_model(
        &model,
        model.id.clone(),
        history.clone(),
        vec![],
        ThinkingLevel::Medium,
    );
    assert_provider_history_shape(&request.messages);
    assert_eq!(request.messages[0].content, "application policy");
    assert_eq!(request.messages[2], batch);
    assert_eq!(request.messages[3], unknown);
    assert_eq!(request.messages[4].role, ChatRole::User);
    assert!(
        request.messages[4]
            .content
            .contains("not a new user request or authorization")
    );
    assert!(
        request.messages[4]
            .content
            .contains("do not assume unfinished claims or actions completed")
    );
    assert_eq!(history, original);
    // Used by the offline retained-template rendering check; synthetic data only.
    eprintln!(
        "PINNED_QWEN_RECOVERY_REQUEST={}",
        serde_json::to_string(&request.messages).unwrap()
    );
}

#[derive(Clone, Copy)]
enum RejectionMode {
    Context,
    Generic,
    AfterOutput,
    Always,
}

struct RejectionProvider {
    mode: RejectionMode,
    requests: Mutex<Vec<InferenceRequest>>,
}

fn context_error() -> AxiomError {
    AxiomError::SecureProvider {
        kind: axiom_inference::ProviderFailureKind::InvalidRequest,
        code: "CONTEXT_LENGTH_EXCEEDED",
        message: "Authenticated pre-generation context rejection",
    }
}

#[async_trait]
impl InferenceProvider for RejectionProvider {
    async fn models(&self, _: CancellationToken) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo {
            id: "test".into(),
            context_window_tokens: 32_768,
            max_output_tokens: 4096,
            ..Default::default()
        }])
    }
    async fn stream(
        &self,
        request: InferenceRequest,
        events: mpsc::Sender<ProviderEvent>,
        _: CancellationToken,
    ) -> Result<AssistantTurn> {
        assert!(is_compaction(&request));
        assert!(request.tools.is_empty());
        assert_provider_history_shape(&request.messages);
        // A deliberately stricter tokenizer than the local characters/4 estimate.
        let actual_tokens: usize = request
            .messages
            .iter()
            .map(|m| m.content.chars().count())
            .sum();
        self.requests.lock().await.push(request);
        if actual_tokens + 4096 > 32_768 || matches!(self.mode, RejectionMode::Always) {
            return Err(match self.mode {
                RejectionMode::Generic => AxiomError::Provider(
                    "context_length_exceeded: ambiguous upstream failure".into(),
                ),
                RejectionMode::AfterOutput => {
                    events
                        .send(ProviderEvent::ReasoningDelta(
                            "generation already started".into(),
                        ))
                        .await
                        .unwrap();
                    context_error()
                }
                _ => context_error(),
            });
        }
        Ok(AssistantTurn {
            text: "Summary preserving the original request and its unresolved work.".into(),
            reasoning: None,
            tool_calls: vec![],
        })
    }
}

async fn rejection_fixture(
    mode: RejectionMode,
) -> (
    Arc<RejectionProvider>,
    AgentEngine,
    SessionId,
    Vec<ChatMessage>,
) {
    let provider = Arc::new(RejectionProvider {
        mode,
        requests: Mutex::new(vec![]),
    });
    let engine = AgentEngine::new(provider.clone(), Arc::new(ToolRegistry::new()), "test", 4);
    let id = SessionId::new();
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(
            ChatRole::User,
            "TOKEN-DENSE-START ".to_owned() + &"x".repeat(60_000) + " TOKEN-DENSE-END",
        ),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(id.clone(), history.clone());
    // A previously reported count keeps the fast path available, while an
    // authenticated rejection can still reveal model-specific undercounting.
    engine.update_context_tokens(&id, 15_000).await;
    (provider, engine, id, history)
}

#[tokio::test]
async fn authenticated_context_rejection_selects_smaller_compaction_fragments() {
    let (provider, engine, id, history) = rejection_fixture(RejectionMode::Context).await;
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    engine
        .compact(&id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    drain.await.unwrap();
    let requests = provider.requests.lock().await;
    assert!(requests.len() > 1);
    assert_eq!(requests[0].messages[1], history[1]);
    assert!(
        requests[1..]
            .iter()
            .all(|r| r.messages.iter().map(|m| m.content.len()).sum::<usize>() < 60_000)
    );
    let fragments = requests[1..]
        .iter()
        .flat_map(|r| &r.messages)
        .map(|m| m.content.as_str())
        .collect::<String>();
    assert!(fragments.contains("TOKEN-DENSE-START"));
    assert!(fragments.contains("TOKEN-DENSE-END"));
    assert!(
        engine.histories.lock().await[&id][1]
            .content
            .contains("Summary preserving")
    );
}

#[tokio::test]
async fn compaction_does_not_retry_generic_failures_or_errors_after_output() {
    for mode in [RejectionMode::Generic, RejectionMode::AfterOutput] {
        let (provider, engine, id, history) = rejection_fixture(mode).await;
        let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
        assert!(
            engine
                .compact(&id, None, tx, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(provider.requests.lock().await.len(), 1);
        assert_eq!(engine.histories.lock().await[&id], history);
    }
}

#[tokio::test]
async fn context_rejection_fallback_is_bounded_and_retains_original_history() {
    let (provider, engine, id, history) = rejection_fixture(RejectionMode::Always).await;
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    assert!(
        engine
            .compact(&id, None, tx, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(
        provider.requests.lock().await.len(),
        5,
        "one original attempt and at most four smaller retries"
    );
    assert_eq!(engine.histories.lock().await[&id], history);
}

fn large_valid_png() -> ImageContent {
    use base64::Engine as _;
    use image::ImageEncoder as _;
    let mut state = 0x9e37_79b9_u32;
    let pixels: Vec<_> = (0..1280 * 1280 * 3)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect();
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&pixels, 1280, 1280, image::ExtendedColorType::Rgb8)
        .unwrap();
    assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 1280);
    assert!(bytes.len() < axiom_inference::MAX_IMAGE_BYTES);
    ImageContent {
        mime_type: "image/png".into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

#[tokio::test]
async fn ordinary_turn_compacts_valid_image_history_for_transport_bytes() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let ctx = context();
    let large = large_valid_png();
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for index in 0..6 {
        let mut message = ChatMessage::text(ChatRole::User, format!("Image {index}"));
        message.images.push(large.clone());
        history.push(message);
    }
    assert!(serialized_message_bytes(&history).unwrap() > 36 * 1024 * 1024);
    assert!(model_context_tokens(&provider.model, &history) < 10_000);
    engine
        .histories
        .lock()
        .await
        .insert(ctx.session_id.clone(), history);
    let mut fresh = ctx.clone();
    fresh.attachments = uploads(1);
    let expected = axiom_inference::user_message("NEW-PROMPT-MUST-BE-LOSSLESS", &fresh.attachments);
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    engine
        .run(
            fresh,
            "NEW-PROMPT-MUST-BE-LOSSLESS".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drain.await.unwrap();
    let requests = provider.requests.lock().await;
    let compactions: Vec<_> = requests.iter().filter(|r| is_compaction(r)).collect();
    assert!(compactions.len() >= 2);
    assert_eq!(
        compactions
            .iter()
            .flat_map(|r| &r.messages)
            .map(|m| m.images.len())
            .sum::<usize>(),
        6
    );
    assert!(
        requests
            .iter()
            .all(|r| provider_request_fits(&provider.model, r).unwrap())
    );
    assert_eq!(requests.last().unwrap().messages.last().unwrap(), &expected);
    assert!(!is_compaction(requests.last().unwrap()));
}

#[tokio::test]
async fn ordinary_turn_compacts_for_provider_message_count() {
    let mut raw = ContextProvider::new("direct:qwen3.8-27b");
    raw.model.context_window_tokens = 1_048_576;
    let provider = Arc::new(raw);
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let ctx = context();
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    history.extend((0..4100).map(|_| ChatMessage::text(ChatRole::User, "small history entry")));
    engine
        .histories
        .lock()
        .await
        .insert(ctx.session_id.clone(), history);
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    engine
        .run(ctx, "fresh prompt".into(), tx, CancellationToken::new())
        .await
        .unwrap();
    drain.await.unwrap();
    let requests = provider.requests.lock().await;
    assert!(is_compaction(&requests[0]));
    assert!(requests.iter().all(|r| r.messages.len() <= 4096));
    assert_eq!(
        requests.last().unwrap().messages.last().unwrap().content,
        "fresh prompt"
    );
}

#[tokio::test]
async fn individually_unfit_prompt_keeps_history_usable_even_after_restore() {
    let provider = Arc::new(ContextProvider::new("direct:qwen3.8-27b"));
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let ctx = context();
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "KEEP-OLD-REQUEST"),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(ctx.session_id.clone(), history.clone());
    let oversized = "x".repeat(3 * 1024 * 1024 + 1);
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let error = engine
        .run(ctx.clone(), oversized.clone(), tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Shorten it"));
    assert!(provider.requests.lock().await.is_empty());
    assert_eq!(
        engine.histories.lock().await[&ctx.session_id][1],
        history[1]
    );
    let mut events = vec![
        AppEvent::SessionCreated {
            cwd: ctx.cwd.clone(),
            origin: crate::app::Origin::Test,
            profile: ctx.permission_profile,
        },
        AppEvent::PromptAccepted {
            turn_id: ctx.turn_id.clone(),
            text: oversized,
            attachments: vec![],
        },
    ];
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let envelopes: Vec<_> = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| EventEnvelope {
            schema_version: 1,
            turn_id: None,
            sequence: index as u64 + 1,
            occurred_at: chrono::Utc::now(),
            correlation_id: crate::app::CorrelationId::new(),
            origin: crate::app::Origin::Test,
            session_id: ctx.session_id.clone(),
            event,
        })
        .collect();
    engine
        .restore_session(&ctx.session_id, &envelopes)
        .await
        .unwrap();
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(ctx, "small followup".into(), tx, CancellationToken::new())
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|m| m.content == "KEEP-OLD-REQUEST")
    );
}

#[test]
fn transport_budget_includes_tool_schemas_and_nested_json_escaping() {
    let model = ContextProvider::new("direct:qwen3.8-27b").model;
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    let large = large_valid_png();
    for _ in 0..5 {
        let mut message = ChatMessage::text(ChatRole::User, "image");
        message.images.push(large.clone());
        history.push(message);
    }
    let mut request = InferenceRequest::streaming(model.id.clone(), history, vec![]);
    assert!(provider_request_fits(&model, &request).unwrap());
    request.tools = (0..40)
        .map(|index| crate::provider::ToolDefinition {
            kind: "function".into(),
            function: crate::provider::FunctionDefinition {
                strict: None,
                name: format!("large_schema_{index}"),
                description: "schema".into(),
                parameters: serde_json::json!({"type":"object","description":"p".repeat(130_000)}),
            },
        })
        .collect();
    request.validate().unwrap();
    assert!(!provider_request_fits(&model, &request).unwrap());

    let quoted = vec![ChatMessage::text(ChatRole::User, "\"".repeat(3 * 1024 * 1024)); 3];
    assert!(serialized_message_bytes(&quoted).unwrap() < 36 * 1024 * 1024);
    let raw = serde_json::to_string(&quoted).unwrap();
    // Independently serialize the nested payload string, as the direct wire does.
    let nested_bytes = serde_json::to_vec(&serde_json::json!({"payload":raw}))
        .unwrap()
        .len();
    assert!(nested_bytes > 36 * 1024 * 1024);
    let request = InferenceRequest::streaming(model.id.clone(), quoted, vec![]);
    assert!(!provider_request_fits(&model, &request).unwrap());
}

#[tokio::test]
async fn local_token_estimates_choose_conservative_fragments_without_a_rejection() {
    let provider = Arc::new(ContextProvider::new("test"));
    let engine = AgentEngine::new(provider.clone(), Arc::new(ToolRegistry::new()), "test", 4);
    let id = SessionId::new();
    let dense = "界".repeat(33_000);
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, dense.clone()),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(id.clone(), history.clone());
    // This is how a failed ordinary turn or locally reconstructed history is
    // counted. It must not masquerade as a provider's authoritative usage.
    engine
        .update_estimated_context_tokens(&id, model_context_tokens(&provider.model, &history))
        .await;
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    engine
        .compact(&id, None, tx, CancellationToken::new())
        .await
        .unwrap();
    drain.await.unwrap();
    let requests = provider.requests.lock().await;
    assert!(requests.len() > 1);
    assert!(
        requests
            .iter()
            .all(|r| r.messages.iter().all(|m| m.content != dense))
    );
    assert!(requests.iter().all(
        |r| conservative_context_tokens(&provider.model, &r.messages)
            + u64::from(r.max_output_tokens.unwrap_or(0))
            < 32_768
    ));
    assert!(
        requests
            .iter()
            .flat_map(|r| &r.messages)
            .any(|m| m.content.contains("conversation-fragment"))
    );
}

fn near_large_preview() -> ImageContent {
    near_seeded_preview(0x0123_4567)
}

fn near_seeded_preview(seed: u32) -> ImageContent {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
    let mut state = seed;
    let pixels = (0..1024 * 768 * 3)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect::<Vec<_>>();
    let mut raw = Vec::new();
    PngEncoder::new(&mut raw)
        .write_image(&pixels, 1024, 768, ExtendedColorType::Rgb8)
        .unwrap();
    axiom_secure_client::vision_image(&ImageContent {
        mime_type: "image/png".into(),
        data: STANDARD.encode(raw),
    })
    .unwrap()
}

fn near_context_provider() -> ContextProvider {
    let mut provider = ContextProvider::new("near-vision");
    provider.model.provider_id = "near".into();
    provider.model.upstream_model = "provider/vision".into();
    provider.model.context_window_tokens = 1_048_576;
    provider
}

#[test]
fn near_compaction_keeps_recent_unique_previews_with_room_for_the_next_step() {
    let model = near_context_provider().model;
    let images = (1..=8).map(near_seeded_preview).collect::<Vec<_>>();
    let mut group = ChatMessage::text(ChatRole::User, "Earlier references in order.");
    group.images = images.clone();
    let mut newest = ChatMessage::text(ChatRole::User, "Newest duplicate reference.");
    newest.images.push(images.last().unwrap().clone());
    let original = vec![group, newest];
    let summary = vec![ChatMessage::text(
        ChatRole::System,
        "Summary with saved image IDs.",
    )];
    let mut retained = summary.clone();
    retain_near_visual_context(
        &model,
        &original,
        &mut retained,
        &[],
        ThinkingLevel::default(),
        Some(100_000),
    )
    .unwrap();
    let copies = retained
        .iter()
        .flat_map(|message| &message.images)
        .collect::<Vec<_>>();
    assert!(!copies.is_empty() && copies.len() < images.len());
    assert!(
        copies
            .iter()
            .all(|copy| images.iter().any(|image| image == *copy))
    );
    assert_eq!(
        copies
            .iter()
            .filter(|copy| ***copy == *images.last().unwrap())
            .count(),
        1
    );
    assert!(
        retained
            .last()
            .unwrap()
            .content
            .contains("Newest duplicate reference")
    );
    let request = InferenceRequest::streaming(&model.id, retained, vec![]);
    assert!(
        axiom_secure_client::near_request_bytes(&model, &request).unwrap()
            <= axiom_secure_client::NEAR_REQUEST_BUDGET_BYTES * 3 / 4
    );
    let mut retained = summary;
    let small_limit = usize::try_from(model_context_tokens(&model, &original[1..])).unwrap() * 2;
    retain_near_visual_context(
        &model,
        &original,
        &mut retained,
        &[],
        ThinkingLevel::default(),
        Some(small_limit),
    )
    .unwrap();
    assert!(model_context_tokens(&model, &retained) <= small_limit as u64 * 3 / 4);
    assert!(retained.iter().any(|message| !message.images.is_empty()));
}

#[tokio::test]
async fn near_many_images_compact_in_bounded_batches_without_shrinking_them() {
    let image = near_large_preview();
    let provider = near_context_provider();
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for index in 0..25 {
        let mut message = ChatMessage::text(
            ChatRole::User,
            format!("Preserve native image IDs for group {index}."),
        );
        message.images = vec![image.clone(); 4];
        history.push(message);
    }
    let request = InferenceRequest::streaming(&provider.model.id, history.clone(), vec![]);
    assert!(!provider_request_fits(&provider.model, &request).unwrap());
    let (provider, _) = compact_fixture(provider, history, None).await;
    let requests = provider.requests.lock().await;
    assert!(requests.len() > 1);
    assert!(
        requests
            .iter()
            .all(|request| provider_request_fits(&provider.model, request).unwrap())
    );
    let images = requests
        .iter()
        .flat_map(|r| &r.messages)
        .flat_map(|m| &m.images)
        .collect::<Vec<_>>();
    assert_eq!(
        images.len(),
        100,
        "every historical image must be summarized"
    );
    assert!(
        images.into_iter().all(|copy| copy == &image),
        "compaction must retain the useful preview quality"
    );
}

#[tokio::test]
async fn near_byte_pressure_compacts_old_images_before_adding_the_current_upload() {
    let image = near_large_preview();
    let provider = Arc::new(near_context_provider());
    let mut limits = AgentLimits::development(4);
    limits.max_context_tokens = 1_048_576;
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        limits,
    );
    let mut ctx = context();
    ctx.attachments = vec![PromptAttachment::Image {
        name: "current.webp".into(),
        image: image.clone(),
    }];
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    for index in 0..5 {
        let mut message = ChatMessage::text(ChatRole::User, format!("Earlier group {index}"));
        message.images = vec![image.clone(); 4];
        history.push(message);
    }
    engine
        .histories
        .lock()
        .await
        .insert(ctx.session_id.clone(), history);
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move {
        let mut compacted = false;
        while let Some(event) = rx.recv().await {
            compacted |= matches!(event, AppEvent::ContextCompacted { .. });
        }
        compacted
    });
    engine
        .run(
            ctx,
            "Inspect the current image".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(drain.await.unwrap());
    let requests = provider.requests.lock().await;
    assert!(requests[..requests.len() - 1].iter().all(is_compaction));
    let last = requests.last().unwrap();
    let active = last
        .messages
        .iter()
        .flat_map(|message| &message.images)
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0], &image);
    assert!(
        last.messages
            .iter()
            .any(|message| message.content.contains("Native image references"))
    );
}

#[tokio::test]
async fn large_plain_text_file_attachment_is_rejected_preflight_without_poisoning_history() {
    use base64::Engine as _;

    let mut provider = ContextProvider::new("tinfoil-test");
    provider.model.provider_id = "tinfoil".into();
    provider.model.file_mime_types = vec!["text/markdown".into()];
    let provider = Arc::new(provider);
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let session_id = SessionId::new();
    let baseline = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "Earlier question"),
        ChatMessage::text(ChatRole::Assistant, "Earlier answer"),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(session_id.clone(), baseline.clone());

    // 160 KiB of UTF-8 markdown (~40,960 estimated tokens) exceeds the 32,768-token window.
    let huge_md = base64::engine::general_purpose::STANDARD.encode(vec![b'a'; 160 * 1024]);
    let mut ctx = context();
    ctx.session_id = session_id.clone();
    ctx.attachments = vec![PromptAttachment::File {
        name: "huge.md".into(),
        file: axiom_inference::FileContent {
            name: "huge.md".into(),
            mime_type: "text/markdown".into(),
            data: huge_md,
        },
    }];
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let err = engine
        .run(ctx, "Read huge.md".into(), tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("exceeds the model or provider request budget limit"),
        "unexpected error: {err}"
    );
    assert!(provider.requests.lock().await.is_empty());
    let retained = engine.histories.lock().await[&session_id].clone();
    assert_eq!(retained.len(), 3);
    assert!(
        retained
            .iter()
            .all(|m| m.files.is_empty() && m.content != "Read huge.md")
    );
    while rx.try_recv().is_ok() {}

    let mut followup = context();
    followup.session_id = session_id.clone();
    let (tx2, _rx2) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            followup,
            "Small follow-up".into(),
            tx2,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages.iter().all(|m| m.files.is_empty()));
    assert!(
        requests[0]
            .messages
            .iter()
            .all(|m| m.content != "Read huge.md")
    );
    assert_eq!(
        requests[0].messages.last().unwrap().content,
        "Small follow-up"
    );
}

#[tokio::test]
async fn step_one_provider_too_large_rejection_rolls_back_history_and_checkpoint() {
    use base64::Engine as _;

    struct RejectFirstOversizedProvider {
        requests: Mutex<Vec<InferenceRequest>>,
    }

    #[async_trait]
    impl InferenceProvider for RejectFirstOversizedProvider {
        async fn models(&self, _: CancellationToken) -> Result<Vec<ModelInfo>> {
            Ok(vec![ModelInfo {
                id: "tinfoil-test".into(),
                provider_id: "tinfoil".into(),
                file_mime_types: vec!["application/pdf".into()],
                context_window_tokens: 131_072,
                max_output_tokens: 4096,
                ..Default::default()
            }])
        }

        async fn stream(
            &self,
            request: InferenceRequest,
            events: mpsc::Sender<ProviderEvent>,
            _: CancellationToken,
        ) -> Result<AssistantTurn> {
            let mut requests = self.requests.lock().await;
            requests.push(request.clone());
            if request.messages.iter().any(|m| !m.files.is_empty()) {
                return Err(AxiomError::SecureProvider {
                    kind: axiom_inference::ProviderFailureKind::InvalidRequest,
                    code: "INVALID_REQUEST",
                    message: "This encrypted request exceeds the provider upload limit. Reduce its attachments or start a new conversation and try again.",
                });
            }
            events
                .send(ProviderEvent::TextDelta("Clean reply".into()))
                .await
                .unwrap();
            events
                .send(ProviderEvent::Finished(axiom_inference::FinishReason::Stop))
                .await
                .unwrap();
            events.send(ProviderEvent::ResponseVerified).await.unwrap();
            Ok(AssistantTurn {
                text: "Clean reply".into(),
                ..Default::default()
            })
        }
    }

    let provider = Arc::new(RejectFirstOversizedProvider {
        requests: Mutex::new(Vec::new()),
    });
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "tinfoil-test",
        4,
    );
    let session_id = SessionId::new();
    let baseline = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "Earlier message"),
        ChatMessage::text(ChatRole::Assistant, "Earlier reply"),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(session_id.clone(), baseline);

    let pdf = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4\nfake-large-doc");
    let mut ctx = context();
    ctx.session_id = session_id.clone();
    ctx.attachments = vec![PromptAttachment::File {
        name: "master.pdf".into(),
        file: axiom_inference::FileContent {
            name: "master.pdf".into(),
            mime_type: "application/pdf".into(),
            data: pdf,
        },
    }];
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let err = engine
        .run(
            ctx,
            "Analyze master.pdf".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("upload limit"),
        "unexpected error: {err}"
    );

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }

    // In-memory history must exclude the rejected oversized prompt and attachment.
    let retained = engine.histories.lock().await[&session_id].clone();
    assert_eq!(retained.len(), 3);
    assert!(
        retained
            .iter()
            .all(|m| m.files.is_empty() && m.content != "Analyze master.pdf")
    );

    // Latest ModelHistoryCheckpoint must also exclude the rejected oversized prompt,
    // so a session restore never re-injects it.
    let last_checkpoint = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AppEvent::ModelHistoryCheckpoint { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("rollback checkpoint emitted");
    let checkpoint_messages: Vec<ChatMessage> =
        serde_json::from_value(last_checkpoint.clone()).unwrap();
    assert_eq!(checkpoint_messages.len(), 3);
    assert!(
        checkpoint_messages
            .iter()
            .all(|m| m.files.is_empty() && m.content != "Analyze master.pdf")
    );

    // Follow-up message in the same conversation succeeds without re-sending the failed upload.
    let mut followup = context();
    followup.session_id = session_id.clone();
    let (tx2, _rx2) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(
            followup,
            "Try a normal message".into(),
            tx2,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[1].messages.iter().all(|m| m.files.is_empty()));
    assert!(
        requests[1]
            .messages
            .iter()
            .all(|m| m.content != "Analyze master.pdf")
    );
    assert_eq!(
        requests[1].messages.last().unwrap().content,
        "Try a normal message"
    );
    drop(requests);

    // Restoring a fresh engine from the emitted journal also never re-sends the rejected upload.
    let journal = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| EventEnvelope {
            schema_version: 1,
            sequence: index as u64 + 1,
            turn_id: event.turn_id().cloned(),
            occurred_at: chrono::Utc::now(),
            correlation_id: crate::app::CorrelationId::new(),
            origin: crate::app::Origin::Test,
            session_id: session_id.clone(),
            event,
        })
        .collect::<Vec<_>>();
    let restored = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "tinfoil-test",
        4,
    );
    restored
        .restore_session(&session_id, &journal)
        .await
        .unwrap();
    let mut after_restore = context();
    after_restore.session_id = session_id.clone();
    let (tx3, _rx3) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    restored
        .run(
            after_restore,
            "After restart".into(),
            tx3,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    assert_eq!(requests.len(), 3);
    assert!(requests[2].messages.iter().all(|m| m.files.is_empty()));
    assert!(
        requests[2]
            .messages
            .iter()
            .all(|m| m.content != "Analyze master.pdf")
    );
}

#[tokio::test]
async fn workspace_guidance_and_session_retirement_are_independent_of_tool_authority() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("AGENTS.md"), "Use the fixture conventions").unwrap();
    let provider = Arc::new(ContextProvider::new("fixture"));
    let engine = AgentEngine::with_limits(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "fixture",
        AgentLimits::development(4),
    );
    for profile in [
        PermissionProfile::None,
        PermissionProfile::Web,
        PermissionProfile::Observe,
        PermissionProfile::Confirm,
        PermissionProfile::FullAccess,
    ] {
        let ctx = TurnContext {
            cwd: root.path().to_owned(),
            permission_profile: profile,
            ..context()
        };
        let id = ctx.session_id.clone();
        let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
        engine
            .run(ctx, "hello".into(), tx, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            provider.requests.lock().await.last().unwrap().messages[0]
                .content
                .contains("Use the fixture conventions")
        );
        engine.retire_session(&id).await;
        assert!(engine.histories.lock().await.is_empty());
        assert!(engine.settings.lock().await.is_empty());
        assert!(engine.policies.lock().await.is_empty());
        assert!(engine.image_catalogs.lock().await.is_empty());
        assert!(engine.video_catalogs.lock().await.is_empty());
        assert!(engine.context_tokens.lock().await.is_empty());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StrictMode {
    Normal,
    FirstCompactionFails,
    RefuseAfterOutput,
}

/// Counts one token per character, far above the local estimate, so requests
/// that look small locally are refused before generation.
struct StrictProvider {
    mode: Mutex<StrictMode>,
    use_tool: bool,
    requests: Mutex<Vec<InferenceRequest>>,
}

impl StrictProvider {
    async fn counts(&self) -> (usize, usize) {
        let requests = self.requests.lock().await;
        let compactions = requests.iter().filter(|r| is_compaction(r)).count();
        (requests.len() - compactions, compactions)
    }
}

#[async_trait]
impl InferenceProvider for StrictProvider {
    async fn models(&self, _: CancellationToken) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo {
            id: "test".into(),
            context_window_tokens: 32_768,
            max_output_tokens: 4096,
            supports_tools: true,
            ..Default::default()
        }])
    }

    async fn stream(
        &self,
        request: InferenceRequest,
        events: mpsc::Sender<ProviderEvent>,
        _: CancellationToken,
    ) -> Result<AssistantTurn> {
        assert_provider_history_shape(&request.messages);
        let tokens: usize = request
            .messages
            .iter()
            .map(|message| message.content.chars().count())
            .sum();
        let compacting = is_compaction(&request);
        let wants_tool = self.use_tool
            && !compacting
            && request
                .messages
                .iter()
                .all(|message| message.role != ChatRole::Tool)
            && self.requests.lock().await.is_empty();
        self.requests.lock().await.push(request);
        let mut mode = self.mode.lock().await;
        if compacting && *mode == StrictMode::FirstCompactionFails {
            *mode = StrictMode::Normal;
            return Err(AxiomError::Provider("synthetic compaction failure".into()));
        }
        if tokens + 4096 > 32_768 {
            if *mode == StrictMode::RefuseAfterOutput {
                events
                    .send(ProviderEvent::ReasoningDelta("started".into()))
                    .await
                    .unwrap();
            }
            return Err(context_error());
        }
        events
            .send(ProviderEvent::Finished(axiom_inference::FinishReason::Stop))
            .await
            .unwrap();
        events.send(ProviderEvent::ResponseVerified).await.unwrap();
        Ok(AssistantTurn {
            text: if compacting {
                "Summary of the finished work.".into()
            } else if wants_tool {
                String::new()
            } else {
                "Final answer.".into()
            },
            reasoning: None,
            tool_calls: if wants_tool {
                vec![crate::provider::ToolCall {
                    id: "call-1".into(),
                    kind: "function".into(),
                    function: crate::provider::FunctionCall {
                        name: "dense".into(),
                        arguments: "{}".into(),
                    },
                }]
            } else {
                vec![]
            },
        })
    }
}

struct DenseTool(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait]
impl crate::tools::Tool for DenseTool {
    fn name(&self) -> &'static str {
        "dense"
    }
    fn description(&self) -> &'static str {
        "Returns token-dense output and counts its runs."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    fn effects(&self, _: &ToolContext, _: &serde_json::Value) -> Result<Vec<Effect>> {
        Ok(vec![])
    }
    async fn execute(
        &self,
        _: &ToolContext,
        _: serde_json::Value,
        _: CancellationToken,
    ) -> Result<crate::tools::ToolResult> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(crate::tools::ToolResult::success("z".repeat(60_000)))
    }
}

struct StrictFixture {
    provider: Arc<StrictProvider>,
    engine: AgentEngine,
    context: TurnContext,
    tool_runs: Arc<std::sync::atomic::AtomicUsize>,
}

fn strict_fixture(mode: StrictMode, use_tool: bool) -> StrictFixture {
    let provider = Arc::new(StrictProvider {
        mode: Mutex::new(mode),
        use_tool,
        requests: Mutex::new(vec![]),
    });
    let tool_runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry
        .register(Arc::new(DenseTool(tool_runs.clone())))
        .unwrap();
    let mut context = context();
    context.permission_profile = PermissionProfile::FullAccess;
    StrictFixture {
        engine: AgentEngine::new(provider.clone(), Arc::new(registry), "test", 4),
        provider,
        context,
        tool_runs,
    }
}

async fn strict_turn(
    engine: &AgentEngine,
    context: &TurnContext,
    prompt: &str,
) -> (Result<()>, Vec<AppEvent>) {
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let result = engine
        .run(context.clone(), prompt.into(), tx, CancellationToken::new())
        .await;
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    (result, events)
}

fn last_checkpoint(events: &[AppEvent]) -> (Vec<ChatMessage>, Option<String>) {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            AppEvent::ModelHistoryCheckpoint {
                messages,
                rejected_by,
                ..
            } => Some((
                serde_json::from_value(messages.clone()).unwrap(),
                rejected_by.clone(),
            )),
            _ => None,
        })
        .expect("model history checkpoint")
}

fn save(
    store: &crate::session::SessionStore,
    session_id: &SessionId,
    turn_id: Option<&TurnId>,
    events: impl IntoIterator<Item = AppEvent>,
) {
    for event in events {
        store
            .append(&EventEnvelope {
                schema_version: 1,
                turn_id: turn_id.cloned(),
                sequence: 1,
                occurred_at: chrono::Utc::now(),
                correlation_id: crate::app::CorrelationId::new(),
                origin: crate::app::Origin::Test,
                session_id: session_id.clone(),
                event,
            })
            .unwrap();
    }
}

fn save_prompt(store: &crate::session::SessionStore, context: &TurnContext, text: &str) {
    save(
        store,
        &context.session_id,
        Some(&context.turn_id),
        [
            AppEvent::PromptAccepted {
                turn_id: context.turn_id.clone(),
                text: text.into(),
                attachments: vec![],
            },
            AppEvent::TurnStarted {
                turn_id: context.turn_id.clone(),
            },
        ],
    );
}

#[tokio::test]
async fn a_refused_tool_result_is_compacted_and_only_that_inference_is_repeated() {
    let StrictFixture {
        provider,
        engine,
        context,
        tool_runs,
    } = strict_fixture(StrictMode::Normal, true);
    let (result, events) = strict_turn(&engine, &context, "Inspect the dense file").await;
    result.unwrap();
    assert_eq!(tool_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    let (ordinary, compactions) = provider.counts().await;
    assert_eq!(ordinary, 3, "tool call, refused request, one repeat");
    assert!(compactions > 0);
    let compacted_source = provider
        .requests
        .lock()
        .await
        .iter()
        .filter(|request| is_compaction(request))
        .flat_map(|request| &request.messages)
        .map(|message| message.content.matches('z').count())
        .sum::<usize>();
    assert!(
        compacted_source >= 60_000,
        "the finished tool result must reach the summary"
    );
    let (saved, rejected_by) = last_checkpoint(&events);
    assert_eq!(rejected_by, None);
    assert_eq!(saved.last().unwrap().content, "Final answer.");
    assert!(
        saved
            .iter()
            .any(|m| m.content.contains("Summary of the finished work."))
    );

    let (result, _) = strict_turn(&engine, &context, "Thanks").await;
    result.unwrap();
    assert_eq!(provider.counts().await, (4, compactions));
}

#[tokio::test]
async fn a_refused_history_forces_compaction_for_the_next_message_after_a_restart() {
    let StrictFixture {
        provider,
        engine,
        context,
        tool_runs,
    } = strict_fixture(StrictMode::FirstCompactionFails, true);
    let (result, events) = strict_turn(&engine, &context, "Inspect the dense file").await;
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("Context compaction failed"),
        "{error}"
    );
    let (refused, rejected_by) = last_checkpoint(&events);
    assert_eq!(rejected_by.as_deref(), Some("test"));
    assert!(refused.last().unwrap().content.contains(&"z".repeat(100)));

    let store = crate::session::SessionStore::in_memory().unwrap();
    save(
        &store,
        &context.session_id,
        None,
        [AppEvent::SessionCreated {
            cwd: context.cwd.clone(),
            origin: crate::app::Origin::Test,
            profile: context.permission_profile,
        }],
    );
    save_prompt(&store, &context, "Inspect the dense file");
    save(&store, &context.session_id, Some(&context.turn_id), events);
    save(
        &store,
        &context.session_id,
        Some(&context.turn_id),
        [AppEvent::ErrorRaised {
            turn_id: Some(context.turn_id.clone()),
            message: error.to_string(),
        }],
    );
    engine.retire_session(&context.session_id).await;
    engine
        .restore_session(
            &context.session_id,
            &store.load(&context.session_id).unwrap(),
        )
        .await
        .unwrap();

    let before = provider.requests.lock().await.len();
    let mut next = context.clone();
    next.turn_id = TurnId::new();
    let (result, events) = strict_turn(&engine, &next, "What did you find?").await;
    result.unwrap();
    let requests = provider.requests.lock().await;
    let sent = &requests[before..];
    assert!(is_compaction(&sent[0]));
    let ordinary: Vec<_> = sent.iter().filter(|r| !is_compaction(r)).collect();
    assert_eq!(ordinary.len(), 1, "the refused history is not sent again");
    assert_eq!(
        ordinary[0].messages.last().unwrap().content,
        "What did you find?"
    );
    assert_eq!(tool_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(last_checkpoint(&events).1, None);
}

#[tokio::test]
async fn refused_earlier_history_is_compacted_without_changing_the_new_prompt() {
    let StrictFixture {
        provider,
        engine,
        context,
        ..
    } = strict_fixture(StrictMode::Normal, false);
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "x".repeat(60_000)),
        ChatMessage::text(ChatRole::Assistant, "Earlier answer"),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(context.session_id.clone(), history);
    // A refusal by another model says nothing about this one.
    engine
        .rejected_contexts
        .lock()
        .await
        .insert(context.session_id.clone(), "another-model".into());
    let (result, _) = strict_turn(&engine, &context, "New question").await;
    result.unwrap();
    let requests = provider.requests.lock().await;
    assert!(!is_compaction(&requests[0]));
    assert!(is_compaction(&requests[1]));
    let repeated = requests.last().unwrap();
    assert_eq!(repeated.messages.last().unwrap().content, "New question");
    assert_eq!(requests.iter().filter(|r| !is_compaction(r)).count(), 2);
}

#[tokio::test]
async fn an_oversized_prompt_is_still_refused_and_leaves_the_history_unchanged() {
    let oversized = "p".repeat(40_000);
    let StrictFixture {
        provider,
        engine,
        context,
        ..
    } = strict_fixture(StrictMode::Normal, false);
    let (result, _) = strict_turn(&engine, &context, &oversized).await;
    assert!(is_context_length_rejection(&result.unwrap_err()));
    assert_eq!(
        provider.counts().await,
        (1, 0),
        "nothing earlier to shorten"
    );

    let StrictFixture {
        provider,
        engine,
        context,
        ..
    } = strict_fixture(StrictMode::Normal, false);
    let history = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "Earlier question"),
        ChatMessage::text(ChatRole::Assistant, "Earlier answer"),
    ];
    engine
        .histories
        .lock()
        .await
        .insert(context.session_id.clone(), history.clone());
    let (result, events) = strict_turn(&engine, &context, &oversized).await;
    assert!(is_context_length_rejection(&result.unwrap_err()));
    assert_eq!(provider.counts().await.0, 2, "one repeat at most");
    let (saved, rejected_by) = last_checkpoint(&events);
    assert_eq!(saved[1..], history[1..]);
    assert_eq!(rejected_by, None);
    assert_eq!(
        engine.histories.lock().await[&context.session_id][1..],
        history[1..]
    );
    let before = provider.counts().await;
    let (result, _) = strict_turn(&engine, &context, "Small follow-up").await;
    result.unwrap();
    assert_eq!(provider.counts().await, (before.0 + 1, before.1));
}

#[tokio::test]
async fn a_refusal_after_output_started_is_never_repeated() {
    let StrictFixture {
        provider,
        engine,
        context,
        tool_runs,
    } = strict_fixture(StrictMode::RefuseAfterOutput, true);
    let (result, events) = strict_turn(&engine, &context, "Inspect the dense file").await;
    assert!(is_context_length_rejection(&result.unwrap_err()));
    assert_eq!(provider.counts().await, (2, 0));
    assert_eq!(tool_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(last_checkpoint(&events).1, None);
}

/// The system prompt of a run that starts from this saved history.
async fn system_prompt_after(session_id: &SessionId, history: &[EventEnvelope]) -> String {
    let provider = Arc::new(ContextProvider::new("test"));
    let engine = AgentEngine::new(provider.clone(), Arc::new(ToolRegistry::new()), "test", 4);
    engine.restore_session(session_id, history).await.unwrap();
    let mut ctx = context();
    ctx.session_id = session_id.clone();
    let (tx, _rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    engine
        .run(ctx, "next".into(), tx, CancellationToken::new())
        .await
        .unwrap();
    let requests = provider.requests.lock().await;
    requests[0].messages[0].content.clone()
}

#[tokio::test]
async fn custom_instructions_survive_reopen_edit_stop_and_compaction() {
    const FIRST: &str = "Answer in French.";
    let store = crate::session::SessionStore::in_memory().unwrap();
    let mut ctx = context();
    let session_id = ctx.session_id.clone();
    let checkpoint = |text: &str| AppEvent::ModelHistoryCheckpoint {
        version: 1,
        rejected_by: None,
        messages: serde_json::to_value([
            ChatMessage::text(ChatRole::System, "system"),
            ChatMessage::text(ChatRole::User, text),
        ])
        .unwrap(),
    };
    save(
        &store,
        &session_id,
        None,
        [
            AppEvent::SessionCreated {
                cwd: ctx.cwd.clone(),
                origin: crate::app::Origin::Test,
                profile: ctx.permission_profile,
            },
            AppEvent::CustomInstructionsSet {
                instructions: FIRST.into(),
            },
        ],
    );
    for text in ["one", "two"] {
        ctx.turn_id = TurnId::new();
        save_prompt(&store, &ctx, text);
        save(
            &store,
            &session_id,
            Some(&ctx.turn_id),
            [
                checkpoint(text),
                AppEvent::TurnCompleted {
                    turn_id: ctx.turn_id.clone(),
                },
            ],
        );
    }
    let reopened = store.load(&session_id).unwrap();
    assert!(
        system_prompt_after(&session_id, &reopened)
            .await
            .contains(FIRST)
    );

    let snapshot = store.thread_snapshot(&session_id, None, 100).unwrap();
    let second = snapshot
        .items
        .iter()
        .filter(|item| item.kind == crate::session::TimelineItemKind::UserMessage)
        .nth(1)
        .unwrap();
    let before_second = store
        .history_before_user_message(
            &session_id,
            &axiom_acp_extension::PromptRevision {
                user_item_id: second.id.clone(),
                expected_revision: snapshot.thread.revision,
                replace_attachments: false,
            },
        )
        .unwrap();
    assert!(
        system_prompt_after(&session_id, &before_second)
            .await
            .contains(FIRST)
    );

    ctx.turn_id = TurnId::new();
    save_prompt(&store, &ctx, "stopped");
    save(
        &store,
        &session_id,
        Some(&ctx.turn_id),
        [
            checkpoint("stopped"),
            AppEvent::TurnCancelled {
                turn_id: ctx.turn_id.clone(),
            },
        ],
    );
    let stopped = store.load(&session_id).unwrap();
    assert!(
        system_prompt_after(&session_id, &stopped)
            .await
            .contains(FIRST)
    );

    save(
        &store,
        &session_id,
        None,
        [AppEvent::ContextCompacted {
            summary: "summary".into(),
            messages_before: 2,
        }],
    );
    let compacted = store.load(&session_id).unwrap();
    assert!(
        system_prompt_after(&session_id, &compacted)
            .await
            .contains(FIRST)
    );

    // Clearing them is kept across a later checkpoint as well.
    save(
        &store,
        &session_id,
        None,
        [
            AppEvent::CustomInstructionsSet {
                instructions: String::new(),
            },
            checkpoint("after clearing"),
        ],
    );
    let cleared = store.load(&session_id).unwrap();
    assert!(
        !system_prompt_after(&session_id, &cleared)
            .await
            .contains(FIRST)
    );
}

#[tokio::test]
async fn restoring_from_a_checkpoint_keeps_the_settings_of_the_full_history() {
    let store = crate::session::SessionStore::in_memory().unwrap();
    let mut ctx = context();
    let session_id = ctx.session_id.clone();
    save(
        &store,
        &session_id,
        None,
        [
            AppEvent::SessionCreated {
                cwd: ctx.cwd.clone(),
                origin: crate::app::Origin::Test,
                profile: ctx.permission_profile,
            },
            AppEvent::CustomInstructionsSet {
                instructions: "Be brief.".into(),
            },
            AppEvent::ModelChanged {
                model: "first-model".into(),
            },
            AppEvent::ThinkingLevelChanged {
                level: ThinkingLevel::High,
            },
        ],
    );
    save_prompt(&store, &ctx, "one");
    save(
        &store,
        &session_id,
        Some(&ctx.turn_id),
        [
            AppEvent::WorkspaceChanged {
                paths: vec!["changed.txt".into()],
            },
            AppEvent::TurnCompleted {
                turn_id: ctx.turn_id.clone(),
            },
        ],
    );
    save(
        &store,
        &session_id,
        None,
        [AppEvent::ModelChanged {
            model: "second-model".into(),
        }],
    );
    ctx.turn_id = TurnId::new();
    save(
        &store,
        &session_id,
        Some(&ctx.turn_id),
        [
            AppEvent::TurnStarted {
                turn_id: ctx.turn_id.clone(),
            },
            AppEvent::PromptContinued {
                turn_id: ctx.turn_id.clone(),
            },
            AppEvent::ModelHistoryCheckpoint {
                version: 1,
                rejected_by: None,
                messages: serde_json::json!([{"role":"system","content":"system"},{"role":"user","content":"one"}]),
            },
            AppEvent::TurnCompleted {
                turn_id: ctx.turn_id.clone(),
            },
        ],
    );
    let mut restored = Vec::new();
    for history in [
        store.load(&session_id).unwrap(),
        store.load_presentation(&session_id).unwrap().events,
    ] {
        let engine = AgentEngine::new(
            Arc::new(ContextProvider::new("test")),
            Arc::new(ToolRegistry::new()),
            "test",
            4,
        );
        engine.restore_session(&session_id, &history).await.unwrap();
        restored.push((
            format!("{:?}", engine.settings_for(&session_id).await),
            engine.change_set(&session_id).await,
            engine.histories.lock().await[&session_id].clone(),
        ));
    }
    assert!(restored[0].0.contains("second-model"), "{}", restored[0].0);
    assert_eq!(restored[0], restored[1]);
}
