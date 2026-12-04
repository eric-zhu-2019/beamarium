use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use beamarium_app::workspace_lock::{Activation, Claim, Holder, claim, socket_path};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("bm-wl-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hold(dir: &TempDir, folder: &str) -> Holder {
    match claim(&dir.0, folder.as_ref()).unwrap() {
        Claim::Holder(holder) => holder,
        Claim::Forwarded => panic!("the first launch holds {folder}"),
    }
}

#[test]
fn a_second_launch_on_a_folder_brings_the_first_forward() {
    let dir = TempDir::new("second");
    let mut holder = hold(&dir, "/work/toy_mix");
    let activated = Arc::new(AtomicUsize::new(0));
    let count = activated.clone();
    holder.serve(move |activation| {
        count.fetch_add(1, Ordering::SeqCst);
        activation.shown();
    });

    assert!(matches!(
        claim(&dir.0, "/work/toy_mix".as_ref()).unwrap(),
        Claim::Forwarded
    ));
    assert_eq!(activated.load(Ordering::SeqCst), 1);
    assert!(
        matches!(
            claim(&dir.0, "/work/toy_rebar3".as_ref()).unwrap(),
            Claim::Holder(_)
        ),
        "another folder opens its own window"
    );
}

#[test]
fn a_dead_holder_leaves_the_folder_free() {
    let dir = TempDir::new("dead");
    let first = claim(&dir.0, "/work/toy_mix".as_ref()).unwrap();
    assert!(matches!(first, Claim::Holder(_)));
    drop(first);
    assert!(
        matches!(
            claim(&dir.0, "/work/toy_mix".as_ref()).unwrap(),
            Claim::Holder(_)
        ),
        "the lock went with its holder and the stale socket is replaced"
    );
}

#[test]
fn a_data_dir_deeper_than_a_socket_path_allows_still_holds_and_forwards() {
    let dir = TempDir::new("deep");
    let deep = TempDir(dir.0.join("d".repeat(60)).join("e".repeat(60)));
    assert!(deep.0.join("windows").as_os_str().len() > 104);
    let mut holder = match claim(&deep.0.join("windows"), "/work/toy_mix".as_ref()).unwrap() {
        Claim::Holder(holder) => holder,
        Claim::Forwarded => panic!("the first launch holds the folder"),
    };
    holder.serve(Activation::shown);
    assert!(matches!(
        claim(&deep.0.join("windows"), "/work/toy_mix".as_ref()).unwrap(),
        Claim::Forwarded
    ));
}

#[test]
fn a_launch_while_the_holder_quits_opens_its_own_window() {
    let dir = TempDir::new("quit");
    let mut holder = hold(&dir, "/work/toy_mix");
    // The window is gone, so the activation is dropped unanswered.
    holder.serve(drop);
    let path = dir.0.clone();
    let second = thread::spawn(move || claim(&path, "/work/toy_mix".as_ref()).unwrap());
    thread::sleep(Duration::from_millis(300));
    drop(holder);
    assert!(
        matches!(second.join().unwrap(), Claim::Holder(_)),
        "no ok without a window; the folder is free once quit starts"
    );
}

#[test]
fn a_hung_holder_is_an_error_not_a_forward() {
    let dir = TempDir::new("hung");
    let mut holder = hold(&dir, "/work/toy_mix");
    let pending = Arc::new(Mutex::new(Vec::<Activation>::new()));
    let keep = pending.clone();
    holder.serve(move |activation| keep.lock().unwrap().push(activation));
    let err = claim(&dir.0, "/work/toy_mix".as_ref())
        .err()
        .expect("no window came forward");
    assert!(err.to_string().contains("does not answer"), "{err}");
    assert!(!pending.lock().unwrap().is_empty());
}

#[test]
fn a_silent_connection_does_not_block_later_launches() {
    let dir = TempDir::new("silent");
    let mut holder = hold(&dir, "/work/toy_mix");
    holder.serve(Activation::shown);
    let _silent = UnixStream::connect(socket_path(&dir.0, "/work/toy_mix".as_ref())).unwrap();
    let started = Instant::now();
    assert!(matches!(
        claim(&dir.0, "/work/toy_mix".as_ref()).unwrap(),
        Claim::Forwarded
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_released_holder_removes_its_socket() {
    let dir = TempDir::new("clean");
    let socket = socket_path(&dir.0, "/work/toy_mix".as_ref());
    let mut holder = hold(&dir, "/work/toy_mix");
    holder.serve(Activation::shown);
    assert!(socket.exists());
    drop(holder);
    assert!(!socket.exists(), "{} is left behind", socket.display());

    drop(hold(&dir, "/work/toy_mix"));
    assert!(
        !socket.exists(),
        "a holder that never served removes it too"
    );
}
