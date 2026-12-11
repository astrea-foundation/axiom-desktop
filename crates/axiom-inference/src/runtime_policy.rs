//! Publisher-authorized backend settings, bounded by installed client capabilities.
use crate::{ImageDimensions, MAX_GENERATED_IMAGE_PIXELS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRuntimePolicy {
    pub protocol: u32,
    pub minimum_client: u32,
    pub required_features: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extensions: std::collections::BTreeMap<String, serde_json::Value>,
    pub image: ImageRuntimeSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRuntimeSettings {
    pub default_aspect_ratio: String,
    pub aspect_ratios: Vec<String>,
    pub max_pixels: u64,
    pub max_references: usize,
    pub sampler: String,
    pub cfg: f64,
    pub sigmas: Vec<f64>,
    pub uncensored_models: Vec<String>,
    pub lora: Option<RuntimeLora>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLora {
    pub name: String,
    pub sha256: String,
    pub strength: f64,
    pub patches: usize,
}

impl Default for ImageRuntimePolicy {
    fn default() -> Self {
        Self {
            protocol: 1,
            minimum_client: 1,
            required_features: vec![],
            extensions: std::collections::BTreeMap::default(),
            image: ImageRuntimeSettings {
                default_aspect_ratio: "2:3".into(),
                aspect_ratios: [
                    "1:1", "2:3", "3:2", "3:4", "4:3", "9:16", "16:9", "1:2", "2:1", "9:21", "21:9",
                ]
                .map(str::to_owned)
                .to_vec(),
                max_pixels: MAX_GENERATED_IMAGE_PIXELS,
                max_references: 5,
                sampler: "euler".into(),
                cfg: 1.0,
                sigmas: vec![
                    1.0, 0.978_453, 0.95418, 0.926_626, 0.89508, 0.845_148, 0.704_534, 0.414_568,
                    0.0,
                ],
                uncensored_models: vec![],
                lora: None,
            },
        }
    }
}

impl ImageRuntimePolicy {
    pub fn validate(&self) -> Result<(), &'static str> {
        let bad = "Unsupported image runtime policy. Update Axiom before generating.";
        let p = &self.image;
        if self.protocol != 1
            || self.minimum_client != 1
            || !self.required_features.is_empty()
            || self.extensions.len() > 32
            || serde_json::to_vec(&self.extensions).map_or(true, |v| v.len() > 8192)
            || self
                .extensions
                .get("reference_uses_default_size")
                .is_some_and(|v| !v.is_boolean())
            || !(256 * 256..=MAX_GENERATED_IMAGE_PIXELS).contains(&p.max_pixels)
            || p.max_references > 5
            || p.aspect_ratios.is_empty()
            || p.aspect_ratios.len() > 32
            || !p.aspect_ratios.contains(&p.default_aspect_ratio)
            || !["euler", "heun", "dpmpp_2m"].contains(&p.sampler.as_str())
            || !p.cfg.is_finite()
            || !(0.0..=20.0).contains(&p.cfg)
            || !(2..=65).contains(&p.sigmas.len())
            || p.sigmas.first() != Some(&1.0)
            || p.sigmas.last() != Some(&0.0)
            || p.sigmas
                .iter()
                .any(|s| !s.is_finite() || !(0.0..=1.0).contains(s))
            || p.sigmas.windows(2).any(|s| s[0] <= s[1])
            || p.uncensored_models.len() > 32
        {
            return Err(bad);
        }
        let mut seen = std::collections::BTreeSet::new();
        for ratio in &p.aspect_ratios {
            if !seen.insert(ratio) {
                return Err(bad);
            }
            self.dimensions(ratio)?;
        }
        seen.clear();
        for model in &p.uncensored_models {
            if !seen.insert(model)
                || model.len() > 170
                || !model.contains(':')
                || !model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-:._".contains(&b))
            {
                return Err(bad);
            }
        }
        if let Some(lora) = &p.lora
            && (lora.name.len() > 122
                || !lora.name.ends_with(".safetensors")
                || !lora
                    .name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                || !lora
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                || lora.sha256.len() != 64
                || !lora
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || !lora.strength.is_finite()
                || !(0.0..=2.0).contains(&lora.strength)
                || !(1..=4096).contains(&lora.patches))
        {
            return Err(bad);
        }
        Ok(())
    }

    #[must_use]
    pub fn references_use_default_size(&self) -> bool {
        self.extensions
            .get("reference_uses_default_size")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    pub fn dimensions(&self, ratio: &str) -> Result<ImageDimensions, &'static str> {
        self.dimensions_with_limit(ratio, self.image.max_pixels)
    }

    #[must_use]
    pub fn generation_pixel_limit(&self) -> u64 {
        self.image.max_pixels.min(1536 * 1536)
    }

    pub fn generation_dimensions(&self, ratio: &str) -> Result<ImageDimensions, &'static str> {
        // Custom policies can admit an exact ratio whose smallest grid exceeds
        // the default generation area.
        self.dimensions_with_limit(ratio, self.generation_pixel_limit())
            .or_else(|_| self.dimensions(ratio))
    }

    fn dimensions_with_limit(
        &self,
        ratio: &str,
        max_pixels: u64,
    ) -> Result<ImageDimensions, &'static str> {
        let bad = "Unsupported image aspect ratio.";
        if !self.image.aspect_ratios.iter().any(|r| r == ratio) {
            return Err(bad);
        }
        let (w, h) = ratio.split_once(':').ok_or(bad)?;
        let parse = |s: &str| -> Result<u64, &'static str> {
            if s.is_empty()
                || s.len() > 2
                || s.starts_with('0')
                || !s.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(bad);
            }
            s.parse().map_err(|_| bad)
        };
        let (mut w, mut h) = (parse(w)?, parse(h)?);
        if w > h * 4 || h > w * 4 {
            return Err(bad);
        }
        let (mut a, mut b) = (w, h);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        w /= a;
        h /= a;
        let scale = (max_pixels / (1024 * w * h)).isqrt();
        if scale == 0 || w.min(h) * scale * 32 < 256 {
            return Err(bad);
        }
        let size = ImageDimensions {
            width: u32::try_from(w * scale * 32).map_err(|_| bad)?,
            height: u32::try_from(h * scale * 32).map_err(|_| bad)?,
        };
        size.validate().map_err(|_| bad)?;
        Ok(size)
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub enum VideoAspectRatio {
    #[default]
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "16:9")]
    Landscape,
    #[serde(rename = "9:16")]
    Portrait,
    #[serde(rename = "4:3")]
    FourThree,
    #[serde(rename = "3:4")]
    ThreeFour,
    #[serde(rename = "3:2")]
    ThreeTwo,
    #[serde(rename = "2:3")]
    TwoThree,
}

impl VideoAspectRatio {
    /// All qualified five-second video aspect ratios supported by this client.
    pub const ALL_FIVE_SECOND: &'static [Self] = &[
        Self::Square,
        Self::Landscape,
        Self::Portrait,
        Self::FourThree,
        Self::ThreeFour,
        Self::ThreeTwo,
        Self::TwoThree,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Square => "1:1",
            Self::Landscape => "16:9",
            Self::Portrait => "9:16",
            Self::FourThree => "4:3",
            Self::ThreeFour => "3:4",
            Self::ThreeTwo => "3:2",
            Self::TwoThree => "2:3",
        }
    }

    #[must_use]
    pub const fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Square => (768, 768),
            Self::Landscape => (1024, 576),
            Self::Portrait => (576, 1024),
            Self::FourThree => (896, 672),
            Self::ThreeFour => (672, 896),
            Self::ThreeTwo => (960, 640),
            Self::TwoThree => (640, 960),
        }
    }

    #[must_use]
    pub fn available(video_enabled: bool, multi_aspect: bool) -> &'static [Self] {
        match (video_enabled, multi_aspect) {
            (false, _) => &[],
            (true, false) => &[Self::Square],
            (true, true) => &[Self::Square, Self::Landscape, Self::Portrait],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoRuntimePolicy {
    pub preset: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub fps: u32,
    pub max_references: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aspect_ratios: Vec<VideoAspectRatio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_version: Option<String>,
}

impl Default for VideoRuntimePolicy {
    fn default() -> Self {
        Self {
            preset: "h3-ref2va-768-v1".into(),
            width: 768,
            height: 768,
            frames: 124,
            fps: 24,
            max_references: 2,
            aspect_ratios: Vec::new(),
            price_microusd: None,
            price_version: None,
        }
    }
}

impl VideoRuntimePolicy {
    #[must_use]
    pub fn five_second_presets() -> Self {
        Self {
            preset: "h3-ref2va-1x1-5s-v2".into(),
            frames: 120,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn aspect_ratios(&self) -> &[VideoAspectRatio] {
        if !self.aspect_ratios.is_empty() {
            &self.aspect_ratios
        } else {
            VideoAspectRatio::available(true, self.preset == "h3-ref2va-1x1-5s-v2")
        }
    }

    /// Exact whole-second duration advertised by this worker, when available.
    #[must_use]
    pub fn duration_seconds(&self) -> Option<u32> {
        self.frames
            .checked_div(self.fps)
            .filter(|seconds| *seconds * self.fps == self.frames)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let bad = "Unsupported video runtime policy. Update Axiom before generating.";
        if !matches!(
            (self.preset.as_str(), self.frames),
            ("h3-ref2va-768-v1", 124) | ("h3-ref2va-1x1-5s-v2", 120)
        ) || self.width != 768
            || self.height != 768
            || self.fps != 24
            || self.max_references != 2
        {
            return Err(bad);
        }
        if !self.aspect_ratios.is_empty() {
            if !self.aspect_ratios.contains(&VideoAspectRatio::Square) {
                return Err(bad);
            }
            if self.preset == "h3-ref2va-768-v1" && self.aspect_ratios != [VideoAspectRatio::Square]
            {
                return Err(bad);
            }
            for (index, ratio) in self.aspect_ratios.iter().enumerate() {
                if self.aspect_ratios[..index].contains(ratio) {
                    return Err(bad);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectMediaCapabilities {
    pub chat: bool,
    pub image_generation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_price_microusd: Option<u64>,
    pub video_generation: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_aspect_ratios: Vec<VideoAspectRatio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_uses_the_smaller_of_the_default_and_the_policy_limit() {
        let mut runtime = ImageRuntimePolicy::default();
        assert_eq!(runtime.dimensions("1:1").unwrap().width, 2048);
        assert_eq!(runtime.generation_dimensions("1:1").unwrap().width, 1536);
        runtime.image.max_pixels = 1024 * 1024;
        runtime.validate().unwrap();
        assert_eq!(runtime.generation_dimensions("1:1").unwrap().width, 1024);
    }

    #[test]
    fn custom_policy_ratios_that_require_more_pixels_remain_usable() {
        let mut runtime = ImageRuntimePolicy::default();
        runtime.image.aspect_ratios.push("99:25".into());
        runtime.image.default_aspect_ratio = "99:25".into();
        runtime.validate().unwrap();
        assert_eq!(
            runtime.generation_dimensions("99:25").unwrap(),
            ImageDimensions {
                width: 3168,
                height: 800,
            }
        );
    }

    #[test]
    fn reference_default_size_is_explicit_and_rejects_malformed_policy_values() {
        let mut runtime = ImageRuntimePolicy::default();
        assert!(!runtime.references_use_default_size());
        runtime.extensions.insert(
            "reference_uses_default_size".into(),
            serde_json::json!(true),
        );
        runtime.validate().unwrap();
        assert!(runtime.references_use_default_size());
        runtime.extensions.insert(
            "reference_uses_default_size".into(),
            serde_json::json!("true"),
        );
        assert!(runtime.validate().is_err());
    }
}
