//! The measured H3 Ref2VA preset. All dimensions and the price unit are fixed.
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
        VideoSpec {
            preset: self,
            width: WIDTH,
            height: HEIGHT,
            frames: FRAMES,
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
