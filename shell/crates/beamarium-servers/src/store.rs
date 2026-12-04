//! `resolve`, `check_updates`, and `report_failed`: the store's whole public behavior.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::github::{Pick, Platform, Release, Releases, parse_release};
use crate::http::{Fetched, Http, HttpError};
use crate::install::{self, Download, InstallError, Layout, Stage};
use crate::state::{
    Channel, Etag, Resolved, ServerId, ServerKind, ServerState, Source, Unavailable, Version,
};

pub struct Store {
    layout: Layout,
    releases: Releases,
    platform: Platform,
    http: Box<dyn Http>,
    /// Installs running in this process, for `resolve`.
    installing: Mutex<HashMap<ServerId, (Version, f32)>>,
}

/// What a check did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// A 304, or the latest release is already current.
    UpToDate {
        current: Version,
    },
    /// A new version is current. `previous` is the one it replaced.
    Installed {
        version: Version,
        previous: Option<Version>,
    },
    /// The latest release is marked bad, so nothing was downloaded.
    LatestIsBad {
        latest: Version,
        current: Option<Version>,
    },
    /// A pinned version already installed, or a path source. Nothing was fetched.
    Fixed,
    Unavailable(Unavailable),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// The release server or the download did not answer. Logged, never shown, unless
    /// nothing is installed.
    Offline(String),
    Verification {
        version: Version,
        reason: String,
    },
    Broken {
        version: Version,
        reason: String,
    },
    Local(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckError::Offline(e) => write!(f, "offline: {e}"),
            CheckError::Verification { version, reason } => {
                write!(f, "{version} failed verification: {reason}")
            }
            CheckError::Broken { version, reason } => write!(f, "{version} does not run: {reason}"),
            CheckError::Local(e) => write!(f, "{e}"),
        }
    }
}

fn local(e: io::Error) -> CheckError {
    CheckError::Local(e.to_string())
}

/// The latest release's version and download size, for the first-download prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    pub size: u64,
}

impl Store {
    pub fn new(
        servers_dir: PathBuf,
        releases: Releases,
        platform: Platform,
        http: Box<dyn Http>,
    ) -> Store {
        Store {
            layout: Layout { root: servers_dir },
            releases,
            platform,
            http,
            installing: Mutex::default(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Every build of `kind` with a `state.json`: Expert, or ELP per OTP major.
    pub fn installed(&self, kind: ServerKind) -> Vec<ServerId> {
        let dir = self.layout.root.join(kind.key());
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut ids: Vec<ServerId> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                match kind {
                    ServerKind::Expert => (name == "state.json").then_some(ServerId::Expert),
                    ServerKind::Elp => {
                        let otp = name.strip_prefix("state-otp")?.strip_suffix(".json")?;
                        Some(ServerId::Elp {
                            otp_major: otp.parse().ok()?,
                        })
                    }
                }
            })
            .collect();
        ids.sort();
        ids
    }

    pub fn state(&self, id: ServerId) -> io::Result<ServerState> {
        ServerState::read(&self.layout.state_path(id))
    }

    /// What to run for `id` right now, from disk alone. Never touches the network.
    pub fn resolve(&self, id: ServerId, source: &Source) -> Resolved {
        let ready = |version: &Version| {
            self.layout
                .is_installed(id, version)
                .then(|| Resolved::Ready {
                    version: version.clone(),
                    exe: self.layout.exe(id, version),
                })
        };
        let installing = || {
            let installing = self.installing.lock().unwrap();
            installing
                .get(&id)
                .map(|(version, progress)| Resolved::Installing {
                    version: version.clone(),
                    progress: *progress,
                })
        };
        let not_installed = Resolved::Unavailable {
            reason: Unavailable::NotInstalled,
        };
        match source {
            Source::Path(exe) if install::is_executable(exe) => Resolved::Own { exe: exe.clone() },
            Source::Path(exe) => Resolved::Unavailable {
                reason: Unavailable::NotFound(exe.clone()),
            },
            Source::Pinned(version) => ready(version).or_else(installing).unwrap_or(not_installed),
            Source::Managed { .. } => {
                let state = self.state(id).unwrap_or_default();
                let installed = [state.current, state.previous];
                installed
                    .iter()
                    .flatten()
                    .find_map(ready)
                    .or_else(installing)
                    .unwrap_or(not_installed)
            }
        }
    }

    /// Fetches the latest release without installing it.
    pub fn offer(
        &self,
        id: ServerId,
        channel: Channel,
    ) -> Result<Result<Offer, Unavailable>, CheckError> {
        let url = self.releases.latest_url(id.kind(), channel);
        let release = self.release(id, self.http.get(&url, None))?;
        Ok(match release.pick(id, self.platform) {
            Pick::Build { asset, .. } => Ok(Offer {
                version: release.version.clone(),
                size: asset.size,
            }),
            Pick::NoBuild { oldest } => Err(self.no_build(id, oldest)),
        })
    }

    /// Brings a managed server up to the latest release, or installs a pinned version that is
    /// missing. Blocks on the network and on the install lock; never call it on the UI thread.
    pub fn check_updates(
        &self,
        id: ServerId,
        source: &Source,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        match source {
            Source::Path(_) => Ok(Checked::Fixed),
            Source::Pinned(version) if self.layout.is_installed(id, version) => Ok(Checked::Fixed),
            Source::Pinned(version) => {
                let url = self.releases.tag_url(id.kind(), version);
                match self.http.get(&url, None) {
                    Err(HttpError::Status(404)) => Ok(Checked::Unavailable(
                        Unavailable::NoSuchVersion(version.clone()),
                    )),
                    answer => {
                        let release = self.release(id, answer)?;
                        self.apply(id, &release, None, true, progress)
                    }
                }
            }
            Source::Managed { channel } => {
                let url = self.releases.latest_url(id.kind(), *channel);
                let state = self.state(id).map_err(local)?;
                let current = state
                    .current
                    .clone()
                    .filter(|v| self.layout.is_installed(id, v));
                let etag = state
                    .etag
                    .filter(|e| e.url == url && current.is_some())
                    .map(|e| e.value);
                match (self.http.get(&url, etag.as_deref()), current) {
                    (Ok(Fetched::NotModified), Some(current)) => Ok(Checked::UpToDate { current }),
                    (answer, _) => {
                        let etag = match &answer {
                            Ok(Fetched::Ok { etag, .. }) => etag.clone(),
                            _ => None,
                        };
                        let release = self.release(id, answer)?;
                        let etag = etag.map(|value| Etag { url, value });
                        self.apply(id, &release, etag, false, progress)
                    }
                }
            }
        }
    }

    /// Marks `version` bad, rolls back to the previous version, and deletes the bad one.
    pub fn report_failed(&self, id: ServerId, version: &Version) -> io::Result<ServerState> {
        let _lock = install::lock(&self.layout.root)?;
        let mut state = self.state(id)?;
        state.mark_bad(version);
        state.write(&self.layout.state_path(id))?;
        install::prune(&self.layout, id, &state)?;
        Ok(state)
    }

    fn release(
        &self,
        id: ServerId,
        answer: Result<Fetched, HttpError>,
    ) -> Result<Release, CheckError> {
        match answer {
            Ok(Fetched::Ok { body, .. }) => {
                parse_release(id.kind(), &body).map_err(CheckError::Offline)
            }
            Ok(Fetched::NotModified) => {
                Err(CheckError::Offline("304 without a current version".into()))
            }
            Err(e) => Err(CheckError::Offline(e.to_string())),
        }
    }

    fn no_build(&self, id: ServerId, oldest: Option<u8>) -> Unavailable {
        match id {
            ServerId::Expert => Unavailable::UnsupportedPlatform,
            ServerId::Elp { otp_major } => Unavailable::NoBuild { otp_major, oldest },
        }
    }

    fn apply(
        &self,
        id: ServerId,
        release: &Release,
        etag: Option<Etag>,
        pinned: bool,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        let (asset, packaging, checksums) = match release.pick(id, self.platform) {
            Pick::Build {
                asset,
                packaging,
                checksums,
            } => (asset, packaging, checksums),
            Pick::NoBuild { oldest } => return Ok(Checked::Unavailable(self.no_build(id, oldest))),
        };
        let version = &release.version;
        let _lock = install::lock(&self.layout.root).map_err(local)?;
        let state_path = self.layout.state_path(id);
        let mut state = self.state(id).map_err(local)?;
        let installed = |v: &Option<Version>| {
            v.as_ref() == Some(version) && self.layout.is_installed(id, version)
        };

        if !pinned && state.is_bad(version) {
            state.etag = etag;
            state.write(&state_path).map_err(local)?;
            return Ok(Checked::LatestIsBad {
                latest: version.clone(),
                current: state.current,
            });
        }
        if installed(&state.current) {
            state.etag = etag.or(state.etag);
            state.write(&state_path).map_err(local)?;
            return Ok(Checked::UpToDate {
                current: version.clone(),
            });
        }
        if !installed(&state.previous) {
            self.installing
                .lock()
                .unwrap()
                .insert(id, (version.clone(), 0.0));
            let result = install::install(
                &self.layout,
                &Download {
                    id,
                    version,
                    asset,
                    packaging,
                    checksums,
                },
                self.http.as_ref(),
                &mut |stage| {
                    if let Stage::Downloading { fraction, .. } = &stage
                        && let Some(entry) = self.installing.lock().unwrap().get_mut(&id)
                    {
                        entry.1 = *fraction;
                    }
                    progress(stage)
                },
            );
            self.installing.lock().unwrap().remove(&id);
            if let Err(e) = result {
                let _ = install::remove_partials(&self.layout.server_dir(id));
                return Err(match e {
                    InstallError::Download(e) => CheckError::Offline(e.to_string()),
                    InstallError::Verification(reason) => CheckError::Verification {
                        version: version.clone(),
                        reason,
                    },
                    InstallError::Broken(reason) => CheckError::Broken {
                        version: version.clone(),
                        reason,
                    },
                    InstallError::Io(e) => local(e),
                });
            }
        }
        let previous = state.current.clone();
        state.promote(version.clone());
        state.etag = etag;
        state.write(&state_path).map_err(local)?;
        install::prune(&self.layout, id, &state).map_err(local)?;
        Ok(Checked::Installed {
            version: version.clone(),
            previous,
        })
    }
}
