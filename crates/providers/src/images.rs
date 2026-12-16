use crate::{Provider, ProviderError, process::text_input};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, fs, io::Write, path::PathBuf};

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptImage {
    pub data: String,
    pub mime_type: String,
}

impl fmt::Debug for PromptImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptImage")
            .field("mime_type", &self.mime_type)
            .finish_non_exhaustive()
    }
}

impl Provider {
    pub fn validate_prompt_images(self, images: &[PromptImage]) -> Result<(), ProviderError> {
        if images.is_empty() {
            return Ok(());
        }
        if matches!(self, Self::OpenCode | Self::Muse) {
            return Err(ProviderError::Unsupported("image prompts"));
        }
        let invalid = || ProviderError::Protocol("Invalid prompt image".into());
        let mut bytes = 0_usize;
        if images.len() > 16 {
            return Err(invalid());
        }
        for image in images {
            if extension(&image.mime_type).is_none() {
                return Err(invalid());
            }
            bytes = bytes.saturating_add(image.data.len());
            if bytes > 15 * 1024 * 1024 {
                return Err(invalid());
            }
            if image.data.is_empty() || STANDARD.decode(&image.data).is_err() {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

fn extension(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return None,
    })
}

pub(crate) struct LocalImages {
    directory: tempfile::TempDir,
    paths: Vec<PathBuf>,
}

impl LocalImages {
    pub fn create(images: &[PromptImage]) -> Result<Option<Self>, ProviderError> {
        if images.is_empty() {
            return Ok(None);
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("pilsner-images-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let directory = builder.tempdir_in(std::env::temp_dir())?;
        let mut local = Self {
            directory,
            paths: Vec::with_capacity(images.len()),
        };
        for (index, image) in images.iter().enumerate() {
            let suffix = extension(&image.mime_type)
                .ok_or_else(|| ProviderError::Protocol("Invalid prompt image type".into()))?;
            let path = local.directory.path().join(format!("{index}.{suffix}"));
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&path)?;
            let bytes = STANDARD
                .decode(&image.data)
                .map_err(|_| ProviderError::Protocol("Invalid prompt image data".into()))?;
            file.write_all(&bytes)?;
            local.paths.push(path);
        }
        Ok(Some(local))
    }

    pub fn input(&self, text: &str) -> Value {
        let mut blocks = text_input(text);
        let output = blocks.as_array_mut().expect("text input array");
        output.extend(
            self.paths
                .iter()
                .map(|path| json!({"type":"localImage","path":path})),
        );
        blocks
    }
}

pub(crate) fn inline_images(images: &[PromptImage]) -> Vec<Value> {
    images
        .iter()
        .map(|image| json!({"type":"image","data":image.data,"mimeType":image.mime_type}))
        .collect()
}

pub(crate) fn inline_prompt(provider: Provider, prompt: &str, images: &[PromptImage]) -> Value {
    let mut blocks = text_input(prompt);
    let output = blocks.as_array_mut().expect("text input array");
    if provider == Provider::Claude {
        output.extend(images.iter().map(|image| json!({
            "type":"image","source":{"type":"base64","data":image.data,"media_type":image.mime_type}
        })));
    } else {
        output.extend(inline_images(images));
    }
    blocks
}

pub(crate) fn omit_echoed_images(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(omit_echoed_images),
        Value::Object(fields) => {
            if matches!(
                fields.get("type").and_then(Value::as_str),
                Some("image" | "localImage")
            ) {
                fields.retain(|key, _| matches!(key.as_str(), "type" | "mimeType"));
            } else {
                fields.values_mut().for_each(omit_echoed_images);
            }
        }
        _ => (),
    }
}
