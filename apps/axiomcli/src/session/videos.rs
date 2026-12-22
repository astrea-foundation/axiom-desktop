//! Generated videos restored by reference instead of loading every file.
use super::{
    SessionStore,
    assets::{AssetRef, thread_owner},
};
use crate::{AxiomError, Result, app::SessionId};
use serde_json::Value;

/// A generated video in this account's encrypted storage: its saved record, and
/// where to read the file when it is needed.
#[derive(Clone)]
pub struct SavedVideo {
    /// The verified record as saved, with empty `data`.
    record: Box<axiom_secure_client::GeneratedVideo>,
    session_id: SessionId,
    reference: AssetRef,
    store: SessionStore,
}

impl SavedVideo {
    /// `None` when the saved slot has no usable file reference.
    pub(super) fn from_event(store: &SessionStore, id: &SessionId, event: &Value) -> Option<Self> {
        let mut record = event.get("video")?.as_object()?.clone();
        if record.contains_key("data") {
            return None;
        }
        let reference = serde_json::from_value(record.remove("_axiom_asset")?).ok()?;
        record.insert("data".into(), Value::String(String::new()));
        Some(Self {
            record: Box::new(serde_json::from_value(Value::Object(record)).ok()?),
            session_id: id.clone(),
            reference,
            store: store.clone(),
        })
    }

    #[must_use]
    pub fn record(&self) -> &axiom_secure_client::GeneratedVideo {
        &self.record
    }

    /// Read the file under the account and conversation that own it, and check
    /// it against the saved record.
    pub(crate) fn read(&self) -> Result<Vec<u8>> {
        let mut video = (*self.record).clone();
        {
            let connection = self.store.lock()?;
            video.data = connection
                .assets()
                .resolve(
                    &connection,
                    &thread_owner(&self.session_id.to_string()),
                    &self.reference,
                )
                .map_err(|_| AxiomError::Tool("This saved video is unavailable.".into()))?;
        }
        crate::video_tool::validate_generated_video(&video)
    }
}

impl PartialEq for SavedVideo {
    fn eq(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.reference == other.reference
            && self.record == other.record
    }
}

impl Eq for SavedVideo {}

impl std::fmt::Debug for SavedVideo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedVideo")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}
