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
    pub fn spec(self) -> VideoSpec {
        let (width, height, frames) = match self {
            Self::H3Ref2va768V1 => (WIDTH, HEIGHT, FRAMES),
            Self::Square5s => (768, 768, 5 * FPS),
            Self::Landscape5s => (1024, 576, 5 * FPS),
            Self::Portrait5s => (576, 1024, 5 * FPS),
        };
        VideoSpec {
            preset: self,
            width,
            height,
            frames,
            fps: FPS,
        }
    }
}
impl VideoSpec {
    pub fn validate(&self) -> Result<()> {
        ensure!(*self == self.preset.spec(), "unsupported video geometry");
        Ok(())
    }
}
