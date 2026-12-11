//! Account-scoped encrypted persistence for Composer mode media history.

use super::{
    SessionStore,
    assets::{AssetManager, AssetRef, composer_owner},
    codec::storage_error,
};
use crate::{AxiomError, Result};
use axiom_acp_extension::{
    ComposerAssetVariant, ComposerHistoryItem, ComposerMediaKind, ReadComposerAssetResponse,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageEncoder as _, codecs::jpeg::JpegEncoder, imageops::FilterType};
use rusqlite::{OptionalExtension as _, params};
use sha2::{Digest as _, Sha256};

const MAX_COMPOSER_ITEMS: u32 = 500;
const MAX_COMPOSER_PAGE_SIZE: u32 = 100;
const THUMB_MAX_SIDE: u32 = 480;
const THUMB_JPEG_QUALITY: u8 = 82;

pub struct ComposerHistoryPage {
    pub items: Vec<ComposerHistoryItem>,
    pub next_cursor: Option<String>,
    pub total_count: u64,
}

struct ComposerAssetRow {
    kind_raw: String,
    mime_type: String,
    width: i64,
    height: i64,
    frames: Option<i64>,
    fps: Option<i64>,
    sha256: String,
    asset_ref_json: String,
    thumb_mime_type: Option<String>,
    thumb_width: Option<i64>,
    thumb_height: Option<i64>,
    thumb_ref_json: Option<String>,
}

fn validate_item_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err(AxiomError::Storage("invalid composer item ID".into()));
    }
    Ok(())
}

fn kind_as_str(kind: ComposerMediaKind) -> &'static str {
    match kind {
        ComposerMediaKind::Image => "image",
        ComposerMediaKind::Video => "video",
    }
}

fn parse_kind(value: &str) -> Result<ComposerMediaKind> {
    match value {
        "image" => Ok(ComposerMediaKind::Image),
        "video" => Ok(ComposerMediaKind::Video),
        _ => Err(AxiomError::Storage("invalid composer media kind".into())),
    }
}

fn parse_history_cursor(cursor: &str) -> Result<(i64, String)> {
    let (created_raw, id) = cursor
        .split_once(':')
        .ok_or_else(|| AxiomError::Storage("invalid composer history cursor".into()))?;
    if created_raw.is_empty() || !created_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AxiomError::Storage(
            "invalid composer history cursor".into(),
        ));
    }
    let created_at: i64 = created_raw
        .parse()
        .map_err(|_| AxiomError::Storage("invalid composer history cursor".into()))?;
    validate_item_id(id)
        .map_err(|_| AxiomError::Storage("invalid composer history cursor".into()))?;
    Ok((created_at, id.to_string()))
}

fn build_image_thumbnail(raw_bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, String)> {
    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let resized = if decoded.width() > THUMB_MAX_SIDE || decoded.height() > THUMB_MAX_SIDE {
        decoded.resize(THUMB_MAX_SIDE, THUMB_MAX_SIDE, FilterType::Triangle)
    } else {
        decoded
    };
    let width = resized.width();
    let height = resized.height();
    let rgb = if resized.color().has_alpha() {
        let rgba = resized.to_rgba8();
        let mut out = image::RgbImage::new(width, height);
        for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
            let [r, g, b, a] = src.0;
            if a == 255 {
                *dst = image::Rgb([r, g, b]);
            } else {
                let alpha = u16::from(a);
                let inv = 255 - alpha;
                let blend = |channel: u8| -> u8 {
                    let mixed = (u16::from(channel) * alpha + 255 * inv + 127) / 255;
                    u8::try_from(mixed).unwrap_or(u8::MAX)
                };
                *dst = image::Rgb([blend(r), blend(g), blend(b)]);
            }
        }
        out
    } else {
        resized.to_rgb8()
    };
    let mut buf = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut buf, THUMB_JPEG_QUALITY);
    encoder
        .write_image(rgb.as_raw(), width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    let sha256 = hex::encode(Sha256::digest(&buf));
    Some((buf, width, height, sha256))
}

type HistoryRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<i64>,
    Option<i64>,
    String,
    i64,
);

fn parse_history_rows(
    rows: impl Iterator<Item = std::result::Result<HistoryRow, rusqlite::Error>>,
) -> Result<Vec<ComposerHistoryItem>> {
    let mut items = Vec::new();
    for row in rows {
        let (
            id,
            kind_raw,
            prompt,
            aspect_ratio,
            mime_type,
            width,
            height,
            frames,
            fps,
            sha256,
            created_at,
        ) = row.map_err(storage_error)?;
        let kind = parse_kind(&kind_raw)?;
        let width = u32::try_from(width)
            .map_err(|_| AxiomError::Storage("invalid composer width".into()))?;
        let height = u32::try_from(height)
            .map_err(|_| AxiomError::Storage("invalid composer height".into()))?;
        let frames = frames
            .map(u32::try_from)
            .transpose()
            .map_err(|_| AxiomError::Storage("invalid composer frames".into()))?;
        let fps = fps
            .map(u32::try_from)
            .transpose()
            .map_err(|_| AxiomError::Storage("invalid composer fps".into()))?;
        let created_at = u64::try_from(created_at)
            .map_err(|_| AxiomError::Storage("invalid composer timestamp".into()))?;
        items.push(ComposerHistoryItem {
            id,
            kind,
            prompt,
            aspect_ratio,
            mime_type,
            width,
            height,
            frames,
            fps,
            sha256,
            created_at,
        });
    }
    Ok(items)
}

impl SessionStore {
    pub fn save_composer_item(&self, item: &ComposerHistoryItem, base64_data: &str) -> Result<()> {
        validate_item_id(&item.id)?;
        let thumb = if item.kind == ComposerMediaKind::Image {
            STANDARD
                .decode(base64_data)
                .ok()
                .and_then(|bytes| build_image_thumbnail(&bytes))
        } else {
            None
        };
        let mut connection = self.lock()?;
        let assets = connection.assets().clone();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let owner = composer_owner(&item.id);
        let asset_ref = assets.intern(&transaction, &owner, base64_data)?;
        let asset_ref_json = serde_json::to_string(&asset_ref)?;
        let (thumb_mime, thumb_width, thumb_height, thumb_sha256, thumb_ref_json) =
            if let Some((thumb_bytes, tw, th, tsha)) = thumb {
                let thumb_ref = assets.intern_bytes(&transaction, &owner, &thumb_bytes)?;
                (
                    Some("image/jpeg".to_string()),
                    Some(i64::from(tw)),
                    Some(i64::from(th)),
                    Some(tsha),
                    Some(serde_json::to_string(&thumb_ref)?),
                )
            } else {
                (None, None, None, None, None)
            };
        transaction
            .execute(
                "INSERT INTO composer_items(id,kind,prompt,aspect_ratio,mime_type,width,height,frames,fps,sha256,asset_ref,created_at,thumb_mime_type,thumb_width,thumb_height,thumb_sha256,thumb_ref) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17) \
                 ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,prompt=excluded.prompt,aspect_ratio=excluded.aspect_ratio,mime_type=excluded.mime_type,width=excluded.width,height=excluded.height,frames=excluded.frames,fps=excluded.fps,sha256=excluded.sha256,asset_ref=excluded.asset_ref,created_at=excluded.created_at,thumb_mime_type=excluded.thumb_mime_type,thumb_width=excluded.thumb_width,thumb_height=excluded.thumb_height,thumb_sha256=excluded.thumb_sha256,thumb_ref=excluded.thumb_ref",
                params![
                    item.id,
                    kind_as_str(item.kind),
                    item.prompt,
                    item.aspect_ratio,
                    item.mime_type,
                    i64::from(item.width),
                    i64::from(item.height),
                    item.frames.map(i64::from),
                    item.fps.map(i64::from),
                    item.sha256,
                    asset_ref_json,
                    i64::try_from(item.created_at).map_err(|_| AxiomError::Storage("invalid composer timestamp".into()))?,
                    thumb_mime,
                    thumb_width,
                    thumb_height,
                    thumb_sha256,
                    thumb_ref_json,
                ],
            )
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)?;
        Ok(())
    }

    pub fn list_composer_items(&self) -> Result<Vec<ComposerHistoryItem>> {
        self.list_composer_items_page(None, None)
            .map(|page| page.items)
    }

    pub fn list_composer_items_page(
        &self,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<ComposerHistoryPage> {
        let parsed_cursor = cursor.map(parse_history_cursor).transpose()?;
        let effective_limit =
            limit.map_or(MAX_COMPOSER_ITEMS, |n| n.clamp(1, MAX_COMPOSER_PAGE_SIZE));
        let query_limit = i64::from(effective_limit) + 1;

        let connection = self.lock()?;
        let total_count_raw: i64 = connection
            .query_row("SELECT COUNT(*) FROM composer_items", [], |r| r.get(0))
            .map_err(storage_error)?;
        let total_count = u64::try_from(total_count_raw).unwrap_or(0);

        let mut items = if let Some((cursor_created_at, cursor_id)) = parsed_cursor {
            let mut stmt = connection
                .prepare(
                    "SELECT id,kind,prompt,aspect_ratio,mime_type,width,height,frames,fps,sha256,created_at \
                     FROM composer_items \
                     WHERE created_at < ?1 OR (created_at = ?1 AND id < ?2) \
                     ORDER BY created_at DESC, id DESC LIMIT ?3",
                )
                .map_err(storage_error)?;
            let rows = stmt
                .query_map(params![cursor_created_at, cursor_id, query_limit], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, Option<i64>>(7)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                    ))
                })
                .map_err(storage_error)?;
            parse_history_rows(rows)?
        } else {
            let mut stmt = connection
                .prepare(
                    "SELECT id,kind,prompt,aspect_ratio,mime_type,width,height,frames,fps,sha256,created_at \
                     FROM composer_items ORDER BY created_at DESC, id DESC LIMIT ?1",
                )
                .map_err(storage_error)?;
            let rows = stmt
                .query_map([query_limit], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, Option<i64>>(7)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                    ))
                })
                .map_err(storage_error)?;
            parse_history_rows(rows)?
        };

        let page_cap = usize::try_from(effective_limit).unwrap_or(500);
        let next_cursor = if items.len() > page_cap {
            items.truncate(page_cap);
            items
                .last()
                .map(|last| format!("{}:{}", last.created_at, last.id))
        } else {
            None
        };
        Ok(ComposerHistoryPage {
            items,
            next_cursor,
            total_count,
        })
    }

    pub fn read_composer_asset(
        &self,
        item_id: &str,
        expected_sha256: &str,
    ) -> Result<ReadComposerAssetResponse> {
        self.read_composer_asset_variant(item_id, expected_sha256, ComposerAssetVariant::Full)
    }

    pub fn read_composer_asset_variant(
        &self,
        item_id: &str,
        expected_sha256: &str,
        variant: ComposerAssetVariant,
    ) -> Result<ReadComposerAssetResponse> {
        validate_item_id(item_id)?;
        let owner = composer_owner(item_id);
        let (kind, mime_type, width, height, frames, fps, sha256, assets, full_ref, stored_thumb) = {
            let connection = self.lock()?;
            let row = connection
                .query_row(
                    "SELECT kind,mime_type,width,height,frames,fps,sha256,asset_ref,thumb_mime_type,thumb_width,thumb_height,thumb_ref \
                     FROM composer_items WHERE id=?1",
                    [item_id],
                    |r| {
                        Ok(ComposerAssetRow {
                            kind_raw: r.get(0)?,
                            mime_type: r.get(1)?,
                            width: r.get(2)?,
                            height: r.get(3)?,
                            frames: r.get(4)?,
                            fps: r.get(5)?,
                            sha256: r.get(6)?,
                            asset_ref_json: r.get(7)?,
                            thumb_mime_type: r.get(8)?,
                            thumb_width: r.get(9)?,
                            thumb_height: r.get(10)?,
                            thumb_ref_json: r.get(11)?,
                        })
                    },
                )
                .optional()
                .map_err(storage_error)?;
            let Some(row) = row else {
                return Err(AxiomError::Storage("composer asset not found".into()));
            };
            if row.sha256 != expected_sha256 {
                return Err(AxiomError::Storage("composer asset digest mismatch".into()));
            }
            let kind = parse_kind(&row.kind_raw)?;
            let width = u32::try_from(row.width)
                .map_err(|_| AxiomError::Storage("invalid composer width".into()))?;
            let height = u32::try_from(row.height)
                .map_err(|_| AxiomError::Storage("invalid composer height".into()))?;
            let frames = row
                .frames
                .map(u32::try_from)
                .transpose()
                .map_err(|_| AxiomError::Storage("invalid composer frames".into()))?;
            let fps = row
                .fps
                .map(u32::try_from)
                .transpose()
                .map_err(|_| AxiomError::Storage("invalid composer fps".into()))?;
            let assets = connection.assets().clone();
            let full_ref: AssetRef = serde_json::from_str(&row.asset_ref_json)
                .map_err(|_| AxiomError::Storage("invalid composer asset reference".into()))?;

            let stored_thumb = if variant == ComposerAssetVariant::Thumbnail
                && let (Some(tmime), Some(tw), Some(th), Some(tref_json)) = (
                    row.thumb_mime_type,
                    row.thumb_width,
                    row.thumb_height,
                    row.thumb_ref_json,
                ) {
                let thumb_ref: AssetRef = serde_json::from_str(&tref_json).map_err(|_| {
                    AxiomError::Storage("invalid composer thumbnail reference".into())
                })?;
                let tw = u32::try_from(tw)
                    .map_err(|_| AxiomError::Storage("invalid composer thumbnail width".into()))?;
                let th = u32::try_from(th)
                    .map_err(|_| AxiomError::Storage("invalid composer thumbnail height".into()))?;
                if !AssetManager::authorize(&connection, &owner, &thumb_ref)? {
                    return Err(AxiomError::Storage(
                        "saved asset is unavailable (Unauthorized)".into(),
                    ));
                }
                Some((thumb_ref, tmime, tw, th))
            } else {
                if !AssetManager::authorize(&connection, &owner, &full_ref)? {
                    return Err(AxiomError::Storage(
                        "saved asset is unavailable (Unauthorized)".into(),
                    ));
                }
                None
            };

            (
                kind,
                row.mime_type,
                width,
                height,
                frames,
                fps,
                row.sha256,
                assets,
                full_ref,
                stored_thumb,
            )
        };

        // Read, decrypt, and encode outside the SQLite lock so concurrent
        // history tiles never serialize behind one another.
        if let Some((thumb_ref, thumb_mime, tw, th)) = stored_thumb {
            let data = assets.read_authorized_base64(&thumb_ref)?;
            return Ok(ReadComposerAssetResponse {
                data,
                mime_type: thumb_mime,
                width: tw,
                height: th,
                frames: None,
                fps: None,
                sha256,
                variant: Some(ComposerAssetVariant::Thumbnail),
            });
        }

        let raw_bytes = assets.read_authorized_bytes(&full_ref)?;
        if variant == ComposerAssetVariant::Thumbnail
            && kind == ComposerMediaKind::Image
            && let Some((thumb_bytes, tw, th, tsha)) = build_image_thumbnail(&raw_bytes)
        {
            if let Ok(mut conn) = self.lock()
                && let Ok(transaction) =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            {
                let needs_backfill = transaction
                    .query_row(
                        "SELECT thumb_ref IS NULL AND sha256=?2 FROM composer_items WHERE id=?1",
                        params![item_id, expected_sha256],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    == Some(true);
                if needs_backfill
                    && let Ok(thumb_ref) = assets.intern_bytes(&transaction, &owner, &thumb_bytes)
                    && let Ok(thumb_ref_json) = serde_json::to_string(&thumb_ref)
                {
                    let _ = transaction.execute(
                        "UPDATE composer_items SET thumb_mime_type='image/jpeg',thumb_width=?1,thumb_height=?2,thumb_sha256=?3,thumb_ref=?4 \
                         WHERE id=?5 AND sha256=?6 AND thumb_ref IS NULL",
                        params![
                            i64::from(tw),
                            i64::from(th),
                            tsha,
                            thumb_ref_json,
                            item_id,
                            expected_sha256,
                        ],
                    );
                    let _ = transaction.commit();
                }
            }
            return Ok(ReadComposerAssetResponse {
                data: STANDARD.encode(&thumb_bytes),
                mime_type: "image/jpeg".into(),
                width: tw,
                height: th,
                frames: None,
                fps: None,
                sha256,
                variant: Some(ComposerAssetVariant::Thumbnail),
            });
        }

        Ok(ReadComposerAssetResponse {
            data: STANDARD.encode(&raw_bytes),
            mime_type,
            width,
            height,
            frames,
            fps,
            sha256,
            variant: Some(ComposerAssetVariant::Full),
        })
    }

    pub fn delete_composer_item(&self, item_id: &str) -> Result<bool> {
        validate_item_id(item_id)?;
        let mut connection = self.lock()?;
        let assets = connection.assets().clone();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let deleted = transaction
            .execute("DELETE FROM composer_items WHERE id=?1", [item_id])
            .map_err(storage_error)?
            > 0;
        let owner = composer_owner(item_id);
        let removed_owners = transaction
            .execute("DELETE FROM asset_owners WHERE owner=?1", [&owner])
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)?;
        if removed_owners > 0 {
            assets.collect_after_commit(&mut connection);
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_items_round_trip_and_delete_assets() {
        let store = SessionStore::in_memory().unwrap();
        let raw = b"\x89PNG\r\n\x1a\nfake-png-bytes";
        let data = STANDARD.encode(raw);
        let sha256 = hex::encode(Sha256::digest(raw));
        let item = ComposerHistoryItem {
            id: "img_0123456789abcdef0123456789abcdef".into(),
            kind: ComposerMediaKind::Image,
            prompt: "a lighthouse at dusk".into(),
            aspect_ratio: "16:9".into(),
            mime_type: "image/png".into(),
            width: 1536,
            height: 864,
            frames: None,
            fps: None,
            sha256: sha256.clone(),
            created_at: 1_700_000_000_000,
        };
        store.save_composer_item(&item, &data).unwrap();
        let listed = store.list_composer_items().unwrap();
        assert_eq!(listed, vec![item.clone()]);

        let asset = store.read_composer_asset(&item.id, &sha256).unwrap();
        assert_eq!(asset.data, data);
        assert_eq!(asset.mime_type, "image/png");
        assert_eq!(asset.width, 1536);

        assert!(
            store
                .read_composer_asset(&item.id, &"0".repeat(64))
                .is_err()
        );

        assert!(store.delete_composer_item(&item.id).unwrap());
        assert!(!store.delete_composer_item(&item.id).unwrap());
        assert!(store.list_composer_items().unwrap().is_empty());
        assert!(store.read_composer_asset(&item.id, &sha256).is_err());
    }

    fn encoded_test_png(width: u32, height: u32) -> (String, String) {
        let mut rgba = image::RgbaImage::new(width, height);
        for (x, y, pixel) in rgba.enumerate_pixels_mut() {
            let alpha = if x % 2 == 0 { 128 } else { 255 };
            *pixel = image::Rgba([
                u8::try_from(x % 256).unwrap_or(0),
                u8::try_from(y % 256).unwrap_or(0),
                180,
                alpha,
            ]);
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let sha256 = hex::encode(Sha256::digest(&png_bytes));
        (STANDARD.encode(png_bytes), sha256)
    }

    #[test]
    fn composer_history_keyset_pagination_and_mutation_stability() {
        let store = SessionStore::in_memory().unwrap();
        let raw = b"\x89PNG\r\n\x1a\nfake-png-bytes";
        let data = STANDARD.encode(raw);
        let sha256 = hex::encode(Sha256::digest(raw));
        // Include duplicate timestamps to verify tie-breaking on id DESC.
        let specs = [
            ("img_a", 1_000_u64),
            ("img_b", 2_000_u64),
            ("img_c", 2_000_u64),
            ("img_d", 3_000_u64),
            ("img_e", 4_000_u64),
        ];
        for (id, created_at) in specs {
            let item = ComposerHistoryItem {
                id: id.into(),
                kind: ComposerMediaKind::Image,
                prompt: format!("prompt {id}"),
                aspect_ratio: "1:1".into(),
                mime_type: "image/png".into(),
                width: 512,
                height: 512,
                frames: None,
                fps: None,
                sha256: sha256.clone(),
                created_at,
            };
            store.save_composer_item(&item, &data).unwrap();
        }

        let page1 = store.list_composer_items_page(Some(2), None).unwrap();
        assert_eq!(page1.total_count, 5);
        assert_eq!(
            page1
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            vec!["img_e", "img_d"]
        );
        let cursor1 = page1.next_cursor.expect("page 1 cursor");

        // Insert a newer item before requesting page 2 — cursor must not duplicate rows.
        let newer = ComposerHistoryItem {
            id: "img_f".into(),
            kind: ComposerMediaKind::Image,
            prompt: "prompt img_f".into(),
            aspect_ratio: "1:1".into(),
            mime_type: "image/png".into(),
            width: 512,
            height: 512,
            frames: None,
            fps: None,
            sha256: sha256.clone(),
            created_at: 5_000,
        };
        store.save_composer_item(&newer, &data).unwrap();

        let page2 = store
            .list_composer_items_page(Some(2), Some(&cursor1))
            .unwrap();
        assert_eq!(page2.total_count, 6);
        assert_eq!(
            page2
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            vec!["img_c", "img_b"]
        );
        let cursor2 = page2.next_cursor.expect("page 2 cursor");

        let page3 = store
            .list_composer_items_page(Some(2), Some(&cursor2))
            .unwrap();
        assert_eq!(
            page3
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            vec!["img_a"]
        );
        assert!(page3.next_cursor.is_none());

        assert!(
            store
                .list_composer_items_page(Some(2), Some("bad-cursor"))
                .is_err()
        );
    }

    #[test]
    fn composer_thumbnails_saved_backfilled_and_cleaned_up() {
        let store = SessionStore::in_memory().unwrap();
        let (png_data, png_sha256) = encoded_test_png(960, 480);
        let item = ComposerHistoryItem {
            id: "img_thumb_saved".into(),
            kind: ComposerMediaKind::Image,
            prompt: "wide ocean".into(),
            aspect_ratio: "2:1".into(),
            mime_type: "image/png".into(),
            width: 960,
            height: 480,
            frames: None,
            fps: None,
            sha256: png_sha256.clone(),
            created_at: 1_700_000_000_100,
        };
        store.save_composer_item(&item, &png_data).unwrap();

        let thumb = store
            .read_composer_asset_variant(&item.id, &png_sha256, ComposerAssetVariant::Thumbnail)
            .unwrap();
        assert_eq!(thumb.variant, Some(ComposerAssetVariant::Thumbnail));
        assert_eq!(thumb.mime_type, "image/jpeg");
        assert_eq!(thumb.width, 480);
        assert_eq!(thumb.height, 240);
        assert_eq!(thumb.sha256, png_sha256);

        let full = store
            .read_composer_asset_variant(&item.id, &png_sha256, ComposerAssetVariant::Full)
            .unwrap();
        assert_eq!(full.variant, Some(ComposerAssetVariant::Full));
        assert_eq!(full.mime_type, "image/png");
        assert_eq!(full.data, png_data);

        // Simulate a legacy v8 row with NULL thumbnail columns and verify lazy backfill.
        {
            let conn = store.lock().unwrap();
            let owner = composer_owner(&item.id);
            let count_before: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM asset_owners WHERE owner=?1",
                    [&owner],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count_before, 2);
            conn.execute(
                "UPDATE composer_items SET thumb_mime_type=NULL,thumb_width=NULL,thumb_height=NULL,thumb_sha256=NULL,thumb_ref=NULL WHERE id=?1",
                [&item.id],
            )
            .unwrap();
        }

        let backfilled = store
            .read_composer_asset_variant(&item.id, &png_sha256, ComposerAssetVariant::Thumbnail)
            .unwrap();
        assert_eq!(backfilled.variant, Some(ComposerAssetVariant::Thumbnail));
        assert_eq!(backfilled.mime_type, "image/jpeg");
        assert_eq!(backfilled.width, 480);
        assert_eq!(backfilled.height, 240);

        {
            let conn = store.lock().unwrap();
            let stored_thumb_mime: Option<String> = conn
                .query_row(
                    "SELECT thumb_mime_type FROM composer_items WHERE id=?1",
                    [&item.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(stored_thumb_mime.as_deref(), Some("image/jpeg"));
        }

        assert!(store.delete_composer_item(&item.id).unwrap());
        {
            let conn = store.lock().unwrap();
            let owner = composer_owner(&item.id);
            let remaining_owners: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM asset_owners WHERE owner=?1",
                    [&owner],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(remaining_owners, 0);
        }
    }
}
