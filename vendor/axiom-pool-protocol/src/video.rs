//! Fixed H3 Ref2VA output presets bound to the grant, manifest and receipt.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const WIDTH: u32 = 768;
pub const HEIGHT: u32 = 768;
pub const FRAMES: u32 = 124;
pub const FPS: u32 = 24;
pub const STEPS: u64 = 8;
pub const MAX_BYTES: usize = 40 * 1024 * 1024;
pub const CHUNK_BYTES: usize = 192 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum VideoPreset {
    #[serde(rename = "h3-ref2va-768-v1")]
    H3Ref2va768V1,
    #[serde(rename = "h3-ref2va-1x1-5s-v2")]
    Square5s,
    #[serde(rename = "h3-ref2va-16x9-5s-v2")]
    Landscape5s,
    #[serde(rename = "h3-ref2va-9x16-5s-v2")]
    Portrait5s,
    #[serde(rename = "h3-ref2va-4x3-5s-v2")]
    FourThree5s,
    #[serde(rename = "h3-ref2va-3x4-5s-v2")]
    ThreeFour5s,
    #[serde(rename = "h3-ref2va-3x2-5s-v2")]
    ThreeTwo5s,
    #[serde(rename = "h3-ref2va-2x3-5s-v2")]
    TwoThree5s,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoSpec {
    pub preset: VideoPreset,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub fps: u32,
}

impl VideoPreset {
    /// Five-second presets implied by `video_multi_aspect: true` when no explicit
    /// `video_presets` list is signed (v2 client configs).
    pub const V2_MULTI_ASPECT: &'static [Self] =
        &[Self::Square5s, Self::Landscape5s, Self::Portrait5s];

    /// All qualified five-second Ref2VA presets supported by this protocol version.
    pub const ALL_FIVE_SECOND: &'static [Self] = &[
        Self::Square5s,
        Self::Landscape5s,
        Self::Portrait5s,
        Self::FourThree5s,
        Self::ThreeFour5s,
        Self::ThreeTwo5s,
        Self::TwoThree5s,
    ];

    pub fn is_five_second(self) -> bool {
        self != Self::H3Ref2va768V1
    }

    pub fn spec(self) -> VideoSpec {
        let (width, height, frames) = match self {
            Self::H3Ref2va768V1 => (WIDTH, HEIGHT, FRAMES),
            Self::Square5s => (768, 768, 5 * FPS),
            Self::Landscape5s => (1024, 576, 5 * FPS),
            Self::Portrait5s => (576, 1024, 5 * FPS),
            Self::FourThree5s => (896, 672, 5 * FPS),
            Self::ThreeFour5s => (672, 896, 5 * FPS),
            Self::ThreeTwo5s => (960, 640, 5 * FPS),
            Self::TwoThree5s => (640, 960, 5 * FPS),
        };
        VideoSpec {
            preset: self,
            width,
            height,
            frames,
            fps: FPS,
        }
    }

    pub fn validate_configured(
        video_generation: bool,
        video_multi_aspect: bool,
        presets: &[Self],
    ) -> Result<()> {
        ensure!(
            !video_multi_aspect || video_generation,
            "video presets require video generation"
        );
        if presets.is_empty() {
            return Ok(());
        }
        ensure!(
            video_generation && video_multi_aspect,
            "explicit video presets require video generation and multi-aspect support"
        );
        ensure!(
            presets.contains(&Self::Square5s),
            "explicit video presets must include the default 1:1 five-second preset"
        );
        for (index, preset) in presets.iter().enumerate() {
            ensure!(
                preset.is_five_second(),
                "explicit video presets must be five-second presets"
            );
            ensure!(
                !presets[..index].contains(preset),
                "duplicate video preset in configuration"
            );
        }
        Ok(())
    }

    pub fn effective(
        video_generation: bool,
        video_multi_aspect: bool,
        presets: &[Self],
    ) -> Vec<Self> {
        if !video_generation {
            Vec::new()
        } else if !presets.is_empty() {
            presets.to_vec()
        } else if video_multi_aspect {
            Self::V2_MULTI_ASPECT.to_vec()
        } else {
            vec![Self::H3Ref2va768V1]
        }
    }
}
impl VideoSpec {
    pub fn validate(&self) -> Result<()> {
        ensure!(*self == self.preset.spec(), "unsupported video geometry");
        Ok(())
    }
}
