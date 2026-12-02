//! Per-band dynamic stage edits (cut/boost, threshold, ratio, timing).

use v1vid_core::eq::{DynamicMode, DynamicParams};

use super::super::super::App;

impl App {
    /// Adds or removes the selected band's dynamic stage. This is structural
    /// (two extra filters per channel), so it commits immediately.
    pub(crate) fn toggle_eq_dynamic(&mut self) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        let snapshot = self.eq_editor.draft.clone();
        let removing = band.dynamic.is_some();
        if let Some(band) = self.eq_editor.draft.bands.get_mut(index) {
            band.dynamic = if removing {
                None
            } else {
                Some(DynamicParams::default())
            };
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    pub(crate) fn set_eq_dynamic_mode(&mut self, mode: DynamicMode) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        if band
            .dynamic
            .as_ref()
            .is_none_or(|dynamic| dynamic.mode == mode)
        {
            return;
        }
        let snapshot = self.eq_editor.draft.clone();
        if let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() {
            dynamic.mode = mode;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Applies a dynamic parameter step. Uses the same 60 ms preview and
    /// save-on-release path as the static sliders.
    pub(crate) fn edit_selected_dynamic(&mut self, edit: impl FnOnce(&mut DynamicParams)) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        if self
            .eq_editor
            .draft
            .bands
            .get(index)
            .is_none_or(|band| band.dynamic.is_none())
        {
            return;
        }
        if self.eq_editor.gesture.is_none() {
            self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        }
        let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() else {
            return;
        };
        edit(dynamic);
        self.eq_editor.dirty = true;
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
    }

    /// Auto detect Q means "follow the band's Q (capped at 1)"; manual stores
    /// an explicit value. The daemon validates 0.5–4.
    pub(crate) fn set_eq_dynamic_detect_auto(&mut self, auto: bool) {
        if !self.eq_ready() {
            return;
        }
        let Some(index) = self.eq_editor.selected else {
            return;
        };
        let Some(band) = self.eq_editor.draft.bands.get(index) else {
            return;
        };
        let Some(dynamic) = band.dynamic.as_ref() else {
            return;
        };
        if auto == dynamic.detect_q.is_none() {
            return;
        }
        let fallback = band.q.clamp(0.5, 4.0);
        let snapshot = self.eq_editor.draft.clone();
        if let Some(dynamic) = self.eq_editor.draft.bands[index].dynamic.as_mut() {
            dynamic.detect_q = if auto { None } else { Some(fallback) };
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle();
        self.send_eq(true);
    }
}
