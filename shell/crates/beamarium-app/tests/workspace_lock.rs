use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use beamarium_app::workspace_lock::{Claim, claim};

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

#[test]
fn a_second_launch_on_a_folder_brings_the_first_forward() {
    let dir = TempDir::new("second");
    let Claim::Holder(holder) = claim(&dir.0, "/work/toy_mix".as_ref()).unwrap() else {
        panic!("the first launch holds the folder");
    };
    let activated = Arc::new(AtomicUsize::new(0));
    let count = activated.clone();
    holder.serve(move || {
        count.fetch_add(1, Ordering::SeqCst);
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
