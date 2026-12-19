//! In-memory ISO-BMFF (MP4) AVC demuxing and pure-Rust H.264 frame extraction.
//!
//! No temporary plaintext files are written to disk and no external binaries
//! are spawned. Only verified conversation-local MP4 bytes may be passed here.

use std::io::Cursor;

use axiom_inference::ImageContent;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageEncoder as _, RgbImage, codecs::png::PngEncoder};
use rust_h264::{
    decoder::{ChromaFormat, Frame, OrderedDecoder},
    nal::{parse_avcc, parse_avcc_config},
};
use tokio_util::sync::CancellationToken;

use crate::{AxiomError, Result};

const MAX_MP4_DEPTH: usize = 16;
const MAX_MP4_BOXES: usize = 4_096;
const MAX_MP4_SAMPLES: usize = 10_000;
const MAX_STSD_ENTRIES: usize = 64;
const VISUAL_SAMPLE_ENTRY_HEADER_BYTES: usize = 78;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mp4Sample {
    pub offset: usize,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Mp4AvcTrack {
    pub avcc: Vec<u8>,
    pub samples: Vec<Mp4Sample>,
    /// Sorted 0-based sync-sample (keyframe) indices, or `None` when `stss` is
    /// absent (meaning every sample is a sync sample per ISO/IEC 14496-12).
    pub sync_samples: Option<Vec<usize>>,
    /// True when the track contains a `ctts` box (composition time offsets / B-frames).
    pub has_ctts: bool,
}

struct BoxSlice<'a> {
    box_type: [u8; 4],
    payload: &'a [u8],
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| AxiomError::Storage("truncated MP4 box header".into()))?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    let slice = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| AxiomError::Storage("truncated MP4 64-bit box header".into()))?;
    Ok(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn iter_boxes(data: &[u8]) -> Result<Vec<BoxSlice<'_>>> {
    let mut boxes = Vec::new();
    let mut cursor = 0_usize;
    while cursor < data.len() {
        if boxes.len() >= MAX_MP4_BOXES {
            return Err(AxiomError::Storage(
                "MP4 container exceeds box limit".into(),
            ));
        }
        if data.len() - cursor < 8 {
            return Err(AxiomError::Storage("truncated MP4 box".into()));
        }
        let size32 = usize::try_from(read_u32(data, cursor)?)
            .map_err(|_| AxiomError::Storage("MP4 box size overflow".into()))?;
        let type_slice = &data[cursor + 4..cursor + 8];
        let box_type = [type_slice[0], type_slice[1], type_slice[2], type_slice[3]];
        let (header_len, total_len) = match size32 {
            0 => (8_usize, data.len() - cursor),
            1 => {
                let large = usize::try_from(read_u64(data, cursor + 8)?)
                    .map_err(|_| AxiomError::Storage("MP4 large box size overflow".into()))?;
                if large < 16 {
                    return Err(AxiomError::Storage("invalid MP4 extended box size".into()));
                }
                (16_usize, large)
            }
            n if n < 8 => return Err(AxiomError::Storage("invalid MP4 box size".into())),
            n => (8_usize, n),
        };
        let end = cursor
            .checked_add(total_len)
            .ok_or_else(|| AxiomError::Storage("MP4 box offset overflow".into()))?;
        if end > data.len() {
            return Err(AxiomError::Storage("MP4 box extends past container".into()));
        }
        boxes.push(BoxSlice {
            box_type,
            payload: &data[cursor + header_len..end],
        });
        cursor = end;
    }
    Ok(boxes)
}

fn find_box(data: &[u8], target: [u8; 4], depth: usize) -> Result<Option<&[u8]>> {
    if depth > MAX_MP4_DEPTH {
        return Err(AxiomError::Storage("MP4 nesting depth exceeded".into()));
    }
    for entry in iter_boxes(data)? {
        if entry.box_type == target {
            return Ok(Some(entry.payload));
        }
    }
    Ok(None)
}

fn parse_avcc_from_stsd(payload: &[u8]) -> Result<Option<Vec<u8>>> {
    if payload.len() < 8 {
        return Err(AxiomError::Storage("truncated MP4 stsd box".into()));
    }
    let entry_count = usize::try_from(read_u32(payload, 4)?)
        .map_err(|_| AxiomError::Storage("invalid MP4 stsd entry count".into()))?;
    if entry_count > MAX_STSD_ENTRIES {
        return Err(AxiomError::Storage("MP4 stsd exceeds entry limit".into()));
    }
    let entries = iter_boxes(&payload[8..])?;
    for entry in entries.into_iter().take(entry_count) {
        if &entry.box_type == b"avc1" || &entry.box_type == b"avc3" {
            if entry.payload.len() < VISUAL_SAMPLE_ENTRY_HEADER_BYTES {
                return Err(AxiomError::Storage("truncated MP4 AVC sample entry".into()));
            }
            if let Some(avcc) = find_box(
                &entry.payload[VISUAL_SAMPLE_ENTRY_HEADER_BYTES..],
                *b"avcC",
                1,
            )? {
                let _ = parse_avcc_config(avcc)
                    .map_err(|err| AxiomError::Storage(format!("invalid MP4 avcC box: {err}")))?;
                return Ok(Some(avcc.to_vec()));
            }
        }
    }
    Ok(None)
}

fn parse_stsz(payload: &[u8]) -> Result<Vec<usize>> {
    if payload.len() < 12 {
        return Err(AxiomError::Storage("truncated MP4 stsz box".into()));
    }
    let constant_size = usize::try_from(read_u32(payload, 4)?)
        .map_err(|_| AxiomError::Storage("MP4 sample size overflow".into()))?;
    let sample_count = usize::try_from(read_u32(payload, 8)?)
        .map_err(|_| AxiomError::Storage("MP4 sample count overflow".into()))?;
    if sample_count == 0 || sample_count > MAX_MP4_SAMPLES {
        return Err(AxiomError::Storage(
            "MP4 video track has unsupported sample count".into(),
        ));
    }
    if constant_size != 0 {
        return Ok(vec![constant_size; sample_count]);
    }
    let expected_len = 12_usize
        .checked_add(sample_count.saturating_mul(4))
        .ok_or_else(|| AxiomError::Storage("MP4 stsz size overflow".into()))?;
    if payload.len() < expected_len {
        return Err(AxiomError::Storage("truncated MP4 stsz table".into()));
    }
    let mut sizes = Vec::with_capacity(sample_count);
    for idx in 0..sample_count {
        let size = usize::try_from(read_u32(payload, 12 + idx * 4)?)
            .map_err(|_| AxiomError::Storage("MP4 sample size overflow".into()))?;
        sizes.push(size);
    }
    Ok(sizes)
}

#[derive(Debug, Clone, Copy)]
struct StscRun {
    first_chunk: usize,
    samples_per_chunk: usize,
}

fn parse_stsc(payload: &[u8]) -> Result<Vec<StscRun>> {
    if payload.len() < 8 {
        return Err(AxiomError::Storage("truncated MP4 stsc box".into()));
    }
    let entry_count = usize::try_from(read_u32(payload, 4)?)
        .map_err(|_| AxiomError::Storage("MP4 stsc entry count overflow".into()))?;
    if entry_count == 0 || entry_count > MAX_MP4_SAMPLES {
        return Err(AxiomError::Storage("invalid MP4 stsc entry count".into()));
    }
    let expected_len = 8_usize
        .checked_add(entry_count.saturating_mul(12))
        .ok_or_else(|| AxiomError::Storage("MP4 stsc size overflow".into()))?;
    if payload.len() < expected_len {
        return Err(AxiomError::Storage("truncated MP4 stsc table".into()));
    }
    let mut runs = Vec::with_capacity(entry_count);
    let mut previous_first = 0_usize;
    for idx in 0..entry_count {
        let base = 8 + idx * 12;
        let first_chunk = usize::try_from(read_u32(payload, base)?)
            .map_err(|_| AxiomError::Storage("MP4 chunk index overflow".into()))?;
        let samples_per_chunk = usize::try_from(read_u32(payload, base + 4)?)
            .map_err(|_| AxiomError::Storage("MP4 chunk sample count overflow".into()))?;
        if first_chunk == 0 || first_chunk <= previous_first || samples_per_chunk == 0 {
            return Err(AxiomError::Storage("invalid MP4 stsc run entry".into()));
        }
        if idx == 0 && first_chunk != 1 {
            return Err(AxiomError::Storage(
                "MP4 stsc table must start at chunk 1".into(),
            ));
        }
        previous_first = first_chunk;
        runs.push(StscRun {
            first_chunk,
            samples_per_chunk,
        });
    }
    Ok(runs)
}

fn parse_chunk_offsets(stbl: &[u8]) -> Result<Vec<usize>> {
    if let Some(stco) = find_box(stbl, *b"stco", 4)? {
        if stco.len() < 8 {
            return Err(AxiomError::Storage("truncated MP4 stco box".into()));
        }
        let count = usize::try_from(read_u32(stco, 4)?)
            .map_err(|_| AxiomError::Storage("MP4 stco count overflow".into()))?;
        if count == 0 || count > MAX_MP4_SAMPLES {
            return Err(AxiomError::Storage("invalid MP4 stco count".into()));
        }
        let expected_len = 8_usize
            .checked_add(count.saturating_mul(4))
            .ok_or_else(|| AxiomError::Storage("MP4 stco size overflow".into()))?;
        if stco.len() < expected_len {
            return Err(AxiomError::Storage("truncated MP4 stco table".into()));
        }
        let mut offsets = Vec::with_capacity(count);
        for idx in 0..count {
            offsets.push(
                usize::try_from(read_u32(stco, 8 + idx * 4)?)
                    .map_err(|_| AxiomError::Storage("MP4 stco offset overflow".into()))?,
            );
        }
        return Ok(offsets);
    }
    if let Some(co64) = find_box(stbl, *b"co64", 4)? {
        if co64.len() < 8 {
            return Err(AxiomError::Storage("truncated MP4 co64 box".into()));
        }
        let count = usize::try_from(read_u32(co64, 4)?)
            .map_err(|_| AxiomError::Storage("MP4 co64 count overflow".into()))?;
        if count == 0 || count > MAX_MP4_SAMPLES {
            return Err(AxiomError::Storage("invalid MP4 co64 count".into()));
        }
        let expected_len = 8_usize
            .checked_add(count.saturating_mul(8))
            .ok_or_else(|| AxiomError::Storage("MP4 co64 size overflow".into()))?;
        if co64.len() < expected_len {
            return Err(AxiomError::Storage("truncated MP4 co64 table".into()));
        }
        let mut offsets = Vec::with_capacity(count);
        for idx in 0..count {
            offsets.push(
                usize::try_from(read_u64(co64, 8 + idx * 8)?)
                    .map_err(|_| AxiomError::Storage("MP4 co64 offset overflow".into()))?,
            );
        }
        return Ok(offsets);
    }
    Err(AxiomError::Storage(
        "MP4 video track lacks chunk offsets".into(),
    ))
}

fn parse_stss(payload: &[u8], sample_count: usize) -> Result<Vec<usize>> {
    if payload.len() < 8 {
        return Err(AxiomError::Storage("truncated MP4 stss box".into()));
    }
    let count = usize::try_from(read_u32(payload, 4)?)
        .map_err(|_| AxiomError::Storage("MP4 stss count overflow".into()))?;
    if count == 0 || count > sample_count {
        return Err(AxiomError::Storage("invalid MP4 stss entry count".into()));
    }
    let expected_len = 8_usize
        .checked_add(count.saturating_mul(4))
        .ok_or_else(|| AxiomError::Storage("MP4 stss size overflow".into()))?;
    if payload.len() < expected_len {
        return Err(AxiomError::Storage("truncated MP4 stss table".into()));
    }
    let mut sync_samples = Vec::with_capacity(count);
    for idx in 0..count {
        let one_based = usize::try_from(read_u32(payload, 8 + idx * 4)?)
            .map_err(|_| AxiomError::Storage("MP4 stss index overflow".into()))?;
        if one_based == 0 || one_based > sample_count {
            return Err(AxiomError::Storage(
                "MP4 stss sample index out of bounds".into(),
            ));
        }
        sync_samples.push(one_based - 1);
    }
    sync_samples.sort_unstable();
    sync_samples.dedup();
    Ok(sync_samples)
}

fn resolve_samples(
    mp4_len: usize,
    sample_sizes: &[usize],
    stsc: &[StscRun],
    chunk_offsets: &[usize],
) -> Result<Vec<Mp4Sample>> {
    let mut samples = Vec::with_capacity(sample_sizes.len());
    let mut run_idx = 0_usize;
    let mut sample_idx = 0_usize;
    for (chunk_zero, &chunk_offset) in chunk_offsets.iter().enumerate() {
        let chunk_one = chunk_zero + 1;
        while run_idx + 1 < stsc.len() && stsc[run_idx + 1].first_chunk <= chunk_one {
            run_idx += 1;
        }
        let samples_in_chunk = stsc[run_idx].samples_per_chunk;
        let mut cursor = chunk_offset;
        for _ in 0..samples_in_chunk {
            if sample_idx >= sample_sizes.len() {
                break;
            }
            let size = sample_sizes[sample_idx];
            let end = cursor
                .checked_add(size)
                .ok_or_else(|| AxiomError::Storage("MP4 sample offset overflow".into()))?;
            if end > mp4_len {
                return Err(AxiomError::Storage(
                    "MP4 sample extends past container".into(),
                ));
            }
            samples.push(Mp4Sample {
                offset: cursor,
                size,
            });
            cursor = end;
            sample_idx += 1;
        }
        if sample_idx >= sample_sizes.len() {
            break;
        }
    }
    if samples.len() != sample_sizes.len() {
        return Err(AxiomError::Storage(
            "MP4 chunk map does not cover all video samples".into(),
        ));
    }
    Ok(samples)
}

pub(crate) fn parse_mp4_avc_track(mp4_bytes: &[u8]) -> Result<Mp4AvcTrack> {
    let Some(moov) = find_box(mp4_bytes, *b"moov", 0)? else {
        return Err(AxiomError::Storage("MP4 container lacks moov box".into()));
    };
    for entry in iter_boxes(moov)? {
        if &entry.box_type != b"trak" {
            continue;
        }
        let Some(mdia) = find_box(entry.payload, *b"mdia", 1)? else {
            continue;
        };
        let Some(minf) = find_box(mdia, *b"minf", 2)? else {
            continue;
        };
        let Some(stbl) = find_box(minf, *b"stbl", 3)? else {
            continue;
        };
        let Some(sample_desc_box) = find_box(stbl, *b"stsd", 4)? else {
            continue;
        };
        let Some(avcc) = parse_avcc_from_stsd(sample_desc_box)? else {
            continue;
        };
        let sample_size_box = find_box(stbl, *b"stsz", 4)?
            .ok_or_else(|| AxiomError::Storage("MP4 AVC track lacks stsz box".into()))?;
        let sample_sizes = parse_stsz(sample_size_box)?;
        let sample_to_chunk_box = find_box(stbl, *b"stsc", 4)?
            .ok_or_else(|| AxiomError::Storage("MP4 AVC track lacks stsc box".into()))?;
        let runs = parse_stsc(sample_to_chunk_box)?;
        let chunk_offsets = parse_chunk_offsets(stbl)?;
        let sync_samples = find_box(stbl, *b"stss", 4)?
            .map(|stss| parse_stss(stss, sample_sizes.len()))
            .transpose()?;
        let has_ctts = find_box(stbl, *b"ctts", 4)?.is_some();
        let samples = resolve_samples(mp4_bytes.len(), &sample_sizes, &runs, &chunk_offsets)?;
        return Ok(Mp4AvcTrack {
            avcc,
            samples,
            sync_samples,
            has_ctts,
        });
    }
    Err(AxiomError::Storage(
        "MP4 container does not contain an H.264/AVC video track".into(),
    ))
}

fn nearest_sync_sample(sync_samples: Option<&[usize]>, target: usize) -> Result<usize> {
    let Some(syncs) = sync_samples else {
        return Ok(target);
    };
    match syncs.binary_search(&target) {
        Ok(pos) => Ok(syncs[pos]),
        Err(0) => Err(AxiomError::Storage(
            "MP4 video track has no sync frame at or before target frame".into(),
        )),
        Err(pos) => Ok(syncs[pos - 1]),
    }
}

fn merge_gop_ranges(
    targets: &[usize],
    sync_samples: Option<&[usize]>,
    sample_count: usize,
    has_ctts: bool,
) -> Result<Vec<(usize, usize)>> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let reorder_margin = if has_ctts { 16 } else { 0 };
    for &target in targets {
        let start = nearest_sync_sample(sync_samples, target)?;
        let end = target.saturating_add(reorder_margin).min(sample_count - 1);
        if let Some((_, prev_end)) = ranges.last_mut()
            && start <= prev_end.saturating_add(1)
        {
            *prev_end = (*prev_end).max(end);
        } else {
            ranges.push((start, end));
        }
    }
    Ok(ranges)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

fn yuv_frame_to_rgb(frame: &Frame) -> Result<RgbImage> {
    if frame.width == 0 || frame.height == 0 || frame.width > 8192 || frame.height > 8192 {
        return Err(AxiomError::Storage(
            "invalid decoded video frame dimensions".into(),
        ));
    }
    let width = usize::try_from(frame.width)
        .map_err(|_| AxiomError::Storage("decoded frame width overflow".into()))?;
    let height = usize::try_from(frame.height)
        .map_err(|_| AxiomError::Storage("decoded frame height overflow".into()))?;
    let chroma_w = usize::try_from(frame.chroma_width())
        .map_err(|_| AxiomError::Storage("decoded chroma width overflow".into()))?;
    let chroma_h = usize::try_from(frame.chroma_height())
        .map_err(|_| AxiomError::Storage("decoded chroma height overflow".into()))?;
    let bps = frame.bytes_per_sample();
    let y_samples = width.saturating_mul(height);
    let uv_samples = chroma_w.saturating_mul(chroma_h);
    if frame.y.len() < y_samples.saturating_mul(bps)
        || frame.u.len() < uv_samples.saturating_mul(bps)
        || frame.v.len() < uv_samples.saturating_mul(bps)
    {
        return Err(AxiomError::Storage(
            "truncated decoded YUV frame planes".into(),
        ));
    }
    let shift_to_8 = u32::from(frame.bit_depth.saturating_sub(8));
    let shift_y = usize::from(match frame.chroma_format {
        ChromaFormat::Yuv420 => 1_u8,
        ChromaFormat::Yuv422 => 0_u8,
    });
    let mut rgb = Vec::with_capacity(y_samples.saturating_mul(3));
    for y in 0..height {
        let cy = (y >> shift_y).min(chroma_h.saturating_sub(1));
        for x in 0..width {
            let cx = (x >> 1).min(chroma_w.saturating_sub(1));
            let y_idx = y * width + x;
            let uv_idx = cy * chroma_w + cx;
            let y_val = i32::from(frame.sample(&frame.y, y_idx) >> shift_to_8);
            let u_val = i32::from(frame.sample(&frame.u, uv_idx) >> shift_to_8);
            let v_val = i32::from(frame.sample(&frame.v, uv_idx) >> shift_to_8);

            // BT.601 limited-range YUV -> RGB matching libx264/PyAV yuv420p output.
            let y_adj = y_val - 16;
            let u_adj = u_val - 128;
            let v_adj = v_val - 128;
            let red = clamp_u8((298 * y_adj + 409 * v_adj + 128) >> 8);
            let green = clamp_u8((298 * y_adj - 100 * u_adj - 208 * v_adj + 128) >> 8);
            let blue = clamp_u8((298 * y_adj + 516 * u_adj + 128) >> 8);
            rgb.push(red);
            rgb.push(green);
            rgb.push(blue);
        }
    }
    RgbImage::from_raw(frame.width, frame.height, rgb)
        .ok_or_else(|| AxiomError::Storage("failed to build RGB video frame".into()))
}

fn frame_to_vision_webp(frame: &Frame) -> Result<ImageContent> {
    let rgb = yuv_frame_to_rgb(frame)?;
    let mut png_bytes = Vec::new();
    PngEncoder::new(Cursor::new(&mut png_bytes))
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|_| AxiomError::Tool("Could not encode extracted video frame.".into()))?;
    let content = ImageContent {
        mime_type: "image/png".into(),
        data: STANDARD.encode(&png_bytes),
    };
    axiom_secure_client::vision_image(&content).map_err(|_| {
        AxiomError::Tool("Could not prepare extracted video frame for viewing.".into())
    })
}

/// Decode the requested 0-based display-order `target_frames` (must be sorted,
/// deduplicated, non-empty) from a verified MP4 byte slice entirely in RAM.
pub(crate) fn extract_video_frames(
    mp4_bytes: &[u8],
    target_frames: &[usize],
    cancellation: &CancellationToken,
) -> Result<Vec<(usize, ImageContent)>> {
    if target_frames.is_empty() {
        return Err(AxiomError::Tool(
            "Select at least one video frame to inspect.".into(),
        ));
    }
    for pair in target_frames.windows(2) {
        if pair[0] >= pair[1] {
            return Err(AxiomError::Tool(
                "Target video frame indices must be strictly increasing.".into(),
            ));
        }
    }
    if cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }

    let track = parse_mp4_avc_track(mp4_bytes)?;
    let cfg = parse_avcc_config(&track.avcc)
        .map_err(|err| AxiomError::Storage(format!("invalid MP4 avcC config: {err}")))?;
    if cfg.sps_nals.is_empty() || cfg.pps_nals.is_empty() {
        return Err(AxiomError::Storage(
            "MP4 avcC config is missing H.264 parameter sets".into(),
        ));
    }
    if let Some(&last) = target_frames.last()
        && last >= track.samples.len()
    {
        return Err(AxiomError::Tool(format!(
            "Requested frame index {last} is outside this video's {} frames.",
            track.samples.len()
        )));
    }

    let ranges = merge_gop_ranges(
        target_frames,
        track.sync_samples.as_deref(),
        track.samples.len(),
        track.has_ctts,
    )?;

    let mut extracted: Vec<(usize, ImageContent)> = Vec::with_capacity(target_frames.len());
    for (range_start, range_end) in ranges {
        if cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        let mut decoder = OrderedDecoder::<usize>::new();
        for nal in cfg.sps_nals.iter().chain(cfg.pps_nals.iter()) {
            decoder.decode_nal_with_meta(nal, 0).map_err(|err| {
                AxiomError::Storage(format!("H.264 header decode failed: {err:?}"))
            })?;
        }
        let mut display_cursor = range_start;
        let mut handle_emitted = |emitted: Vec<(Frame, usize)>| -> Result<()> {
            for (frame, sample_idx) in emitted {
                let frame_index = if track.has_ctts {
                    display_cursor
                } else {
                    sample_idx
                };
                display_cursor = display_cursor.saturating_add(1);
                if target_frames.binary_search(&frame_index).is_ok()
                    && !extracted.iter().any(|(idx, _)| *idx == frame_index)
                {
                    let webp = frame_to_vision_webp(&frame)?;
                    extracted.push((frame_index, webp));
                }
            }
            Ok(())
        };

        for sample_idx in range_start..=range_end {
            if cancellation.is_cancelled() {
                return Err(AxiomError::Cancelled);
            }
            let sample = track.samples[sample_idx];
            let slice = &mp4_bytes[sample.offset..sample.offset + sample.size];
            let nals = parse_avcc(slice, cfg.length_size);
            if nals.is_empty() {
                return Err(AxiomError::Storage(format!(
                    "MP4 video sample {sample_idx} contains no NAL units"
                )));
            }
            for nal in &nals {
                let emitted = decoder
                    .decode_nal_with_meta(nal, sample_idx)
                    .map_err(|err| {
                        AxiomError::Storage(format!(
                            "H.264 frame decode failed at sample {sample_idx}: {err:?}"
                        ))
                    })?;
                handle_emitted(emitted)?;
            }
        }
        let flushed = decoder.flush_with_meta();
        handle_emitted(flushed)?;
    }

    extracted.sort_by_key(|(idx, _)| *idx);
    if extracted.len() != target_frames.len() {
        return Err(AxiomError::Storage(
            "Could not decode every requested frame from the video MP4.".into(),
        ));
    }
    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView as _;

    const SAMPLE_MP4: &[u8] = include_bytes!("../tests/fixtures/h3_sample_12f.mp4");

    fn decode_webp_pixel(content: &ImageContent, x: u32, y: u32) -> [u8; 3] {
        assert_eq!(content.mime_type, "image/webp");
        let raw = STANDARD.decode(&content.data).unwrap();
        let img = image::load_from_memory_with_format(&raw, image::ImageFormat::WebP).unwrap();
        let pixel = img.get_pixel(x, y);
        [pixel[0], pixel[1], pixel[2]]
    }

    #[test]
    fn extracts_exact_frames_from_real_high_profile_h3_style_mp4() {
        let track = parse_mp4_avc_track(SAMPLE_MP4).expect("parse MP4 AVC track");
        assert_eq!(track.samples.len(), 12);

        let frames = extract_video_frames(SAMPLE_MP4, &[0, 4, 7, 11], &CancellationToken::new())
            .expect("extract frames");
        assert_eq!(
            frames.iter().map(|(idx, _)| *idx).collect::<Vec<_>>(),
            vec![0, 4, 7, 11]
        );

        // Solid quadrant at (48, 48): 0-2 Red, 3-5 Green, 6-8 Blue, 9-11 Yellow.
        let red = decode_webp_pixel(&frames[0].1, 48, 48);
        assert!(
            red[0] > 220 && red[1] < 35 && red[2] < 35,
            "frame 0 pixel {red:?}"
        );

        let green = decode_webp_pixel(&frames[1].1, 48, 48);
        assert!(
            green[0] < 35 && green[1] > 220 && green[2] < 35,
            "frame 4 pixel {green:?}"
        );

        let blue = decode_webp_pixel(&frames[2].1, 48, 48);
        assert!(
            blue[0] < 35 && blue[1] < 35 && blue[2] > 220,
            "frame 7 pixel {blue:?}"
        );

        let yellow = decode_webp_pixel(&frames[3].1, 48, 48);
        assert!(
            yellow[0] > 220 && yellow[1] > 220 && yellow[2] < 35,
            "frame 11 pixel {yellow:?}"
        );
    }

    #[test]
    fn rejects_corrupt_out_of_range_non_avc_and_cancelled_inputs() {
        assert!(extract_video_frames(b"not-mp4", &[0], &CancellationToken::new()).is_err());
        assert!(extract_video_frames(&SAMPLE_MP4[..64], &[0], &CancellationToken::new()).is_err());
        assert!(extract_video_frames(SAMPLE_MP4, &[12], &CancellationToken::new()).is_err());
        assert!(extract_video_frames(SAMPLE_MP4, &[], &CancellationToken::new()).is_err());
        assert!(extract_video_frames(SAMPLE_MP4, &[5, 5], &CancellationToken::new()).is_err());

        // Replace every `avc1` fourcc (including the `stsd` sample entry) so no AVC track exists.
        let mut non_avc = SAMPLE_MP4.to_vec();
        for i in 0..non_avc.len().saturating_sub(3) {
            if &non_avc[i..i + 4] == b"avc1" {
                non_avc[i..i + 4].copy_from_slice(b"hev1");
            }
        }
        assert!(extract_video_frames(&non_avc, &[0], &CancellationToken::new()).is_err());

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = extract_video_frames(SAMPLE_MP4, &[0], &cancelled).unwrap_err();
        assert!(matches!(err, AxiomError::Cancelled));
    }
}
