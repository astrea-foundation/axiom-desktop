//! Profile preference reads and writes.

use std::str::FromStr as _;

use axiom_acp_extension::{MAX_CUSTOM_INSTRUCTIONS_BYTES, MAX_CUSTOM_INSTRUCTIONS_CHARS};
use chrono::Utc;
use rusqlite::{Connection, params};

use crate::{AxiomError, Result, app::ThinkingLevel};

use super::SessionStore;
use super::codec::{storage_error, validate_model};
use super::records::ProfilePreferences;

pub fn validate_custom_instructions(raw: &str) -> Result<Option<String>> {
    if raw.contains('\0') {
        return Err(AxiomError::Config(
            "custom instructions cannot contain NUL characters".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_CUSTOM_INSTRUCTIONS_CHARS
        || trimmed.len() > MAX_CUSTOM_INSTRUCTIONS_BYTES
    {
        return Err(AxiomError::Config(format!(
            "custom instructions must be at most {MAX_CUSTOM_INSTRUCTIONS_CHARS} characters"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

impl SessionStore {
    pub fn profile_preferences(&self) -> Result<ProfilePreferences> {
        let connection = self.lock()?;
        query_profile_preferences(&connection)
    }

    pub fn set_profile_preferences(
        &self,
        model: &str,
        thinking_level: ThinkingLevel,
    ) -> Result<ProfilePreferences> {
        let model = validate_model(model)?;
        let connection = self.lock()?;
        connection
            .execute(
                "UPDATE profile_preferences
                 SET selected_model=?1, thinking_level=?2, updated_at=?3 WHERE id=1",
                params![model, thinking_level.to_string(), Utc::now().to_rfc3339()],
            )
            .map_err(storage_error)?;
        query_profile_preferences(&connection)
    }

    pub fn set_custom_instructions(&self, raw: &str) -> Result<ProfilePreferences> {
        let instructions = validate_custom_instructions(raw)?;
        let connection = self.lock()?;
        connection
            .execute(
                "UPDATE profile_preferences
                 SET custom_instructions=?1, updated_at=?2 WHERE id=1",
                params![instructions, Utc::now().to_rfc3339()],
            )
            .map_err(storage_error)?;
        query_profile_preferences(&connection)
    }

    pub fn set_profile_preferences_full(
        &self,
        model: &str,
        thinking_level: ThinkingLevel,
        custom_instructions: Option<&str>,
    ) -> Result<ProfilePreferences> {
        let model = validate_model(model)?;
        let validated = custom_instructions
            .map(validate_custom_instructions)
            .transpose()?;
        let connection = self.lock()?;
        if let Some(instructions) = validated {
            connection
                .execute(
                    "UPDATE profile_preferences
                     SET selected_model=?1, thinking_level=?2, custom_instructions=?3, updated_at=?4 WHERE id=1",
                    params![
                        model,
                        thinking_level.to_string(),
                        instructions,
                        Utc::now().to_rfc3339()
                    ],
                )
                .map_err(storage_error)?;
        } else {
            connection
                .execute(
                    "UPDATE profile_preferences
                     SET selected_model=?1, thinking_level=?2, updated_at=?3 WHERE id=1",
                    params![model, thinking_level.to_string(), Utc::now().to_rfc3339()],
                )
                .map_err(storage_error)?;
        }
        query_profile_preferences(&connection)
    }

    pub fn last_used_model(&self) -> Result<Option<String>> {
        Ok(self.profile_preferences()?.model)
    }

    pub fn set_last_used_model(&self, model: &str) -> Result<()> {
        let model = validate_model(model)?;
        self.lock()?
            .execute(
                "UPDATE profile_preferences SET selected_model=?1, updated_at=?2 WHERE id=1",
                params![model, Utc::now().to_rfc3339()],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn last_used_thinking(&self) -> Result<Option<ThinkingLevel>> {
        Ok(Some(self.profile_preferences()?.thinking_level))
    }

    pub fn set_last_used_thinking(&self, level: ThinkingLevel) -> Result<()> {
        self.lock()?
            .execute(
                "UPDATE profile_preferences SET thinking_level=?1, updated_at=?2 WHERE id=1",
                params![level.to_string(), Utc::now().to_rfc3339()],
            )
            .map_err(storage_error)?;
        Ok(())
    }
}

pub(super) fn query_profile_preferences(connection: &Connection) -> Result<ProfilePreferences> {
    let (model, thinking, custom_instructions, updated_at): (
        Option<String>,
        String,
        Option<String>,
        String,
    ) = connection
        .query_row(
            "SELECT selected_model, thinking_level, custom_instructions, updated_at
             FROM profile_preferences WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(storage_error)?;
    let custom_instructions = custom_instructions
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Ok(ProfilePreferences {
        model,
        thinking_level: ThinkingLevel::from_str(&thinking).map_err(|_| {
            AxiomError::Storage(format!(
                "invalid profile thinking level `{thinking}` in local state"
            ))
        })?,
        custom_instructions,
        updated_at,
    })
}
