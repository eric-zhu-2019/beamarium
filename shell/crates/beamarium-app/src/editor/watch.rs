//! Watches the workspace folder and wakes the UI with the paths that changed.
//!
//! A burst of events, a branch checkout say, collapses into one set of paths and one wake,
//! so the UI thread never queues an event per file.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use notify::{RecursiveMode, Watcher as _};

/// Folders whose churn is build output or tooling state, never a file the user edits.
pub const IGNORED_DIRS: &[&str] = &[
    ".git",
    "_build",
    "deps",
    "node_modules",
    ".elixir_ls",
    ".expert",
    ".beamarium",
];

pub fn ignored(root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|c| match c {
        Component::Normal(name) => IGNORED_DIRS.iter().any(|d| name == *d),
        _ => false,
    }) || path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with(".beamarium-save"))
}

/// Stops watching when dropped.
pub struct Watch {
    _watcher: notify::RecommendedWatcher,
    pending: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl Watch {
    /// Calls `wake` from the watcher's thread when the first path of a new batch arrives.
    pub fn start(root: &Path, wake: impl Fn() + Send + 'static) -> notify::Result<Watch> {
        let pending = Arc::new(Mutex::new(BTreeSet::new()));
        let batch = pending.clone();
        let root_for_events = root.to_path_buf();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                let mut batch = batch.lock().unwrap_or_else(|e| e.into_inner());
                let was_empty = batch.is_empty();
                batch.extend(
                    event
                        .paths
                        .into_iter()
                        .filter(|p| !ignored(&root_for_events, p)),
                );
                if was_empty && !batch.is_empty() {
                    drop(batch);
                    wake();
                }
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(Watch {
            _watcher: watcher,
            pending,
        })
    }

    pub fn take(&self) -> BTreeSet<PathBuf> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_output_and_save_temp_files_are_ignored() {
        let root = Path::new("/w");
        assert!(ignored(root, Path::new("/w/_build/dev/lib/a.beam")));
        assert!(ignored(root, Path::new("/w/apps/a/deps/x/mix.exs")));
        assert!(ignored(root, Path::new("/w/lib/.a.ex.beamarium-save")));
        assert!(!ignored(root, Path::new("/w/lib/a.ex")));
        assert!(!ignored(
            Path::new("/w/deps"),
            Path::new("/w/deps/lib/a.ex")
        ));
    }
}
