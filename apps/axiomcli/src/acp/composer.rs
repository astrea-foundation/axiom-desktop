//! ACP handlers for standalone Composer mode (capabilities, prompt rewrite,
//! image/video generation, encrypted history, and cancellation).

use super::{
    Client, ConnectionTo, ExtensionFeature, Responder, ServerContext, agent_error,
    extension_enabled, extension_not_negotiated,
};
use crate::composer::{
    ComposerImageInput, ComposerRewriteInput, ComposerVideoInput, decode_composer_references,
    validate_composer_prompt, validate_generated_image,
};
use axiom_acp_extension::{
    ComposerAssetVariant, ComposerCancelRequest, ComposerCancelResponse,
    ComposerCapabilitiesRequest, ComposerCapabilitiesResponse,
    ComposerGenerateProgressNotification, ComposerGenerateRequest, ComposerGenerateResponse,
    ComposerHistoryItem, ComposerMediaKind, ComposerRewriteDeltaNotification,
    ComposerRewriteRequest, ComposerRewriteResponse, DeleteComposerItemRequest,
    DeleteComposerItemResponse, ListComposerHistoryRequest, ListComposerHistoryResponse,
    ReadComposerAssetRequest, ReadComposerAssetResponse,
};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn validate_request_id(request_id: &str) -> Result<(), &'static str> {
    if request_id.is_empty() || request_id.len() > 128 || request_id.chars().any(char::is_control) {
        return Err("invalid composer request ID");
    }
    Ok(())
}

pub(super) async fn capabilities(
    context: &ServerContext,
    _request: ComposerCapabilitiesRequest,
    responder: Responder<ComposerCapabilitiesResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    let cancellation = CancellationToken::new();
    let guard = match context.account_work.register(cancellation.clone()) {
        Ok(guard) => guard,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let runner = context.runner.clone();
    let request_cancellation = responder.cancellation();
    connection.spawn(async move {
        let _guard = guard;
        let result = tokio::select! {
            () = request_cancellation.cancelled() => {
                cancellation.cancel();
                Err(agent_client_protocol::Error::request_cancelled())
            }
            () = cancellation.cancelled() => Err(agent_client_protocol::Error::request_cancelled()),
            result = runner.composer_capabilities(cancellation.clone()) => result.map_err(agent_error),
        };
        responder.respond_with_result(result)
    })
}

pub(super) async fn history(
    context: &ServerContext,
    request: ListComposerHistoryRequest,
    responder: Responder<ListComposerHistoryResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.limit.is_some_and(|limit| limit == 0 || limit > 100) {
        return responder.respond_with_internal_error("invalid composer history limit");
    }
    if request
        .cursor
        .as_deref()
        .is_some_and(|c| c.is_empty() || c.len() > 256 || c.chars().any(char::is_control))
    {
        return responder.respond_with_internal_error("invalid composer history cursor");
    }
    let Some(store) = &context.store else {
        return responder.respond(ListComposerHistoryResponse {
            items: Vec::new(),
            next_cursor: None,
            total_count: Some(0),
        });
    };
    let account = match context.account_work.register_store(store) {
        Ok(account) => account,
        Err(error) => return responder.respond_with_error(agent_error(error)),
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
            match account.read(|store| {
                store.list_composer_items_page(request.limit, request.cursor.as_deref())
            }) {
                Ok(page) => account.publish(|| {
                    responder.respond(ListComposerHistoryResponse {
                        items: page.items,
                        next_cursor: page.next_cursor,
                        total_count: Some(page.total_count),
                    })
                }),
                Err(error) => responder.respond_with_error(agent_error(error)),
            }
        })
        .await;
        result.map_err(|error| agent_client_protocol::util::internal_error(error.to_string()))?
    })
}

pub(super) async fn read_asset(
    context: &ServerContext,
    request: ReadComposerAssetRequest,
    responder: Responder<ReadComposerAssetResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.item_id.is_empty()
        || request.item_id.len() > 128
        || request.sha256.len() != 64
        || !request
            .sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return responder.respond_with_internal_error("invalid composer asset identity");
    }
    let Some(store) = &context.store else {
        return responder.respond_with_internal_error("composer storage is unavailable");
    };
    let account = match context.account_work.register_store(store) {
        Ok(account) => account,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let variant = request.variant.unwrap_or(ComposerAssetVariant::Full);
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
            match account.read(|store| {
                store.read_composer_asset_variant(&request.item_id, &request.sha256, variant)
            }) {
                Ok(asset) => account.publish(|| responder.respond(asset)),
                Err(error) => responder.respond_with_error(agent_error(error)),
            }
        })
        .await;
        result.map_err(|error| agent_client_protocol::util::internal_error(error.to_string()))?
    })
}

pub(super) async fn delete_item(
    context: &ServerContext,
    request: DeleteComposerItemRequest,
    responder: Responder<DeleteComposerItemResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if request.item_id.is_empty() || request.item_id.len() > 128 {
        return responder.respond_with_internal_error("invalid composer item ID");
    }
    let Some(store) = &context.store else {
        return responder.respond(DeleteComposerItemResponse { deleted: false });
    };
    let account = match context.account_work.register_store(store) {
        Ok(account) => account,
        Err(error) => return responder.respond_with_error(agent_error(error)),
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
            match account.read(|store| store.delete_composer_item(&request.item_id)) {
                Ok(deleted) => {
                    account.publish(|| responder.respond(DeleteComposerItemResponse { deleted }))
                }
                Err(error) => responder.respond_with_error(agent_error(error)),
            }
        })
        .await;
        result.map_err(|error| agent_client_protocol::util::internal_error(error.to_string()))?
    })?;
    Ok(())
}

pub(super) async fn cancel(
    context: &ServerContext,
    request: ComposerCancelRequest,
    responder: Responder<ComposerCancelResponse>,
    _connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if let Err(message) = validate_request_id(&request.request_id) {
        return responder.respond_with_internal_error(message);
    }
    let cancelled = context
        .extension_state
        .cancel_composer_task(&request.request_id)
        .await;
    responder.respond(ComposerCancelResponse { cancelled })
}

pub(super) async fn rewrite(
    context: &ServerContext,
    request: ComposerRewriteRequest,
    responder: Responder<ComposerRewriteResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if let Err(message) = validate_request_id(&request.request_id) {
        return responder.respond_with_internal_error(message);
    }
    let prompt = match validate_composer_prompt(&request.prompt) {
        Ok(prompt) => prompt,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    if request.model_id.trim().is_empty() || request.model_id.len() > 256 {
        return responder.respond_with_internal_error("invalid rewrite model ID");
    }
    if request.aspect_ratio.trim().is_empty() || request.aspect_ratio.len() > 16 {
        return responder.respond_with_internal_error("invalid aspect ratio");
    }
    let max_refs = match request.kind {
        ComposerMediaKind::Image => 5,
        ComposerMediaKind::Video => 2,
    };
    let references = match decode_composer_references(&request.references, 0, max_refs) {
        Ok(decoded) => decoded
            .into_iter()
            .map(|(_, image)| image)
            .collect::<Vec<_>>(),
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let cancellation = CancellationToken::new();
    let guard = match context.account_work.register(cancellation.clone()) {
        Ok(guard) => guard,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    context
        .extension_state
        .register_composer_task(request.request_id.clone(), cancellation.clone())
        .await;
    let extension_state = context.extension_state.clone();
    let runner = context.runner.clone();
    let request_cancellation = responder.cancellation();
    let task_connection = connection.clone();
    let request_id = request.request_id.clone();
    let reference_count = if references.is_empty() {
        request.reference_count
    } else {
        u8::try_from(references.len()).unwrap_or(u8::MAX)
    };
    let input = ComposerRewriteInput {
        kind: request.kind,
        prompt,
        model_id: request.model_id,
        aspect_ratio: request.aspect_ratio,
        reference_count,
        references,
    };
    connection.spawn(async move {
        let _guard = guard;
        let (delta_tx, mut delta_rx) = mpsc::channel::<String>(64);
        let rewrite_fut = runner.composer_rewrite_prompt(input, delta_tx, cancellation.clone());
        tokio::pin!(rewrite_fut);
        let mut accumulated = String::new();
        let mut rx_open = true;
        let result = loop {
            tokio::select! {
                () = request_cancellation.cancelled() => {
                    cancellation.cancel();
                    break Err(agent_client_protocol::Error::request_cancelled());
                }
                () = cancellation.cancelled() => {
                    break Err(agent_client_protocol::Error::request_cancelled());
                }
                delta = delta_rx.recv(), if rx_open => match delta {
                    Some(chunk) => {
                        accumulated.push_str(&chunk);
                        let _ = task_connection.send_notification(ComposerRewriteDeltaNotification {
                            request_id: request_id.clone(),
                            text: accumulated.clone(),
                        });
                    }
                    None => rx_open = false,
                },
                res = &mut rewrite_fut => break res.map_err(agent_error),
            }
        };
        extension_state.clear_composer_task(&request_id).await;
        responder.respond_with_result(result.map(|text| ComposerRewriteResponse { text }))
    })
}

pub(super) async fn generate(
    context: &ServerContext,
    request: ComposerGenerateRequest,
    responder: Responder<ComposerGenerateResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if !extension_enabled(&context.extension_state, ExtensionFeature::Composer) {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if let Err(message) = validate_request_id(&request.request_id) {
        return responder.respond_with_internal_error(message);
    }
    let prompt = match validate_composer_prompt(&request.prompt) {
        Ok(prompt) => prompt,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    if request.aspect_ratio.trim().is_empty() || request.aspect_ratio.len() > 16 {
        return responder.respond_with_internal_error("invalid aspect ratio");
    }
    let chat_model_id = request
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|value| {
            !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        })
        .unwrap_or(&context.default_model)
        .to_owned();
    let cancellation = CancellationToken::new();
    let guard = match context.account_work.register(cancellation.clone()) {
        Ok(guard) => guard,
        Err(error) => return responder.respond_with_error(agent_error(error)),
    };
    let account_store = match &context.store {
        Some(store) => match context.account_work.register_store(store) {
            Ok(bound) => Some(bound),
            Err(error) => return responder.respond_with_error(agent_error(error)),
        },
        None => None,
    };
    context
        .extension_state
        .register_composer_task(request.request_id.clone(), cancellation.clone())
        .await;
    let extension_state = context.extension_state.clone();
    let runner = context.runner.clone();
    let request_cancellation = responder.cancellation();
    let task_connection = connection.clone();
    let request_id = request.request_id.clone();
    let aspect_ratio = request.aspect_ratio.clone();
    let kind = request.kind;
    let raw_refs = request.references;
    let image_quality = request.image_quality.map(|q| match q {
        axiom_acp_extension::ComposerImageQuality::Fast => axiom_inference::ImageQuality::Fast,
        axiom_acp_extension::ComposerImageQuality::Quality => {
            axiom_inference::ImageQuality::Quality
        }
        axiom_acp_extension::ComposerImageQuality::Ultra => axiom_inference::ImageQuality::Ultra,
    });
    let video_duration_seconds = request.video_duration_seconds;

    connection.spawn(async move {
        let _guard = guard;
        let outcome: Result<(ComposerHistoryItem, String), agent_client_protocol::Error> = match kind {
            ComposerMediaKind::Image => {
                let references = match decode_composer_references(&raw_refs, 0, 5) {
                    Ok(refs) => refs,
                    Err(error) => {
                        extension_state.clear_composer_task(&request_id).await;
                        return responder.respond_with_error(agent_error(error));
                    }
                };
                let (prog_tx, mut prog_rx) = mpsc::channel(32);
                let gen_fut = runner.composer_generate_image(
                    ComposerImageInput {
                        chat_model_id,
                        prompt: prompt.clone(),
                        aspect_ratio: aspect_ratio.clone(),
                        quality: image_quality,
                        free_tier: extension_state.is_free_tier(),
                        references,
                    },
                    prog_tx,
                    cancellation.clone(),
                );
                tokio::pin!(gen_fut);
                let mut rx_open = true;
                let generated = loop {
                    tokio::select! {
                        () = request_cancellation.cancelled() => {
                            cancellation.cancel();
                            break Err(agent_client_protocol::Error::request_cancelled());
                        }
                        () = cancellation.cancelled() => {
                            break Err(agent_client_protocol::Error::request_cancelled());
                        }
                        progress = prog_rx.recv(), if rx_open => match progress {
                            Some(p) => {
                                let stage = match p.stage {
                                    axiom_inference::ImageGenerationStage::Queued => "queued",
                                    axiom_inference::ImageGenerationStage::Generating => "generating",
                                    axiom_inference::ImageGenerationStage::Finishing => "finishing",
                                };
                                let _ = task_connection.send_notification(ComposerGenerateProgressNotification {
                                    request_id: request_id.clone(),
                                    stage: stage.into(),
                                    percent: p.percent,
                                    queue_position: p.queue.map(|q| q.position),
                                    queue_estimated_wait_seconds: p.queue.and_then(|q| q.estimated_wait_seconds),
                                });
                            }
                            None => rx_open = false,
                        },
                        res = &mut gen_fut => break res.map_err(agent_error),
                    }
                };
                generated.and_then(|image| {
                    validate_generated_image(&image).map_err(agent_error)?;
                    let item = ComposerHistoryItem {
                        id: format!("img_{}", image.request_id),
                        kind: ComposerMediaKind::Image,
                        prompt,
                        aspect_ratio,
                        mime_type: image.mime_type,
                        width: image.width,
                        height: image.height,
                        frames: None,
                        fps: None,
                        sha256: image.sha256,
                        created_at: now_ms(),
                    };
                    Ok((item, image.data))
                })
            }
            ComposerMediaKind::Video => {
                let Ok(video_ratio) = serde_json::from_value::<axiom_inference::VideoAspectRatio>(
                    serde_json::Value::String(aspect_ratio.clone()),
                ) else {
                    extension_state.clear_composer_task(&request_id).await;
                    return responder.respond_with_internal_error("unsupported video aspect ratio");
                };
                let references = match decode_composer_references(&raw_refs, 1, 2) {
                    Ok(refs) => refs,
                    Err(error) => {
                        extension_state.clear_composer_task(&request_id).await;
                        return responder.respond_with_error(agent_error(error));
                    }
                };
                let (prog_tx, mut prog_rx) = mpsc::channel(32);
                let gen_fut = runner.composer_generate_video(
                    ComposerVideoInput {
                        chat_model_id,
                        prompt: prompt.clone(),
                        aspect_ratio: video_ratio,
                        duration_seconds: video_duration_seconds,
                        references,
                    },
                    prog_tx,
                    cancellation.clone(),
                );
                tokio::pin!(gen_fut);
                let mut rx_open = true;
                let generated = loop {
                    tokio::select! {
                        () = request_cancellation.cancelled() => {
                            cancellation.cancel();
                            break Err(agent_client_protocol::Error::request_cancelled());
                        }
                        () = cancellation.cancelled() => {
                            break Err(agent_client_protocol::Error::request_cancelled());
                        }
                        progress = prog_rx.recv(), if rx_open => match progress {
                            Some(p) => {
                                let stage = match p.stage {
                                    axiom_inference::VideoGenerationStage::Queued => "queued",
                                    axiom_inference::VideoGenerationStage::Generating => "generating",
                                    axiom_inference::VideoGenerationStage::Finishing => "finishing",
                                };
                                let _ = task_connection.send_notification(ComposerGenerateProgressNotification {
                                    request_id: request_id.clone(),
                                    stage: stage.into(),
                                    percent: p.percent,
                                    queue_position: p.queue.map(|q| q.position),
                                    queue_estimated_wait_seconds: p.queue.and_then(|q| q.estimated_wait_seconds),
                                });
                            }
                            None => rx_open = false,
                        },
                        res = &mut gen_fut => break res.map_err(agent_error),
                    }
                };
                generated.and_then(|video| {
                    let _ = crate::video_tool::validate_generated_video(&video).map_err(agent_error)?;
                    let item = ComposerHistoryItem {
                        id: format!("vid_{}", video.request_id),
                        kind: ComposerMediaKind::Video,
                        prompt,
                        aspect_ratio,
                        mime_type: video.mime_type,
                        width: video.width,
                        height: video.height,
                        frames: Some(video.frames),
                        fps: Some(video.fps),
                        sha256: video.sha256,
                        created_at: now_ms(),
                    };
                    Ok((item, video.data))
                })
            }
        };

        extension_state.clear_composer_task(&request_id).await;
        match outcome {
            Ok((item, data)) => {
                if let Some(account) = account_store {
                    let item_for_save = item.clone();
                    let save_res = tokio::task::spawn_blocking(move || {
                        account.read(|store| store.save_composer_item(&item_for_save, &data))
                    })
                    .await;
                    match save_res {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => return responder.respond_with_error(agent_error(error)),
                        Err(error) => {
                            return responder.respond_with_internal_error(error.to_string());
                        }
                    }
                }
                responder.respond(ComposerGenerateResponse { item })
            }
            Err(error) => responder.respond_with_error(error),
        }
    })
}
