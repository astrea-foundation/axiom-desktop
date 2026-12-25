//! Conversation-local video reads and legacy direct generation requests.
use super::{
    APP_EVENT_QUEUE_CAPACITY, AppCommand, AppEvent, Client, ConnectionTo, EventDelivery,
    ExtensionFeature, FrontendKind, Responder, ServerContext, SessionWork, SessionWorkKind, TurnId,
    agent_error, await_session_future, extension, extension_enabled, extension_not_negotiated,
    mpsc, protocol, release_session_work, send_event,
};

pub(super) async fn read(
    context: &ServerContext,
    request: extension::ReadVideoRequest,
    responder: Responder<extension::ReadVideoResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::VideoResources) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.call_id.is_empty()
        || request.call_id.len() > 512
        || request.sha256.len() != 64
        || !request
            .sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return responder.respond_with_internal_error("invalid video identity");
    }
    let Some(store) = &respond_or_return!(responder, context.thread_store(&request.thread_id))
    else {
        return responder.respond_with_internal_error("video storage is unavailable");
    };
    let account = match context.account_work.register_store(store) {
        Ok(account) => account,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let Ok(thread_id) = request.thread_id.parse::<crate::app::SessionId>() else {
        return responder.respond_with_internal_error("invalid thread ID");
    };
    let request_cancellation = responder.cancellation();
    connection.spawn(async move {
        if request_cancellation.is_cancelled() {
            return responder.respond_with_error(agent_client_protocol::Error::request_cancelled());
        }
        let result = tokio::task::spawn_blocking(move || {
            if request_cancellation.is_cancelled() {
                return responder
                    .respond_with_error(agent_client_protocol::Error::request_cancelled());
            }
            let video = account
                .read(|store| store.generated_video(&thread_id, &request.call_id, &request.sha256));
            match video {
                Ok(video) => account.publish(|| {
                    responder.respond(extension::ReadVideoResponse {
                        data: video.data,
                        mime_type: video.mime_type,
                        width: video.width,
                        height: video.height,
                        frames: video.frames,
                        fps: video.fps,
                        sha256: video.sha256,
                    })
                }),
                Err(error) => responder.respond_with_error(agent_error(error)),
            }
        })
        .await;
        result.map_err(|error| agent_client_protocol::util::internal_error(error.to_string()))?
    })?;
    Ok(())
}

fn recipe(
    history: &[crate::app::EventEnvelope],
    source: &str,
) -> crate::Result<(serde_json::Value, Option<String>)> {
    let arguments = history
        .iter()
        .find_map(|event| match &event.event {
            AppEvent::ToolProposed {
                call_id,
                name,
                arguments,
                ..
            } if call_id == source && name == "generate_video" => Some(arguments.clone()),
            _ => None,
        })
        .ok_or_else(|| {
            crate::AxiomError::Tool(
                "The video request is not available in this conversation.".into(),
            )
        })?;
    let video = history
        .iter()
        .find_map(|event| match &event.event {
            AppEvent::VideoGenerated { call_id, video } if call_id == source => Some(video),
            _ => None,
        })
        .filter(|video| video.usage.response_verified && video.usage.settled)
        .ok_or_else(|| {
            crate::AxiomError::Tool("Choose a successfully generated video to regenerate.".into())
        })?;
    if !history.iter().any(|event| {
        matches!(
            &event.event,
            AppEvent::ToolCompleted {
                call_id,
                success: true
            } if call_id == source
        )
    }) {
        return Err(crate::AxiomError::Tool(
            "The original video request did not complete.".into(),
        ));
    }
    let arguments = arguments
        .as_object()
        .ok_or_else(|| crate::AxiomError::Tool("The saved video request is invalid.".into()))?;
    let prompt = arguments
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty() && prompt.len() <= 8192)
        .ok_or_else(|| crate::AxiomError::Tool("The saved video prompt is unavailable.".into()))?
        .to_owned();
    let mut payload = serde_json::json!({
        "prompt": prompt,
        "reference_image_ids": video.source_image_ids,
    });
    if let Some(ratio) = arguments.get("aspect_ratio") {
        let ratio: axiom_inference::VideoAspectRatio = serde_json::from_value(ratio.clone())
            .map_err(|_| {
                crate::AxiomError::Tool("The saved video aspect ratio is invalid.".into())
            })?;
        payload["aspect_ratio"] = serde_json::json!(ratio);
    }
    // Use verified output metadata. Some older requests contained an ignored guide.
    if let Some(opening) = &video.opening_reference_id {
        payload["opening_reference_id"] = serde_json::json!(opening);
    }
    Ok((payload, video.chat_model_id.clone()))
}

async fn run_video_turn<R, F>(
    context: &ServerContext,
    thread_id: String,
    arguments: serde_json::Value,
    origin_model: Option<String>,
    responder: Responder<R>,
    connection: &ConnectionTo<Client>,
    map_response: F,
) -> agent_client_protocol::Result<()>
where
    R: agent_client_protocol::JsonRpcResponse + serde::Serialize + Send + 'static,
    F: FnOnce(String) -> R + Send + 'static,
{
    if !(context.auth.has_credential()
        || cfg!(debug_assertions) && std::env::var("AXIOMCLI_TEST_RUNNER").is_ok())
    {
        return responder.respond_with_internal_error("Sign in before generating a video.");
    }
    let Some(store) = &respond_or_return!(responder, context.thread_store(&thread_id)) else {
        return responder.respond_with_internal_error("Video history is unavailable.");
    };
    let external_id = protocol::SessionId::new(thread_id);
    let turn_id = TurnId::new();
    let work = SessionWork::new(SessionWorkKind::VideoGeneration(turn_id.clone()));
    let (internal_id, cwd, profile, session_model, session_thinking) = {
        let mut registry = context.sessions.lock().await;
        if registry.account_switching {
            return responder.respond_with_internal_error("The account is changing.");
        }
        let Some(session) = registry.get(&external_id) else {
            return responder.respond_with_internal_error("Load the conversation first.");
        };
        let id = session.internal_id.clone();
        if registry.active_work.contains_key(&id) {
            return responder.respond_with_internal_error(
                "Wait for the current response or stop it before generating a video.",
            );
        }
        let values = (
            id.clone(),
            session.cwd.clone(),
            session.profile,
            session.model.clone(),
            session.thinking,
        );
        registry.active_work.insert(id, work.clone());
        values
    };
    let account = match context
        .account_work
        .register_store_with_cancellation(store, work.cancellation.clone())
    {
        Ok(account) => account,
        Err(error) => {
            release_session_work(&context.sessions, &internal_id, &work).await;
            return responder.respond_with_error(agent_error(error));
        }
    };
    let history = match account.read(|store| store.load(&internal_id)) {
        Ok(history) => history,
        Err(error) => {
            release_session_work(&context.sessions, &internal_id, &work).await;
            return responder.respond_with_error(agent_error(error));
        }
    };
    let call_id = format!("video_{}", uuid::Uuid::new_v4().simple());
    let runner = context.runner.clone();
    let runtime = context.runtime.clone();
    let sessions = context.sessions.clone();
    let extension = context.extension_state.clone();
    let connection_task = connection.clone();
    let request_cancellation = responder.cancellation();
    let rollback = (sessions.clone(), internal_id.clone(), work.clone());
    let spawn = connection.spawn(async move {
        let mut started = false;
        let result: agent_client_protocol::Result<()> = async {
            await_session_future(
                &request_cancellation,
                &work,
                runner.restore_session(&internal_id, &history),
            )
            .await?
            .map_err(agent_error)?;
            runner
                .restore_model_settings(
                    &internal_id,
                    &crate::agent::ModelSettings {
                        model: session_model.clone(),
                        thinking: session_thinking,
                        supports_reasoning: false,
                    },
                )
                .await
                .map_err(agent_error)?;
            account.ensure_current().map_err(agent_error)?;
            let beginning = runtime
                .dispatch(AppCommand::StartVideoGeneration {
                    session_id: internal_id.clone(),
                    turn_id: turn_id.clone(),
                })
                .await
                .map_err(agent_error)?;
            started = true;
            account.store.append_all(&beginning).map_err(agent_error)?;
            let (events_tx, mut events_rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
            let run = runner.run_video_generation(
                crate::agent::TurnContext {
                    session_id: internal_id.clone(),
                    turn_id: turn_id.clone(),
                    cwd: cwd.clone(),
                    permission_profile: profile,
                    web_enabled: false,
                    image_tools_available: true,
                    free_tier: extension.is_free_tier(),
                    attachments: Vec::new(),
                    steering: None,
                    approval: None,
                    questions: None,
                    exclude_previous_attachments: false,
                    mcp: None,
                },
                call_id.clone(),
                arguments,
                origin_model,
                events_tx,
                work.cancellation.clone(),
            );
            tokio::pin!(run);
            let mut events_open = true;
            let operation = loop {
                tokio::select! {
                    biased;
                    result = &mut run => break result,
                    event = events_rx.recv(), if events_open => {
                        let Some(event) = event else {
                            events_open = false;
                            continue;
                        };
                        let envelope = runtime.emit_for_turn(internal_id.clone(), &turn_id, event.clone()).await.map_err(agent_error)?;
                        let revision = account.store.append(&envelope).map_err(agent_error)?;
                        account.publish(|| send_event(&connection_task, &external_id, event, EventDelivery {
                            cwd: Some(&cwd), extension_state: Some(&extension), correlation_id: Some(envelope.correlation_id.to_string()), revision: Some(&revision), client_item_id: None, config: None,
                        }))?;
                    }
                    () = request_cancellation.cancelled() => { work.cancellation.cancel(); break Err(crate::AxiomError::Cancelled); }
                    () = work.cancellation.cancelled() => break Err(crate::AxiomError::Cancelled),
                }
            };
            while let Ok(event) = events_rx.try_recv() {
                let envelope = runtime
                    .emit_for_turn(internal_id.clone(), &turn_id, event.clone())
                    .await
                    .map_err(agent_error)?;
                let revision = account.store.append(&envelope).map_err(agent_error)?;
                account.publish(|| {
                    send_event(
                        &connection_task,
                        &external_id,
                        event,
                        EventDelivery {
                            cwd: Some(&cwd),
                            extension_state: Some(&extension),
                            correlation_id: Some(envelope.correlation_id.to_string()),
                            revision: Some(&revision),
                            client_item_id: None,
                            config: None,
                        },
                    )
                })?;
            }
            operation.map_err(agent_error)
        }
        .await;
        let mut result = result;
        if started {
            let command = if result.is_ok() {
                AppCommand::FinishTurn {
                    session_id: internal_id.clone(),
                    turn_id: turn_id.clone(),
                }
            } else if work.cancellation.is_cancelled() || request_cancellation.is_cancelled() {
                AppCommand::CancelTurn {
                    session_id: internal_id.clone(),
                    turn_id: turn_id.clone(),
                }
            } else {
                AppCommand::FailTurn {
                    session_id: internal_id.clone(),
                    turn_id: turn_id.clone(),
                    message: "Video generation could not finish.".into(),
                }
            };
            match runtime.dispatch(command).await {
                Ok(events) => {
                    if let Err(error) = account.store.append_all(&events) {
                        result = Err(agent_error(error));
                    }
                }
                Err(error) => {
                    result = Err(agent_error(error));
                }
            }
            match account.store.load(&internal_id) {
                Ok(history) => {
                    if let Err(error) = runner.restore_session(&internal_id, &history).await {
                        result = Err(agent_error(error));
                    } else if let Err(error) = runner
                        .restore_model_settings(
                            &internal_id,
                            &crate::agent::ModelSettings {
                                model: session_model,
                                thinking: session_thinking,
                                supports_reasoning: false,
                            },
                        )
                        .await
                    {
                        result = Err(agent_error(error));
                    }
                }
                Err(error) => {
                    result = Err(agent_error(error));
                }
            }
        }
        release_session_work(&sessions, &internal_id, &work).await;
        responder.respond_with_result(result.map(|()| map_response(call_id)))
    });
    if let Err(error) = spawn {
        release_session_work(&rollback.0, &rollback.1, &rollback.2).await;
        return Err(error);
    }
    Ok(())
}

pub(super) async fn generate(
    context: &ServerContext,
    request: extension::GenerateVideoRequest,
    responder: Responder<extension::GenerateVideoResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::VideoGeneration)
        || context.frontend != FrontendKind::DesktopChat
    {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.prompt.trim().is_empty()
        || request.prompt.len() > 8192
        || request.reference_image_ids.is_empty()
        || request.reference_image_ids.len() > 2
        || request
            .reference_image_ids
            .iter()
            .any(|id| !crate::image_tool::valid_image_id(id))
    {
        return responder.respond_with_internal_error(
            "Provide a prompt and 1 or 2 valid conversation image IDs.",
        );
    }
    let mut arguments = serde_json::json!({
        "prompt": request.prompt,
        "reference_image_ids": request.reference_image_ids,
    });
    if let Some(opening) = request.opening_reference_id {
        arguments["opening_reference_id"] = serde_json::json!(opening);
    }
    if let Some(ratio) = request.aspect_ratio {
        arguments["aspect_ratio"] = serde_json::json!(ratio);
    }
    run_video_turn(
        context,
        request.thread_id,
        arguments,
        None,
        responder,
        connection,
        |call_id| extension::GenerateVideoResponse { call_id },
    )
    .await
}

pub(super) async fn regenerate(
    context: &ServerContext,
    request: extension::RegenerateVideoRequest,
    responder: Responder<extension::RegenerateVideoResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::VideoGeneration)
        || context.frontend != FrontendKind::DesktopChat
    {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.call_id.is_empty() || request.call_id.len() > 512 {
        return responder.respond_with_internal_error("invalid video call ID");
    }
    let Some(store) = &respond_or_return!(responder, context.thread_store(&request.thread_id))
    else {
        return responder.respond_with_internal_error("Video history is unavailable.");
    };
    let account = match context.account_work.register_store(store) {
        Ok(account) => account,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let external_id = protocol::SessionId::new(request.thread_id.clone());
    let internal_id = {
        let registry = context.sessions.lock().await;
        let Some(session) = registry.get(&external_id) else {
            return responder.respond_with_internal_error("Load the video's conversation first.");
        };
        session.internal_id.clone()
    };
    let (arguments, origin_model) = match account.read(|store| {
        let presentation = store.load_presentation(&internal_id)?;
        recipe(&presentation.events, &request.call_id)
    }) {
        Ok(prepared) => prepared,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    run_video_turn(
        context,
        request.thread_id,
        arguments,
        origin_model,
        responder,
        connection,
        |call_id| extension::RegenerateVideoResponse { call_id },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{EventEnvelope, SessionId};

    #[test]
    fn regeneration_uses_the_clips_recorded_opening_shot() {
        let call_id = "clip".to_owned();
        let mut video = crate::video_tool::tests::generated_fixture();
        let reference = video.source_image_ids[0].clone();
        for recorded in [Some(reference.clone()), None] {
            video.opening_reference_id.clone_from(&recorded);
            let history = [
                AppEvent::ToolProposed {
                    mcp_source: None,
                    turn_id: TurnId::new(),
                    call_id: call_id.clone(),
                    name: "generate_video".into(),
                    // An older call could name an opening shot that the clip never used.
                    arguments: serde_json::json!({
                        "prompt": "animate <Picture 1>",
                        "reference_image_ids": [reference],
                        "opening_reference_id": reference,
                    }),
                },
                AppEvent::VideoGenerated {
                    call_id: call_id.clone(),
                    video: Box::new(video.clone()),
                },
                AppEvent::ToolCompleted {
                    call_id: call_id.clone(),
                    success: true,
                },
            ]
            .map(|event| EventEnvelope {
                schema_version: 1,
                turn_id: None,
                sequence: 1,
                occurred_at: chrono::Utc::now(),
                correlation_id: crate::app::CorrelationId::new(),
                origin: crate::app::Origin::Test,
                session_id: SessionId::new(),
                event,
            });
            let (arguments, model) = recipe(&history, &call_id).unwrap();
            assert_eq!(model, video.chat_model_id);
            assert_eq!(
                arguments["reference_image_ids"],
                serde_json::json!([reference])
            );
            assert_eq!(
                arguments
                    .get("opening_reference_id")
                    .and_then(serde_json::Value::as_str),
                recorded.as_deref()
            );
        }
    }
}
