//! Project speech preferences into an explicitly configured command adapter.
use super::{Kind, Site, bounded, env_text};
use crate::voice::Command;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Component, Path},
};

const PARAMETERS: [(&str, &str); 6] = [
    ("{modelsDir}", "PILSNER_SPEECH_MODELS_DIR"),
    ("{model}", "PILSNER_SPEECH_MODEL"),
    ("{language}", "PILSNER_SPEECH_LANGUAGE"),
    ("{voice}", "PILSNER_SPEECH_VOICE"),
    ("{speakerId}", "PILSNER_SPEECH_SPEAKER_ID"),
    ("{speed}", "PILSNER_SPEECH_SPEED"),
];

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LocalCommand {
    pub(crate) command: Command,
    env: BTreeMap<&'static str, OsString>,
}

impl LocalCommand {
    pub(super) fn new(
        mut command: Command,
        model_root: Option<&Path>,
        kind: Kind,
        site: &Site,
        language: Option<String>,
        env: &impl Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let root = env_text(env, "PILSNER_LOCAL_MODELS_DIR", 4096)
            .filter(|value| valid_root(Path::new(value)))
            .map(OsString::from)
            .or_else(|| model_root.map(|path| path.as_os_str().to_owned()));
        let model = env_text(env, kind.local_model_env(), 256).or_else(|| site.model.clone());
        let (voice, speaker, speed) = if kind.tts() {
            let voice =
                env_text(env, "PILSNER_VOICE_LOCAL_TTS_VOICE", 256).or_else(|| site.voice.clone());
            let speaker = super::speaker_env(env).or(site.speaker_id);
            let speed = super::speed_env(env).or_else(|| site.speed.clone());
            (
                voice,
                speaker.map(|v| v.to_string()),
                speed.map(|v| v.to_string()),
            )
        } else {
            (None, None, None)
        };
        let values = [
            root,
            model.map(Into::into),
            language.map(Into::into),
            voice.map(Into::into),
            speaker.map(Into::into),
            speed.map(Into::into),
        ];
        for arg in &mut command.args {
            if let Some(index) = PARAMETERS.iter().position(|(token, _)| *arg == *token) {
                let value = values[index].as_ref()?.to_str()?;
                *arg = value.to_owned();
            }
        }
        let env = PARAMETERS
            .into_iter()
            .zip(values)
            .filter_map(|((_, name), value)| value.map(|value| (name, value)))
            .collect();
        Some(Self { command, env })
    }

    pub(crate) fn environment(&self, child: &mut tokio::process::Command) {
        for (_, name) in PARAMETERS {
            child.env_remove(name);
        }
        child.envs(&self.env);
    }
}

pub(super) fn valid_root(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && path
            .as_os_str()
            .to_str()
            .is_some_and(|value| bounded(value, 4096))
        && path
            .components()
            .all(|part| !matches!(part, Component::ParentDir | Component::CurDir))
        && !path
            .components()
            .any(|part| part.as_os_str() == OsStr::new(".paseo"))
}
