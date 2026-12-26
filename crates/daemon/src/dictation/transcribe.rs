use anyhow::{Result, anyhow, ensure};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{Instant, timeout_at},
};

const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_PCM_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 128 * 1024;
const WAVE_HEADER_BYTES: usize = 44;

pub(super) async fn recognize(
    backend: &crate::speech_settings::Backend,
    rate: u32,
    pcm: Vec<u8>,
) -> Result<String> {
    use crate::speech_settings::{Backend, collect, request_client};
    let Backend::Openai {
        key,
        url,
        model,
        language,
        ..
    } = backend
    else {
        let Backend::Local(command) = backend else {
            unreachable!()
        };
        return transcribe_with_timeout(
            &command.command.executable,
            &command.command.args,
            rate,
            pcm,
            TRANSCRIPTION_TIMEOUT,
            Some(command),
        )
        .await;
    };
    let header = wave_header(rate, pcm.len())?;
    let boundary = format!("pilsner-{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(pcm.len() + 1024);
    for (name, value) in [
        ("model", Some(model.as_str())),
        ("language", language.as_deref()),
    ] {
        if let Some(value) = value {
            body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
        }
    }
    body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend(header);
    body.extend(pcm);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = request_client()?
        .post(url.join("audio/transcriptions")?)
        .bearer_auth(key)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|_| anyhow!("speech endpoint could not be reached"))?;
    let bytes = collect(response, MAX_TEXT_BYTES).await?;
    let reply: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid transcription response"))?;
    Ok(reply["text"]
        .as_str()
        .ok_or_else(|| anyhow!("invalid transcription response"))?
        .trim()
        .to_owned())
}

#[cfg(test)]
async fn transcribe(
    executable: &Path,
    args: &[String],
    sample_rate: u32,
    pcm: Vec<u8>,
) -> Result<String> {
    transcribe_with_timeout(
        executable,
        args,
        sample_rate,
        pcm,
        TRANSCRIPTION_TIMEOUT,
        None,
    )
    .await
}

async fn transcribe_with_timeout(
    executable: &Path,
    args: &[String],
    sample_rate: u32,
    pcm: Vec<u8>,
    limit: Duration,
    local: Option<&crate::speech_settings::LocalCommand>,
) -> Result<String> {
    ensure!(executable.is_absolute(), "invalid transcription executable");
    let header = wave_header(sample_rate, pcm.len())?;
    let deadline = Instant::now() + limit;
    let mut child = Command::new(executable);
    if let Some(local) = local {
        local.environment(&mut child);
    }
    let mut child = child
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| anyhow!("could not start transcription"))?;
    let mut stdin = child.stdin.take().expect("transcription stdin is piped");
    let stdout = child.stdout.take().expect("transcription stdout is piped");

    let operation = async {
        let send_wave = async move {
            stdin
                .write_all(&header)
                .await
                .map_err(|_| anyhow!("could not send transcription input"))?;
            stdin
                .write_all(&pcm)
                .await
                .map_err(|_| anyhow!("could not send transcription input"))?;
            // Dropping stdin delivers EOF to the transcriber.
            Ok(())
        };
        let collect_text = async move {
            let mut bytes = Vec::new();
            stdout
                .take((MAX_TEXT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| anyhow!("could not read transcription output"))?;
            ensure!(
                bytes.len() <= MAX_TEXT_BYTES,
                "transcription output is too large"
            );
            Ok(bytes)
        };
        let wait = async {
            let status = child
                .wait()
                .await
                .map_err(|_| anyhow!("could not wait for transcription"))?;
            ensure!(status.success(), "transcription failed");
            Ok(())
        };
        let ((), bytes, ()) = tokio::try_join!(send_wave, collect_text, wait)?;
        Ok(bytes)
    };
    let error = match timeout_at(deadline, operation).await {
        Ok(Ok(bytes)) => {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| anyhow!("transcription output is not UTF-8"))?;
            return Ok(text.trim().to_owned());
        }
        Ok(Err(error)) => error,
        Err(_) => anyhow!("transcription timed out"),
    };
    // Start cleanup even when the deadline has passed. On timeout or cancellation,
    // dropping the child hands any remaining reap work to Tokio.
    let _ = child.start_kill();
    let _ = timeout_at(deadline, child.wait()).await;
    Err(error)
}

fn wave_header(sample_rate: u32, pcm_bytes: usize) -> Result<[u8; WAVE_HEADER_BYTES]> {
    ensure!(
        (8_000..=48_000).contains(&sample_rate),
        "invalid transcription sample rate"
    );
    ensure!(
        (2..=MAX_PCM_BYTES).contains(&pcm_bytes) && pcm_bytes.is_multiple_of(2),
        "invalid transcription audio length"
    );
    let pcm_bytes = pcm_bytes as u32;
    let mut header =
        *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0";
    header[4..8].copy_from_slice(&(pcm_bytes + 36).to_le_bytes());
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&(sample_rate * 2).to_le_bytes());
    header[40..44].copy_from_slice(&pcm_bytes.to_le_bytes());
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_header_describes_mono_signed_16_bit_pcm() {
        let header = wave_header(16_000, 4).unwrap();
        assert_eq!(
            &header,
            b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0"
        );

        for sample_rate in [8_000, 48_000] {
            let max = wave_header(sample_rate, MAX_PCM_BYTES).unwrap();
            assert_eq!(max[40..44], (MAX_PCM_BYTES as u32).to_le_bytes());
        }
        for sample_rate in [0, 7_999, 48_001, u32::MAX] {
            assert!(wave_header(sample_rate, 2).is_err());
        }
        for pcm_bytes in [0, 1, 3, MAX_PCM_BYTES + 2] {
            assert!(wave_header(16_000, pcm_bytes).is_err());
        }
    }

    #[cfg(unix)]
    fn shell_args(script: &str) -> Vec<String> {
        vec!["-c".into(), script.into()]
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sends_wav_on_stdin_and_trims_stdout() {
        let script = r#"
            [ "$1" = 'literal; $HOME' ] || exit 11
            wav=$(/usr/bin/od -An -v -t x1 | /usr/bin/tr -d '[:space:]')
            [ "$wav" = '524946462800000057415645666d74201000000001000100803e0000007d00000200100064617461040000000080ff7f' ] || exit 12
            printf ' \t caf\303\251 \r\n'
        "#;
        let mut args = shell_args(script);
        args.extend(["stt-fixture".into(), "literal; $HOME".into()]);
        let result = transcribe(Path::new("/bin/sh"), &args, 16_000, vec![0, 128, 255, 127])
            .await
            .unwrap();
        assert_eq!(result, "caf\u{e9}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn accepts_output_at_the_limit_and_rejects_extra_bytes() {
        let read_then_prefix = |bytes| {
            shell_args(&format!(
                "/bin/cat >/dev/null; exec /usr/bin/head -c {bytes} /dev/zero"
            ))
        };
        let run = |bytes| async move {
            transcribe(
                Path::new("/bin/sh"),
                &read_then_prefix(bytes),
                16_000,
                vec![0, 0],
            )
            .await
        };
        assert_eq!(run(MAX_TEXT_BYTES).await.unwrap().len(), MAX_TEXT_BYTES);
        assert_eq!(
            run(MAX_TEXT_BYTES + 1).await.unwrap_err().to_string(),
            "transcription output is too large"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn errors_omit_command_paths_arguments_and_child_output() {
        let run = |script| async move {
            transcribe(
                Path::new("/bin/sh"),
                &shell_args(script),
                16_000,
                vec![0, 0],
            )
            .await
            .unwrap_err()
            .to_string()
        };
        assert_eq!(
            run("/bin/cat >/dev/null; printf 'transcript'; printf 'private path' >&2; exit 7")
                .await,
            "transcription failed"
        );
        assert_eq!(
            run(r#"/bin/cat >/dev/null; printf 'transcript\377'"#).await,
            "transcription output is not UTF-8"
        );
        assert_eq!(
            transcribe(
                Path::new("/nonexistent-private-path/no-stt"),
                &["private argument".into()],
                16_000,
                vec![0, 0],
            )
            .await
            .unwrap_err()
            .to_string(),
            "could not start transcription"
        );
        assert_eq!(
            transcribe(Path::new("private-relative-stt"), &[], 16_000, vec![0, 0])
                .await
                .unwrap_err()
                .to_string(),
            "invalid transcription executable"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_when_the_child_never_reads_or_exits() {
        let result = transcribe_with_timeout(
            Path::new("/bin/sleep"),
            &["60".into()],
            16_000,
            vec![0; MAX_PCM_BYTES],
            Duration::from_millis(150),
            None,
        )
        .await;
        assert_eq!(result.unwrap_err().to_string(), "transcription timed out");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_transcription_kills_and_reaps_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("pid");
        let mut args = shell_args(r#"printf '%s\n' "$$" > "$1"; exec /bin/sleep 60"#);
        args.extend(["stt-fixture".into(), ready.to_str().unwrap().into()]);
        let task = tokio::spawn(async move {
            transcribe(Path::new("/bin/sh"), &args, 16_000, vec![0, 0]).await
        });
        let child = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pid) = std::fs::read_to_string(&ready)
                    && let Ok(pid) = pid.trim().parse::<u32>()
                {
                    break std::path::PathBuf::from(format!("/proc/{pid}"));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture started");
        assert!(child.exists());

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), async {
            while child.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancelled process was reaped");
    }
}
