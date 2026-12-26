use anyhow::{Result, anyhow, ensure};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{Instant, timeout_at},
};

const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WAVE_BYTES: usize = 12 * 1024 * 1024;
const WAVE_HEADER_BYTES: usize = 44;

// eSpeak NG writes these lengths when --stdout cannot seek back to the header.
const STREAMING_RIFF_SIZE: u32 = 0x7fff_f024;
const STREAMING_DATA_SIZE: u32 = 0x7fff_f000;

pub(crate) async fn speak(
    backend: &crate::speech_settings::Backend,
    text: &str,
) -> Result<Vec<u8>> {
    use crate::speech_settings::{Backend, collect, request_client};
    let Backend::Openai {
        key,
        url,
        model,
        voice,
        ..
    } = backend
    else {
        let Backend::Local(command) = backend else {
            unreachable!()
        };
        return synthesize_with_timeout(
            &command.command.executable,
            &command.command.args,
            text,
            SYNTHESIS_TIMEOUT,
            Some(command),
        )
        .await;
    };
    let response = request_client()?
        .post(url.join("audio/speech")?)
        .bearer_auth(key)
        .timeout(SYNTHESIS_TIMEOUT)
        .json(
            &serde_json::json!({"model":model,"voice":voice.as_deref().unwrap_or("alloy"),
          "input":text,"response_format":"wav"}),
        )
        .send()
        .await
        .map_err(|_| anyhow!("speech endpoint could not be reached"))?;
    normalize_wave(collect(response, MAX_WAVE_BYTES).await?)
        .ok_or_else(|| anyhow!("invalid speech WAV"))
}

#[cfg(test)]
async fn synthesize(executable: &Path, args: &[String], text: &str) -> Result<Vec<u8>> {
    synthesize_with_timeout(executable, args, text, SYNTHESIS_TIMEOUT, None).await
}

async fn synthesize_with_timeout(
    executable: &Path,
    args: &[String],
    text: &str,
    limit: Duration,
    local: Option<&crate::speech_settings::LocalCommand>,
) -> Result<Vec<u8>> {
    ensure!(executable.is_absolute(), "invalid speech executable");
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
        .map_err(|_| anyhow!("could not start speech synthesis"))?;
    let stdin = child.stdin.take().expect("speech stdin is piped");
    let stdout = child.stdout.take().expect("speech stdout is piped");

    let operation = async {
        let send_text = async move {
            let mut stdin = stdin;
            stdin
                .write_all(text.as_bytes())
                .await
                .map_err(|_| anyhow!("could not send speech input"))
            // Dropping stdin delivers EOF even when the synth needs all text first.
        };
        let collect_wave = async move {
            let mut wave = Vec::new();
            stdout
                .take((MAX_WAVE_BYTES + 1) as u64)
                .read_to_end(&mut wave)
                .await
                .map_err(|_| anyhow!("could not read speech output"))?;
            ensure!(wave.len() <= MAX_WAVE_BYTES, "speech output is too large");
            Ok(wave)
        };
        let wait = async {
            let status = child
                .wait()
                .await
                .map_err(|_| anyhow!("could not wait for speech synthesis"))?;
            ensure!(status.success(), "speech synthesis failed");
            Ok(())
        };
        let ((), wave, ()) = tokio::try_join!(send_text, collect_wave, wait)?;
        Ok(wave)
    };
    let error = match timeout_at(deadline, operation).await {
        Ok(Ok(wave)) => return normalize_wave(wave).ok_or_else(|| anyhow!("invalid speech WAV")),
        Ok(Err(error)) => error,
        Err(_) => anyhow!("speech synthesis timed out"),
    };
    // kill() also waits for the process. If this future is dropped,
    // kill_on_drop hands cleanup off to Tokio's process reaper.
    let _ = child.kill().await;
    Err(error)
}

fn normalize_wave(mut wave: Vec<u8>) -> Option<Vec<u8>> {
    if wave.len() < WAVE_HEADER_BYTES || &wave[..4] != b"RIFF" || &wave[8..12] != b"WAVE" {
        return None;
    }
    let riff_size = read_u32(&wave[4..8]);
    let streaming = riff_size == STREAMING_RIFF_SIZE;
    if !streaming && riff_size as usize != wave.len() - 8 {
        return None;
    }

    let mut format = None;
    let mut samples = None;
    let mut cursor = 12;
    while cursor < wave.len() {
        let header = wave.get(cursor..cursor.checked_add(8)?)?;
        let chunk_id = &header[..4];
        let declared_size = read_u32(&header[4..]);
        let start = cursor + 8;
        let size = if streaming && chunk_id == b"data" {
            if declared_size != STREAMING_DATA_SIZE {
                return None;
            }
            wave.len() - start
        } else {
            declared_size as usize
        };
        let end = start.checked_add(size)?;
        let chunk = wave.get(start..end)?;
        match chunk_id {
            b"fmt " => {
                if format.is_some() || chunk.len() < 16 || chunk[..4] != [1, 0, 1, 0] {
                    return None;
                }
                let sample_rate = read_u32(&chunk[4..8]);
                if sample_rate == 0
                    || sample_rate.checked_mul(2)? != read_u32(&chunk[8..12])
                    || chunk[12..16] != [2, 0, 16, 0]
                {
                    return None;
                }
                format = Some(<[u8; 16]>::try_from(&chunk[..16]).ok()?);
            }
            b"data" => {
                if format.is_none() || samples.is_some() || size == 0 || size % 2 != 0 {
                    return None;
                }
                samples = Some(start..end);
            }
            _ => {}
        }
        cursor = end.checked_add(size % 2)?;
        if cursor > wave.len() {
            return None;
        }
    }

    let format = format?;
    let samples = samples?;
    let data_size = samples.len();
    // Keep only the validated format and PCM payload in the browser-facing WAV.
    wave.copy_within(samples, WAVE_HEADER_BYTES);
    wave.truncate(WAVE_HEADER_BYTES + data_size);
    let riff_size = (wave.len() - 8) as u32;
    wave[4..8].copy_from_slice(&riff_size.to_le_bytes());
    wave[12..16].copy_from_slice(b"fmt ");
    wave[16..20].copy_from_slice(&16_u32.to_le_bytes());
    wave[20..36].copy_from_slice(&format);
    wave[36..40].copy_from_slice(b"data");
    wave[40..44].copy_from_slice(&(data_size as u32).to_le_bytes());
    Some(wave)
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("WAV field is four bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav() -> Vec<u8> {
        b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x22\x56\0\0\x44\xac\0\0\x02\0\x10\0data\x04\0\0\0\x00\x80\xff\x7f".to_vec()
    }

    #[test]
    fn normalizes_streaming_and_ancillary_chunks() {
        let expected = wav();
        assert_eq!(normalize_wave(expected.clone()).unwrap(), expected);

        let mut streaming = expected.clone();
        streaming[4..8].copy_from_slice(&STREAMING_RIFF_SIZE.to_le_bytes());
        streaming[40..44].copy_from_slice(&STREAMING_DATA_SIZE.to_le_bytes());
        assert_eq!(normalize_wave(streaming.clone()).unwrap(), expected);
        streaming.pop();
        assert!(normalize_wave(streaming).is_none());

        let mut extended = expected.clone();
        extended.splice(12..12, *b"JUNK\x03\0\0\0abc\0");
        extended[4..8].copy_from_slice(&52_u32.to_le_bytes());
        assert_eq!(normalize_wave(extended).unwrap(), expected);
    }

    #[test]
    fn rejects_malformed_or_non_mono_pcm() {
        let valid = wav();
        for len in 0..valid.len() {
            assert!(normalize_wave(valid[..len].to_vec()).is_none());
        }
        for (offset, byte) in [
            (0, b'X'),
            (4, 0),
            (20, 3),
            (22, 2),
            (28, 0),
            (32, 4),
            (34, 8),
            (40, 2),
        ] {
            let mut malformed = valid.clone();
            malformed[offset] = byte;
            assert!(normalize_wave(malformed).is_none(), "offset {offset}");
        }
        let mut bad_stream = valid;
        bad_stream[4..8].copy_from_slice(&STREAMING_RIFF_SIZE.to_le_bytes());
        assert!(normalize_wave(bad_stream).is_none());
    }

    #[cfg(unix)]
    fn shell_args(script: &str) -> Vec<String> {
        vec!["-c".into(), script.into()]
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn passes_text_as_utf8_stdin_and_returns_wav() {
        let script = r#"
            IFS= read -r input || exit 21
            [ "$input" = "$(printf 'literal; $HOME \303\251')" ] || exit 22
            if IFS= read -r extra; then exit 23; fi
            printf 'RIFF\050\000\000\000WAVEfmt \020\000\000\000\001\000\001\000\042\126\000\000\104\254\000\000\002\000\020\000data\004\000\000\000\000\200\377\177'
        "#;
        let output = synthesize(
            Path::new("/bin/sh"),
            &shell_args(script),
            "literal; $HOME \u{e9}\n",
        )
        .await
        .unwrap();
        assert_eq!(output, wav());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_bad_commands_and_bounded_output() {
        let shell = Path::new("/bin/sh");
        let invalid = synthesize(shell, &shell_args("printf invalid"), "")
            .await
            .unwrap_err();
        assert_eq!(invalid.to_string(), "invalid speech WAV");

        let broken = synthesize(
            shell,
            &shell_args("printf 'synthetic stderr secret' >&2; exit 7"),
            "",
        )
        .await
        .unwrap_err();
        assert_eq!(broken.to_string(), "speech synthesis failed");

        let oversized = synthesize(
            shell,
            &shell_args("exec /bin/dd if=/dev/zero bs=1048576 count=13"),
            "",
        )
        .await
        .unwrap_err();
        assert_eq!(oversized.to_string(), "speech output is too large");

        let relative = synthesize(Path::new("synth"), &[], "").await.unwrap_err();
        assert_eq!(relative.to_string(), "invalid speech executable");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_a_hung_command() {
        let result = synthesize_with_timeout(
            Path::new("/bin/sh"),
            &shell_args("exec /bin/sleep 60"),
            "",
            Duration::from_millis(250),
            None,
        )
        .await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "speech synthesis timed out"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_synthesis_kills_and_reaps_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("pid");
        let mut args = shell_args(r#"printf '%s\n' "$$" > "$1"; exec /bin/sleep 60"#);
        args.extend(["synth-fixture".into(), ready.to_str().unwrap().into()]);
        let task = tokio::spawn(async move { synthesize(Path::new("/bin/sh"), &args, "").await });
        let child = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pid) = std::fs::read_to_string(&ready)
                    && let Some(pid) = pid.strip_suffix('\n')
                    && let Ok(pid) = pid.parse::<u32>()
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
