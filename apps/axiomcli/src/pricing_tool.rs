//! Read-only live pricing lookup tool for images, videos, and chat models.
use crate::{
    AxiomError, Result,
    policy::{Effect, ToolAccess},
    provider::InferenceProvider,
    tools::{Tool, ToolContext, ToolResult},
};
use async_trait::async_trait;
use axiom_inference::ImageQuality;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_CHAT_MODELS: usize = 64;

pub struct GetPricingTool {
    pub provider: Arc<dyn InferenceProvider>,
}

/// Exact integer ceiling division for `(pixels * steps * rate_per_mp_step) / 1_000_000`,
/// matching `axiom_api.pool.pricing.charge`.
#[must_use]
pub(crate) fn image_variable_microusd(width: u32, height: u32, steps: u32, rate: u64) -> u64 {
    let numerator = u128::from(width) * u128::from(height) * u128::from(steps) * u128::from(rate);
    let total = numerator.div_ceil(1_000_000);
    u64::try_from(total).unwrap_or(u64::MAX)
}

/// Exact USD string from integer microdollars with at least 2 decimal places and
/// no unnecessary trailing zeros (for example `50_000 -> "$0.05"`, `7_865 -> "$0.007865"`).
#[must_use]
pub(crate) fn format_usd_microusd(microusd: u64) -> String {
    let dollars = microusd / 1_000_000;
    let frac = microusd % 1_000_000;
    let frac_str = format!("{frac:06}");
    let trimmed = frac_str.trim_end_matches('0');
    let visible = if trimmed.len() < 2 {
        &frac_str[..2]
    } else {
        trimmed
    };
    format!("${dollars}.{visible}")
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum PricingCategory {
    #[default]
    All,
    Image,
    Video,
    Chat,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetPricingArguments {
    #[serde(default)]
    category: PricingCategory,
    aspect_ratio: Option<String>,
    model_id: Option<String>,
}

#[async_trait]
impl Tool for GetPricingTool {
    fn name(&self) -> &'static str {
        "get_pricing"
    }

    fn description(&self) -> &'static str {
        "Get live AstreaAI USD pricing for images (by quality and aspect ratio), videos (by duration), and chat models (per 1M tokens). Call when asked about costs."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "category": {
                    "type": "string",
                    "enum": ["all", "image", "video", "chat"]
                },
                "aspect_ratio": {
                    "type": "string",
                    "description": "Optional image ratio, e.g. '1:1' or '16:9'."
                },
                "model_id": {
                    "type": "string",
                    "maxLength": 128,
                    "description": "Optional chat model filter."
                }
            },
            "additionalProperties": false
        })
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Info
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
        let args: GetPricingArguments = serde_json::from_value(arguments).map_err(|_| {
            AxiomError::Tool(
                "get_pricing accepts optional category ('all', 'image', 'video', 'chat'), aspect_ratio, and model_id."
                    .into(),
            )
        })?;
        if args
            .model_id
            .as_ref()
            .is_some_and(|filter| filter.len() > 128 || filter.chars().any(char::is_control))
        {
            return Err(AxiomError::Tool(
                "model_id filter must be at most 128 printable characters.".into(),
            ));
        }

        let direct = self.provider.direct_capabilities();
        let mut payload = serde_json::Map::new();
        payload.insert("currency".into(), json!("USD"));
        payload.insert(
            "account_tier".into(),
            json!(if context.free_tier { "free" } else { "paid" }),
        );

        if matches!(args.category, PricingCategory::All | PricingCategory::Image) {
            let image_section = self
                .build_image_pricing(
                    &direct,
                    context.free_tier,
                    args.aspect_ratio.as_deref(),
                    &cancellation,
                )
                .await?;
            payload.insert("image".into(), image_section);
        }

        if matches!(args.category, PricingCategory::All | PricingCategory::Video) {
            let video_section = self
                .build_video_pricing(&direct, context.free_tier, &cancellation)
                .await?;
            payload.insert("video".into(), video_section);
        }

        if matches!(args.category, PricingCategory::All | PricingCategory::Chat) {
            let chat_section = self
                .build_chat_pricing(&context.model_id, args.model_id.as_deref(), &cancellation)
                .await?;
            payload.insert("chat".into(), chat_section);
        }

        Ok(ToolResult::success(serde_json::to_string(&Value::Object(
            payload,
        ))?))
    }
}

impl GetPricingTool {
    async fn build_image_pricing(
        &self,
        direct: &axiom_inference::DirectMediaCapabilities,
        free_tier: bool,
        requested_ratio: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        if !direct.image_generation {
            return Ok(json!({
                "available": false,
                "pricing_model": "unavailable",
            }));
        }

        let runtime = match self
            .provider
            .image_capabilities(cancellation.child_token())
            .await
        {
            Ok(policy) if policy.validate().is_ok() => policy,
            Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
            Ok(_) | Err(_) => {
                let mut fallback = axiom_inference::ImageRuntimePolicy::default();
                if direct.image_quality_modes {
                    fallback
                        .extensions
                        .insert("image_quality_modes".into(), json!(true));
                }
                if direct.image_ultra_enabled {
                    fallback
                        .extensions
                        .insert("image_ultra_enabled".into(), json!(true));
                }
                fallback
            }
        };

        let ratio = match requested_ratio {
            Some(r) => {
                if !runtime
                    .image
                    .aspect_ratios
                    .iter()
                    .any(|allowed| allowed == r)
                {
                    return Err(AxiomError::Tool(format!(
                        "Unsupported image aspect_ratio '{r}'. Supported aspect ratios: {}.",
                        runtime.image.aspect_ratios.join(", ")
                    )));
                }
                r.to_owned()
            }
            None => runtime.image.default_aspect_ratio.clone(),
        };

        let mp_rate = direct.image_microusd_per_megapixel_step.filter(|&r| r > 0);
        let flat_price = direct.image_price_microusd.filter(|&p| p > 0);
        let pricing_model = if mp_rate.is_some() {
            "per_megapixel_step"
        } else if flat_price.is_some() {
            "flat_per_request"
        } else {
            "unavailable"
        };

        let quality_modes = runtime.quality_modes() || direct.image_quality_modes;
        let ultra_enabled =
            quality_modes && (runtime.ultra_enabled() || direct.image_ultra_enabled);

        let mut modes = Vec::new();
        if quality_modes {
            let mut qualities = vec![ImageQuality::Fast, ImageQuality::Quality];
            if ultra_enabled {
                qualities.push(ImageQuality::Ultra);
            }
            for quality in qualities {
                let dims = runtime
                    .dimensions_for_quality(&ratio, quality)
                    .map_err(|e| AxiomError::Tool(e.into()))?;
                let steps = quality.steps();
                let microusd = if let Some(rate) = mp_rate {
                    Some(
                        image_variable_microusd(dims.width, dims.height, steps, rate)
                            .saturating_add(flat_price.unwrap_or(0)),
                    )
                } else {
                    flat_price
                };
                let requires_paid = quality != ImageQuality::Fast;
                let available_on_account = !free_tier || !requires_paid;
                modes.push(json!({
                    "quality": quality.as_str(),
                    "steps": steps,
                    "width": dims.width,
                    "height": dims.height,
                    "microusd": microusd,
                    "usd": microusd.map(format_usd_microusd),
                    "requires_paid": requires_paid,
                    "available_on_account": available_on_account,
                }));
            }
        } else {
            let dims = runtime
                .generation_dimensions(&ratio)
                .map_err(|e| AxiomError::Tool(e.into()))?;
            let steps = 8_u32;
            let microusd = if let Some(rate) = mp_rate {
                Some(
                    image_variable_microusd(dims.width, dims.height, steps, rate)
                        .saturating_add(flat_price.unwrap_or(0)),
                )
            } else {
                flat_price
            };
            modes.push(json!({
                "quality": "standard",
                "steps": steps,
                "width": dims.width,
                "height": dims.height,
                "microusd": microusd,
                "usd": microusd.map(format_usd_microusd),
                "requires_paid": false,
                "available_on_account": true,
            }));
        }

        let default_quality = if quality_modes {
            if free_tier { "fast" } else { "quality" }
        } else {
            "standard"
        };

        let note = if mp_rate.is_some() {
            if free_tier && quality_modes {
                "Image cost scales with output pixel count and inference steps (ceil(width * height * steps * microusd_per_megapixel_step / 1_000_000)), so prices vary slightly by aspect ratio. Free accounts use Fast mode; upgrading to a paid plan or purchasing paid credits unlocks Quality mode."
            } else {
                "Image cost scales with output pixel count and inference steps (ceil(width * height * steps * microusd_per_megapixel_step / 1_000_000)), so prices vary slightly by aspect ratio."
            }
        } else if flat_price.is_some() {
            "Flat price per generated or edited image."
        } else {
            "Live image pricing metadata is currently unavailable."
        };

        Ok(json!({
            "available": true,
            "pricing_model": pricing_model,
            "microusd_per_megapixel_step": mp_rate,
            "flat_request_microusd": flat_price,
            "aspect_ratio": ratio,
            "default_aspect_ratio": runtime.image.default_aspect_ratio,
            "supported_aspect_ratios": runtime.image.aspect_ratios,
            "quality_modes_enabled": quality_modes,
            "default_quality": default_quality,
            "modes": modes,
            "note": note,
        }))
    }

    async fn build_video_pricing(
        &self,
        direct: &axiom_inference::DirectMediaCapabilities,
        free_tier: bool,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        if !direct.video_generation {
            return Ok(json!({
                "available": false,
                "pricing_model": "unavailable",
            }));
        }

        let video_policy = match self
            .provider
            .video_capabilities(cancellation.child_token())
            .await
        {
            Ok(policy) if policy.validate().is_ok() => Some(policy),
            Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
            Ok(_) | Err(_) => None,
        };

        let per_second = video_policy
            .as_ref()
            .and_then(|p| p.price_microusd_per_second)
            .or(direct.video_price_microusd_per_second)
            .filter(|&r| r > 0);
        let flat_clip = video_policy
            .as_ref()
            .and_then(|p| p.price_microusd)
            .or(direct.video_price_microusd)
            .filter(|&p| p > 0);
        let durations = video_policy
            .as_ref()
            .map(axiom_inference::VideoRuntimePolicy::available_durations)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                if direct.video_durations_seconds.is_empty() {
                    vec![5]
                } else {
                    direct.video_durations_seconds.clone()
                }
            });

        let pricing_model = if per_second.is_some() {
            "per_second"
        } else if flat_clip.is_some() {
            "flat_per_clip"
        } else {
            "unavailable"
        };

        let duration_entries: Vec<Value> = durations
            .iter()
            .map(|&seconds| {
                let microusd = if let Some(rate) = per_second {
                    Some(rate.saturating_mul(u64::from(seconds)))
                } else {
                    flat_clip
                };
                let requires_paid = seconds > 5;
                let available_on_account = !free_tier || !requires_paid;
                json!({
                    "seconds": seconds,
                    "microusd": microusd,
                    "usd": microusd.map(format_usd_microusd),
                    "requires_paid": requires_paid,
                    "available_on_account": available_on_account,
                })
            })
            .collect();

        Ok(json!({
            "available": true,
            "pricing_model": pricing_model,
            "microusd_per_second": per_second,
            "usd_per_second": per_second.map(format_usd_microusd),
            "flat_clip_microusd": if per_second.is_none() { flat_clip } else { None },
            "flat_clip_usd": if per_second.is_none() { flat_clip.map(format_usd_microusd) } else { None },
            "durations": duration_entries,
        }))
    }

    async fn build_chat_pricing(
        &self,
        active_model_id: &str,
        filter: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        let models = match self
            .provider
            .models_for_inference(cancellation.child_token())
            .await
        {
            Ok(models) => models,
            Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
            Err(_) => {
                return Ok(json!({
                    "available": false,
                    "active_model_id": active_model_id,
                    "models": [],
                }));
            }
        };

        let needle = filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let entries: Vec<Value> = models
            .into_iter()
            .filter(|m| {
                let Some(ref q) = needle else {
                    return true;
                };
                m.id.to_lowercase().contains(q)
                    || m.label.to_lowercase().contains(q)
                    || m.short_label.to_lowercase().contains(q)
                    || m.upstream_model.to_lowercase().contains(q)
            })
            .take(MAX_CHAT_MODELS)
            .map(|m| {
                let input = m.input_price_microusd_per_million_tokens;
                let output = m.output_price_microusd_per_million_tokens;
                json!({
                    "id": m.id,
                    "label": m.label,
                    "provider": m.provider_label,
                    "active": m.id == active_model_id,
                    "input_microusd_per_million_tokens": input,
                    "input_usd_per_million_tokens": input.map(format_usd_microusd),
                    "output_microusd_per_million_tokens": output,
                    "output_usd_per_million_tokens": output.map(format_usd_microusd),
                })
            })
            .collect();

        Ok(json!({
            "available": true,
            "active_model_id": active_model_id,
            "models": entries,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{PermissionProfile, SessionId},
        image_tool::ImageCatalog,
        provider::ProviderEvent,
        video_tool::VideoCatalog,
    };
    use axiom_inference::{
        AssistantTurn, DirectMediaCapabilities, ImageRuntimePolicy, InferenceRequest, ModelInfo,
        VideoAspectRatio, VideoRuntimePolicy,
    };

    struct PricingTestProvider {
        caps: DirectMediaCapabilities,
        image_policy: ImageRuntimePolicy,
        video_policy: Option<VideoRuntimePolicy>,
        models: Vec<ModelInfo>,
    }

    #[async_trait]
    impl InferenceProvider for PricingTestProvider {
        fn has_image_service(&self) -> bool {
            self.caps.image_generation
        }

        fn direct_capabilities(&self) -> DirectMediaCapabilities {
            self.caps.clone()
        }

        async fn image_capabilities(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<ImageRuntimePolicy> {
            Ok(self.image_policy.clone())
        }

        async fn video_capabilities(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<VideoRuntimePolicy> {
            self.video_policy
                .clone()
                .ok_or_else(|| AxiomError::Provider("no video".into()))
        }

        async fn models(&self, _cancellation: CancellationToken) -> Result<Vec<ModelInfo>> {
            Ok(self.models.clone())
        }

        async fn stream(
            &self,
            _request: InferenceRequest,
            _events: tokio::sync::mpsc::Sender<ProviderEvent>,
            _cancellation: CancellationToken,
        ) -> Result<AssistantTurn> {
            unreachable!()
        }
    }

    fn test_context(free_tier: bool) -> ToolContext {
        ToolContext {
            session_id: SessionId::new(),
            model_id: "tinfoil:kimi-k2-5".into(),
            cwd: std::env::temp_dir(),
            permission_profile: PermissionProfile::Web,
            images: ImageCatalog::default(),
            videos: VideoCatalog::default(),
            progress: None,
            free_tier,
        }
    }

    #[test]
    fn format_usd_and_variable_image_math_match_backend_contract() {
        assert_eq!(format_usd_microusd(0), "$0.00");
        assert_eq!(format_usd_microusd(10_000), "$0.01");
        assert_eq!(format_usd_microusd(50_000), "$0.05");
        assert_eq!(format_usd_microusd(440_000), "$0.44");
        assert_eq!(format_usd_microusd(1_320_000), "$1.32");
        assert_eq!(format_usd_microusd(7_865), "$0.007865");
        assert_eq!(format_usd_microusd(24_576), "$0.024576");

        // 1280x1280 at 600 microUSD / MP-step:
        // Fast (8 steps): ceil(1_638_400 * 8 * 600 / 1_000_000) = 7_865
        assert_eq!(image_variable_microusd(1280, 1280, 8, 600), 7_865);
        // Quality (25 steps): ceil(1_638_400 * 25 * 600 / 1_000_000) = 24_576
        assert_eq!(image_variable_microusd(1280, 1280, 25, 600), 24_576);
        // Ultra (2048x2048, 25 steps): ceil(4_194_304 * 25 * 600 / 1_000_000) = 62_915
        assert_eq!(image_variable_microusd(2048, 2048, 25, 600), 62_915);
    }

    #[tokio::test]
    async fn get_pricing_returns_live_megapixel_step_image_video_and_chat_prices() {
        let mut image_policy = ImageRuntimePolicy::default();
        image_policy.image.default_aspect_ratio = "1:1".into();
        image_policy
            .extensions
            .insert("image_quality_modes".into(), json!(true));
        let tool = GetPricingTool {
            provider: Arc::new(PricingTestProvider {
                caps: DirectMediaCapabilities {
                    chat: true,
                    image_generation: true,
                    image_price_microusd: None,
                    image_quality_modes: true,
                    image_ultra_enabled: false,
                    image_microusd_per_megapixel_step: Some(600),
                    video_generation: true,
                    video_aspect_ratios: vec![
                        VideoAspectRatio::Square,
                        VideoAspectRatio::Landscape,
                    ],
                    video_durations_seconds: vec![3, 5, 8, 10],
                    video_price_microusd: Some(50_000),
                    video_price_microusd_per_second: Some(10_000),
                    video_price_version: Some("vid-v3".into()),
                },
                image_policy,
                video_policy: None,
                models: vec![ModelInfo {
                    id: "tinfoil:kimi-k2-5".into(),
                    label: "Kimi K2.5".into(),
                    short_label: "Kimi K2.5".into(),
                    provider_id: "tinfoil".into(),
                    provider_label: "Tinfoil".into(),
                    upstream_model: "kimi-k2-5".into(),
                    input_price_microusd_per_million_tokens: Some(440_000),
                    output_price_microusd_per_million_tokens: Some(1_320_000),
                    ..ModelInfo::default()
                }],
            }),
        };

        let result = tool
            .execute(&test_context(false), json!({}), CancellationToken::new())
            .await
            .unwrap();
        let body: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(body["account_tier"], "paid");
        assert_eq!(body["image"]["pricing_model"], "per_megapixel_step");
        assert_eq!(body["image"]["default_quality"], "quality");
        assert_eq!(body["image"]["modes"][0]["quality"], "fast");
        assert_eq!(body["image"]["modes"][0]["microusd"], 7_865);
        assert_eq!(body["image"]["modes"][0]["usd"], "$0.007865");
        assert_eq!(body["image"]["modes"][1]["quality"], "quality");
        assert_eq!(body["image"]["modes"][1]["microusd"], 24_576);
        assert_eq!(body["image"]["modes"][1]["usd"], "$0.024576");
        assert_eq!(body["image"]["modes"][1]["available_on_account"], true);
        assert_eq!(body["video"]["usd_per_second"], "$0.01");
        assert_eq!(body["video"]["durations"][3]["seconds"], 10);
        assert_eq!(body["video"]["durations"][3]["usd"], "$0.10");
        assert_eq!(body["video"]["durations"][3]["available_on_account"], true);
        assert_eq!(body["chat"]["models"][0]["active"], true);
        assert_eq!(
            body["chat"]["models"][0]["input_usd_per_million_tokens"],
            "$0.44"
        );
        assert_eq!(
            body["chat"]["models"][0]["output_usd_per_million_tokens"],
            "$1.32"
        );

        // Free tier marks Quality images and 8s/10s video as paid-only and defaults to Fast.
        let free = tool
            .execute(&test_context(true), json!({}), CancellationToken::new())
            .await
            .unwrap();
        let free_body: Value = serde_json::from_str(&free.content).unwrap();
        assert_eq!(free_body["account_tier"], "free");
        assert_eq!(free_body["image"]["default_quality"], "fast");
        assert_eq!(free_body["image"]["modes"][0]["available_on_account"], true);
        assert_eq!(
            free_body["image"]["modes"][1]["available_on_account"],
            false
        );
        assert_eq!(
            free_body["video"]["durations"][1]["available_on_account"],
            true
        );
        assert_eq!(
            free_body["video"]["durations"][2]["available_on_account"],
            false
        );
    }

    #[tokio::test]
    async fn get_pricing_handles_flat_legacy_pricing_unavailable_rates_and_bad_ratio() {
        let mut image_policy = ImageRuntimePolicy::default();
        image_policy.image.default_aspect_ratio = "1:1".into();
        let tool = GetPricingTool {
            provider: Arc::new(PricingTestProvider {
                caps: DirectMediaCapabilities {
                    image_generation: true,
                    image_price_microusd: Some(8_000),
                    video_generation: false,
                    ..DirectMediaCapabilities::default()
                },
                image_policy,
                video_policy: None,
                models: vec![],
            }),
        };

        let result = tool
            .execute(
                &test_context(false),
                json!({ "category": "image", "aspect_ratio": "16:9" }),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(body["image"]["pricing_model"], "flat_per_request");
        assert_eq!(body["image"]["aspect_ratio"], "16:9");
        assert_eq!(body["image"]["modes"][0]["microusd"], 8_000);
        assert_eq!(body["image"]["modes"][0]["usd"], "$0.008");
        assert!(body.get("video").is_none());
        assert!(body.get("chat").is_none());

        let err = tool
            .execute(
                &test_context(false),
                json!({ "category": "image", "aspect_ratio": "99:1" }),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Unsupported image aspect_ratio"));
    }
}
