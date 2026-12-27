//! Owner-only interactive password configuration.
use crate::{
    Cli,
    launch_scope::Scope,
    output::{Output, RenderedError, structured},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

struct Failure(&'static str, &'static str);
type Edit<T> = std::result::Result<T, Failure>;

pub(super) async fn execute(home: &Path, cli: &Cli, remove: bool) -> Result<()> {
    let result = if cli.host.is_some()
        || cli.key.is_some()
        || !Scope::from_env().is_ok_and(|scope| !scope.is_bound())
        || std::env::var_os("PILSNER_AGENT_SERVER_ID").is_some()
    {
        Err(Failure(
            "PASSWORD_LOCAL_ONLY",
            "Run this command locally outside an agent launch, without --host or --key.",
        ))
    } else {
        edit(home, remove).await
    };
    let output = cli.output();
    let record = result.map_err(|Failure(code, message)| match output {
        Output::Table => anyhow::anyhow!("{message}"),
        _ => RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":message}}),
        ))
        .into(),
    })?;
    if cli.quiet {
        println!("{}", record["action"].as_str().unwrap_or_default());
    } else if matches!(output, Output::Table) {
        println!("{}", record["message"].as_str().unwrap_or_default());
    } else {
        println!("{}", structured(output, &record));
    }
    Ok(())
}

#[cfg(not(unix))]
async fn edit(_: &Path, _: bool) -> Edit<Value> {
    Err(Failure(
        "PASSWORD_UNSUPPORTED",
        "Local password editing is unavailable on this platform.",
    ))
}

#[cfg(unix)]
async fn edit(path: &Path, remove: bool) -> Edit<Value> {
    use pilsner_daemon::config_home::Home;
    let invalid = || {
        Failure(
            "INVALID_CONFIG",
            "Check the private Pilsner home and config.json.",
        )
    };
    let home = Home::open(path).ok().flatten().ok_or_else(invalid)?;
    let editable = || async {
        if let Some(runtime) = home.runtime().map_err(|_| invalid())?
            && runtime.is_owned().map_err(|_| invalid())?
            && crate::daemon_config::launch_password_active(&runtime)
                .await
                .map_err(|_| invalid())?
        {
            return Err(Failure(
                "PASSWORD_MANAGED_EXTERNALLY",
                "The running daemon uses PILSNER_DAEMON_PASSWORD. Change it at launch.",
            ));
        }
        Ok(())
    };
    let read = || -> Edit<Value> {
        let bytes = home.read().map_err(|_| invalid())?;
        let settings = match bytes {
            Some(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|_| invalid())?,
            None => json!({}),
        };
        if !settings.is_object() {
            return Err(invalid());
        }
        if !settings["passwordFile"].is_null() {
            return Err(Failure(
                "PASSWORD_MANAGED_EXTERNALLY",
                "The daemon uses an external passwordFile. Manage that file separately.",
            ));
        }
        if remove && settings["allowRemote"] == true {
            return Err(Failure(
                "PASSWORD_REQUIRED",
                "Disable remote listening before removing the password.",
            ));
        }
        Ok(settings)
    };
    let lock = || {
        home.lock().map_err(|_| {
            Failure(
                "CONFIG_LOCK_FAILED",
                "Use a private home and finish any other configuration edit first.",
            )
        })
    };
    let prior = {
        let _guard = lock()?;
        editable().await?;
        read()?["passwordVerifier"].clone()
    };
    // Do not hold the configuration lock while waiting at the terminal.
    let replacement = if remove {
        None
    } else {
        Some(prompt_verifier()?)
    };
    let _guard = lock()?;
    editable().await?;
    let mut settings = read()?;
    if settings["passwordVerifier"] != prior {
        return Err(Failure(
            "PASSWORD_CHANGED",
            "The password changed during entry. Retry the command.",
        ));
    }
    let fields = settings.as_object_mut().ok_or_else(invalid)?;
    if let Some(value) = replacement {
        fields.insert("passwordVerifier".into(), json!(value));
    } else {
        fields.remove("passwordVerifier");
    }
    let mut bytes = serde_json::to_vec_pretty(&settings).map_err(|_| invalid())?;
    bytes.push(b'\n');
    home.replace(&bytes).map_err(|_| {
        Failure(
            "PASSWORD_SAVE_FAILED",
            "Could not confirm the password edit. Check the saved configuration.",
        )
    })?;

    let pending = || {
        Failure(
            "PASSWORD_SAVED_RELOAD_FAILED",
            "Saved, but the running daemon did not confirm the password change. Reload or restart it.",
        )
    };
    let runtime = home.runtime().map_err(|_| pending())?;
    let (live, disconnected) = match runtime {
        Some(runtime) if runtime.is_owned().map_err(|_| pending())? => {
            let report = crate::daemon_config::reload(&runtime, true)
                .await
                .map_err(|_| pending())?;
            if report["passwordConfigured"] != !remove {
                return Err(pending());
            }
            (
                true,
                report["disconnectedSessionCount"].as_u64().unwrap_or(0),
            )
        }
        _ => (false, 0),
    };
    let action = if remove {
        "password_removed"
    } else {
        "password_set"
    };
    let mut message = if remove {
        "Daemon password removed."
    } else {
        "Daemon password updated."
    }
    .to_owned();
    if !live {
        message.push_str(" The daemon is not running.");
    } else if disconnected != 0 {
        message.push_str(&format!(" Disconnected password sessions: {disconnected}."));
    }
    Ok(
        json!({"action":action,"appliedLive":live,"passwordConfigured":!remove,
        "disconnectedSessionCount":disconnected,"configPath":path.join("config.json"),"message":message}),
    )
}

#[cfg(unix)]
fn prompt_verifier() -> Edit<String> {
    use rustix::termios::{self, LocalModes, OptionalActions, SpecialCodeIndex, Termios};
    use std::io::{self, IsTerminal, Read, Write};
    use zeroize::Zeroizing;

    struct Restore(Termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = termios::tcsetattr(io::stdin(), OptionalActions::Flush, &self.0);
        }
    }
    let unavailable = || {
        Failure(
            "PASSWORD_TTY_REQUIRED",
            "Use an interactive terminal to enter the daemon password.",
        )
    };
    let cancelled = || Failure("PASSWORD_CANCELLED", "Password update cancelled.");
    let invalid = || {
        Failure(
            "INVALID_PASSWORD",
            "Use 12 to 256 UTF-8 bytes with no control characters or surrounding whitespace.",
        )
    };
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(unavailable());
    }
    let original = termios::tcgetattr(&stdin).map_err(|_| unavailable())?;
    let mut hidden = original.clone();
    hidden
        .local_modes
        .remove(LocalModes::ECHO | LocalModes::ECHONL | LocalModes::ICANON | LocalModes::ISIG);
    hidden.special_codes[SpecialCodeIndex::VMIN] = 1;
    hidden.special_codes[SpecialCodeIndex::VTIME] = 0;
    termios::tcsetattr(&stdin, OptionalActions::Flush, &hidden).map_err(|_| unavailable())?;
    let restore = Restore(original);
    let mut input = stdin.lock();
    let mut ask = |label: &str| -> Edit<Zeroizing<Vec<u8>>> {
        let mut err = io::stderr().lock();
        write!(err, "{label}: ")
            .and_then(|_| err.flush())
            .map_err(|_| unavailable())?;
        let mut line = Zeroizing::new(Vec::with_capacity(256));
        let mut byte = Zeroizing::new([0u8; 1]);
        let mut overflow = false;
        loop {
            input.read_exact(&mut *byte).map_err(|_| cancelled())?;
            match byte[0] {
                b'\r' | b'\n' => break,
                3 | 4 | 27 => return Err(cancelled()),
                8 | 127 => {
                    // Backspace removes the last complete UTF-8 character.
                    while let Some(b) = line.pop() {
                        if b & 0xc0 != 0x80 {
                            break;
                        }
                    }
                }
                21 => {
                    line.clear();
                    overflow = false;
                }
                b if line.len() < 256 => line.push(b),
                _ => overflow = true,
            }
        }
        writeln!(err).map_err(|_| unavailable())?;
        if overflow || line.len() < 12 {
            return Err(invalid());
        }
        Ok(line)
    };
    let first = ask("New daemon password")?;
    let confirmation = ask("Confirm daemon password")?;
    drop(restore);
    if first.as_slice() != confirmation.as_slice() {
        return Err(Failure("PASSWORD_MISMATCH", "Passwords do not match."));
    }
    let password = std::str::from_utf8(&first).map_err(|_| invalid())?;
    pilsner_daemon::create_password_verifier(password).map_err(|_| invalid())
}
