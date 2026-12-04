//! The shell's diagnostics, from every source, for every file.
//!
//! A source publishes a file's diagnostics with the buffer version they describe. The editor
//! clears its diagnostics on every keystroke, so after each edit the store maps every set
//! forward through the deltas [`BufferStore`](beamarium_buffers::BufferStore) recorded and the
//! pane pushes them back. A file that is not open keeps the server's line and column.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use beamarium_buffers::{Buffer, Change, Delta, Version};
use beamarium_lsp::lsp_types::Diagnostic;
use beamarium_lsp::position;

/// One diagnostic. `range` is in bytes of the buffer at its set's version, and `None` until
/// the file is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub range: Option<Range<usize>>,
    pub diagnostic: Diagnostic,
}

#[derive(Debug, Clone, Default)]
struct Set {
    version: Option<Version>,
    items: Vec<Item>,
}

#[derive(Debug, Default)]
pub struct DiagnosticStore {
    /// Each file's sets, by source.
    files: BTreeMap<PathBuf, BTreeMap<String, Set>>,
}

impl DiagnosticStore {
    /// Replaces what `source` reported for `path`. An empty list clears it.
    pub fn publish(
        &mut self,
        path: &Path,
        source: &str,
        version: Option<Version>,
        items: Vec<Item>,
    ) {
        if items.is_empty() {
            if let Some(sets) = self.files.get_mut(path) {
                sets.remove(source);
                if sets.is_empty() {
                    self.files.remove(path);
                }
            }
            return;
        }
        let set = Set { version, items };
        self.files
            .entry(path.to_path_buf())
            .or_default()
            .insert(source.to_string(), set);
    }

    /// Moves every set of `path` to the buffer's current version, and returns its items. A
    /// set from a version the buffer no longer has deltas for is dropped until its source
    /// publishes again. Without a buffer, the items are returned as published.
    pub fn current(&mut self, path: &Path, buffer: Option<&Buffer>) -> Vec<&Item> {
        let Some(sets) = self.files.get_mut(path) else {
            return vec![];
        };
        if let Some(buffer) = buffer {
            sets.retain(|_, set| rebase(set, buffer));
            if sets.is_empty() {
                self.files.remove(path);
            }
        }
        self.files
            .get(path)
            .into_iter()
            .flat_map(|sets| sets.values())
            .flat_map(|set| &set.items)
            .collect()
    }

    /// Every file with diagnostics.
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.keys()
    }
}

/// Maps `set` to the buffer's version. False when it cannot be.
fn rebase(set: &mut Set, buffer: &Buffer) -> bool {
    let now = buffer.version();
    let Some(version) = set.version else {
        // Published while the file was closed: read the server's positions against the text
        // the file was opened with.
        for item in &mut set.items {
            let range = &item.diagnostic.range;
            item.range = Some(
                position::from_lsp(buffer.text(), range.start)
                    ..position::from_lsp(buffer.text(), range.end),
            );
        }
        set.version = Some(now);
        return true;
    };
    if version == now {
        return true;
    }
    let Some(deltas) = buffer.deltas_since(version) else {
        return false;
    };
    let deltas: Vec<&Delta> = deltas.collect();
    set.items.retain_mut(|item| {
        let Some(range) = item.range.clone() else {
            return false;
        };
        item.range = map_range(range, deltas.iter().copied());
        item.range.is_some()
    });
    set.version = Some(now);
    true
}

/// Where `range` lands after `deltas`, applied in order. A range inside a replaced span is
/// gone, since the text it described is. One that straddles an edge shrinks to what is left.
pub fn map_range<'a>(
    range: Range<usize>,
    deltas: impl IntoIterator<Item = &'a Delta>,
) -> Option<Range<usize>> {
    let mut range = range;
    for delta in deltas {
        for change in &delta.changes {
            range = map_one(range, change)?;
        }
    }
    Some(range)
}

fn map_one(range: Range<usize>, change: &Change) -> Option<Range<usize>> {
    let replaced = change.start..change.old_end;
    if !replaced.is_empty() && replaced.start <= range.start && range.end <= replaced.end {
        return None;
    }
    let shift = |offset: usize| offset + change.new_end - change.old_end;
    // Text typed right at the start pushes the range along; text typed right at its end
    // stays outside it.
    let start = if range.start < change.start {
        range.start
    } else if range.start >= change.old_end {
        shift(range.start)
    } else {
        change.new_end
    };
    let end = if range.end <= change.start {
        range.end
    } else if range.end >= change.old_end {
        shift(range.end)
    } else {
        change.start
    };
    Some(start..end.max(start))
}
