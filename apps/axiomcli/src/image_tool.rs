//! Conversation-local image generation, viewing and export.
use crate::{
    AxiomError, Result,
    app::AppEvent,
    policy::{DenyDynamicEffects, Effect, EffectAuthorizer, ToolAccess},
    provider::InferenceProvider,
    tools::{Tool, ToolContext, ToolResult},
};
use async_trait::async_trait;
use axiom_inference::{ImageContent, PromptAttachment};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageDecoder as _, ImageReader};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, ErrorKind, Write as _},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

pub struct ImageGenerationTool {
    pub provider: Arc<dyn InferenceProvider>,
}

pub struct ViewImageTool;

pub struct SaveImageTool;

pub(crate) fn configure_runtime_definition(
    tool: &mut axiom_inference::ToolDefinition,
    runtime: &axiom_inference::ImageRuntimePolicy,
    free_tier: bool,
) {
    if tool.function.name != "generate" {
        return;
    }
    let p = &runtime.image;
    tool.function.parameters["properties"]["reference_image_ids"]["maxItems"] =
        json!(p.max_references);
    tool.function.parameters["properties"]["aspect_ratio"]["enum"] = json!(p.aspect_ratios);
    tool.function.parameters["properties"]["aspect_ratio"]["default"] =
        json!(p.default_aspect_ratio);
    let default_quality = if free_tier {
        axiom_inference::ImageQuality::Fast
    } else {
        axiom_inference::ImageQuality::Quality
    };
    let size = if runtime.quality_modes() {
        runtime
            .dimensions_for_quality(&p.default_aspect_ratio, default_quality)
            .expect("validated runtime default")
    } else {
        runtime
            .generation_dimensions(&p.default_aspect_ratio)
            .expect("validated runtime default")
    };
    let mut quality_note = "";
    if runtime.quality_modes() && !free_tier {
        let qualities: Vec<&str> = runtime
            .available_qualities()
            .iter()
            .map(|q| q.as_str())
            .collect();
        let quality_desc = if runtime.ultra_enabled() {
            "Image quality profile. Default to 'quality' (25-step 1280², higher detail) unless the user specifies otherwise. Use 'fast' (8-step 1280², faster and lower cost) when the user explicitly requests speed, a quick draft, or lower cost, and 'ultra' (25-step 2048²) only when explicitly asked for ultra/high-resolution output."
        } else {
            "Image quality profile. Default to 'quality' (25-step 1280², higher detail) unless the user specifies otherwise. Use 'fast' (8-step 1280², faster and lower cost) when the user explicitly requests speed, a quick draft, or lower cost."
        };
        tool.function.parameters["properties"]["quality"] = json!({
            "type": "string",
            "enum": qualities,
            "default": "quality",
            "description": quality_desc,
        });
        quality_note = " Default to quality='quality' unless the user specifies otherwise.";
    } else {
        if let Some(properties) = tool.function.parameters["properties"].as_object_mut() {
            properties.remove("quality");
        }
        if runtime.quality_modes() && free_tier {
            quality_note = if runtime.ultra_enabled() {
                " This account is on the free tier, which uses Fast mode (8-step). Higher-detail Quality mode (25-step) and higher-resolution Ultra images unlock with a paid plan or by purchasing paid credits; if the user asks for higher quality, detail, or resolution, briefly mention that upgrading to a paid plan or purchasing paid credits unlocks those modes while offering or generating in Fast mode."
            } else {
                " This account is on the free tier, which uses Fast mode (8-step). Higher-detail Quality mode (25-step) unlocks with a paid plan or by purchasing paid credits; if the user asks for higher quality or detail, briefly mention that upgrading to a paid plan or purchasing paid credits unlocks Quality mode while offering or generating in Fast mode."
            };
        }
    }
    if p.max_references == 0 {
        tool.function.parameters["properties"]["reference_image_ids"]["description"] =
            json!("Reference editing is unavailable in this installation; omit this argument.");
    }
    tool.function.parameters["properties"]["aspect_ratio"]["description"] = json!(format!(
        "Choose one of the supported aspect ratios. New images default to {}.",
        p.default_aspect_ratio
    ));
    let reference_default = if runtime.references_use_default_size() {
        "Omit aspect_ratio to use the same default size for new images and reference-based generation."
    } else {
        "Omit aspect_ratio to retain a reference's shape."
    };
    tool.function.description = format!(
        "Create or change one image only when the user requests it. The native client fits the requested aspect ratio within the generation pixel budget. Available aspect ratios: {}. New images default to {} at {}×{}. Use up to {} distinct conversation-local reference_image_ids; refer to them as <image1>, <image2>, etc. in order and describe what to preserve. {} For an edit preserving the framing of an existing shot, explicitly choose its aspect_ratio if supported. For style or subject references, choose the requested composition. Always honor the user's requested ratio. Results appear automatically. Vision-capable chat models also receive a preview as visual input after the tool responses; inspect that preview directly without calling view_image again for the new result.{}",
        p.aspect_ratios.join(", "),
        p.default_aspect_ratio,
        size.width,
        size.height,
        p.max_references,
        reference_default,
        quality_note
    );
}

/// This catalog belongs to exactly one account runtime and conversation. Tool
/// arguments can select its IDs, never a path, URL, database row or other thread.
#[derive(Clone, Default)]
pub struct ImageCatalog(
    Arc<Mutex<BTreeMap<String, LocalImage>>>,
    Arc<axiom_secure_client::VisionCache>,
);

#[derive(Clone)]
pub struct LocalImage {
    pub id: String,
    pub name: String,
    pub origin: &'static str,
    pub position: usize,
    pub source_image_ids: Vec<String>,
    pub image: Arc<ImageContent>,
    dimensions: Option<(u32, u32)>,
}

impl std::fmt::Debug for ImageCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageCatalog").finish_non_exhaustive()
    }
}

fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // Read only the header while the upload bytes are already available.
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(if decoder.orientation().ok()?.to_exif() >= 5 {
        (height, width)
    } else {
        (width, height)
    })
}

fn aspect_ratio(width: u32, height: u32) -> String {
    let (mut gcd, mut remainder) = (width, height);
    while remainder != 0 {
        (gcd, remainder) = (remainder, gcd % remainder);
    }
    format!("{}:{}", width / gcd, height / gcd)
}

impl ImageCatalog {
    fn insert(&self, mut asset: LocalImage) -> Result<String> {
        let raw = asset
            .image
            .validated_bytes(if asset.origin == "uploaded" {
                axiom_inference::MAX_IMAGE_BYTES
            } else {
                axiom_inference::MAX_GENERATED_IMAGE_BYTES
            })
            .map_err(|e| AxiomError::Protocol(e.to_string()))?;
        asset.dimensions = image_dimensions(&raw);
        let mut images = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("image catalog unavailable".into()))?;
        if let Some(previous) = images.get(&asset.id) {
            if previous.image != asset.image {
                return Err(AxiomError::Storage("image identity changed".into()));
            }
            return Ok(asset.id);
        }
        let position = images
            .values()
            .map(|image| image.position)
            .max()
            .unwrap_or(0)
            + 1;
        let id = asset.id.clone();
        asset.position = position;
        images.insert(id.clone(), asset);
        Ok(id)
    }

    pub fn add_uploads(
        &self,
        session: &str,
        turn: &str,
        attachments: &[PromptAttachment],
    ) -> Result<()> {
        for (index, attachment) in attachments.iter().enumerate() {
            if let PromptAttachment::Image { name, image } = attachment {
                image
                    .validate()
                    .map_err(|e| AxiomError::Protocol(e.to_string()))?;
                let identity = serde_json::to_vec(&(
                    "axiom-local-image-v1",
                    session,
                    turn,
                    index,
                    &image.data,
                ))?;
                let id = format!("img_{}", &hex::encode(Sha256::digest(identity))[..32]);
                self.insert(LocalImage {
                    id,
                    name: name.clone(),
                    origin: "uploaded",
                    position: 0,
                    source_image_ids: Vec::new(),
                    dimensions: None,
                    image: Arc::new(image.clone()),
                })?;
            }
        }
        Ok(())
    }

    pub fn add_generated(&self, image: &axiom_secure_client::GeneratedImage) -> Result<String> {
        if image.request_id.len() != 32
            || !image
                .request_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !image.usage.response_verified
            || !image.usage.settled
        {
            return Err(AxiomError::Storage(
                "verified generated image required".into(),
            ));
        }
        let raw = STANDARD
            .decode(&image.data)
            .map_err(|_| AxiomError::Storage("invalid image bytes".into()))?;
        if hex::encode(Sha256::digest(raw)) != image.sha256 {
            return Err(AxiomError::Storage("image hash differs".into()));
        }
        self.insert(LocalImage {
            id: format!("img_{}", image.request_id),
            name: "AstreaAI image".into(),
            origin: if image.source_image_ids.is_empty() {
                "generated"
            } else {
                "edited"
            },
            position: 0,
            source_image_ids: image.source_image_ids.clone(),
            dimensions: None,
            image: Arc::new(ImageContent {
                mime_type: image.mime_type.clone(),
                data: image.data.clone(),
            }),
        })
    }

    /// Rebuild exactly the catalog a restored conversation gives its image
    /// tools: uploads and verified generated images from this thread only.
    /// Unusable saved images are omitted with a warning, as on restore.
    pub fn from_history(
        session_id: &crate::app::SessionId,
        events: &[crate::app::EventEnvelope],
    ) -> Result<Self> {
        let images = Self::default();
        for envelope in events {
            if envelope.session_id != *session_id {
                return Err(AxiomError::Storage(
                    "image history belongs to another conversation".into(),
                ));
            }
            match &envelope.event {
                AppEvent::PromptAccepted {
                    turn_id,
                    attachments,
                    ..
                } => {
                    if images
                        .add_uploads(&session_id.to_string(), &turn_id.to_string(), attachments)
                        .is_err()
                    {
                        tracing::warn!(%session_id, "unusable saved image uploads omitted from runtime catalog");
                    }
                }
                AppEvent::ImageGenerated { image, .. } if images.add_generated(image).is_err() => {
                    tracing::warn!(%session_id, "unusable saved generated image omitted from runtime catalog");
                }
                _ => {}
            }
        }
        Ok(images)
    }

    pub fn resolve(&self, id: &str) -> Result<LocalImage> {
        self.0.lock().map_err(|_| AxiomError::Storage("image catalog unavailable".into()))?
            .get(id).cloned().ok_or_else(|| AxiomError::Tool("Image is not available in this conversation. Use an image ID from this thread or attach the image here.".into()))
    }

    /// Make a bounded vision copy while retaining the original for editing,
    /// display and saving. No file paths or remote URLs are resolved here.
    pub async fn view(&self, id: &str, cancellation: CancellationToken) -> Result<ImageContent> {
        let source = self.resolve(id)?;
        self.prepare_vision_arc(source.image, cancellation).await
    }

    /// Encode any already-validated local or MCP image into a bounded,
    /// metadata-free WebP vision copy using this conversation's vision cache.
    pub async fn prepare_vision(
        &self,
        source: ImageContent,
        cancellation: CancellationToken,
    ) -> Result<ImageContent> {
        self.prepare_vision_arc(Arc::new(source), cancellation)
            .await
    }

    async fn prepare_vision_arc(
        &self,
        source: Arc<ImageContent>,
        cancellation: CancellationToken,
    ) -> Result<ImageContent> {
        let cache = Arc::clone(&self.1);
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(AxiomError::Cancelled),
            result = tokio::task::spawn_blocking(move || cache.prepare(&source)) => {
                result.map_err(|_| AxiomError::Tool("Could not prepare the image for viewing.".into()))?
                    .map_err(|_| AxiomError::Tool("Could not prepare the image for viewing.".into()))
            }
        }
    }

    pub fn annotate_uploads(&self, message: &mut axiom_inference::ChatMessage) -> Result<()> {
        if message.images.is_empty()
            || message
                .content
                .contains("\n[Native image references (data): ")
        {
            return Ok(());
        }
        let catalog = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("image catalog unavailable".into()))?;
        let references = message
            .images
            .iter()
            .enumerate()
            .filter_map(|(index, image)| {
                let references = catalog
                    .values()
                    .filter(move |asset| asset.image.as_ref() == image)
                    .map(|asset| json!({"image_id": asset.id, "name": asset.name}))
                    .collect::<Vec<_>>();
                (!references.is_empty())
                    .then(|| json!({"image_index": index + 1, "references": references}))
            })
            .collect::<Vec<_>>();
        if !references.is_empty() {
            let annotation = format!(
                "\n[Native image references (data): {}]",
                serde_json::to_string(&references)?
            );
            if !message.content.contains(&annotation)
                && message.content.len() + annotation.len()
                    <= axiom_inference::MAX_MESSAGE_TEXT_BYTES
            {
                message.content.push_str(&annotation);
            }
        }
        Ok(())
    }

    pub async fn already_inline(
        &self,
        id: &str,
        messages: &[axiom_inference::ChatMessage],
        pending: &[axiom_inference::ChatMessage],
        cancel: CancellationToken,
    ) -> bool {
        let Ok(source) = self.resolve(id) else {
            return false;
        };
        if messages
            .iter()
            .chain(pending)
            .flat_map(|m| &m.images)
            .any(|image| image == source.image.as_ref())
        {
            return true;
        }
        let Ok(copy) = self.view(id, cancel).await else {
            return false;
        };
        messages
            .iter()
            .chain(pending)
            .flat_map(|m| &m.images)
            .any(|image| image == &copy)
    }

    pub fn manifest(&self) -> Result<String> {
        let images = self
            .0
            .lock()
            .map_err(|_| AxiomError::Storage("image catalog unavailable".into()))?;
        let mut ordered = images.values().collect::<Vec<_>>();
        ordered.sort_by_key(|a| a.position);
        let manifest = ordered.into_iter().map(|a| {
            let mut entry = json!({"image_id":a.id,"name":a.name,"origin":a.origin,"position":a.position,"source_image_ids":a.source_image_ids});
            if let Some((width, height)) = a.dimensions {
                entry["width"] = json!(width);
                entry["height"] = json!(height);
                entry["aspect_ratio"] = json!(aspect_ratio(width, height));
            }
            entry
        }).collect::<Vec<_>>();
        Ok(serde_json::to_string(&manifest)?)
    }
}

#[cfg(test)]
fn vision_copy(source: &ImageContent) -> Result<ImageContent> {
    axiom_secure_client::vision_image(source)
        .map_err(|_| AxiomError::Tool("This image could not be prepared for viewing.".into()))
}

#[async_trait]
impl Tool for ViewImageTool {
    fn name(&self) -> &'static str {
        "view_image"
    }
    fn description(&self) -> &'static str {
        "Inspect an uploaded or earlier generated image from this conversation using its exact image_id. Do not use this tool if the image is already displayed inline in your current visual context: an uploaded image, an automatic generated/edited preview, or an earlier view whose pixels remain in context. Inspect that inline image directly. Use view_image only when its pixels are absent from your current model input, for example after compaction. An image visible only in the user's interface is not proof that you received its pixels. Viewing does not create or modify an image and does not require a separate user request for image creation."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object", "properties":{
            "image_id":{"type":"string","pattern":"^img_[0-9a-f]{32}$",
            "description":"Exact ID of an uploaded or generated image in this conversation. Paths and URLs are not accepted."}},
            "required":["image_id"], "additionalProperties":false})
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
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            image_id: String,
        }
        let args: Arguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool("view_image requires one valid conversation-local image_id.".into())
        })?;
        let id = args.image_id;
        if !valid_image_id(&id) {
            return Err(AxiomError::Tool(
                "view_image requires one valid conversation-local image_id.".into(),
            ));
        }
        let image = context.images.view(&id, cancellation).await?;
        let mut result = ToolResult::success(format!(
            "Viewed image {id}. The image is supplied as visual input after the tool responses."
        ));
        result.images.push(image);
        Ok(result)
    }
}

#[async_trait]
impl Tool for SaveImageTool {
    fn name(&self) -> &'static str {
        "save_image"
    }
    fn description(&self) -> &'static str {
        "Save the original image bytes from this conversation as a regular file and return its resolved path. AstreaAI keeps conversation images in encrypted local storage by default. Save a separate copy only when the user asks for a file or a local processing step needs one. The exported file is outside AstreaAI's encrypted storage. Choose a new filename in an existing directory. Destinations outside the working directory require user approval."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object", "properties":{
            "image_id":{"type":"string","pattern":"^img_[0-9a-f]{32}$",
                "description":"Exact ID of an uploaded, generated or edited image in this conversation."},
            "path":{"type":"string","minLength":1,
                "description":"Destination filename, as an absolute path or relative to the working directory. Use an extension matching the original image format."}},
            "required":["image_id","path"], "additionalProperties":false})
    }
    fn access(&self) -> ToolAccess {
        ToolAccess::ImageExport
    }
    fn effects(&self, _: &ToolContext, _: &Value) -> Result<Vec<Effect>> {
        // Authorize the resolved destination once, immediately before writing.
        Ok(vec![])
    }
    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        self.execute_authorized(context, arguments, cancellation, &DenyDynamicEffects)
            .await
    }
    async fn execute_authorized(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
        authorization: &dyn EffectAuthorizer,
    ) -> Result<ToolResult> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            image_id: String,
            path: String,
        }
        let args: Arguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool(
                "save_image requires a conversation-local image_id and a destination path.".into(),
            )
        })?;
        if !valid_image_id(&args.image_id) {
            return Err(AxiomError::Tool(
                "save_image requires a valid conversation-local image_id.".into(),
            ));
        }
        let source = context.images.resolve(&args.image_id)?;
        let destination = image_save_destination(&context.cwd, &args.path)?;
        let saved = json!({
            "image_id": source.id,
            "mime_type": source.image.mime_type,
            "path": serde_json::to_value(&destination)?,
        });
        authorization
            .authorize(
                Effect::ImageExport {
                    path: destination.clone(),
                },
                cancellation.clone(),
            )
            .await?;

        let cancellation = cancellation.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            let bytes = STANDARD
                .decode(&source.image.data)
                .map_err(|_| AxiomError::Storage("invalid image bytes".into()))?;
            write_image_file(&destination, &bytes, &cancellation)?;
            Ok(ToolResult::success(saved.to_string()))
        })
        .await
        .map_err(|_| AxiomError::Tool("Could not finish saving the image.".into()))?
    }
}

fn image_save_destination(cwd: &Path, input: &str) -> Result<PathBuf> {
    let invalid_path =
        || AxiomError::Tool("Provide a destination path ending in a filename.".into());
    let filename = input
        .rsplit(std::path::is_separator)
        .next()
        .unwrap_or_default();
    if matches!(filename, "" | "." | "..")
        || input.contains('\0')
        || (cfg!(windows) && filename.contains(':'))
    {
        return Err(invalid_path());
    }
    let input = Path::new(input);
    let path = if input.is_absolute() {
        input.to_path_buf()
    } else {
        if input.has_root() || matches!(input.components().next(), Some(Component::Prefix(_))) {
            return Err(invalid_path());
        }
        cwd.join(input)
    };
    let parent = path.parent().ok_or_else(invalid_path)?;
    let directory = parent.canonicalize().map_err(|error| {
        AxiomError::Tool(format!(
            "Could not resolve image destination directory {} ({error}).",
            parent.display()
        ))
    })?;
    if !directory.is_dir() {
        return Err(AxiomError::Tool(
            "Choose an existing destination directory.".into(),
        ));
    }
    let destination = directory.join(filename);
    match std::fs::symlink_metadata(&destination) {
        Ok(_) => Err(image_destination_exists(&destination)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(destination),
        Err(error) => Err(error.into()),
    }
}

fn image_destination_exists(path: &Path) -> AxiomError {
    AxiomError::Tool(format!(
        "An entry already exists at {}. Choose a new filename.",
        path.display()
    ))
}

fn write_image_file(path: &Path, bytes: &[u8], cancellation: &CancellationToken) -> Result<()> {
    let parent = path
        .parent()
        .expect("resolved image destination has a parent");
    let changed = || AxiomError::Tool("The image destination directory changed. Try again.".into());
    if cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }
    if parent.canonicalize()? != parent {
        return Err(changed());
    }
    // Stage beside the destination so only a complete file becomes visible at
    // the requested path, even if another save races this one.
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    if pending.path().canonicalize()? != pending.path() {
        return Err(changed());
    }
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    if parent.canonicalize()? != parent {
        return Err(changed());
    }
    if cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }
    pending.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == ErrorKind::AlreadyExists {
            image_destination_exists(path)
        } else {
            error.error.into()
        }
    })?;
    Ok(())
}

fn image_result(
    context: &ToolContext,
    image: axiom_secure_client::GeneratedImage,
) -> Result<ToolResult> {
    let id = context.images.add_generated(&image)?;
    let mut result = ToolResult::success(format!(
        "Created one {}×{} image. Image ID: {id}. It is displayed in this conversation. Cost: {} microUSD. Use generate with this image_id in reference_image_ids for further changes; do not invent a download URL.",
        image.width,
        image.height,
        image.usage.cost_microusd.as_deref().unwrap_or("unknown")
    ));
    result.events.push(AppEvent::RequestUsageUpdated {
        usage: image.usage.clone(),
    });
    result.events.push(AppEvent::ImageGenerated {
        call_id: String::new(),
        image: Box::new(image),
    });
    Ok(result)
}

#[async_trait]
impl Tool for ImageGenerationTool {
    fn name(&self) -> &'static str {
        "generate"
    }
    fn description(&self) -> &'static str {
        "Create one image with AstreaAI's encrypted image service only when the user requests image creation or changes. Provide a self-contained prompt and optional aspect_ratio such as 1:1, 16:9, 9:16, 3:2 or 4:3. The native client fits the exact aspect ratio on a 32-pixel grid within 2,359,296 pixels. New images default to 1:1 square at 1536×1536. Available aspect ratios: 1:1, 2:3, 3:2, 3:4, 4:3, 9:16, 16:9, 1:2, 2:1, 9:21 and 21:9. To edit or use references, supply up to five exact conversation-local image IDs in reference_image_ids. In the prompt refer to them as <image1>, <image2>, etc. in that array's order; describe each reference's role and what to preserve. For an edit preserving the framing of an existing shot, explicitly choose its aspect_ratio if supported. For style or subject references, choose the requested composition. Always honor the user's requested ratio. Without an aspect_ratio, reference-based calls use the installed default size or retain the first reference's shape within the pixel budget. The result is displayed automatically. Vision-capable chat models receive a visual preview after the tool responses; inspect it directly without calling view_image again for the new result."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object", "properties":{
            "prompt":{"type":"string", "minLength":1, "maxLength":8192},
            "reference_image_ids":{"type":"array", "maxItems":5,"uniqueItems":true,
                "items":{"type":"string","pattern":"^img_[0-9a-f]{32}$"},
                "description":"Ordered references from this conversation. First is <image1>, second <image2>, etc. Omit or pass [] for text-only generation."},
            "aspect_ratio":{"type":"string","enum":IMAGE_ASPECT_RATIOS,"default":"1:1",
                "description":"Width:height, for example 1:1, 16:9, 9:16, 3:2 or 4:3. The client fits the ratio within the generation pixel budget. Omit to use 1536×1536 square for a new image or the installed default for references."}},
            "required":["prompt"], "additionalProperties":false})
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
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            prompt: String,
            #[serde(default)]
            reference_image_ids: Vec<String>,
            aspect_ratio: Option<String>,
            quality: Option<axiom_inference::ImageQuality>,
            width: Option<u32>,
            height: Option<u32>,
        }
        let args: Arguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool(
                "generate requires a prompt and up to five ordered reference_image_ids".into(),
            )
        })?;
        if args.prompt.trim().is_empty() || args.prompt.len() > 8192 {
            return Err(AxiomError::Tool(
                "Image instructions must contain 1–8192 UTF-8 bytes.".into(),
            ));
        }
        let runtime = self
            .provider
            .image_capabilities(cancellation.child_token())
            .await?;
        runtime
            .validate()
            .map_err(|e| AxiomError::Provider(e.into()))?;
        // Resolve before dispatch. An invalid or foreign reference must never
        // silently fall back to a new generation or reach the provider.
        if args.reference_image_ids.len() > runtime.image.max_references {
            return Err(AxiomError::Tool(
                "Use at most five reference images.".into(),
            ));
        }
        let mut unique = std::collections::BTreeSet::new();
        let mut sources = Vec::new();
        for id in &args.reference_image_ids {
            if !valid_image_id(id) || !unique.insert(id) {
                return Err(AxiomError::Tool(
                    "Use distinct valid image IDs from this conversation.".into(),
                ));
            }
            sources.push(context.images.resolve(id)?);
        }
        for tail in args.prompt.split("<image").skip(1) {
            let Some((label, _)) = tail.split_once('>') else {
                continue;
            };
            if label.is_empty() || !label.bytes().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let index = label.parse::<usize>().unwrap_or(0);
            if index == 0 || index > sources.len() || index.to_string() != label {
                return Err(AxiomError::Tool(
                    "Each <imageN> label must refer to the supplied reference array.".into(),
                ));
            }
        }
        // Generation has its own 2048² reference normalizer. A view_image
        // thumbnail discards detail before the provider ever sees the source.
        let references = sources
            .iter()
            .map(|source| (source.id.as_str(), source.image.as_ref()))
            .collect::<Vec<_>>();
        if args.aspect_ratio.is_some() && (args.width.is_some() || args.height.is_some()) {
            return Err(AxiomError::Tool(
                "Provide aspect_ratio or legacy width and height, not both.".into(),
            ));
        }
        let quality = if runtime.quality_modes() {
            if context.free_tier {
                if args
                    .quality
                    .is_some_and(|q| q != axiom_inference::ImageQuality::Fast)
                {
                    return Err(AxiomError::Tool(
                        "Higher image quality modes require a paid plan or paid credits; Fast mode is available on the free tier."
                            .into(),
                    ));
                }
                Some(axiom_inference::ImageQuality::Fast)
            } else {
                let requested = args
                    .quality
                    .unwrap_or(axiom_inference::ImageQuality::Quality);
                if requested == axiom_inference::ImageQuality::Ultra && !runtime.ultra_enabled() {
                    return Err(AxiomError::Tool(
                        "Ultra image quality is currently behind a feature flag.".into(),
                    ));
                }
                Some(requested)
            }
        } else {
            if args
                .quality
                .is_some_and(|q| q != axiom_inference::ImageQuality::Fast)
            {
                return Err(AxiomError::Tool(
                    "High-quality image mode is unavailable on this worker.".into(),
                ));
            }
            None
        };
        let pixel_limit = quality.map_or_else(
            || runtime.generation_pixel_limit(),
            |q| runtime.image.max_pixels.min(q.max_pixels()),
        );
        let dimensions = if let Some(ratio) = args.aspect_ratio.as_deref() {
            Some(
                if let Some(q) = quality {
                    runtime.dimensions_for_quality(ratio, q)
                } else {
                    runtime.generation_dimensions(ratio)
                }
                .map_err(|e| AxiomError::Tool(e.into()))?,
            )
        } else {
            match (args.width, args.height) {
                (None, None) if runtime.references_use_default_size() => Some(
                    if let Some(q) = quality {
                        runtime.dimensions_for_quality(&runtime.image.default_aspect_ratio, q)
                    } else {
                        runtime.generation_dimensions(&runtime.image.default_aspect_ratio)
                    }
                    .map_err(|e| AxiomError::Tool(e.into()))?,
                ),
                (None, None) => sources
                    .first()
                    .map(|source| reference_output_dimensions_with_limit(source, pixel_limit))
                    .transpose()?
                    .flatten(),
                (Some(width), Some(height)) => {
                    let size = axiom_inference::ImageDimensions { width, height };
                    size.validate().map_err(|_| {
                        AxiomError::Tool(
                        "Output dimensions must use a 32-pixel grid, with area at most 2048×2048."
                            .into(),
                    )
                    })?;
                    Some(size)
                }
                _ => {
                    return Err(AxiomError::Tool(
                        "Provide width and height together.".into(),
                    ));
                }
            }
        };
        if dimensions
            .is_some_and(|d| u64::from(d.width) * u64::from(d.height) > runtime.image.max_pixels)
        {
            return Err(AxiomError::Tool(
                "Output dimensions exceed the current image service limit.".into(),
            ));
        }
        let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
        let request = axiom_inference::ImageGenerationRequest {
            chat_model_id: &context.model_id,
            prompt: &args.prompt,
            references: &references,
            dimensions,
            quality,
            allow_long_queue: true,
        };
        let operation =
            self.provider
                .image_request_with_progress(request, sender, cancellation.clone());
        tokio::pin!(operation);
        let mut open = true;
        let mut previous = None;
        let image = loop {
            tokio::select! {
                result = &mut operation => {
                    while let Ok(progress) = receiver.try_recv() { report_progress(context, progress, &mut previous).await?; }
                    break result?;
                }
                update = receiver.recv(), if open => {
                    if let Some(progress) = update { report_progress(context, progress, &mut previous).await?; }
                    else { open = false; }
                }
            }
        };
        image_result(context, image)
    }
}

const IMAGE_ASPECT_RATIOS: &[&str] = &[
    "1:1", "4:3", "3:4", "3:2", "2:3", "16:9", "9:16", "2:1", "1:2", "21:9", "9:21",
];

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "reference geometry is positive and bounded before grid rounding"
)]
fn reference_output_dimensions_with_limit(
    source: &LocalImage,
    max_pixels: u64,
) -> Result<Option<axiom_inference::ImageDimensions>> {
    let raw = STANDARD
        .decode(&source.image.data)
        .map_err(|_| AxiomError::Tool("Invalid reference bytes.".into()))?;
    let (width, height) = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|_| AxiomError::Tool("Invalid reference image.".into()))?
        .into_dimensions()
        .map_err(|_| AxiomError::Tool("Invalid reference dimensions.".into()))?;
    // Small references retain their dimensions through the conditioning copy.
    // Larger references need an explicit output size to preserve editing size.
    if u64::from(width) * u64::from(height) <= 1_048_576.min(max_pixels) {
        return Ok(None);
    }
    let ratio = f64::from(width) / f64::from(height);
    if !(1.0 / 32.0..=32.0).contains(&ratio) {
        return Err(AxiomError::Tool(
            "Reference aspect ratio exceeds the image limits.".into(),
        ));
    }
    let scale = (f64::from(
        u32::try_from(max_pixels)
            .map_err(|_| AxiomError::Tool("Invalid image pixel limit.".into()))?,
    ) / (f64::from(width) * f64::from(height)))
    .sqrt()
    .min(1.0)
    .min(8192.0 / f64::from(width.max(height)))
    .max(256.0 / f64::from(width.min(height)));
    let mut width = ((f64::from(width) * scale / 32.0) as u32 * 32).max(256);
    let mut height = ((f64::from(height) * scale / 32.0) as u32 * 32).max(256);
    while u64::from(width) * u64::from(height) > max_pixels {
        if width >= height {
            width -= 32;
        } else {
            height -= 32;
        }
    }
    Ok(Some(axiom_inference::ImageDimensions { width, height }))
}

async fn report_progress(
    context: &ToolContext,
    progress: axiom_inference::ImageGenerationProgress,
    previous: &mut Option<axiom_inference::ImageGenerationProgress>,
) -> Result<()> {
    if *previous == Some(progress) {
        return Ok(());
    }
    *previous = Some(progress);
    if let Some(output) = &context.progress {
        output
            .events
            .send(AppEvent::ImageGenerationProgress {
                call_id: output.call_id.clone(),
                progress,
            })
            .await
            .map_err(|_| AxiomError::Cancelled)?;
    }
    Ok(())
}

/// A missing reference means generation; an explicitly null/invalid reference
/// is an error, not permission to generate a different image.
pub(crate) fn valid_image_id(id: &str) -> bool {
    id.len() == 36
        && id.starts_with("img_")
        && id.as_bytes()[4..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::{PermissionProfile, SessionId};
    use image::{DynamicImage, ImageFormat};
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn signed_runtime_updates_the_advertised_tool_defaults_and_ratios() {
        let mut definition: axiom_inference::ToolDefinition = serde_json::from_value(json!({
            "type":"function", "function":{"name":"generate", "description":"legacy",
                "parameters":{"properties":{"reference_image_ids":{},"aspect_ratio":{}}}}
        }))
        .unwrap();
        let mut runtime = axiom_inference::ImageRuntimePolicy::default();
        runtime.image.default_aspect_ratio = "1:1".into();
        runtime.image.aspect_ratios = vec!["1:1".into(), "6:5".into()];
        runtime.image.max_references = 3;
        runtime.validate().unwrap();
        configure_runtime_definition(&mut definition, &runtime, false);
        assert_eq!(
            definition.function.parameters["properties"]["aspect_ratio"]["enum"],
            json!(["1:1", "6:5"])
        );
        assert_eq!(
            definition.function.parameters["properties"]["aspect_ratio"]["default"],
            "1:1"
        );
        assert_eq!(
            definition.function.parameters["properties"]["reference_image_ids"]["maxItems"],
            3
        );
        assert!(definition.function.description.contains("1536×1536"));
        assert!(definition.function.description.contains("6:5"));
        assert!(!definition.function.description.contains("0.9"));
    }

    #[test]
    fn quality_modes_default_to_quality_for_paid_and_fast_for_free_tier() {
        let mut runtime = axiom_inference::ImageRuntimePolicy::default();
        runtime.image.default_aspect_ratio = "1:1".into();
        runtime
            .extensions
            .insert("image_quality_modes".into(), json!(true));
        runtime.validate().unwrap();

        let make_def = || -> axiom_inference::ToolDefinition {
            serde_json::from_value(json!({
                "type":"function", "function":{"name":"generate", "description":"legacy",
                    "parameters":{"properties":{"reference_image_ids":{},"aspect_ratio":{}}}}
            }))
            .unwrap()
        };

        let mut paid = make_def();
        configure_runtime_definition(&mut paid, &runtime, false);
        assert_eq!(
            paid.function.parameters["properties"]["quality"]["default"],
            json!("quality")
        );
        assert_eq!(
            paid.function.parameters["properties"]["quality"]["enum"],
            json!(["fast", "quality"])
        );
        assert!(
            paid.function.parameters["properties"]["quality"]["description"]
                .as_str()
                .unwrap()
                .contains("Default to 'quality'")
        );
        assert!(
            paid.function
                .description
                .contains("Default to quality='quality' unless the user specifies otherwise.")
        );
        assert!(paid.function.description.contains("1280×1280"));

        let mut free = make_def();
        configure_runtime_definition(&mut free, &runtime, true);
        assert!(
            free.function.parameters["properties"]
                .get("quality")
                .is_none()
        );
        assert!(free.function.description.contains("free tier"));
        assert!(free.function.description.contains("Quality mode (25-step)"));
        assert!(
            !free
                .function
                .description
                .contains("Default to quality='quality'")
        );
    }

    #[tokio::test]
    async fn generate_tool_defaults_omitted_quality_to_quality_for_paid_and_fast_for_free_tier() {
        struct QualitySpy {
            recorded: Mutex<Vec<Option<axiom_inference::ImageQuality>>>,
        }
        #[async_trait]
        impl InferenceProvider for QualitySpy {
            fn has_image_service(&self) -> bool {
                true
            }
            async fn image_capabilities(
                &self,
                _cancellation: CancellationToken,
            ) -> Result<axiom_inference::ImageRuntimePolicy> {
                let mut runtime = axiom_inference::ImageRuntimePolicy::default();
                runtime.image.default_aspect_ratio = "1:1".into();
                runtime
                    .extensions
                    .insert("image_quality_modes".into(), json!(true));
                Ok(runtime)
            }
            async fn image_request_with_progress(
                &self,
                request: axiom_inference::ImageGenerationRequest<'_>,
                _progress: tokio::sync::mpsc::Sender<axiom_inference::ImageGenerationProgress>,
                _cancellation: CancellationToken,
            ) -> Result<axiom_secure_client::GeneratedImage> {
                self.recorded.lock().unwrap().push(request.quality);
                Ok(generated_fixture())
            }
            async fn stream(
                &self,
                _request: axiom_inference::InferenceRequest,
                _events: tokio::sync::mpsc::Sender<crate::provider::ProviderEvent>,
                _cancellation: CancellationToken,
            ) -> Result<axiom_inference::AssistantTurn> {
                unreachable!()
            }
        }

        let spy = Arc::new(QualitySpy {
            recorded: Mutex::new(Vec::new()),
        });
        let tool = ImageGenerationTool {
            provider: Arc::clone(&spy) as Arc<dyn InferenceProvider>,
        };
        let make_ctx = |free_tier: bool| ToolContext {
            model_id: "direct:test".into(),
            session_id: SessionId::new(),
            cwd: std::env::temp_dir(),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier,
        };

        // Paid account with omitted quality -> Quality.
        tool.execute(
            &make_ctx(false),
            json!({"prompt": "A mountain lake"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        // Paid account with explicit fast -> Fast.
        tool.execute(
            &make_ctx(false),
            json!({"prompt": "Quick sketch", "quality": "fast"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        // Free tier with omitted quality -> Fast.
        tool.execute(
            &make_ctx(true),
            json!({"prompt": "A mountain lake"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        // Free tier with explicit quality -> rejected cleanly before worker dispatch.
        let err = tool
            .execute(
                &make_ctx(true),
                json!({"prompt": "A mountain lake", "quality": "quality"}),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("paid plan or paid credits"));

        assert_eq!(
            *spy.recorded.lock().unwrap(),
            vec![
                Some(axiom_inference::ImageQuality::Quality),
                Some(axiom_inference::ImageQuality::Fast),
                Some(axiom_inference::ImageQuality::Fast),
            ]
        );
    }

    #[test]
    fn aspect_ratios_select_the_largest_exact_supported_grid_and_reject_extremes() {
        let runtime = axiom_inference::ImageRuntimePolicy::default();
        for (ratio, width, height) in [
            ("1:1", 1536, 1536),
            ("2:3", 1216, 1824),
            ("3:2", 1824, 1216),
            ("16:9", 2048, 1152),
            ("9:16", 1152, 2048),
            ("21:9", 2240, 960),
        ] {
            assert_eq!(
                runtime.generation_dimensions(ratio).unwrap(),
                axiom_inference::ImageDimensions { width, height }
            );
        }
        for ratio in IMAGE_ASPECT_RATIOS {
            let size = runtime.generation_dimensions(ratio).unwrap();
            size.validate().unwrap();
            assert!(u64::from(size.width) * u64::from(size.height) <= 1536 * 1536);
            let (a, b) = ratio.split_once(':').unwrap();
            let (a, b) = (a.parse::<u32>().unwrap(), b.parse::<u32>().unwrap());
            assert_eq!(size.width * b, size.height * a);
            let (mut gcd, mut remainder) = (a, b);
            while remainder != 0 {
                (gcd, remainder) = (remainder, gcd % remainder);
            }
            let next = axiom_inference::ImageDimensions {
                width: size.width + 32 * (a / gcd),
                height: size.height + 32 * (b / gcd),
            };
            assert!(
                u64::from(next.width) * u64::from(next.height) > 1536 * 1536,
                "{ratio} must already be at its largest exact size"
            );
        }
        for ratio in [
            "300:1", "1:300", "32:1", "0:1", "1:0", "100:101", "", "1.5:1", "1:1:1",
        ] {
            assert!(runtime.generation_dimensions(ratio).is_err(), "{ratio}");
        }
    }

    fn png(width: u32, height: u32) -> ImageContent {
        let mut output = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([20, 80, 140, 128]),
        ))
        .write_to(&mut output, ImageFormat::Png)
        .unwrap();
        ImageContent {
            mime_type: "image/png".into(),
            data: STANDARD.encode(output.into_inner()),
        }
    }

    #[tokio::test]
    async fn inline_images_are_reused_but_compacted_images_can_be_viewed_again() {
        use axiom_inference::{ChatMessage, ChatRole};
        let catalog = ImageCatalog::default();
        let original = png(768, 512);
        catalog
            .add_uploads(
                "session",
                "turn",
                &[PromptAttachment::Image {
                    name: "reference.png".into(),
                    image: original.clone(),
                }],
            )
            .unwrap();
        let id = catalog.0.lock().unwrap().keys().next().unwrap().clone();
        let cancellation = CancellationToken::new();
        let preview = catalog.view(&id, cancellation.clone()).await.unwrap();
        let mut inline = ChatMessage::text(ChatRole::User, "Inspect this reference.");
        inline.images.push(preview.clone());
        assert!(
            catalog
                .already_inline(
                    &id,
                    std::slice::from_ref(&inline),
                    &[],
                    cancellation.clone()
                )
                .await
        );
        assert!(
            catalog
                .already_inline(&id, &[], &[inline], cancellation.clone())
                .await
        );
        let compacted =
            ChatMessage::text(ChatRole::User, format!("Summary retained image ID {id}."));
        assert!(
            !catalog
                .already_inline(&id, &[compacted], &[], cancellation.clone())
                .await
        );
        assert_eq!(catalog.view(&id, cancellation).await.unwrap(), preview);
        assert_eq!(*catalog.resolve(&id).unwrap().image, original);
        assert!(
            ViewImageTool
                .description()
                .contains("already displayed inline")
        );
    }

    pub(crate) fn generated_fixture() -> axiom_secure_client::GeneratedImage {
        let image = png(1536, 1536);
        let raw = STANDARD.decode(&image.data).unwrap();
        let request_id = "12".repeat(16);
        axiom_secure_client::GeneratedImage {
            request_id: request_id.clone(),
            data: image.data,
            mime_type: image.mime_type,
            width: 1536,
            height: 1536,
            sha256: hex::encode(Sha256::digest(raw)),
            source_image_ids: Vec::new(),
            chat_model_id: None,
            evidence: serde_json::from_value(json!({
                "state":"verified", "provider_id":"axiom-direct", "model_id":"direct:qwen3.8-27b",
                "attestation_protocol":"synthetic-unit-fixture", "e2ee_protocol":"synthetic-unit-fixture",
                "e2ee_encryption_version":1, "trust_policy_version":"unit-test", "verified_at_unix_seconds":1,
                "model_key_fingerprint":"00".repeat(32), "tls_spki_fingerprint":null, "checks":[], "provider_claims":[]
            })).unwrap(),
            usage: axiom_inference::RequestUsage {
                request_id,
                provider_id: "axiom-direct".into(),
                model_id: "direct:qwen3.8-27b".into(),
                settled: true,
                response_verified: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn saved_history_resolves_the_same_ids_image_tools_use_and_only_for_its_thread() {
        use crate::app::{CorrelationId, EventEnvelope, Origin, TurnId};
        let session = SessionId::new();
        let turn = TurnId::new();
        let envelope = |session_id: &SessionId, event: AppEvent| EventEnvelope {
            schema_version: 1,
            turn_id: event.turn_id().cloned(),
            sequence: 1,
            occurred_at: chrono::Utc::now(),
            correlation_id: CorrelationId::new(),
            origin: Origin::Test,
            session_id: session_id.clone(),
            event,
        };
        let upload = png(64, 32);
        let mut edited = generated_fixture();
        edited.source_image_ids = vec![format!("img_{}", "12".repeat(16))];
        edited.request_id = "34".repeat(16);
        edited.usage.request_id.clone_from(&edited.request_id);
        let history = vec![
            envelope(
                &session,
                AppEvent::PromptAccepted {
                    turn_id: turn.clone(),
                    text: "edit this".into(),
                    attachments: vec![PromptAttachment::Image {
                        name: "cat.png".into(),
                        image: upload.clone(),
                    }],
                },
            ),
            envelope(
                &session,
                AppEvent::ImageGenerated {
                    call_id: "first".into(),
                    image: Box::new(generated_fixture()),
                },
            ),
            envelope(
                &session,
                AppEvent::ImageGenerated {
                    call_id: "second".into(),
                    image: Box::new(edited),
                },
            ),
        ];
        let live = ImageCatalog::default();
        live.add_uploads(
            &session.to_string(),
            &turn.to_string(),
            &[PromptAttachment::Image {
                name: "cat.png".into(),
                image: upload.clone(),
            }],
        )
        .unwrap();
        let upload_id = id(&live);
        let saved = ImageCatalog::from_history(&session, &history).unwrap();
        let uploaded = saved.resolve(&upload_id).unwrap();
        assert_eq!(
            (uploaded.origin, uploaded.name.as_str()),
            ("uploaded", "cat.png")
        );
        assert_eq!(*uploaded.image, upload);
        let generated = saved.resolve(&format!("img_{}", "12".repeat(16))).unwrap();
        assert_eq!(generated.origin, "generated");
        assert_eq!(
            saved
                .resolve(&format!("img_{}", "34".repeat(16)))
                .unwrap()
                .origin,
            "edited"
        );
        assert!(saved.resolve(&format!("img_{}", "56".repeat(16))).is_err());

        let mut foreign = history.clone();
        foreign.push(envelope(
            &SessionId::new(),
            AppEvent::TurnStarted { turn_id: turn },
        ));
        assert!(ImageCatalog::from_history(&session, &foreign).is_err());
    }

    #[test]
    fn old_image_references_remain_available_after_many_generations() {
        let catalog = ImageCatalog::default();
        let mut image = generated_fixture();
        for index in 0..270 {
            image.request_id = format!("{index:032x}");
            image.usage.request_id.clone_from(&image.request_id);
            catalog.add_generated(&image).unwrap();
        }
        assert!(catalog.resolve(&format!("img_{:032x}", 0)).is_ok());
        assert!(catalog.resolve(&format!("img_{:032x}", 269)).is_ok());
        assert_eq!(catalog.0.lock().unwrap().len(), 270);
    }

    #[test]
    fn image_save_leaves_a_destination_created_after_validation_intact() {
        let directory = tempfile::tempdir().unwrap();
        let path = image_save_destination(directory.path(), "image.png").unwrap();
        std::fs::write(&path, b"existing file").unwrap();
        let error = write_image_file(&path, b"new image", &CancellationToken::new()).unwrap_err();
        assert!(error.to_string().contains("Choose a new filename"));
        assert_eq!(std::fs::read(&path).unwrap(), b"existing file");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn image_save_rejects_a_parent_redirected_after_validation() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = workspace.path().join("output");
        std::fs::create_dir(&parent).unwrap();
        let path = image_save_destination(workspace.path(), "output/image.png").unwrap();
        std::fs::remove_dir(&parent).unwrap();
        std::os::unix::fs::symlink(outside.path(), &parent).unwrap();
        assert!(write_image_file(&path, b"new image", &CancellationToken::new()).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn old_image_references_remain_available_after_64_mib_of_encoded_assets() {
        let catalog = ImageCatalog::default();
        let mut raw = STANDARD.decode(png(64, 64).data).unwrap();
        // PNG permits trailing bytes; pad a valid small raster to exercise catalog
        // byte retention without spending the test on compressing large rasters.
        raw.resize(1024 * 1024, 0);
        let image = Arc::new(ImageContent {
            mime_type: "image/png".into(),
            data: STANDARD.encode(raw),
        });
        for index in 0..50 {
            catalog
                .insert(LocalImage {
                    id: format!("img_{index:032x}"),
                    name: format!("upload-{index}.png"),
                    origin: "uploaded",
                    position: 0,
                    source_image_ids: Vec::new(),
                    dimensions: None,
                    image: image.clone(),
                })
                .unwrap();
        }
        assert!(50 * image.data.len() > 64 * 1024 * 1024);
        for index in 0..50 {
            assert_eq!(
                catalog.resolve(&format!("img_{index:032x}")).unwrap().image,
                image
            );
        }
        assert_eq!(catalog.0.lock().unwrap().len(), 50);
    }

    #[test]
    fn completed_generation_is_ready_without_preparing_a_model_preview() {
        let context = ToolContext {
            model_id: "vision".into(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("."),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let generated = generated_fixture();
        let image_id = format!("img_{}", generated.request_id);
        let result = image_result(&context, generated.clone()).unwrap();
        assert!(result.success);
        assert!(result.images.is_empty());
        assert!(
            result
                .content
                .contains("It is displayed in this conversation")
        );
        // The chat reads this ID to name the saved file.
        assert!(result.content.contains(&format!("Image ID: {image_id}.")));
        assert!(result.events.iter().any(|event| matches!(event,
            AppEvent::ImageGenerated { image, .. } if image.as_ref() == &generated
        )));
        assert_eq!(
            context.images.resolve(&image_id).unwrap().image.data,
            generated.data
        );
    }

    #[tokio::test]
    async fn view_image_returns_visual_input_for_uploads_generated_images_and_edits() {
        let context = ToolContext {
            model_id: "vision".into(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("."),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let source = png(64, 32);
        context
            .images
            .add_uploads(
                "own",
                "turn",
                &[PromptAttachment::Image {
                    name: "uploaded.png".into(),
                    image: source.clone(),
                }],
            )
            .unwrap();
        let uploaded = id(&context.images);
        let generated = generated_fixture();
        let generated_id = context.images.add_generated(&generated).unwrap();
        let mut edited = generated.clone();
        edited.request_id = "34".repeat(16);
        edited.source_image_ids = vec![generated_id.clone()];
        let edited_id = context.images.add_generated(&edited).unwrap();
        for (image_id, dimensions) in [
            (uploaded.clone(), (64, 32)),
            (generated_id.clone(), (1024, 1024)),
            (edited_id, (1024, 1024)),
        ] {
            let result = ViewImageTool
                .execute(
                    &context,
                    json!({"image_id":image_id}),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(result.success);
            assert_eq!(result.images.len(), 1);
            assert!(
                result.events.is_empty(),
                "viewing never requests generation or changes the UI image"
            );
            let viewed = &result.images[0];
            viewed.validate().unwrap();
            assert_eq!(viewed.mime_type, "image/webp");
            let decoded = image::load_from_memory(&STANDARD.decode(&viewed.data).unwrap()).unwrap();
            assert_eq!((decoded.width(), decoded.height()), dimensions);
            let pixel = decoded.to_rgba8().get_pixel(0, 0).0;
            assert_eq!(pixel[3], 128);
            assert!(
                pixel[..3]
                    .iter()
                    .zip([20_u8, 80, 140])
                    .all(|(a, b)| a.abs_diff(b) <= 8)
            );
            assert!(!result.content.contains(&viewed.data));
            assert!(!format!("{result:?}").contains(&viewed.data));
        }
        assert_eq!(
            context.images.resolve(&uploaded).unwrap().image.as_ref(),
            &source
        );
        assert_eq!(
            context.images.resolve(&generated_id).unwrap().image.data,
            generated.data
        );
    }

    #[tokio::test]
    async fn view_image_rejects_malformed_foreign_corrupt_and_cancelled_inputs() {
        let context = ToolContext {
            model_id: "vision".into(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("."),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        let foreign = ImageCatalog::default();
        foreign
            .add_uploads("other-thread", "turn", &[upload()])
            .unwrap();
        for arguments in [
            json!({}),
            json!({"image_id":null}),
            json!({"image_id":""}),
            json!({"image_id":"/tmp/private.png"}),
            json!({"image_id":"https://example.com/private.png"}),
            json!({"image_id":"img_ABCDEF0123456789abcdef0123456789"}),
            json!({"image_id":id(&foreign)}),
            json!({"image_id":id(&foreign),"path":"/tmp/private.png"}),
        ] {
            assert!(
                ViewImageTool
                    .execute(&context, arguments, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
        context
            .images
            .add_uploads(
                "own",
                "turn",
                &[PromptAttachment::Image {
                    name: "corrupt.png".into(),
                    image: ImageContent {
                        mime_type: "image/png".into(),
                        data: STANDARD.encode(b"\x89PNG\r\n\x1a\ncorrupt"),
                    },
                }],
            )
            .unwrap();
        let own = id(&context.images);
        assert!(
            ViewImageTool
                .execute(&context, json!({"image_id":own}), CancellationToken::new())
                .await
                .is_err()
        );
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            ViewImageTool
                .execute(&context, json!({"image_id":own}), cancellation)
                .await,
            Err(AxiomError::Cancelled)
        ));
        assert!(vision_copy(&png(8193, 1)).is_err());
    }

    #[test]
    fn vision_copy_accepts_generated_pngs_above_the_upload_byte_limit() {
        use image::{
            ExtendedColorType, ImageEncoder as _,
            codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder},
        };
        let mut state = 0x0123_4567_u32;
        let noise = (0..2048 * 2048 * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            })
            .collect::<Vec<_>>();
        let mut raw = Vec::new();
        PngEncoder::new_with_quality(&mut raw, CompressionType::Fast, PngFilter::NoFilter)
            .write_image(&noise, 2048, 2048, ExtendedColorType::Rgba8)
            .unwrap();
        assert!(raw.len() > 10 * 1024 * 1024);
        let source = ImageContent {
            mime_type: "image/png".into(),
            data: STANDARD.encode(raw),
        };
        source
            .validate_bounded(axiom_inference::MAX_GENERATED_IMAGE_BYTES)
            .unwrap();
        let viewed = vision_copy(&source).unwrap();
        viewed.validate().unwrap();
        assert_eq!(viewed.mime_type, "image/webp");
        let raw = STANDARD.decode(viewed.data).unwrap();
        assert!(raw.len() <= 512 * 1024);
        let decoded = image::load_from_memory(&raw).unwrap();
        assert!(u64::from(decoded.width()) * u64::from(decoded.height()) <= 1024 * 1024);
    }

    fn upload() -> PromptAttachment {
        PromptAttachment::Image {
            name: "private-upload.png".into(),
            image: png(64, 64),
        }
    }
    fn id(catalog: &ImageCatalog) -> String {
        serde_json::from_str::<Value>(&catalog.manifest().unwrap()).unwrap()[0]["image_id"]
            .as_str()
            .unwrap()
            .into()
    }
    #[test]
    fn uploads_have_stable_thread_scoped_ids_without_bytes_in_the_model_inventory() {
        let own = ImageCatalog::default();
        let other = ImageCatalog::default();
        let attachment = upload();
        own.add_uploads(
            "account-one-thread",
            "turn-one",
            std::slice::from_ref(&attachment),
        )
        .unwrap();
        let first = id(&own);
        own.add_uploads(
            "account-one-thread",
            "turn-one",
            std::slice::from_ref(&attachment),
        )
        .unwrap();
        assert_eq!(id(&own), first);
        other
            .add_uploads("account-two-thread", "turn-one", &[attachment])
            .unwrap();
        assert_ne!(id(&other), first);
        assert!(other.resolve(&first).is_err());
        let source = own.resolve(&first).unwrap();
        let manifest = own.manifest().unwrap();
        let row = &serde_json::from_str::<Value>(&manifest).unwrap()[0];
        assert_eq!(row["width"], 64);
        assert_eq!(row["height"], 64);
        assert_eq!(row["aspect_ratio"], "1:1");
        assert_eq!(aspect_ratio(1920, 1080), "16:9");
        assert!(!manifest.contains(&source.image.data));
        assert!(!format!("{own:?}").contains(&source.image.data));
        assert!(own.resolve("https://example.com/image.png").is_err());
        assert!(own.resolve("/tmp/private.png").is_err());
    }

    struct Spy(AtomicUsize);

    #[derive(Default)]
    struct ReferenceSpy(Mutex<Vec<Vec<String>>>);

    #[async_trait]
    impl InferenceProvider for ReferenceSpy {
        async fn stream(
            &self,
            _: axiom_inference::InferenceRequest,
            _: tokio::sync::mpsc::Sender<axiom_inference::ProviderEvent>,
            _: CancellationToken,
        ) -> Result<axiom_inference::AssistantTurn> {
            unreachable!()
        }

        async fn image_request_with_progress(
            &self,
            request: axiom_inference::ImageGenerationRequest<'_>,
            _: tokio::sync::mpsc::Sender<axiom_inference::ImageGenerationProgress>,
            _: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedImage> {
            for (_, image) in request.references {
                image.validate().unwrap();
                let raw = STANDARD.decode(&image.data).unwrap();
                let image = image::load_from_memory(&raw).unwrap();
                // The tool hands the original to the provider; view_image's
                // one-megapixel copy must never become a generation reference.
                assert!([(1536, 1536), (64, 64)].contains(&(image.width(), image.height())));
            }
            if !request.references.is_empty() {
                assert_eq!(
                    request.dimensions,
                    Some(axiom_inference::ImageDimensions {
                        width: 1536,
                        height: 1536
                    })
                );
            }
            self.0.lock().unwrap().push(
                request
                    .references
                    .iter()
                    .map(|(id, _)| (*id).into())
                    .collect(),
            );
            Err(AxiomError::Provider("synthetic reference capture".into()))
        }
    }

    #[tokio::test]
    async fn generate_keeps_five_references_ordered_and_drops_them_for_the_next_call() {
        let provider = Arc::new(ReferenceSpy::default());
        let tool = ImageGenerationTool {
            provider: provider.clone(),
        };
        let context = ToolContext {
            model_id: "vision".into(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("."),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        for i in 0..6 {
            context
                .images
                .add_uploads(
                    "owned-thread",
                    &format!("turn-{i}"),
                    &[PromptAttachment::Image {
                        name: format!("synthetic-{i}.png"),
                        image: if i == 0 { png(1536, 1536) } else { png(64, 64) },
                    }],
                )
                .unwrap();
        }
        let manifest: Value = serde_json::from_str(&context.images.manifest().unwrap()).unwrap();
        let ids = manifest
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["image_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let ordered = vec![
            ids[0].clone(),
            ids[4].clone(),
            ids[3].clone(),
            ids[2].clone(),
            ids[1].clone(),
        ];
        let original = context.images.resolve(&ids[0]).unwrap().image.data.clone();
        let error = tool.execute(&context, json!({"prompt":"Use <image1> with colors from <image5>", "reference_image_ids":ordered}), CancellationToken::new()).await.unwrap_err();
        assert!(error.to_string().contains("synthetic reference capture"));
        let error = tool
            .execute(
                &context,
                json!({"prompt":"A new cup"}),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("synthetic reference capture"));
        assert_eq!(*provider.0.lock().unwrap(), vec![ordered, vec![]]);
        assert_eq!(
            context.images.resolve(&ids[0]).unwrap().image.data,
            original
        );
        for arguments in [
            json!({"prompt":"Cup", "reference_image_ids":ids}),
            json!({"prompt":"Cup", "reference_image_ids":[ids[0],ids[0]]}),
            json!({"prompt":"Use <image2>", "reference_image_ids":[ids[0]]}),
            json!({"prompt":"Cup", "reference_image_ids":null}),
            json!({"prompt":"Cup", "reference_image_ids":[format!("img_{}", "f".repeat(32))]}),
        ] {
            assert!(
                tool.execute(&context, arguments, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
        assert_eq!(provider.0.lock().unwrap().len(), 2);
        assert_eq!(tool.name(), "generate");
        assert_eq!(
            tool.parameters()["properties"]["reference_image_ids"]["maxItems"],
            5
        );
    }

    #[derive(Default)]
    struct ModelSpy(Mutex<Vec<(String, &'static str)>>);
    #[async_trait]
    impl InferenceProvider for ModelSpy {
        async fn stream(
            &self,
            _: axiom_inference::InferenceRequest,
            _: tokio::sync::mpsc::Sender<axiom_inference::ProviderEvent>,
            _: CancellationToken,
        ) -> Result<axiom_inference::AssistantTurn> {
            unreachable!()
        }
        async fn generate_image(
            &self,
            model: &str,
            _: &str,
            _: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedImage> {
            self.0.lock().unwrap().push((model.into(), "generate"));
            Err(AxiomError::Provider("synthetic capture".into()))
        }
        async fn edit_image(
            &self,
            model: &str,
            _: &str,
            _: &str,
            _: &ImageContent,
            _: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedImage> {
            self.0.lock().unwrap().push((model.into(), "edit"));
            Err(AxiomError::Provider("synthetic capture".into()))
        }
    }

    #[tokio::test]
    async fn image_tools_use_the_current_native_model_and_reject_model_supplied_policy() {
        let provider = Arc::new(ModelSpy::default());
        let generate = ImageGenerationTool {
            provider: provider.clone(),
        };
        let mut context = ToolContext {
            model_id: String::new(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("/tmp"),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        context
            .images
            .add_uploads(&context.session_id.to_string(), "turn", &[upload()])
            .unwrap();
        let image_id = id(&context.images);
        let mut expected = Vec::new();
        for model in ["direct:qwen3.8-27b", "near:glm", "tinfoil:qwen"] {
            context.model_id = model.into();
            for editing in [false, true] {
                let tool = &generate;
                let mut args = json!({"prompt":"A blue mug"});
                if editing {
                    args["reference_image_ids"] = json!([image_id]);
                }
                let error = tool
                    .execute(&context, args.clone(), CancellationToken::new())
                    .await
                    .unwrap_err();
                assert!(error.to_string().contains("synthetic capture"));
                expected.push((model.into(), if editing { "edit" } else { "generate" }));
                for extra in [
                    json!({"uncensored":true}),
                    json!({"lora":"uncensored.safetensors"}),
                    json!({"model_id":"direct:qwen3.8-27b"}),
                ] {
                    let mut overridden = args.clone();
                    overridden
                        .as_object_mut()
                        .unwrap()
                        .extend(extra.as_object().unwrap().clone());
                    assert!(
                        tool.execute(&context, overridden, CancellationToken::new())
                            .await
                            .is_err()
                    );
                }
                assert_eq!(*provider.0.lock().unwrap(), expected);
            }
        }
    }
    #[async_trait]
    impl InferenceProvider for Spy {
        async fn stream(
            &self,
            _: axiom_inference::InferenceRequest,
            _: tokio::sync::mpsc::Sender<axiom_inference::ProviderEvent>,
            _: CancellationToken,
        ) -> Result<axiom_inference::AssistantTurn> {
            unreachable!()
        }
        async fn edit_image(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &ImageContent,
            _: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedImage> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(AxiomError::Provider("synthetic capture".into()))
        }
    }
    #[tokio::test]
    async fn edit_resolution_rejects_another_conversations_image_before_provider_dispatch() {
        let provider = Arc::new(Spy(AtomicUsize::new(0)));
        let tool = ImageGenerationTool {
            provider: provider.clone(),
        };
        let context = ToolContext {
            model_id: "test-model".into(),
            session_id: SessionId::new(),
            cwd: PathBuf::from("/tmp"),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
        };
        for arguments in [
            json!({"prompt":"Make it blue", "image_id":null}),
            json!({"prompt":"Make it blue", "image_id":""}),
            json!({"prompt":"Make it blue", "image_id":"https://example.com/image.png"}),
            json!({"prompt":"Make it blue", "image_id":"img_ABCDEF0123456789abcdef0123456789"}),
            json!({"prompt":"   "}),
            json!({"prompt":"é".repeat(4097)}),
            json!({"prompt":"Make it blue", "image_ids":[]}),
        ] {
            assert!(
                tool.execute(&context, arguments, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
        let foreign = ImageCatalog::default();
        foreign.add_uploads("foreign", "turn", &[upload()]).unwrap();
        assert!(
            tool.execute(
                &context,
                json!({"reference_image_ids":[id(&foreign)],"prompt":"Make it blue"}),
                CancellationToken::new()
            )
            .await
            .is_err()
        );
        assert_eq!(provider.0.load(Ordering::SeqCst), 0);
        context
            .images
            .add_uploads(&context.session_id.to_string(), "turn", &[upload()])
            .unwrap();
        let error = tool
            .execute(
                &context,
                json!({"reference_image_ids":[id(&context.images)],"prompt":"Make it blue"}),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("synthetic capture"));
        assert_eq!(provider.0.load(Ordering::SeqCst), 1);
    }

    struct QueuedImageSpy {
        updates: Vec<axiom_inference::ImageGenerationProgress>,
    }

    #[async_trait]
    impl InferenceProvider for QueuedImageSpy {
        async fn stream(
            &self,
            _: axiom_inference::InferenceRequest,
            _: tokio::sync::mpsc::Sender<axiom_inference::ProviderEvent>,
            _: CancellationToken,
        ) -> Result<axiom_inference::AssistantTurn> {
            unreachable!()
        }

        async fn image_request_with_progress(
            &self,
            _: axiom_inference::ImageGenerationRequest<'_>,
            progress: tokio::sync::mpsc::Sender<axiom_inference::ImageGenerationProgress>,
            _: CancellationToken,
        ) -> Result<axiom_secure_client::GeneratedImage> {
            for update in &self.updates {
                progress.send(*update).await.unwrap();
            }
            Err(AxiomError::Provider("synthetic queued image".into()))
        }
    }

    #[tokio::test]
    async fn queued_image_progress_deduplicates_and_persists_eta_estimate() {
        use crate::app::{AppCommand, Origin, Runtime, TurnId};
        use crate::session::SessionStore;

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::in_memory().unwrap();
        let runtime = Runtime::new(64);
        let session_id = SessionId::new();
        let turn_id = TurnId::new();
        store
            .append_all(
                &runtime
                    .dispatch(AppCommand::CreateSession {
                        session_id: session_id.clone(),
                        cwd: dir.path().to_path_buf(),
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
                    .dispatch(AppCommand::StartImageGeneration {
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                    })
                    .await
                    .unwrap(),
            )
            .unwrap();

        let queued = axiom_inference::ImageGenerationProgress::queued(Some(
            axiom_inference::VideoQueueEstimate {
                position: 2,
                estimated_wait_seconds: Some(30),
            },
        ));
        let tool = ImageGenerationTool {
            provider: Arc::new(QueuedImageSpy {
                updates: vec![queued, queued],
            }),
        };
        let (events_tx, mut events_rx) = tokio::sync::mpsc::channel(16);
        let call_id = "image_call_1".to_owned();
        let context = ToolContext {
            model_id: "direct:qwen3.8-27b".into(),
            session_id: session_id.clone(),
            cwd: dir.path().to_path_buf(),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: Some(crate::tools::ToolProgress {
                call_id: call_id.clone(),
                events: events_tx,
            }),
            free_tier: false,
        };
        let err = tool
            .execute(
                &context,
                json!({"prompt": "A blue mug"}),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("synthetic queued image"));
        drop(context);

        let mut emitted = Vec::new();
        while let Some(event) = events_rx.recv().await {
            emitted.push(event);
        }
        assert_eq!(emitted.len(), 1);
        assert!(matches!(
            emitted[0],
            AppEvent::ImageGenerationProgress { progress, .. } if progress == queued
        ));

        for event in [
            AppEvent::ToolProposed {
                mcp_source: None,
                turn_id: turn_id.clone(),
                call_id: call_id.clone(),
                name: "generate".into(),
                arguments: json!({"prompt": "A blue mug"}),
            },
            AppEvent::ToolStarted {
                call_id: call_id.clone(),
                name: "generate".into(),
            },
            emitted.remove(0),
        ] {
            let env = runtime
                .emit_for_turn(session_id.clone(), &turn_id, event)
                .await
                .unwrap();
            store.append(&env).unwrap();
        }
        let page = store
            .thread_page_with_image_resources(&session_id, None, None, 50)
            .unwrap();
        let item = page
            .items
            .iter()
            .find(|i| i.external_id.as_ref() == Some(&call_id))
            .unwrap();
        assert_eq!(
            item.metadata["image_progress"],
            json!({"stage": "queued", "percent": 0})
        );
        assert_eq!(item.metadata["image_queue"]["estimatedWaitSeconds"], 30);
    }
}
