//! A pane's Back/Forward history (backlog B19). Each visit remembers the view as it was left,
//! its selection and scroll offset, so going back or forward puts both back.

use std::path::PathBuf;

/// A pane's view of its folder: what was selected and how far it was scrolled (in logical
/// pixels from the top). Also saved per pane with the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneView {
    pub selection: Vec<PathBuf>,
    pub scroll: f32,
}

/// A folder as it was left.
#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    pub path: PathBuf,
    pub view: PaneView,
    /// The library that was shown from there (V18).
    pub library: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    back: Vec<Visit>,
    forward: Vec<Visit>,
}

impl History {
    /// Leaving `from` for a new folder: it goes on the Back stack, and Forward is dropped.
    pub fn leave(&mut self, from: Visit) {
        self.back.push(from);
        self.forward.clear();
    }

    /// Back from `current`, which becomes the next Forward step.
    pub fn back(&mut self, current: Visit) -> Option<Visit> {
        let prev = self.back.pop()?;
        self.forward.push(current);
        Some(prev)
    }

    /// Forward from `current`, which becomes the next Back step.
    pub fn forward(&mut self, current: Visit) -> Option<Visit> {
        let next = self.forward.pop()?;
        self.back.push(current);
        Some(next)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// The Back steps, the nearest first: what Back's menu lists (UI-11).
    pub fn back_visits(&self) -> impl Iterator<Item = &Visit> {
        self.back.iter().rev()
    }

    /// The Forward steps, the nearest first.
    pub fn forward_visits(&self) -> impl Iterator<Item = &Visit> {
        self.forward.iter().rev()
    }

    /// `steps` Back steps at once, as Back pressed that many times: each folder passed over
    /// goes on the Forward stack as it was left. `None`, changing nothing, past the end.
    pub fn jump_back(&mut self, current: Visit, steps: usize) -> Option<Visit> {
        if steps == 0 || steps > self.back.len() {
            return None;
        }
        (0..steps).try_fold(current, |at, _| self.back(at))
    }

    /// `steps` Forward steps at once; see [`History::jump_back`].
    pub fn jump_forward(&mut self, current: Visit, steps: usize) -> Option<Visit> {
        if steps == 0 || steps > self.forward.len() {
            return None;
        }
        (0..steps).try_fold(current, |at, _| self.forward(at))
    }

    /// How many Back steps there are, to [`History::truncate`] to later.
    pub fn depth(&self) -> usize {
        self.back.len()
    }

    /// Forget the visits made since `depth` was taken (a cancelled spring-loading drag).
    pub fn truncate(&mut self, depth: usize) {
        self.back.truncate(depth);
        self.forward.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(path: &str, selected: &[&str], scroll: f32) -> Visit {
        Visit {
            path: path.into(),
            view: PaneView {
                selection: selected.iter().map(PathBuf::from).collect(),
                scroll,
            },
            library: None,
        }
    }

    #[test]
    fn back_and_forward_return_each_folder_as_it_was_left() {
        let mut h = History::default();
        h.leave(visit("/a", &["/a/x"], 120.));
        h.leave(visit("/a/x", &["/a/x/y", "/a/x/z"], 48.));
        assert!(h.can_go_back() && !h.can_go_forward());

        let prev = h.back(visit("/a/x/y", &[], 0.)).unwrap();
        assert_eq!(prev, visit("/a/x", &["/a/x/y", "/a/x/z"], 48.));
        let prev = h.back(visit("/a/x", &["/a/x/z"], 60.)).unwrap();
        assert_eq!(prev, visit("/a", &["/a/x"], 120.));
        assert!(h.back(visit("/a", &[], 0.)).is_none());

        // Forward gives back the view as it was when we went Back from it.
        let next = h.forward(visit("/a", &["/a/x"], 120.)).unwrap();
        assert_eq!(next, visit("/a/x", &["/a/x/z"], 60.));
        assert_eq!(h.depth(), 1);

        // A new visit drops Forward.
        h.leave(visit("/a/x", &[], 0.));
        assert!(!h.can_go_forward());
    }

    #[test]
    fn jumps_pass_over_folders_as_single_steps_would() {
        let mut h = History::default();
        h.leave(visit("/a", &["/a/1"], 10.));
        h.leave(visit("/b", &["/b/1"], 20.));
        h.leave(visit("/c", &["/c/1"], 30.));
        let paths = |visits: Vec<&Visit>| -> Vec<PathBuf> {
            visits.into_iter().map(|v| v.path.clone()).collect()
        };
        assert_eq!(
            paths(h.back_visits().collect()),
            [PathBuf::from("/c"), "/b".into(), "/a".into()]
        );

        // Past the end, or no steps: nothing changes.
        assert!(h.jump_back(visit("/d", &[], 0.), 4).is_none());
        assert!(h.jump_back(visit("/d", &[], 0.), 0).is_none());
        assert_eq!(h.depth(), 3);

        let at = h.jump_back(visit("/d", &["/d/1"], 40.), 2).unwrap();
        assert_eq!(at, visit("/b", &["/b/1"], 20.));
        assert_eq!(h.depth(), 1);
        // Forward lists /c and then /d, each as it was left.
        assert_eq!(
            h.forward_visits().cloned().collect::<Vec<_>>(),
            [visit("/c", &["/c/1"], 30.), visit("/d", &["/d/1"], 40.)]
        );

        let at = h.jump_forward(visit("/b", &[], 0.), 2).unwrap();
        assert_eq!(at, visit("/d", &["/d/1"], 40.));
        assert!(!h.can_go_forward());
        assert_eq!(
            paths(h.back_visits().collect()),
            [PathBuf::from("/c"), "/b".into(), "/a".into()]
        );
    }

    #[test]
    fn truncate_forgets_later_visits() {
        let mut h = History::default();
        h.leave(visit("/a", &[], 0.));
        let depth = h.depth();
        h.leave(visit("/b", &[], 0.));
        h.leave(visit("/c", &[], 0.));
        h.truncate(depth);
        assert_eq!(h.depth(), 1);
        assert!(!h.can_go_forward());
        assert_eq!(
            h.back(visit("/x", &[], 0.)).unwrap().path,
            PathBuf::from("/a")
        );
    }
}
