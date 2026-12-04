//! Keeps one status item per language server the workspace needs. Each server kind has a
//! worker thread that runs the store's blocking calls in order; the UI only reads snapshots.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{
    Channel, CheckError, Checked, Choice, Resolved, ServerId, ServerKind, Settings, Source, Stage,
    Store, Unavailable, Version,
};

pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What a status item shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Checking,
    /// The first-download prompt is up.
    Prompt {
        version: Version,
        size: u64,
    },
    Downloading {
        version: Version,
        percent: u8,
    },
    Verifying {
        version: Version,
    },
    Installed {
        version: Version,
    },
    /// A newer version is installed and is used the next time the server starts.
    UpdateReady {
        version: Version,
    },
    FailedVerification {
        version: Version,
    },
    DoesNotRun {
        version: Version,
    },
    RolledBack {
        bad: Version,
        current: Version,
    },
    /// The latest release is marked bad and nothing older is installed.
    Bad {
        version: Version,
    },
    Offline,
    NoOtp,
    Unavailable(Unavailable),
    Own {
        exe: PathBuf,
    },
    NeedsBinary,
    Failed,
}

/// A button on a status item or the prompt. The automation socket presses them by `key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Download,
    UseMyOwn,
    Retry,
    RestartToUpdate,
    ChooseBinary,
    CheckNow,
}

impl Button {
    pub const ALL: [Button; 6] = [
        Button::Download,
        Button::UseMyOwn,
        Button::Retry,
        Button::RestartToUpdate,
        Button::ChooseBinary,
        Button::CheckNow,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Button::Download => "download",
            Button::UseMyOwn => "use-my-own",
            Button::Retry => "retry",
            Button::RestartToUpdate => "restart-to-update",
            Button::ChooseBinary => "choose-binary",
            Button::CheckNow => "check-now",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Button::Download => "Download",
            Button::UseMyOwn => "Use my own",
            Button::Retry => "Retry",
            Button::RestartToUpdate => "Restart to update",
            Button::ChooseBinary => "Choose binary",
            Button::CheckNow => "Check now",
        }
    }

    pub fn parse(key: &str) -> Option<Button> {
        Button::ALL.into_iter().find(|b| b.key() == key)
    }
}

/// One status item: the server, and its OTP major once the core reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ServerKind,
    pub id: Option<ServerId>,
    pub status: Status,
}

fn mb(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

impl Item {
    /// `Expert 0.2.4` or `ELP 2026-11-30 (OTP 29)`.
    fn named(&self, version: &Version) -> String {
        match self.id {
            Some(ServerId::Elp { otp_major }) => format!("ELP {version} (OTP {otp_major})"),
            _ => format!("{} {version}", self.kind.name()),
        }
    }

    pub fn text(&self) -> String {
        let name = self.kind.name();
        match &self.status {
            Status::Checking => format!("{name} checking"),
            Status::Prompt { .. } => format!("{name} not installed"),
            Status::Downloading { version, percent } => {
                format!("Downloading {} ({percent}%)", self.named(version))
            }
            Status::Verifying { version } => format!("Verifying {}", self.named(version)),
            Status::Installed { version } => format!("{} installed", self.named(version)),
            Status::UpdateReady { version } => format!("{} ready", self.named(version)),
            Status::FailedVerification { version } => {
                format!("{} failed verification", self.named(version))
            }
            Status::DoesNotRun { version } => format!("{} does not run", self.named(version)),
            Status::RolledBack { bad, current } => {
                format!("{name} {bad} failed, back on {current}")
            }
            Status::Bad { version } => format!("{name} {version} failed"),
            Status::Offline => format!("{name} unavailable, offline"),
            Status::NoOtp => format!("{name} needs an Erlang/OTP install"),
            Status::Unavailable(reason) => match reason {
                Unavailable::NoBuild {
                    otp_major,
                    oldest: Some(oldest),
                } if otp_major < oldest => format!("{name} needs OTP {oldest} or newer"),
                Unavailable::NoBuild { otp_major, .. } => {
                    format!("{name} has no build for OTP {otp_major}")
                }
                Unavailable::UnsupportedPlatform => format!("{name} has no build for this machine"),
                Unavailable::NotFound(path) => format!("{name} not found at {}", path.display()),
                Unavailable::NoSuchVersion(v) => format!("{name} {v} not found on GitHub"),
                Unavailable::Offline => format!("{name} unavailable, offline"),
                Unavailable::NotInstalled => format!("{name} not installed"),
            },
            Status::Own { exe } => format!("{name} from {}", exe.display()),
            Status::NeedsBinary => format!("{name} binary not chosen"),
            Status::Failed => format!("{name} install failed"),
        }
    }

    pub fn buttons(&self) -> &'static [Button] {
        match &self.status {
            Status::UpdateReady { .. } => &[Button::RestartToUpdate],
            Status::Offline | Status::Failed => &[Button::Retry],
            Status::NoOtp | Status::NeedsBinary | Status::Bad { .. } | Status::Unavailable(_) => {
                &[Button::ChooseBinary]
            }
            _ => &[],
        }
    }

    /// The first-download prompt, while it is up.
    pub fn prompt(&self) -> Option<String> {
        let Status::Prompt { version, size } = &self.status else {
            return None;
        };
        Some(format!(
            "Download {} {version} ({} MB) from github.com/{}? Beamarium keeps it updated.",
            self.kind.name(),
            mb(*size),
            self.kind.repo()
        ))
    }
}

/// One row of the Servers section in Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRow {
    pub kind: ServerKind,
    pub source: Option<SourceSetting>,
    pub channel: Channel,
    /// The installed version, for a managed or pinned source.
    pub version: Option<Version>,
}

enum Cmd {
    /// Resolve from settings and disk, then check or prompt.
    Open,
    Check,
    /// The running server would restart here; for now the item just picks up `current`.
    Restart,
}

type MakeStore = Box<dyn FnOnce() -> Option<Store> + Send>;

struct Shared {
    /// Built on first use, off the UI thread: the HTTP client loads TLS roots.
    store: OnceLock<Option<Store>>,
    make_store: Mutex<Option<MakeStore>>,
    settings: Mutex<Settings>,
    items: Mutex<BTreeMap<ServerKind, Item>>,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn store(&self) -> Option<&Store> {
        self.store
            .get_or_init(|| {
                let make = self.make_store.lock().unwrap().take();
                make.and_then(|make| make())
            })
            .as_ref()
    }

    /// Checks every managed server that has an install, whether or not this workspace needs
    /// it, so updates download in the background at start.
    fn check_installed(&self) {
        let Some(store) = self.store() else { return };
        for kind in ServerKind::ALL {
            let Choice::Use(source @ Source::Managed { .. }) =
                self.settings.lock().unwrap().choice(kind)
            else {
                continue;
            };
            for id in store.installed(kind) {
                if let Err(e) = store.check_updates(id, &source, &mut |_| {}) {
                    eprintln!("beamarium: {id} update check failed: {e}");
                }
            }
        }
    }

    fn set(&self, kind: ServerKind, status: Status) {
        if let Some(item) = self.items.lock().unwrap().get_mut(&kind) {
            if item.status == status {
                return;
            }
            item.status = status;
        }
        (self.notify)();
    }

    fn item(&self, kind: ServerKind) -> Option<Item> {
        self.items.lock().unwrap().get(&kind).cloned()
    }
}

pub struct Servers {
    shared: Arc<Shared>,
    workers: Mutex<BTreeMap<ServerKind, Sender<Cmd>>>,
}

impl Servers {
    /// `make_store` gives `None` on a platform neither server builds for. `notify` runs on
    /// worker threads after any item changes.
    pub fn new(
        make_store: impl FnOnce() -> Option<Store> + Send + 'static,
        settings: Settings,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Servers> {
        let servers = Arc::new(Servers {
            shared: Arc::new(Shared {
                store: OnceLock::new(),
                make_store: Mutex::new(Some(Box::new(make_store))),
                settings: Mutex::new(settings),
                items: Mutex::default(),
                notify: Box::new(notify),
            }),
            workers: Mutex::default(),
        });
        let weak = Arc::downgrade(&servers);
        thread::spawn(move || {
            if let Some(servers) = weak.upgrade() {
                servers.shared.check_installed();
            }
            loop {
                thread::sleep(CHECK_EVERY);
                let Some(servers) = weak.upgrade() else {
                    return;
                };
                servers.shared.check_installed();
                for kind in ServerKind::ALL {
                    servers.send(kind, Cmd::Check);
                }
            }
        });
        servers
    }

    /// Starts the item for a server the workspace needs. ELP passes the project's OTP major,
    /// `None` when the core found no `erl`. Asking again for the same server does nothing.
    pub fn need(&self, kind: ServerKind, otp_major: Option<u8>) {
        let id = match kind {
            ServerKind::Expert => Some(ServerId::Expert),
            ServerKind::Elp => otp_major.map(|otp_major| ServerId::Elp { otp_major }),
        };
        {
            let mut items = self.shared.items.lock().unwrap();
            if items.get(&kind).is_some_and(|item| item.id == id) {
                return;
            }
            items.insert(
                kind,
                Item {
                    kind,
                    id,
                    status: Status::Checking,
                },
            );
        }
        (self.shared.notify)();
        let mut workers = self.workers.lock().unwrap();
        let worker = workers.entry(kind).or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let shared = self.shared.clone();
            thread::spawn(move || Worker::new(kind, shared).run(rx));
            tx
        });
        let _ = worker.send(Cmd::Open);
    }

    pub fn items(&self) -> Vec<Item> {
        self.shared
            .items
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    pub fn press(&self, kind: ServerKind, button: Button) {
        match button {
            Button::Download => self.set_source(kind, SourceSetting::Managed),
            Button::UseMyOwn => self.set_source(kind, SourceSetting::Path(None)),
            Button::Retry => self.send(kind, Cmd::Open),
            Button::CheckNow => self.send(kind, Cmd::Check),
            Button::RestartToUpdate => self.send(kind, Cmd::Restart),
            // The view opens a file picker and calls `set_source` with the answer.
            Button::ChooseBinary => {}
        }
    }

    pub fn set_source(&self, kind: ServerKind, source: SourceSetting) {
        self.save(|s| s.set_source(kind, source));
        self.send(kind, Cmd::Open);
    }

    pub fn set_channel(&self, kind: ServerKind, channel: Channel) {
        self.save(|s| s.set_channel(kind, channel));
        self.send(kind, Cmd::Open);
    }

    pub fn settings_rows(&self) -> Vec<SettingsRow> {
        let settings = self.shared.settings.lock().unwrap();
        ServerKind::ALL
            .into_iter()
            .map(|kind| {
                let id = self.shared.item(kind).and_then(|item| item.id);
                let version = match (
                    self.shared.store.get().and_then(Option::as_ref),
                    id,
                    settings.choice(kind),
                ) {
                    (Some(store), Some(id), Choice::Use(source)) => {
                        match store.resolve(id, &source) {
                            Resolved::Ready { version, .. } => Some(version),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                SettingsRow {
                    kind,
                    source: settings.source(kind).cloned(),
                    channel: settings.channel(kind),
                    version,
                }
            })
            .collect()
    }

    fn save(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.shared.settings.lock().unwrap();
        change(&mut settings);
        if let Err(e) = settings.save() {
            eprintln!("beamarium: cannot save {}: {e}", settings.path().display());
        }
        drop(settings);
        (self.shared.notify)();
    }

    fn send(&self, kind: ServerKind, cmd: Cmd) {
        if let Some(tx) = self.workers.lock().unwrap().get(&kind) {
            let _ = tx.send(cmd);
        }
    }
}

struct Worker {
    kind: ServerKind,
    shared: Arc<Shared>,
    /// The version the running server uses. A newer `current` shows as ready to restart.
    in_use: Option<Version>,
}

impl Worker {
    fn new(kind: ServerKind, shared: Arc<Shared>) -> Worker {
        Worker {
            kind,
            shared,
            in_use: None,
        }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            let Some(item) = self.shared.item(self.kind) else {
                continue;
            };
            let shared = self.shared.clone();
            let (Some(store), Some(id)) = (shared.store(), item.id) else {
                self.set(match shared.store() {
                    None => Status::Unavailable(Unavailable::UnsupportedPlatform),
                    Some(_) => Status::NoOtp,
                });
                continue;
            };
            match cmd {
                Cmd::Open => self.open(store, id),
                Cmd::Check => self.check(store, id),
                Cmd::Restart => {
                    self.in_use = None;
                    self.open(store, id);
                }
            }
        }
    }

    fn set(&self, status: Status) {
        self.shared.set(self.kind, status);
    }

    fn choice(&self) -> Choice {
        self.shared.settings.lock().unwrap().choice(self.kind)
    }

    fn open(&mut self, store: &Store, id: ServerId) {
        match self.choice() {
            Choice::Ask => {
                self.set(Status::Checking);
                let channel = self.shared.settings.lock().unwrap().channel(self.kind);
                self.set(match store.offer(id, channel) {
                    Ok(Ok(offer)) => Status::Prompt {
                        version: offer.version,
                        size: offer.size,
                    },
                    Ok(Err(reason)) => Status::Unavailable(reason),
                    Err(e) => {
                        eprintln!("beamarium: {id} release check failed: {e}");
                        Status::Offline
                    }
                });
            }
            Choice::NeedsBinary => self.set(Status::NeedsBinary),
            Choice::Use(source) => match self.resolved(store, id, &source) {
                Some(status) if matches!(source, Source::Path(_)) => self.set(status),
                Some(status) => {
                    self.set(status);
                    self.check(store, id);
                }
                None => {
                    self.set(Status::Checking);
                    self.check(store, id);
                }
            },
        }
    }

    /// The item for what is on disk, or `None` when nothing is installed yet.
    fn resolved(&mut self, store: &Store, id: ServerId, source: &Source) -> Option<Status> {
        match store.resolve(id, source) {
            Resolved::Ready { version, .. } => {
                self.in_use.get_or_insert(version.clone());
                Some(self.current_status(version))
            }
            Resolved::Own { exe } => Some(Status::Own { exe }),
            Resolved::Unavailable {
                reason: reason @ Unavailable::NotFound(_),
            } => Some(Status::Unavailable(reason)),
            Resolved::Unavailable { .. } | Resolved::Installing { .. } => None,
        }
    }

    fn current_status(&self, current: Version) -> Status {
        match &self.in_use {
            Some(in_use) if *in_use != current => Status::UpdateReady { version: current },
            _ => Status::Installed { version: current },
        }
    }

    /// Runs the store's check. Only news changes the item: a new version, a rollback, or a
    /// failed install. A failed check is logged and shown only when nothing is installed.
    fn check(&mut self, store: &Store, id: ServerId) {
        let Choice::Use(source) = self.choice() else {
            return self.open(store, id);
        };
        let mut shown = None;
        let result = store.check_updates(id, &source, &mut |stage| {
            let status = match stage {
                Stage::Downloading { version, fraction } => Status::Downloading {
                    version,
                    percent: (fraction * 100.0) as u8,
                },
                Stage::Verifying { version } => Status::Verifying { version },
            };
            if shown.as_ref() != Some(&status) {
                shown = Some(status.clone());
                self.shared.set(self.kind, status);
            }
        });
        let status = match result {
            Ok(Checked::UpToDate { current }) => self.current_status(current),
            Ok(Checked::Installed { version, .. }) => {
                self.in_use.get_or_insert(version.clone());
                self.current_status(version)
            }
            Ok(Checked::LatestIsBad { latest, current }) => match current {
                Some(current) => Status::RolledBack {
                    bad: latest,
                    current,
                },
                None => Status::Bad { version: latest },
            },
            Ok(Checked::Fixed) => match self.resolved(store, id, &source) {
                Some(status) => status,
                None => return,
            },
            Ok(Checked::Unavailable(reason)) => Status::Unavailable(reason),
            Err(CheckError::Offline(e)) => {
                eprintln!("beamarium: {id} update check failed: {e}");
                self.resolved(store, id, &source).unwrap_or(Status::Offline)
            }
            Err(CheckError::Verification { version, reason }) => {
                eprintln!("beamarium: {id} {version} failed verification: {reason}");
                Status::FailedVerification { version }
            }
            Err(CheckError::Broken { version, reason }) => {
                eprintln!("beamarium: {id} {version} does not run: {reason}");
                Status::DoesNotRun { version }
            }
            Err(CheckError::Local(e)) => {
                eprintln!("beamarium: {id} install failed: {e}");
                Status::Failed
            }
        };
        self.set(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn item(id: ServerId, status: Status) -> Item {
        Item {
            kind: id.kind(),
            id: Some(id),
            status,
        }
    }

    #[test]
    fn item_texts_match_the_design() {
        let elp = ServerId::Elp { otp_major: 29 };
        let cases = [
            (
                item(
                    ServerId::Expert,
                    Status::Installed {
                        version: v("0.2.4"),
                    },
                ),
                "Expert 0.2.4 installed",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::UpdateReady {
                        version: v("0.2.5"),
                    },
                ),
                "Expert 0.2.5 ready",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::FailedVerification {
                        version: v("0.2.6"),
                    },
                ),
                "Expert 0.2.6 failed verification",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::RolledBack {
                        bad: v("0.2.5"),
                        current: v("0.2.4"),
                    },
                ),
                "Expert 0.2.5 failed, back on 0.2.4",
            ),
            (
                item(ServerId::Expert, Status::Offline),
                "Expert unavailable, offline",
            ),
            (
                item(
                    elp,
                    Status::Installed {
                        version: v("2026-11-30"),
                    },
                ),
                "ELP 2026-11-30 (OTP 29) installed",
            ),
            (
                item(
                    ServerId::Elp { otp_major: 26 },
                    Status::Unavailable(Unavailable::NoBuild {
                        otp_major: 26,
                        oldest: Some(27),
                    }),
                ),
                "ELP needs OTP 27 or newer",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::Unavailable(Unavailable::NotFound("/nonexistent/expert".into())),
                ),
                "Expert not found at /nonexistent/expert",
            ),
        ];
        for (item, text) in cases {
            assert_eq!(item.text(), text);
        }
    }

    #[test]
    fn buttons_follow_the_status() {
        let buttons = |status| item(ServerId::Expert, status).buttons();
        assert_eq!(
            buttons(Status::UpdateReady {
                version: v("0.2.5")
            }),
            [Button::RestartToUpdate]
        );
        assert_eq!(buttons(Status::Offline), [Button::Retry]);
        assert_eq!(
            buttons(Status::Unavailable(Unavailable::NoBuild {
                otp_major: 26,
                oldest: Some(27)
            })),
            [Button::ChooseBinary]
        );
        assert!(
            buttons(Status::Installed {
                version: v("0.2.4")
            })
            .is_empty()
        );
    }

    #[test]
    fn the_prompt_names_version_size_and_repo() {
        let prompt = item(
            ServerId::Expert,
            Status::Prompt {
                version: v("0.2.4"),
                size: 42_744_472,
            },
        )
        .prompt();
        assert_eq!(
            prompt.as_deref(),
            Some(
                "Download Expert 0.2.4 (43 MB) from github.com/expert-lsp/expert? \
                 Beamarium keeps it updated."
            )
        );
    }
}
