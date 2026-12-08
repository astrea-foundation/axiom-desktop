//! Account-scoped encrypted persistence for Composer mode media history.

use super::{
    SessionStore,
    assets::{AssetRef, composer_owner},
    codec::storage_error,
};
use crate::{AxiomError, Result};
use axiom_acp_extension::{ComposerHistoryItem, ComposerMediaKind, ReadComposerAssetResponse};
use rusqlite::{OptionalExtension as _, params};

const MAX_COMPOSER_ITEMS: i64 = 500;

struct ComposerAssetRow {
    mime_type: String,
    width: i64,
    height: i64,
    frames: Option<i64>,
    fps: Option<i64>,
    sha256: String,
    asset_ref_json: String,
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

impl SessionStore {
    pub fn save_composer_item(&self, item: &ComposerHistoryItem, base64_data: &str) -> Result<()> {
        validate_item_id(&item.id)?;
        let mut connection = self.lock()?;
        let assets = connection.assets().clone();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let owner = composer_owner(&item.id);
        let asset_ref = assets.intern(&transaction, &owner, base64_data)?;
        let asset_ref_json = serde_json::to_string(&asset_ref)?;
        transaction
            .execute(
                "INSERT INTO composer_items(id,kind,prompt,aspect_ratio,mime_type,width,height,frames,fps,sha256,asset_ref,created_at) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) \
                 ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,prompt=excluded.prompt,aspect_ratio=excluded.aspect_ratio,mime_type=excluded.mime_type,width=excluded.width,height=excluded.height,frames=excluded.frames,fps=excluded.fps,sha256=excluded.sha256,asset_ref=excluded.asset_ref,created_at=excluded.created_at",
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
                ],
            )
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)?;
        Ok(())
    }

    pub fn list_composer_items(&self) -> Result<Vec<ComposerHistoryItem>> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT id,kind,prompt,aspect_ratio,mime_type,width,height,frames,fps,sha256,created_at \
                 FROM composer_items ORDER BY created_at DESC, rowid DESC LIMIT ?1",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map([MAX_COMPOSER_ITEMS], |row| {
                let kind_raw: String = row.get(1)?;
                let width: i64 = row.get(5)?;
                let height: i64 = row.get(6)?;
                let frames: Option<i64> = row.get(7)?;
                let fps: Option<i64> = row.get(8)?;
                let created_at: i64 = row.get(10)?;
                Ok((
                    row.get::<_, String>(0)?,
                    kind_raw,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    width,
                    height,
                    frames,
                    fps,
                    row.get::<_, String>(9)?,
                    created_at,
                ))
            })
            .map_err(storage_error)?;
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

    pub fn read_composer_asset(
        &self,
        item_id: &str,
        expected_sha256: &str,
    ) -> Result<ReadComposerAssetResponse> {
        validate_item_id(item_id)?;
        let connection = self.lock()?;
        let row = connection
            .query_row(
                "SELECT mime_type,width,height,frames,fps,sha256,asset_ref FROM composer_items WHERE id=?1",
                [item_id],
                |r| {
                    Ok(ComposerAssetRow {
                        mime_type: r.get(0)?,
                        width: r.get(1)?,
                        height: r.get(2)?,
                        frames: r.get(3)?,
                        fps: r.get(4)?,
                        sha256: r.get(5)?,
                        asset_ref_json: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)?;
        let Some(ComposerAssetRow {
            mime_type,
            width,
            height,
            frames,
            fps,
            sha256,
            asset_ref_json,
        }) = row
        else {
            return Err(AxiomError::Storage("composer asset not found".into()));
        };
        if sha256 != expected_sha256 {
            return Err(AxiomError::Storage("composer asset digest mismatch".into()));
        }
        let asset_ref: AssetRef = serde_json::from_str(&asset_ref_json)
            .map_err(|_| AxiomError::Storage("invalid composer asset reference".into()))?;
        let data =
            connection
                .assets()
                .resolve(&connection, &composer_owner(item_id), &asset_ref)?;
        Ok(ReadComposerAssetResponse {
            data,
            mime_type,
            width: u32::try_from(width)
                .map_err(|_| AxiomError::Storage("invalid composer width".into()))?,
            height: u32::try_from(height)
                .map_err(|_| AxiomError::Storage("invalid composer height".into()))?,
            frames: frames
                .map(u32::try_from)
                .transpose()
                .map_err(|_| AxiomError::Storage("invalid composer frames".into()))?,
            fps: fps
                .map(u32::try_from)
                .transpose()
                .map_err(|_| AxiomError::Storage("invalid composer fps".into()))?,
            sha256,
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
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest as _, Sha256};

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
}
