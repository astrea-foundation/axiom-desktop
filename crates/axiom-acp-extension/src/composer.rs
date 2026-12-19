//! Composer mode extension requests, responses, and streaming notifications.

use agent_client_protocol::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ComposerMediaKind {
    Image,
    Video,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ComposerAssetVariant {
    Full,
    Thumbnail,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/composer/capabilities", response = ComposerCapabilitiesResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerCapabilitiesRequest {}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ComposerImageQuality {
    Fast,
    Quality,
    Ultra,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse,
)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct ComposerCapabilitiesResponse {
    pub image_generation: bool,
    #[serde(default)]
    pub image_aspect_ratios: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_price_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_quality_modes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_ultra_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_microusd_per_megapixel_step: Option<u64>,
    pub video_generation: bool,
    #[serde(default)]
    pub video_aspect_ratios: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_duration_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_durations_seconds: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_microusd_per_second: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ComposerHistoryItem {
    pub id: String,
    pub kind: ComposerMediaKind,
    pub prompt: String,
    pub aspect_ratio: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    pub sha256: String,
    pub created_at: u64,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/composer/history", response = ListComposerHistoryResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListComposerHistoryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse,
)]
#[serde(rename_all = "camelCase")]
pub struct ListComposerHistoryResponse {
    pub items: Vec<ComposerHistoryItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/composer/readAsset", response = ReadComposerAssetResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadComposerAssetRequest {
    pub item_id: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<ComposerAssetVariant>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ReadComposerAssetResponse {
    pub data: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<ComposerAssetVariant>,
}

impl std::fmt::Debug for ReadComposerAssetResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadComposerAssetResponse")
            .field("mime_type", &self.mime_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("sha256", &self.sha256)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/composer/delete", response = DeleteComposerItemResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteComposerItemRequest {
    pub item_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeleteComposerItemResponse {
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/composer/rewrite", response = ComposerRewriteResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerRewriteRequest {
    pub request_id: String,
    pub kind: ComposerMediaKind,
    pub prompt: String,
    pub model_id: String,
    pub aspect_ratio: String,
    pub reference_count: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ComposerReferenceImage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ComposerRewriteResponse {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcNotification)]
#[notification(method = "_axiom/composer/rewriteDelta")]
#[serde(rename_all = "camelCase")]
pub struct ComposerRewriteDeltaNotification {
    pub request_id: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerReferenceImage {
    pub name: String,
    pub mime_type: String,
    pub data: String,
}

impl std::fmt::Debug for ComposerReferenceImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposerReferenceImage")
            .field("name", &self.name)
            .field("mime_type", &self.mime_type)
            .field("data_len", &self.data.len())
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/composer/generate", response = ComposerGenerateResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerGenerateRequest {
    pub request_id: String,
    pub kind: ComposerMediaKind,
    pub prompt: String,
    pub aspect_ratio: String,
    #[serde(default)]
    pub references: Vec<ComposerReferenceImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_quality: Option<ComposerImageQuality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_duration_seconds: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ComposerGenerateResponse {
    pub item: ComposerHistoryItem,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcNotification)]
#[notification(method = "_axiom/composer/generateProgress")]
#[serde(rename_all = "camelCase")]
pub struct ComposerGenerateProgressNotification {
    pub request_id: String,
    pub stage: String,
    pub percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_estimated_wait_seconds: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/composer/cancel", response = ComposerCancelResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerCancelRequest {
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ComposerCancelResponse {
    pub cancelled: bool,
}
