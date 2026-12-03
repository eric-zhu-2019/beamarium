use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use beamarium_app::core_client::{Backoff, CoreClient, CoreCommand, CoreStatus, CoreUpdate};

const DELAYS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(150),
    Duration::from_millis(300),
];

fn fake_core(life_secs: f64) -> CoreCommand {
    CoreCommand {
        program: "perl".into(),
        args: vec![concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_core.pl").into()],
        dir: env!("CARGO_MANIFEST_DIR").into(),
        env: vec![("FAKE_CORE_LIFE".into(), life_secs.to_string().into())],
    }
}

fn start(life_secs: f64, stable_after: Duration) -> (CoreClient, Receiver<(Instant, CoreUpdate)>) {
    let (tx, rx) = mpsc::channel();
    let backoff = Backoff {
        delays: DELAYS.to_vec(),
        stable_after,
    };
    let client = CoreClient::start(
        fake_core(life_secs),
        PathBuf::from("/w"),
        backoff,
        move |u| {
            let _ = tx.send((Instant::now(), u));
        },
    )
    .unwrap();
    (client, rx)
}

/// Collects status changes until `until` returns true for one, failing after 10 s.
fn statuses_until(
    rx: &Receiver<(Instant, CoreUpdate)>,
    until: impl Fn(CoreStatus) -> bool,
) -> Vec<(Instant, CoreStatus)> {
    let mut seen = Vec::new();
    loop {
        let (at, update) = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no status change, saw {seen:?}"));
        if let CoreUpdate::Status(status) = update {
            seen.push((at, status));
            if until(status) {
                return seen;
            }
        }
    }
}

fn labels(seen: &[(Instant, CoreStatus)]) -> Vec<&'static str> {
    seen.iter().map(|(_, s)| s.label()).collect()
}

fn is_connected(s: CoreStatus) -> bool {
    matches!(s, CoreStatus::Connected { .. })
}

#[test]
fn core_client_restarts_with_backoff_then_stops_and_restarts_on_request() {
    let (client, rx) = start(0.2, Duration::from_secs(60));

    let seen = statuses_until(&rx, |s| s == CoreStatus::Stopped);
    assert_eq!(
        labels(&seen),
        [
            "Core starting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core stopped",
        ]
    );
    let downtimes: Vec<Duration> = seen
        .windows(2)
        .filter(|w| w[0].1 == CoreStatus::Restarting)
        .map(|w| w[1].0 - w[0].0)
        .collect();
    assert_eq!(downtimes.len(), DELAYS.len());
    for (downtime, delay) in downtimes.iter().zip(DELAYS) {
        assert!(
            *downtime >= delay,
            "reconnected after {downtime:?}, backoff is {delay:?}"
        );
    }

    client.restart();
    let seen = statuses_until(&rx, is_connected);
    assert_eq!(labels(&seen), ["Core starting", "Core connected"]);
}

#[test]
fn core_client_sends_open_workspace_and_reports_the_reply() {
    let (_client, rx) = start(30.0, Duration::from_secs(60));
    let projects = rx
        .iter()
        .find_map(|(_, u)| match u {
            CoreUpdate::Workspace(projects) => Some(projects),
            CoreUpdate::Status(_) => None,
        })
        .unwrap();
    assert_eq!(projects, []);
}

#[test]
fn core_client_resets_backoff_after_a_stable_connection() {
    let (_client, rx) = start(0.1, Duration::ZERO);
    let mut connects = 0;
    while connects < DELAYS.len() + 2 {
        let seen = statuses_until(&rx, |s| is_connected(s) || s == CoreStatus::Stopped);
        assert!(
            is_connected(seen.last().unwrap().1),
            "stopped after {connects} connects"
        );
        connects += 1;
    }
}

#[test]
fn core_client_shutdown_kills_the_core_and_removes_its_private_socket_dir() {
    let (client, rx) = start(30.0, Duration::from_secs(60));
    let seen = statuses_until(&rx, is_connected);
    let CoreStatus::Connected { os_pid } = seen.last().unwrap().1 else {
        unreachable!()
    };
    let dir = client.socket_dir().to_path_buf();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    client.shutdown();
    // SAFETY: signal 0 only checks whether the pid exists.
    let alive = unsafe { libc::kill(os_pid as libc::pid_t, 0) } == 0;
    assert!(!alive, "core {os_pid} outlived shutdown");
    assert!(!dir.exists(), "socket dir {dir:?} outlived shutdown");
}
