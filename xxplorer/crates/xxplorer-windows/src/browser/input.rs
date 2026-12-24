//! Preview input routed through GPUI. The full shell can reuse the same history model.

use std::collections::BTreeSet;

use gpui::{Context, NavigationDirection, TouchPhase, Window, point, px};
use xx_core::history::{PaneView, Visit};

use super::{Browser, Listing, Location};

impl Browser {
    pub(super) fn reload_visit(&mut self, cx: &mut Context<Self>) {
        if self.editing_name() || self.new_menu.is_some() || self.mutation_busy() {
            return;
        }
        if let Some(Visit { path, view, .. }) = self.current_visit() {
            self.load_location(Location::Folder(path), cx);
            self.restored_view = Some(view);
        }
    }

    pub(super) fn current_visit(&self) -> Option<Visit> {
        if matches!(self.listing, Listing::Loading) {
            return None;
        }
        let path = self.location.path()?.to_path_buf();
        let selection = self
            .selection
            .iter()
            .filter_map(|index| self.rows().get(*index).map(|row| row.path.clone()))
            .collect();
        let scroll = (-f32::from(self.scroll.0.borrow().base_handle.offset().y)).max(0.);
        Some(Visit {
            path,
            view: PaneView { selection, scroll },
            library: None,
        })
    }

    pub(super) fn go_history(
        &mut self,
        direction: NavigationDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_name() || self.new_menu.is_some() || self.mutation_busy() {
            return;
        }
        let Some(current) = self.current_visit() else {
            return;
        };
        let visit = match direction {
            NavigationDirection::Back => self.history.back(current),
            NavigationDirection::Forward => self.history.forward(current),
        };
        if let Some(Visit { path, view, .. }) = visit {
            self.focus.focus(window, cx);
            self.load_location(Location::Folder(path), cx);
            self.restored_view = Some(view);
        }
    }

    pub(super) fn restore_history_selection(&mut self) {
        let Some(view) = &mut self.restored_view else {
            return;
        };
        let paths: BTreeSet<_> = std::mem::take(&mut view.selection).into_iter().collect();
        self.selection = self
            .rows()
            .iter()
            .enumerate()
            .filter_map(|(index, row)| paths.contains(&row.path).then_some(index))
            .collect();
        self.selected = self.selection.first().copied();
    }

    pub(super) fn restore_history_scroll(&mut self) {
        if !matches!(self.listing, Listing::Loading)
            && let Some(view) = self.restored_view.take()
        {
            let scroll = self.scroll.0.borrow();
            scroll
                .base_handle
                .set_offset(point(px(0.), px(-view.scroll)));
        }
    }

    pub(super) fn zoom_list(&mut self, multiplier: f32, cx: &mut Context<Self>) {
        if !self.editing_name() && self.list_zoom.adjust(multiplier) {
            cx.notify();
        }
    }

    pub(super) fn reset_list_zoom(&mut self, cx: &mut Context<Self>) {
        if !self.editing_name() && self.list_zoom.factor() != 1. {
            self.list_zoom = ListZoom::default();
            cx.notify();
        }
    }
}

pub(super) struct ListZoom {
    factor: f32,
    pinch_start: Option<f32>,
}

impl Default for ListZoom {
    fn default() -> Self {
        Self {
            factor: 1.,
            pinch_start: None,
        }
    }
}

impl ListZoom {
    pub(super) fn factor(&self) -> f32 {
        self.factor
    }

    fn adjust(&mut self, multiplier: f32) -> bool {
        if !multiplier.is_finite() || multiplier <= 0. {
            return false;
        }
        let next = (self.factor * multiplier).clamp(0.8, 1.8);
        let changed = next != self.factor;
        self.factor = next;
        changed
    }

    pub(super) fn pinch(&mut self, phase: TouchPhase, delta: f32) -> bool {
        match phase {
            TouchPhase::Started => self.pinch_start = Some(self.factor),
            TouchPhase::Moved => {
                self.pinch_start.get_or_insert(self.factor);
                return self.adjust(1. + delta);
            }
            TouchPhase::Ended => self.pinch_start = None,
            TouchPhase::Cancelled => {
                if let Some(start) = self.pinch_start.take() {
                    return std::mem::replace(&mut self.factor, start) != start;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinch_multipliers_accumulate_and_clamp_independently_of_text_size() {
        let mut zoom = ListZoom::default();
        assert!(zoom.adjust(1.1));
        assert!(zoom.adjust(1.2));
        assert!((zoom.factor() - 1.32).abs() < 0.0001);
        assert!(zoom.adjust(99.));
        assert_eq!(zoom.factor(), 1.8);
        assert!(!zoom.adjust(99.));
        assert!(zoom.adjust(0.01));
        assert_eq!(zoom.factor(), 0.8);
        assert!(!zoom.adjust(f32::NAN));
        assert!(!zoom.adjust(-1.));
    }

    #[test]
    fn cancelled_pinch_restores_the_previous_zoom() {
        let mut zoom = ListZoom::default();
        assert!(!zoom.pinch(TouchPhase::Started, 0.));
        assert!(zoom.pinch(TouchPhase::Moved, 0.2));
        assert!(zoom.pinch(TouchPhase::Cancelled, 0.));
        assert_eq!(zoom.factor(), 1.);
        assert!(zoom.pinch(TouchPhase::Moved, 0.2));
        assert!(!zoom.pinch(TouchPhase::Ended, 0.));
        assert_eq!(zoom.factor(), 1.2);
    }
}
