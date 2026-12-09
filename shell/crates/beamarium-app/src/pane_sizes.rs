//! The sizes of the panes around the editor, which a drag on a pane's inner edge changes.

/// A pane beside the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// The file tree, on the left.
    Tree,
    /// The Runtime and Docs pane, on the right.
    Right,
    /// The Console and Problems pane, at the bottom.
    Bottom,
}

impl Pane {
    /// The smallest and the largest size a drag gives the pane, in points.
    fn limits(self) -> (f32, f32) {
        match self {
            Pane::Tree => (140., 520.),
            Pane::Right => (220., 900.),
            Pane::Bottom => (80., 600.),
        }
    }
}

/// A drag in progress: the pane, its size when the drag began, and where the pointer was
/// then, along the axis the pane grows on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub pane: Pane,
    size: f32,
    from: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    pub tree: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Default for Sizes {
    fn default() -> Self {
        Sizes {
            tree: 220.,
            right: 300.,
            bottom: 160.,
        }
    }
}

impl Sizes {
    pub fn of(&self, pane: Pane) -> f32 {
        match pane {
            Pane::Tree => self.tree,
            Pane::Right => self.right,
            Pane::Bottom => self.bottom,
        }
    }

    /// Starts a drag of `pane`'s edge with the pointer at `x`, `y`.
    pub fn grab(&self, pane: Pane, x: f32, y: f32) -> Drag {
        let from = if pane == Pane::Bottom { y } else { x };
        Drag {
            pane,
            size: self.of(pane),
            from,
        }
    }

    /// Moves the dragged edge to the pointer at `x`, `y`, in a window `width` by `height`.
    /// A pane never takes more than the window less `KEEP` for the editor.
    pub fn drag(&mut self, drag: Drag, x: f32, y: f32, width: f32, height: f32) {
        /// What a drag leaves for the editor, along the axis dragged.
        const KEEP: f32 = 200.;
        let (moved, room) = match drag.pane {
            // The tree grows as the pointer moves right. The others grow as it moves
            // left or up.
            Pane::Tree => (x - drag.from, width - self.right),
            Pane::Right => (drag.from - x, width - self.tree),
            Pane::Bottom => (drag.from - y, height),
        };
        let (least, most) = drag.pane.limits();
        let size = (drag.size + moved).min(room - KEEP).min(most).max(least);
        match drag.pane {
            Pane::Tree => self.tree = size,
            Pane::Right => self.right = size,
            Pane::Bottom => self.bottom = size,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_an_edge_toward_the_editor_grows_its_pane() {
        let mut sizes = Sizes::default();
        let right = sizes.grab(Pane::Right, 900., 0.);
        sizes.drag(right, 800., 0., 1200., 800.);
        assert_eq!(sizes.right, 400.);
        let tree = sizes.grab(Pane::Tree, 220., 0.);
        sizes.drag(tree, 260., 0., 1200., 800.);
        assert_eq!(sizes.tree, 260.);
        let bottom = sizes.grab(Pane::Bottom, 0., 600.);
        sizes.drag(bottom, 0., 650., 1200., 800.);
        assert_eq!(sizes.bottom, 110.);
    }

    #[test]
    fn a_pane_keeps_a_least_size_and_leaves_room_for_the_editor() {
        let mut sizes = Sizes::default();
        let right = sizes.grab(Pane::Right, 900., 0.);
        sizes.drag(right, 1190., 0., 1200., 800.);
        assert_eq!(sizes.right, 220.);
        sizes.drag(right, 10., 0., 1200., 800.);
        assert_eq!(sizes.right, 1200. - 220. - 200.);
        let bottom = sizes.grab(Pane::Bottom, 0., 600.);
        sizes.drag(bottom, 0., 0., 1200., 500.);
        assert_eq!(sizes.bottom, 300.);
    }
}
