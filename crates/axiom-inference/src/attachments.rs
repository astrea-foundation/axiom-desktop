//! Local user attachments. Only provider adapters serialize image bytes onto
//! their authenticated encrypted wire; attachments are never relay metadata.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ChatMessage, ChatRole, MAX_MESSAGE_TEXT_BYTES, ValidationError};

pub const MAX_ATTACHMENTS: usize = 10;
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_GENERATED_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_GENERATED_VIDEO_BYTES: usize = 40 * 1024 * 1024;
pub const MAX_GENERATED_IMAGE_PIXELS: u64 = 2048 * 2048;
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_ATTACHMENT_BYTES: usize = 144 * 1024 * 1024;

pub const FILE_MIME_TYPES: &[&str] = &[
    "text/plain",
    "text/markdown",
    "text/csv",
    "text/html",
    "application/json",
    "application/xml",
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
];

/// Original file bytes. Extraction belongs to the attested provider, not Axiom.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileContent {
    pub name: String,
    pub mime_type: String,
    pub data: String,
}

impl FileContent {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.name.is_empty()
            || self.name.len() > 512
            || self.name.chars().any(char::is_control)
            || !FILE_MIME_TYPES.contains(&self.mime_type.as_str())
            || self.data.is_empty()
            || self.data.len() > MAX_FILE_BYTES.div_ceil(3) * 4
        {
            return Err(ValidationError::invalid("file.content"));
        }
        // Validate in complete base64 quanta. Only the last block may have
        // padding. STANDARD rejects noncanonical padding and trailing bits.
        let mut scratch = [0_u8; 3072];
        let mut size = 0;
        let mut chunks = self.data.as_bytes().chunks(4096).peekable();
        while let Some(chunk) = chunks.next() {
            if chunks.peek().is_some() && chunk.contains(&b'=') {
                return Err(ValidationError::invalid("file.base64"));
            }
            size += STANDARD
                .decode_slice(chunk, &mut scratch)
                .map_err(|_| ValidationError::invalid("file.base64"))?;
        }
        if size > MAX_FILE_BYTES {
            return Err(ValidationError::invalid("file.size"));
        }
        Ok(())
    }

    #[must_use]
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime_type, self.data)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageContent {
    pub mime_type: String,
    /// Canonical base64, without a data-URL prefix. Remote URLs are not images.
    pub data: String,
}

impl ImageContent {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.validate_bounded(MAX_IMAGE_BYTES)
    }

    pub fn validate_bounded(&self, maximum: usize) -> Result<(), ValidationError> {
        self.validated_bytes(maximum).map(drop)
    }

    /// Obtain the same bounded, signature-checked bytes for local image inspection.
    pub fn validated_bytes(&self, maximum: usize) -> Result<Vec<u8>, ValidationError> {
        if self.data.len() > maximum.div_ceil(3) * 4 {
            return Err(ValidationError::invalid("image.size"));
        }
        let bytes = STANDARD
            .decode(&self.data)
            .map_err(|_| ValidationError::invalid("image.base64"))?;
        let matches = match self.mime_type.as_str() {
            "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
            "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
            "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            _ => false,
        };
        if bytes.len() > maximum || !matches {
            return Err(ValidationError::invalid("image.content"));
        }
        Ok(bytes)
    }

    #[must_use]
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime_type, self.data)
    }

    pub fn from_data_url(url: &str) -> Result<Self, ValidationError> {
        let (mime_type, data) = url
            .strip_prefix("data:")
            .and_then(|value| value.split_once(";base64,"))
            .ok_or_else(|| ValidationError::unsupported("image.url"))?;
        let image = Self {
            mime_type: mime_type.into(),
            data: data.into(),
        };
        image.validate()?;
        Ok(image)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageDimensions {
    pub width: u32,
    pub height: u32,
}

impl ImageDimensions {
    pub fn validate(self) -> Result<(), ValidationError> {
        if !(256..=8192).contains(&self.width)
            || !(256..=8192).contains(&self.height)
            || !self.width.is_multiple_of(32)
            || !self.height.is_multiple_of(32)
            || u64::from(self.width) * u64::from(self.height) > MAX_GENERATED_IMAGE_PIXELS
        {
            return Err(ValidationError::invalid("image.dimensions"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PromptAttachment {
    // Readable only in historical local data. Never accepted as a new upload.
    Text { name: String, text: String },
    Image { name: String, image: ImageContent },
    File { name: String, file: FileContent },
}

impl PromptAttachment {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Text { name, .. } | Self::Image { name, .. } | Self::File { name, .. } => name,
        }
    }

    #[must_use]
    pub fn bytes(&self) -> usize {
        match self {
            Self::Text { text, .. } => text.len(),
            Self::Image { image, .. } => image.data.len(),
            Self::File { file, .. } => file.data.len(),
        }
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.name().is_empty()
            || self.name().len() > 512
            || self.name().chars().any(char::is_control)
        {
            return Err(ValidationError::invalid("attachment.name"));
        }
        match self {
            Self::Text { text, .. }
                if text.is_empty()
                    || text.len() > MAX_MESSAGE_TEXT_BYTES
                    || text.contains('\0') =>
            {
                Err(ValidationError::invalid("attachment.text"))
            }
            Self::Text { .. } => Ok(()),
            Self::Image { image, .. } => image.validate(),
            Self::File { name, file } => {
                if name != &file.name {
                    return Err(ValidationError::invalid("file.name"));
                }
                file.validate()
            }
        }
    }

    /// Small transcript projection. Original content stays in the local attachment table.
    #[must_use]
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({"name": self.name(), "kind": match self { Self::Text { .. } => "text", Self::Image { .. } => "image", Self::File { .. } => "file" }, "bytes": self.bytes()})
    }
}

pub fn validate_prompt(
    text: &str,
    attachments: &[PromptAttachment],
) -> Result<(), ValidationError> {
    if attachments
        .iter()
        .any(|attachment| matches!(attachment, PromptAttachment::Text { .. }))
    {
        return Err(ValidationError::unsupported("attachment.extracted_text"));
    }
    validate_stored_prompt(text, attachments)
}

pub fn validate_stored_prompt(
    text: &str,
    attachments: &[PromptAttachment],
) -> Result<(), ValidationError> {
    if text.len() > MAX_MESSAGE_TEXT_BYTES || (text.trim().is_empty() && attachments.is_empty()) {
        return Err(ValidationError::invalid("prompt.text"));
    }
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(ValidationError::count("prompt.attachments"));
    }
    let mut total = text.len();
    let mut length = ContentLength(text.len());
    for attachment in attachments {
        attachment.validate()?;
        total = total.saturating_add(attachment.bytes());
        attachment.write_content(&mut length);
    }
    if total > MAX_ATTACHMENT_BYTES || length.0 > MAX_MESSAGE_TEXT_BYTES {
        return Err(ValidationError::invalid("prompt.size"));
    }
    Ok(())
}

struct ContentLength(usize);

impl std::fmt::Write for ContentLength {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0 = self.0.saturating_add(s.len());
        Ok(())
    }
}

impl PromptAttachment {
    fn write_content(&self, output: &mut impl std::fmt::Write) {
        if matches!(self, Self::File { .. }) {
            return;
        }
        let name = serde_json::to_string(self.name()).expect("string serialization");
        match self {
            Self::Text { text, .. } => write!(
                output,
                "\n\n[Attached file {name}]\n{text}\n[End attached file]"
            ),
            Self::Image { .. } => write!(output, "\n[Attached image {name}]"),
            Self::File { .. } => Ok(()),
        }
        .expect("infallible prompt writer");
    }
}

#[must_use]
pub fn user_message(text: &str, attachments: &[PromptAttachment]) -> ChatMessage {
    let mut message = ChatMessage::text(ChatRole::User, text);
    for attachment in attachments {
        attachment.write_content(&mut message.content);
        match attachment {
            PromptAttachment::Text { .. } => (),
            PromptAttachment::Image { image, .. } => message.images.push(image.clone()),
            PromptAttachment::File { file, .. } => message.files.push(file.clone()),
        }
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_output_dimensions_enforce_area_grid_and_bounded_axes() {
        for (width, height) in [
            (1024, 1024),
            (1536, 1536),
            (2048, 2048),
            (2560, 1440),
            (1440, 2560),
        ] {
            assert!(ImageDimensions { width, height }.validate().is_ok());
        }
        for (width, height) in [
            (2080, 2048),
            (1537, 1024),
            (128, 8192),
            (u32::MAX, u32::MAX),
        ] {
            assert!(ImageDimensions { width, height }.validate().is_err());
        }
    }

    #[test]
    fn local_images_are_validated_and_remote_urls_are_rejected() {
        let image = ImageContent {
            mime_type: "image/png".into(),
            data: STANDARD.encode(b"\x89PNG\r\n\x1a\nfixture"),
        };
        assert_eq!(
            ImageContent::from_data_url(&image.data_url()).unwrap(),
            image
        );
        assert!(ImageContent::from_data_url("https://example.com/private.png").is_err());
        assert!(
            ImageContent {
                mime_type: "image/jpeg".into(),
                ..image
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn file_validation_streams_canonical_blocks_with_one_padding_boundary() {
        let mut file = FileContent {
            name: "example.txt".into(),
            mime_type: "text/plain".into(),
            data: String::new(),
        };
        for bytes in [3071, 3072, 3073, 8192] {
            file.data = STANDARD.encode(vec![1; bytes]);
            file.validate().unwrap();
        }
        let attachments = vec![
            PromptAttachment::File {
                name: file.name.clone(),
                file: file.clone(),
            };
            10
        ];
        validate_stored_prompt("test", &attachments).unwrap();
        assert_eq!(user_message("test", &attachments).content, "test");
        for invalid in [
            "YQ".to_owned(),
            "YR==".to_owned(),
            format!("{}YQ==", STANDARD.encode(vec![1; 3071])),
        ] {
            file.data = invalid;
            assert!(file.validate().is_err());
        }
    }

    #[test]
    fn ten_uploads_are_allowed_in_each_user_message() {
        let image = PromptAttachment::Image {
            name: "image.png".into(),
            image: ImageContent {
                mime_type: "image/png".into(),
                data: STANDARD.encode(b"\x89PNG\r\n\x1a\nfixture"),
            },
        };
        let attachments = vec![image.clone(); 10];
        validate_prompt("first", &attachments).unwrap();
        validate_prompt("second", &attachments).unwrap();
        let request = crate::InferenceRequest::streaming(
            "vision",
            vec![
                user_message("first", &attachments),
                user_message("second", &attachments),
            ],
            vec![],
        );
        request.validate().unwrap();
        let eleven = vec![image; 11];
        assert!(validate_prompt("too many", &eleven).is_err());
        assert!(
            crate::InferenceRequest::streaming(
                "vision",
                vec![user_message("too many", &eleven)],
                vec![]
            )
            .validate()
            .is_err()
        );
    }

    #[test]
    fn text_attachments_are_bounded_together_with_the_prompt() {
        let attachments = vec![PromptAttachment::Text {
            name: "notes.md".into(),
            text: "important fact".into(),
        }];
        assert!(validate_prompt("", &attachments).is_err());
        assert!(validate_stored_prompt("", &attachments).is_ok());
        assert!(
            user_message("Question", &attachments)
                .content
                .contains("important fact")
        );
        assert!(validate_prompt(&"a".repeat(MAX_MESSAGE_TEXT_BYTES), &attachments).is_err());
        assert!(validate_prompt("", &[]).is_err());
    }
}
