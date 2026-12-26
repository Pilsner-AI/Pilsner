//! Startup-only settings for the standalone host diagnostics.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_LOG_PATH: &str = "logs/daemon.log";
pub(super) const MAX_FILES: u8 = 100;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Level {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
    Fatal,
    Silent,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    #[default]
    Json,
    Pretty,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct LogSettings {
    level: Option<Level>,
    format: Option<Format>,
    console: Option<ConsoleSettings>,
    file: Option<FileSettings>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
struct ConsoleSettings {
    level: Option<Level>,
    format: Option<Format>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
struct FileSettings {
    level: Option<Level>,
    path: Option<PathBuf>,
    rotate: Option<RotateSettings>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RotateSettings {
    max_size: Option<String>,
    max_files: Option<u8>,
}

pub(super) struct Resolved {
    pub console_level: Level,
    pub console_format: Format,
    pub file_level: Level,
    /// Relative to the selected home, always under logs.
    pub file_path: PathBuf,
    pub max_size: u64,
    pub max_files: u8,
}

impl LogSettings {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn validate(&self) -> Result<()> {
        if let Some(file) = &self.file {
            if let Some(path) = &file.path {
                validate_path(path)?;
            }
            if let Some(rotate) = &file.rotate {
                if let Some(size) = &rotate.max_size {
                    parse_size(size)?;
                }
                if let Some(count) = rotate.max_files {
                    validate_count(count)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn resolve(&self, home: &Path) -> Result<Resolved> {
        self.resolve_with(home, |name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => anyhow::bail!("Invalid {name}"),
        })
    }

    pub(super) fn resolve_with(
        &self,
        home: &Path,
        env: impl Fn(&str) -> Result<Option<String>>,
    ) -> Result<Resolved> {
        let global_level = match setting(&env, "PILSNER_LOG_LEVEL")? {
            Some(level) => Some(level),
            None => setting(&env, "PILSNER_LOG")?,
        }
        .or(self.level);
        let global_format = setting(&env, "PILSNER_LOG_FORMAT")?.or(self.format);
        let console = self.console.as_ref();
        let file = self.file.as_ref();
        let rotate = file.and_then(|file| file.rotate.as_ref());
        let path_override = env("PILSNER_LOG_FILE_PATH")?.filter(|path| !path.trim().is_empty());
        let path = path_override
            .as_deref()
            .map(Path::new)
            .or_else(|| file.and_then(|file| file.path.as_deref()))
            .unwrap_or_else(|| Path::new(DEFAULT_LOG_PATH));
        validate_path(path)?;
        let relative = if path.is_absolute() {
            path.strip_prefix(home)
                .context("log.file.path must be under the Pilsner home's logs directory")?
        } else {
            path
        };
        // A bare filename, or a custom subpath, is relative to logs.
        let file_path = if relative.starts_with("logs") {
            relative.to_owned()
        } else {
            ensure!(
                !path.is_absolute(),
                "log.file.path must be under the Pilsner home's logs directory"
            );
            Path::new("logs").join(relative)
        };
        ensure!(
            file_path.components().count() > 1,
            "log.file.path must name a file"
        );

        let size_override = env("PILSNER_LOG_FILE_ROTATE_SIZE")?;
        let max_size = size_override
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| rotate.and_then(|rotate| rotate.max_size.as_deref()))
            .map(parse_size)
            .transpose()?
            .unwrap_or(10 * 1024 * 1024);
        let max_files = env("PILSNER_LOG_FILE_ROTATE_COUNT")?
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .parse::<u8>()
                    .context("Invalid PILSNER_LOG_FILE_ROTATE_COUNT")
            })
            .transpose()?
            .or_else(|| rotate.and_then(|rotate| rotate.max_files))
            .unwrap_or(5);
        validate_count(max_files)?;

        Ok(Resolved {
            console_level: setting(&env, "PILSNER_LOG_CONSOLE_LEVEL")?
                .or_else(|| console.and_then(|console| console.level))
                .or(global_level)
                .unwrap_or_default(),
            console_format: setting(&env, "PILSNER_LOG_CONSOLE_FORMAT")?
                .or_else(|| console.and_then(|console| console.format))
                .or(global_format)
                .unwrap_or_default(),
            file_level: setting(&env, "PILSNER_LOG_FILE_LEVEL")?
                .or_else(|| file.and_then(|file| file.level))
                .or(global_level)
                .unwrap_or_default(),
            file_path,
            max_size,
            max_files,
        })
    }
}

fn setting<T: serde::de::DeserializeOwned>(
    env: &impl Fn(&str) -> Result<Option<String>>,
    name: &str,
) -> Result<Option<T>> {
    env(name)?
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .map(|value| {
            serde_json::from_value(serde_json::Value::String(value))
                .map_err(|_| anyhow::anyhow!("Invalid {name}"))
        })
        .transpose()
}

fn validate_path(path: &Path) -> Result<()> {
    ensure!(
        path.file_name().is_some()
            && path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .all(|byte| !byte.is_ascii_control())
            && path
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
        "invalid log.file.path"
    );
    // Reserve numeric suffixes for archived records so selecting a new log
    // cannot accidentally replace another active file's rotation family.
    ensure!(
        !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                !ext.is_empty() && ext.bytes().all(|byte| byte.is_ascii_digit())
            }),
        "log.file.path cannot use a numeric rotation suffix"
    );
    Ok(())
}

fn validate_count(count: u8) -> Result<()> {
    ensure!(
        (1..=MAX_FILES).contains(&count),
        "log.file.rotate.maxFiles must be between 1 and {MAX_FILES}"
    );
    Ok(())
}

fn parse_size(value: &str) -> Result<u64> {
    let value = value.trim();
    let split = value
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let multiplier = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        _ => 0,
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(multiplier))
        .filter(|size| (256..=1024 * 1024 * 1024).contains(size))
        .context("log.file.rotate.maxSize must be between 256 bytes and 1 GiB")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sink_settings_override_global_defaults_and_only_pilsner_env_is_read() -> Result<()> {
        let saved: LogSettings = serde_json::from_value(json!({
            "level":"error","format":"pretty",
            "console":{"level":"warn"},
            "file":{"rotate":{"maxSize":"2 MiB","maxFiles":8}}
        }))?;
        let home = Path::new("/test/pilsner");
        let resolved = saved.resolve_with(home, |name| {
            Ok(match name {
                "PILSNER_LOG" => Some("fatal".into()),
                "PILSNER_LOG_LEVEL" => Some(" DeBug ".into()),
                "PILSNER_LOG_CONSOLE_FORMAT" => Some(" JSON ".into()),
                "PILSNER_LOG_FILE_PATH" => Some("/test/pilsner/logs/other/daemon.jsonl".into()),
                "PILSNER_LOG_FILE_ROTATE_COUNT" => Some("2".into()),
                _ => None,
            })
        })?;
        assert_eq!(resolved.console_level, Level::Warn);
        assert_eq!(resolved.console_format, Format::Json);
        assert_eq!(resolved.file_level, Level::Debug);
        assert_eq!(resolved.file_path, Path::new("logs/other/daemon.jsonl"));
        assert_eq!(resolved.max_size, 2 * 1024 * 1024);
        assert_eq!(resolved.max_files, 2);
        let isolated = saved.resolve_with(home, |name| {
            assert!(name.starts_with("PILSNER_LOG"), "unexpected env lookup");
            Ok(None)
        })?;
        assert_eq!(isolated.file_level, Level::Error);
        assert_eq!(isolated.console_format, Format::Pretty);
        assert_eq!(isolated.file_path, Path::new(DEFAULT_LOG_PATH));
        assert_eq!(isolated.max_files, 8);
        Ok(())
    }

    #[test]
    fn rejects_path_escape_and_unbounded_rotation_without_echoing_input() -> Result<()> {
        let home = Path::new("/test/pilsner");
        let settings = LogSettings::default();
        for path in [
            "/other/secret",
            "/test/pilsner/runtime/secret",
            "logs/../secret",
            "logs/secret.1",
            "logs",
        ] {
            assert!(
                settings
                    .resolve_with(home, |key| Ok(
                        (key == "PILSNER_LOG_FILE_PATH").then(|| path.to_owned())
                    ))
                    .is_err()
            );
        }
        for size in ["0", "10 bananas", "2 GiB", "18446744073709551616"] {
            assert!(parse_size(size).is_err());
        }
        for count in [0, 101] {
            assert!(validate_count(count).is_err());
        }
        let error = settings
            .resolve_with(home, |key| {
                Ok((key == "PILSNER_LOG_LEVEL").then(|| "synthetic-token".to_owned()))
            })
            .err()
            .expect("invalid level");
        assert_eq!(error.to_string(), "Invalid PILSNER_LOG_LEVEL");
        Ok(())
    }
}
