//! Band selection and structural edits: type, enable, solo, add and remove.

use v1vid_core::eq::{EqBand, FilterKind, MAX_BANDS};

use super::super::super::App;

impl App {
    /// Applies one slider step. The first change of a gesture records the
    /// pre-drag draft for undo; the audio preview is debounced separately.
    pub(crate) fn edit_selected_band(&mut self, edit: impl FnOnce(&mut EqBand)) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        if self.eq_editor.draft.bands.get(index).is_none() {
            return;
        }
        if self.eq_editor.gesture.is_none() {
            self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        }
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            edit(band);
        }
        self.eq_editor.dirty = true;
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
    }

    /// Bypass/enable is a structural edit, so it commits immediately instead of
    /// waiting for a slider release.
    pub(crate) fn toggle_eq_band(&mut self, index: usize) {
        if !self.eq_ready() {
            return;
        }
        let Some(enabled) = self
            .eq_editor
            .draft
            .bands
            .get(index)
            .map(|band| band.enabled)
        else {
            return;
        };
        let snapshot = self.eq_editor.draft.clone();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.enabled = !enabled;
        }
        self.eq_editor.selected = Some(index);
        if self.eq_editor.solo.is_some() {
            self.eq_editor.solo = Some(index);
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Selecting another band while solo is active auditions that band too,
    /// so the sliders and what the user hears stay aligned.
    pub(crate) fn select_eq_band(&mut self, index: usize) {
        if index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.eq_editor.selected = Some(index);
        if self.eq_editor.solo.is_some() && self.eq_editor.solo != Some(index) {
            self.eq_editor.solo = Some(index);
            self.send_eq(false);
        }
        self.eq_editor.touch();
    }

    /// Switches one band's type. Types that ignore gain keep the stored value,
    /// so switching back restores the previous curve.
    pub(crate) fn set_eq_kind(&mut self, kind: FilterKind) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        if band.kind == kind {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.kind = kind;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Soloing sends a one-band preset as a runtime preview only. The full
    /// draft stays the source of truth for config.json and undo.
    pub(crate) fn toggle_eq_solo(&mut self, index: usize) {
        if !self.eq_ready() || index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.eq_editor.selected = Some(index);
        self.eq_editor.solo = if self.eq_editor.solo == Some(index) {
            None
        } else {
            Some(index)
        };
        self.send_eq(false);
    }

    pub(crate) fn add_eq_band(&mut self) {
        if !self.eq_ready() || self.eq_editor.draft.bands.len() >= MAX_BANDS {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        let index = self.insert_new_band(1_000.0, 0.0);
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(format!("已增加第 {} 段", index + 1));
    }

    pub(crate) fn remove_eq_band(&mut self) {
        if !self.eq_ready() || self.eq_editor.draft.bands.len() <= 1 {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        let len = self.eq_editor.draft.bands.len();
        let index = self.eq_editor.selected.unwrap_or(len - 1).min(len - 1);
        if !self.eq_editor.remove_band(index) {
            return;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
        self.eq_editor.notice = Some(format!("已删除第 {} 段", index + 1));
    }
}
