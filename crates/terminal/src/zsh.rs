use portable_pty::CommandBuilder;
use std::{
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const ORIGINAL_ZDOTDIR: &str = "PILSNER_ORIGINAL_ZDOTDIR";

// Loading this file keeps zsh's first-run wizard from intercepting PTY input.
// Restore the user's startup directory before zsh loads any other user files.
const STARTUP: &str = r#"
if [[ -v PILSNER_ORIGINAL_ZDOTDIR ]]; then
    export ZDOTDIR="$PILSNER_ORIGINAL_ZDOTDIR"
else
    unset ZDOTDIR
fi
unset PILSNER_ORIGINAL_ZDOTDIR
if [[ -n "${ZDOTDIR-${HOME-}}" && -r "${ZDOTDIR-${HOME-}}/.zshenv" ]]; then
    source "${ZDOTDIR-${HOME-}}/.zshenv"
fi
"#;

pub(crate) struct Startup(PathBuf);

impl Startup {
    pub(crate) fn create(runtime: &Path) -> io::Result<Self> {
        let directory = runtime.join(format!("zsh-{}", uuid::Uuid::new_v4().simple()));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let startup = Self(directory);
        std::fs::OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(startup.0.join(".zshenv"))?
            .write_all(STARTUP.as_bytes())?;
        Ok(startup)
    }

    pub(crate) fn configure(&self, cmd: &mut CommandBuilder) {
        if let Some(original) = cmd.get_env("ZDOTDIR").map(ToOwned::to_owned) {
            cmd.env(ORIGINAL_ZDOTDIR, original);
        } else {
            cmd.env_remove(ORIGINAL_ZDOTDIR);
        }
        cmd.env("ZDOTDIR", &self.0);
    }
}

impl Drop for Startup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join(".zshenv"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CreateTerminal, TerminalManager, TerminalOutput};
    use std::time::Duration;
    use tokio::{sync::broadcast, time::timeout};

    async fn expect_output(live: &mut broadcast::Receiver<TerminalOutput>, marker: &str) {
        let mut output = Vec::new();
        timeout(Duration::from_secs(5), async {
            loop {
                output.extend(live.recv().await.unwrap().bytes);
                if String::from_utf8_lossy(&output).contains(marker) {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "PTY did not produce {marker:?}: {:?}",
                String::from_utf8_lossy(&output)
            )
        });
        assert!(!String::from_utf8_lossy(&output).contains("zsh-newuser-install"));
    }

    #[tokio::test]
    async fn fresh_zsh_accepts_first_input_and_keeps_user_startup_files() {
        let zsh = Path::new("/bin/zsh");
        if !zsh.is_file() {
            return;
        }
        let fixture = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new().with_zsh_startup(Startup::create(fixture.path()).unwrap());
        for configured in [false, true] {
            let home = fixture
                .path()
                .join(if configured { "configured" } else { "fresh" });
            std::fs::create_dir(&home).unwrap();
            let startup = home.join("dot files");
            std::fs::create_dir(&startup).unwrap();
            if configured {
                std::fs::write(startup.join(".zshenv"), "export USER_STARTUP=env\n").unwrap();
                std::fs::write(
                    startup.join(".zshrc"),
                    "export USER_STARTUP=${USER_STARTUP}:rc\n",
                )
                .unwrap();
            }
            let terminal = manager
                .create(CreateTerminal {
                    default_colors: None,
                    cwd: home.clone(),
                    program: zsh.into(),
                    args: vec![],
                    env: [
                        ("HOME".into(), home.to_str().unwrap().into()),
                        ("ZDOTDIR".into(), startup.to_str().unwrap().into()),
                        ("TERM".into(), "xterm-256color".into()),
                    ]
                    .into(),
                    rows: 24,
                    cols: 80,
                })
                .await
                .unwrap();
            let (snapshot, mut live) = manager.observe(&terminal.id).await.unwrap();
            assert!(!String::from_utf8_lossy(&snapshot.ansi).contains("zsh-newuser-install"));
            let probe =
                b"printf 'SIZE=%s STARTUP=%s\\n' \"$(stty size)\" \"${USER_STARTUP:-empty}\"\n";
            manager.input(&terminal.id, probe.to_vec()).await.unwrap();
            let startup_result = if configured { "env:rc" } else { "empty" };
            expect_output(&mut live, &format!("SIZE=24 80 STARTUP={startup_result}")).await;
            manager.resize(&terminal.id, 32, 110).await.unwrap();
            manager.input(&terminal.id, probe.to_vec()).await.unwrap();
            expect_output(&mut live, &format!("SIZE=32 110 STARTUP={startup_result}")).await;
            manager.close(&terminal.id).await.unwrap();
        }
    }
}
