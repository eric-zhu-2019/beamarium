//! The user's per-server choices, in `settings.json` next to `servers/`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::state::{Channel, ServerKind, Source, Version, write_atomically};

/// What the shell does for a server it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Never asked: show the first-download prompt.
    Ask,
    /// The user chose Use my own but has not picked a file yet.
    NeedsBinary,
    Use(Source),
}

/// The `source` setting: `managed`, `pinned:<version>`, `path:<file>`, or `path:` before a
/// file is picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum SourceSetting {
    Managed,
    Pinned(Version),
    Path(Option<PathBuf>),
}

impl SourceSetting {
    pub fn parse(text: &str) -> Result<SourceSetting, String> {
        match text.split_once(':') {
            None if text == "managed" => Ok(SourceSetting::Managed),
            Some(("pinned", v)) => Version::parse(v).map(SourceSetting::Pinned),
            Some(("path", "")) => Ok(SourceSetting::Path(None)),
            Some(("path", p)) => Ok(SourceSetting::Path(Some(p.into()))),
            _ => Err(format!(
                "not a source: {text:?}; use managed, pinned:<version>, or path:<file>"
            )),
        }
    }
}

impl TryFrom<String> for SourceSetting {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        SourceSetting::parse(&text)
    }
}

impl From<SourceSetting> for String {
    fn from(s: SourceSetting) -> String {
        match s {
            SourceSetting::Managed => "managed".into(),
            SourceSetting::Pinned(v) => format!("pinned:{v}"),
            SourceSetting::Path(p) => format!(
                "path:{}",
                p.map(|p| p.display().to_string()).unwrap_or_default()
            ),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<SourceSetting>,
    #[serde(default)]
    channel: Channel,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    servers: BTreeMap<ServerKind, Entry>,
}

#[derive(Debug, Clone)]
pub struct Settings {
    path: PathBuf,
    file: File,
}

impl Settings {
    /// A missing file is empty settings. A malformed one is logged and treated as empty, so a
    /// hand edit gone wrong asks again instead of stopping the shell.
    pub fn load(path: PathBuf) -> Settings {
        let file = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                eprintln!("beamarium: ignoring {}: {e}", path.display());
                File::default()
            }),
            Err(_) => File::default(),
        };
        Settings { path, file }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn source(&self, kind: ServerKind) -> Option<&SourceSetting> {
        self.file.servers.get(&kind)?.source.as_ref()
    }

    pub fn channel(&self, kind: ServerKind) -> Channel {
        self.file
            .servers
            .get(&kind)
            .map(|e| e.channel)
            .unwrap_or_default()
    }

    pub fn choice(&self, kind: ServerKind) -> Choice {
        match self.source(kind) {
            None => Choice::Ask,
            Some(SourceSetting::Path(None)) => Choice::NeedsBinary,
            Some(SourceSetting::Path(Some(p))) => Choice::Use(Source::Path(p.clone())),
            Some(SourceSetting::Pinned(v)) => Choice::Use(Source::Pinned(v.clone())),
            Some(SourceSetting::Managed) => Choice::Use(Source::Managed {
                channel: self.channel(kind),
            }),
        }
    }

    pub fn set_source(&mut self, kind: ServerKind, source: SourceSetting) {
        self.file.servers.entry(kind).or_default().source = Some(source);
    }

    pub fn set_channel(&mut self, kind: ServerKind, channel: Channel) {
        let channel = if kind.has_nightly() {
            channel
        } else {
            Channel::Stable
        };
        self.file.servers.entry(kind).or_default().channel = channel;
    }

    pub fn save(&self) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(&self.file).expect("settings serialize");
        bytes.push(b'\n');
        write_atomically(&self.path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_parse_and_print_back() {
        for text in ["managed", "pinned:0.2.4", "path:/opt/expert", "path:"] {
            let parsed = SourceSetting::parse(text).unwrap();
            assert_eq!(String::from(parsed), text);
        }
        for bad in ["", "pinned:", "pinned:../x", "latest", "path"] {
            assert!(SourceSetting::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn choices_follow_the_saved_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings::load(path.clone());
        assert_eq!(s.choice(ServerKind::Expert), Choice::Ask);
        s.set_source(ServerKind::Expert, SourceSetting::Path(None));
        assert_eq!(s.choice(ServerKind::Expert), Choice::NeedsBinary);
        s.set_source(ServerKind::Expert, SourceSetting::Managed);
        s.set_channel(ServerKind::Expert, Channel::Nightly);
        s.set_channel(ServerKind::Elp, Channel::Nightly);
        s.save().unwrap();

        let s = Settings::load(path);
        assert_eq!(
            s.choice(ServerKind::Expert),
            Choice::Use(Source::Managed {
                channel: Channel::Nightly
            })
        );
        assert_eq!(
            s.channel(ServerKind::Elp),
            Channel::Stable,
            "ELP has no nightly"
        );
        assert_eq!(s.choice(ServerKind::Elp), Choice::Ask);
    }
}
