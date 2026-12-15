use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_PROMPT_BYTES: usize = 1024 * 1024;
const MAX_IMAGES: usize = 8;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_TOTAL_IMAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(clap::Args)]
pub(crate) struct PromptInput {
    /// Prompt text.
    #[arg(value_name = "PROMPT")]
    positional_prompt: Option<String>,
    /// Supply prompt text as a named option.
    #[arg(
        long = "prompt",
        value_name = "TEXT",
        conflicts_with = "positional_prompt"
    )]
    prompt: Option<String>,
    /// Read UTF-8 prompt text from a file, or use - to read stdin.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["positional_prompt", "prompt"])]
    prompt_file: Option<PathBuf>,
    /// Attach a PNG, JPEG, GIF, or WebP image. Repeat for up to eight images.
    #[arg(long = "image", value_name = "PATH")]
    images: Vec<PathBuf>,
}

impl PromptInput {
    pub(crate) fn resolve(self) -> Result<(String, Vec<Value>)> {
        self.resolve_with_stdin(io::stdin())
    }

    fn resolve_with_stdin(self, stdin: impl Read) -> Result<(String, Vec<Value>)> {
        ensure!(
            self.images.len() <= MAX_IMAGES,
            "too many images (maximum 8)"
        );
        let text = match self.prompt_file {
            Some(path) => {
                let bytes = if path == Path::new("-") {
                    read_limited(stdin, MAX_PROMPT_BYTES, "prompt")?
                } else {
                    read_file(&path, MAX_PROMPT_BYTES, "prompt")?
                };
                String::from_utf8(bytes)
                    .map_err(|_| anyhow::anyhow!("prompt must be valid UTF-8"))?
            }
            None => self.positional_prompt.or(self.prompt).unwrap_or_default(),
        };
        ensure!(
            text.len() <= MAX_PROMPT_BYTES,
            "prompt exceeds its byte limit"
        );
        ensure!(
            !text.trim().is_empty() || !self.images.is_empty(),
            "provide a prompt or at least one image"
        );

        let mut remaining = MAX_TOTAL_IMAGE_BYTES;
        let mut images = Vec::with_capacity(self.images.len());
        for path in self.images {
            let bytes = read_file(&path, MAX_IMAGE_BYTES.min(remaining), "image")?;
            let mime_type = image_mime(&bytes).context("unsupported image format")?;
            remaining -= bytes.len();
            images.push(json!({"data":STANDARD.encode(bytes),"mimeType":mime_type}));
        }
        Ok((text, images))
    }
}

fn read_file(path: &Path, limit: usize, label: &str) -> Result<Vec<u8>> {
    // Check before opening so a named pipe is never opened as prompt input.
    let meta = fs::metadata(path).map_err(|_| anyhow::anyhow!("could not inspect {label} file"))?;
    ensure!(meta.is_file(), "{label} must be a regular file");
    ensure!(meta.len() <= limit as u64, "{label} exceeds its byte limit");
    let file = File::open(path).map_err(|_| anyhow::anyhow!("could not open {label} file"))?;
    let opened = file
        .metadata()
        .map_err(|_| anyhow::anyhow!("could not inspect {label} file"))?;
    ensure!(opened.is_file(), "{label} must be a regular file");
    ensure!(
        opened.len() <= limit as u64,
        "{label} exceeds its byte limit"
    );
    read_limited(file, limit, label)
}

fn read_limited(input: impl Read, limit: usize, label: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("could not read {label}"))?;
    ensure!(bytes.len() <= limit, "{label} exceeds its byte limit");
    Ok(bytes)
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    // The daemon checks the entire container and enforces decode limits.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Command {
        id: String,
        #[command(flatten)]
        input: PromptInput,
    }

    fn parse(args: &[&str]) -> PromptInput {
        Command::try_parse_from(["fixture", "agent"].into_iter().chain(args.iter().copied()))
            .unwrap()
            .input
    }

    #[test]
    fn all_prompt_sources_are_exclusive() {
        for args in [
            ["positional", "--prompt", "named"],
            ["positional", "--prompt-file", "-"],
            ["--prompt", "named", "--prompt-file"],
        ] {
            let mut argv = vec!["fixture", "agent"];
            argv.extend(args);
            if argv.last() == Some(&"--prompt-file") {
                argv.push("-");
            }
            assert_eq!(
                Command::try_parse_from(argv).err().unwrap().kind(),
                clap::error::ErrorKind::ArgumentConflict
            );
        }
        assert_eq!(
            parse(&[" -- plain \n"]).resolve().unwrap().0,
            " -- plain \n"
        );
        assert_eq!(
            parse(&["--prompt=- leading"]).resolve().unwrap().0,
            "- leading"
        );
    }

    struct NeverRead;
    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("implicit stdin read");
        }
    }

    #[test]
    fn stdin_is_explicit_and_preserves_bytes() {
        assert!(parse(&[]).resolve_with_stdin(NeverRead).is_err());
        assert_eq!(
            parse(&["--prompt-file", "-"])
                .resolve_with_stdin(&b"  line\r\n\n"[..])
                .unwrap()
                .0,
            "  line\r\n\n"
        );
        let oversized = vec![b'x'; MAX_PROMPT_BYTES + 1];
        assert!(
            parse(&["--prompt-file", "-"])
                .resolve_with_stdin(oversized.as_slice())
                .is_err()
        );
    }

    #[test]
    fn file_input_preserves_text_and_errors_hide_paths_and_data() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("private-prompt.txt");
        let name = path.to_str().unwrap();
        fs::write(&path, b"  line\r\n\n")?;
        assert_eq!(
            parse(&["--prompt-file", name])
                .resolve_with_stdin(NeverRead)?
                .0,
            "  line\r\n\n"
        );
        fs::write(&path, b"private contents\xff")?;
        assert_eq!(
            parse(&["--prompt-file", name])
                .resolve()
                .unwrap_err()
                .to_string(),
            "prompt must be valid UTF-8"
        );
        let dir = root.path().to_str().unwrap();
        assert!(parse(&["--prompt-file", dir]).resolve().is_err());
        fs::remove_file(path.clone())?;
        assert_eq!(
            parse(&["--prompt-file", name])
                .resolve()
                .unwrap_err()
                .to_string(),
            "could not inspect prompt file"
        );
        Ok(())
    }

    #[test]
    fn signature_selects_mime_and_images_can_be_sent_without_text() -> Result<()> {
        let root = tempfile::tempdir()?;
        let names = [
            (&b"\x89PNG\r\n\x1a\n"[..], "image/png"),
            (&b"\xff\xd8\xff"[..], "image/jpeg"),
            (&b"GIF89a"[..], "image/gif"),
            (&b"RIFF\0\0\0\0WEBP"[..], "image/webp"),
        ];
        let paths = names
            .iter()
            .enumerate()
            .map(|(i, (bytes, _))| {
                let path = root.path().join(format!("{i}.txt"));
                fs::write(&path, bytes)?;
                Ok(path)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let args = paths
            .iter()
            .flat_map(|p| ["--image", p.to_str().unwrap()])
            .collect::<Vec<_>>();
        let (text, images) = parse(&args).resolve_with_stdin(NeverRead)?;
        assert!(text.is_empty());
        assert_eq!(images.len(), names.len());
        for (image, (bytes, mime)) in images.iter().zip(names) {
            assert_eq!(
                image,
                &json!({"data":STANDARD.encode(bytes),"mimeType":mime})
            );
        }
        Ok(())
    }

    #[test]
    fn enforces_image_count_and_byte_limits() -> Result<()> {
        let root = tempfile::tempdir()?;
        let image = root.path().join("fixture.png");
        let file = File::create(&image)?;
        file.set_len(MAX_IMAGE_BYTES as u64 + 1)?;
        let args = ["--image", image.to_str().unwrap()];
        assert_eq!(
            parse(&args).resolve().unwrap_err().to_string(),
            "image exceeds its byte limit"
        );
        file.set_len(MAX_IMAGE_BYTES as u64)?;
        use std::io::Write;
        File::options()
            .write(true)
            .open(&image)?
            .write_all(b"\x89PNG\r\n\x1a\n")?;
        assert_eq!(parse(&args.repeat(2)).resolve()?.1.len(), 2);
        assert_eq!(
            parse(&args.repeat(3)).resolve().unwrap_err().to_string(),
            "image exceeds its byte limit"
        );
        assert_eq!(
            parse(&args.repeat(9)).resolve().unwrap_err().to_string(),
            "too many images (maximum 8)"
        );
        Ok(())
    }
}
