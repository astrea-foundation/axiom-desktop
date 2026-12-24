//! Summaries that reach the model's output limit, run too long or stop early.
use super::*;
use axiom_inference::{FinishReason, ModelInfo, ReasoningEffort, ThinkingMode};

type Reply = Box<dyn Fn(&InferenceRequest, usize) -> (String, FinishReason) + Send + Sync>;

struct SummaryProvider {
    model: ModelInfo,
    reply: Reply,
    requests: Mutex<Vec<InferenceRequest>>,
}

fn is_summary(request: &InferenceRequest) -> bool {
    request.messages[0]
        .content
        .starts_with("Create a faithful successor summary")
}

#[async_trait]
impl InferenceProvider for SummaryProvider {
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
            .map_err(|error| AxiomError::Provider(error.to_string()))?;
        assert!(request.tools.is_empty() || !is_summary(&request));
        assert!(
            model_context_tokens(&self.model, &request.messages)
                + u64::from(request.max_output_tokens.unwrap_or(0))
                <= u64::from(self.model.context_window_tokens),
            "a summary request must leave room for its output"
        );
        let index = self.requests.lock().await.len();
        let (text, reason) = if is_summary(&request) {
            (self.reply)(&request, index)
        } else {
            ("The edit is done.".into(), FinishReason::Stop)
        };
        self.requests.lock().await.push(request);
        for event in [
            ProviderEvent::TextDelta(text.clone()),
            ProviderEvent::Finished(reason),
        ] {
            events.send(event).await.unwrap();
        }
        Ok(AssistantTurn {
            text,
            reasoning: None,
            tool_calls: vec![],
        })
    }
}

/// The offering from the reports: a million-token window, no separate output
/// limit, and thinking that can be graded or switched off.
fn million_token_model() -> ModelInfo {
    ModelInfo {
        id: "tinfoil-deepseek-v4-1-flash-1214".into(),
        provider_id: "tinfoil".into(),
        context_window_tokens: 1_048_576,
        max_output_tokens: 1_048_576,
        supported_reasoning_efforts: vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
        supported_thinking_modes: vec![ThinkingMode::Enabled, ThinkingMode::Disabled],
        ..Default::default()
    }
}

struct Fixture {
    provider: Arc<SummaryProvider>,
    engine: AgentEngine,
    id: SessionId,
    history: Vec<ChatMessage>,
}

/// `parts` numbered user messages of `bytes` each, so that a test can tell
/// whether every one of them reached a summary, once and in order.
async fn fixture(model: ModelInfo, parts: usize, bytes: usize, reply: Reply) -> Fixture {
    let provider = Arc::new(SummaryProvider {
        model,
        reply,
        requests: Mutex::new(vec![]),
    });
    let engine = AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        &provider.model.id,
        4,
    );
    let id = SessionId::new();
    let mut history = vec![ChatMessage::text(ChatRole::System, "system")];
    history.extend((0..parts).map(|part| {
        ChatMessage::text(
            ChatRole::User,
            format!("PART-{part:03} {}", "x".repeat(bytes)),
        )
    }));
    engine
        .histories
        .lock()
        .await
        .insert(id.clone(), history.clone());
    Fixture {
        provider,
        engine,
        id,
        history,
    }
}

impl Fixture {
    async fn compact(&self) -> (Result<CompactionResult>, Vec<AppEvent>) {
        let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
        let drain = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        });
        let result = self
            .engine
            .compact(&self.id, None, tx, CancellationToken::new())
            .await;
        (result, drain.await.unwrap())
    }
}

/// The part numbers in one request, in the order the model reads them.
fn parts_in(request: &InferenceRequest) -> Vec<usize> {
    request.messages[1..]
        .iter()
        .flat_map(|message| message.content.split("PART-").skip(1))
        .map(|tail| tail[..3].parse().unwrap())
        .collect()
}

#[tokio::test]
async fn a_long_chat_with_thinking_on_can_still_be_summarized_before_the_next_message() {
    // Production: 876,567 tokens, and summaries that stopped at exactly 8,192.
    let fixture = fixture(
        million_token_model(),
        90,
        32 * 1024,
        Box::new(|request, _| {
            let thinking = if request.thinking_mode == ThinkingMode::Disabled {
                0
            } else {
                9_000
            };
            if request.max_output_tokens.unwrap() <= thinking {
                (String::new(), FinishReason::Length)
            } else {
                ("Kept the edits and open work.".into(), FinishReason::Stop)
            }
        }),
    )
    .await;
    fixture
        .engine
        .set_thinking_level(&fixture.id, ThinkingLevel::High)
        .await
        .unwrap();
    fixture
        .engine
        .update_context_tokens(&fixture.id, 890_000)
        .await;
    let (tx, mut rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    fixture
        .engine
        .run(
            TurnContext {
                exclude_previous_attachments: false,
                mcp: None,
                attachments: vec![],
                session_id: fixture.id.clone(),
                turn_id: TurnId::new(),
                cwd: PathBuf::from("."),
                permission_profile: PermissionProfile::Web,
                web_enabled: false,
                image_tools_available: false,
                free_tier: false,
                steering: None,
                approval: None,
                questions: None,
            },
            "Keep editing".into(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drain.await.unwrap();
    let requests = fixture.provider.requests.lock().await;
    let (answer, summaries) = requests.split_last().unwrap();
    assert!(!summaries.is_empty() && summaries.iter().all(is_summary));
    assert!(!is_summary(answer));
    assert_ne!(
        answer.thinking_mode,
        ThinkingMode::Disabled,
        "the chat's own thinking setting still applies to its replies"
    );
}

/// A model that always thinks, so only a larger allowance or less input helps.
fn always_thinking_model() -> ModelInfo {
    ModelInfo {
        supported_reasoning_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
        supported_thinking_modes: vec![],
        ..million_token_model()
    }
}

#[tokio::test]
async fn a_summary_that_runs_out_of_room_is_repeated_once_with_more() {
    let fixture = fixture(
        always_thinking_model(),
        4,
        4096,
        Box::new(|request, _| {
            if request.max_output_tokens.unwrap() <= 9_000 {
                ("Half of a summ".into(), FinishReason::Length)
            } else {
                ("Complete summary.".into(), FinishReason::Stop)
            }
        }),
    )
    .await;
    let (result, events) = fixture.compact().await;
    let summary = result.unwrap().summary;
    assert!(summary.contains("Complete summary."));
    assert!(!summary.contains("Half of a summ"));
    let requests = fixture.provider.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages, requests[1].messages);
    assert_eq!(requests[0].reasoning_effort, ReasoningEffort::Low);
    assert_eq!(requests[0].max_output_tokens, Some(8192));
    assert_eq!(requests[1].max_output_tokens, Some(32 * 1024));
    let progress = events
        .iter()
        .filter_map(|event| match event {
            AppEvent::CompactionProgressUpdated { progress } => Some(progress),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!((progress.completed, progress.total), (1, 1));
}

#[tokio::test]
async fn a_summary_that_still_runs_out_is_split_without_losing_or_reordering_anything() {
    let fixture = fixture(
        always_thinking_model(),
        8,
        8192,
        Box::new(|request, index| {
            if parts_in(request).len() > 3 {
                (String::new(), FinishReason::Length)
            } else {
                (format!("SUMMARY-{index}"), FinishReason::Stop)
            }
        }),
    )
    .await;
    let (result, events) = fixture.compact().await;
    let summary = result.unwrap().summary;
    let requests = fixture.provider.requests.lock().await;
    let mut read = Vec::new();
    let mut previous: Option<usize> = None;
    let mut completed = 0;
    for (index, request) in requests.iter().enumerate() {
        let parts = parts_in(request);
        if parts.len() > 3 {
            continue;
        }
        if let Some(previous) = previous {
            assert!(
                request.messages[1]
                    .content
                    .contains(&format!("SUMMARY-{previous}")),
                "each pass must build on the last finished one"
            );
        }
        previous = Some(index);
        completed += 1;
        read.extend(parts);
    }
    // The newest message is kept word for word instead of being summarized.
    let expected = (0..8).collect::<Vec<_>>();
    let kept = summary
        .split("PART-")
        .skip(1)
        .map(|tail| tail[..3].parse::<usize>().unwrap());
    read.extend(kept);
    assert_eq!(read, expected);
    let progress = events
        .iter()
        .filter_map(|event| match event {
            AppEvent::CompactionProgressUpdated { progress } => Some(progress),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!((progress.completed, progress.total), (completed, completed));
}

#[test]
fn halving_a_pass_keeps_every_byte_and_leaves_attachments_with_their_text() {
    let model = million_token_model();
    let text = "日本語のメモ。".repeat(200);
    let image = axiom_inference::ImageContent {
        mime_type: "image/png".into(),
        data: "cG5n".into(),
    };
    let pass = |transcripts: Vec<String>| CompactionPass::Transcript {
        tokens: 0,
        inputs: transcripts
            .into_iter()
            .map(|transcript| CompactionInput {
                transcript,
                images: vec![image.clone()],
                files: vec![],
            })
            .collect(),
    };
    for transcripts in [
        vec![text.clone()],
        vec![text.clone(), "b".into()],
        vec!["a".into(), "b".into(), text.clone()],
    ] {
        let source = transcripts.concat();
        let images = transcripts.len();
        let halves = halve_compaction_pass(&model, pass(transcripts)).unwrap();
        let inputs = halves
            .iter()
            .map(|half| match half {
                CompactionPass::Transcript { inputs, tokens } => {
                    assert!(!inputs.is_empty() && *tokens > 0);
                    inputs
                }
                _ => panic!("a half must stay a transcript"),
            })
            .collect::<Vec<_>>();
        assert_eq!(inputs.len(), 2);
        assert_eq!(
            inputs
                .iter()
                .flat_map(|half| half.iter().map(|part| part.transcript.as_str()))
                .collect::<String>(),
            source
        );
        assert_eq!(
            inputs
                .iter()
                .flat_map(|half| half.iter().map(|part| part.images.len()))
                .sum::<usize>(),
            images
        );
    }
    assert!(halve_compaction_pass(&model, pass(vec!["short".into()])).is_none());
}

#[tokio::test]
async fn a_model_that_never_finishes_a_summary_stops_after_four_retries() {
    let fixture = fixture(
        always_thinking_model(),
        64,
        16 * 1024,
        Box::new(|_, _| ("unfinished".into(), FinishReason::Length)),
    )
    .await;
    let (result, _) = fixture.compact().await;
    let error = result.unwrap_err().to_string();
    assert_eq!(error, SUMMARY_OUTPUT_LIMIT);
    assert_eq!(fixture.provider.requests.lock().await.len(), 5);
    assert_eq!(
        fixture.engine.histories.lock().await[&fixture.id],
        fixture.history
    );
}

#[tokio::test]
async fn a_complete_summary_that_is_too_long_is_shortened_once() {
    let long = |marker: &str| format!("{marker} {}", "detail ".repeat(8_000));
    for (second, accepted) in [("Short enough.".to_owned(), true), (long("AGAIN"), false)] {
        let first = long("FIRST");
        let fixture = fixture(
            million_token_model(),
            4,
            4096,
            Box::new(move |request, index| {
                if index == 0 {
                    return (first.clone(), FinishReason::Stop);
                }
                assert!(request.messages[1].content.contains("too long to keep"));
                assert!(request.messages[1].content.contains("FIRST detail"));
                (second.clone(), FinishReason::Stop)
            }),
        )
        .await;
        let (result, _) = fixture.compact().await;
        assert_eq!(fixture.provider.requests.lock().await.len(), 2);
        if accepted {
            let summary = result.unwrap().summary;
            assert!(summary.contains("Short enough.") && !summary.contains("FIRST"));
        } else {
            assert_eq!(result.unwrap_err().to_string(), SUMMARY_TOO_LONG);
            assert_eq!(
                fixture.engine.histories.lock().await[&fixture.id],
                fixture.history
            );
        }
    }
}

#[tokio::test]
async fn other_early_stops_are_not_repeated_and_say_why() {
    for (reason, shown) in [
        (FinishReason::ContentFilter, "content filter"),
        (
            FinishReason::Other("private upstream text".into()),
            "unrecognized reason",
        ),
    ] {
        let fixture = fixture(
            million_token_model(),
            4,
            4096,
            Box::new(move |_, _| ("partial".into(), reason.clone())),
        )
        .await;
        let (result, _) = fixture.compact().await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains(shown), "{error}");
        assert!(!error.contains("private upstream text"));
        assert_eq!(fixture.provider.requests.lock().await.len(), 1);
        assert_eq!(
            fixture.engine.histories.lock().await[&fixture.id],
            fixture.history
        );
    }
}
