//! Per-channel spatial EQ band editing and curve interactions.

use v1vid_core::eq::{FilterKind, MAX_BANDS};
use v1vid_core::spatial::{ChannelMode, SpatialEqBand};

use crate::app::App;
use crate::app::spatial::SpatialCurvePress;

use super::*;

impl App {
    pub(crate) fn spatial_edit_band(&mut self, edit: impl FnOnce(&mut SpatialEqBand)) {
        if !self.spatial_ready() {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        if self.spatial_editor.channel_bands().get(index).is_none() {
            return;
        }
        if self.spatial_editor.gesture.is_none() {
            self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        }
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            edit(band);
        }
        self.spatial_editor.dirty = true;
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_curve_press(&mut self, hit: Option<usize>, freq: f32, gain: f32) {
        if !self.spatial_ready() || self.spatial_editor.draft.channel_mode == ChannelMode::Matrix {
            return;
        }
        self.spatial_editor.gesture = Some(self.spatial_editor.draft.clone());
        let channel = self.spatial_editor.channel;
        self.spatial_editor.curve_press = Some(SpatialCurvePress {
            selected: self.spatial_editor.selected_band,
            channel,
        });
        if let Some(index) = hit {
            self.select_spatial_band(index);
            self.spatial_move_selected_band(freq, gain);
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count >= MAX_BANDS {
            self.spatial_replace_nearest_band(freq, gain);
        } else {
            self.spatial_insert_band(freq, gain);
        }
        self.spatial_editor.preview_pending = true;
        self.spatial_editor.touch();
    }

    pub(crate) fn spatial_cancel_curve_press(&mut self) {
        let Some(press) = self.spatial_editor.curve_press.take() else {
            return;
        };
        let Some(origin) = self.spatial_editor.gesture.take() else {
            return;
        };
        self.spatial_editor.draft = origin;
        self.spatial_editor.channel = press.channel;
        self.spatial_editor.selected_band = press.selected;
        self.spatial_editor.clamp_selection();
        self.spatial_editor.dirty = false;
        self.spatial_editor.preview_pending = false;
        self.spatial_editor.touch();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_move_selected_band(&mut self, freq: f32, gain: f32) {
        if !self.spatial_ready() {
            return;
        }
        let Some(press) = self.spatial_editor.curve_press else {
            return;
        };
        if press.channel != self.spatial_editor.channel {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        self.spatial_edit_band(|band| {
            band.freq = freq.clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = gain.clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    fn spatial_new_band(&self, freq: f32, gain: f32) -> SpatialEqBand {
        match self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
        {
            Some(template) => SpatialEqBand {
                kind: template.kind,
                freq,
                gain_db: gain,
                q: template.q,
                enabled: true,
            },
            None => SpatialEqBand::peaking(freq, gain, 1.4),
        }
    }

    pub(crate) fn spatial_insert_band(&mut self, freq: f32, gain: f32) {
        let band = self.spatial_new_band(freq, gain);
        let appended = self.spatial_editor.channel_bands().len();
        if self.spatial_editor.insert_band(appended, band).is_none() {
            return;
        }
        self.spatial_editor.settle_selected(f32::INFINITY);
    }

    fn spatial_replace_nearest_band(&mut self, freq: f32, gain: f32) {
        let Some(index) = self.spatial_editor.nearest_band_index(freq) else {
            return;
        };
        let Some(previous) = self
            .spatial_editor
            .channel_bands()
            .get(index)
            .map(|band| band.freq)
        else {
            return;
        };
        let band = SpatialEqBand {
            kind: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.kind)
                .unwrap_or(FilterKind::Peaking),
            freq,
            gain_db: gain,
            q: self
                .spatial_editor
                .channel_bands()
                .get(index)
                .map(|template| template.q)
                .unwrap_or(1.4),
            enabled: true,
        };
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(slot) = bands.get_mut(index)
        {
            *slot = band;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.notice = Some(format!("已替换第 {} 段", index + 1));
    }

    pub(crate) fn spatial_add_band(&mut self) {
        if !self.spatial_ready() || self.spatial_editor.channel_bands().len() >= MAX_BANDS {
            return;
        }
        let snapshot = self.spatial_editor.draft.clone();
        self.spatial_insert_band(1_000.0, 0.0);
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_remove_band(&mut self) {
        if !self.spatial_ready() {
            return;
        }
        let count = self.spatial_editor.channel_bands().len();
        if count == 0 {
            return;
        }
        let Some(index) = self.spatial_editor.selected_band else {
            return;
        };
        let snapshot = self.spatial_editor.draft.clone();
        if !self.spatial_editor.remove_band(index) {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_step_band(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut SpatialEqBand),
    ) {
        if !self.spatial_ready() || index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        let snapshot = self.spatial_editor.draft.clone();
        let previous = self.spatial_editor.channel_bands()[index].freq;
        if let Some(bands) = self.spatial_editor.channel_bands_mut()
            && let Some(band) = bands.get_mut(index)
        {
            change(band);
        }
        if self.spatial_editor.draft == snapshot {
            return;
        }
        self.spatial_editor.push_undo(snapshot);
        self.spatial_editor.settle_selected(previous);
        self.spatial_editor.settle();
        self.send_spatial(true);
    }

    pub(crate) fn spatial_nudge_key(&mut self, key: iced::keyboard::key::Named) {
        if self.spatial_editor.text_focused || !self.spatial_ready() {
            return;
        }
        let Some(previous) = self
            .spatial_editor
            .selected_band
            .and_then(|index| self.spatial_editor.channel_bands().get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        let (octaves, gain_steps) = match key {
            iced::keyboard::key::Named::ArrowLeft => (-KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowRight => (KEY_OCTAVES, 0.0),
            iced::keyboard::key::Named::ArrowUp => (0.0, 1.0),
            iced::keyboard::key::Named::ArrowDown => (0.0, -1.0),
            _ => return,
        };
        self.spatial_edit_band(|band| {
            band.freq = (band.freq * 2f32.powf(octaves))
                .clamp(crate::app::eq::MIN_FREQ, crate::app::eq::MAX_FREQ);
            band.gain_db = (band.gain_db + GAIN_NOTCH * gain_steps).clamp(-24.0, 24.0);
        });
        self.spatial_editor.settle_selected(previous);
    }

    pub(crate) fn spatial_end_nudge(&mut self) {
        if self.spatial_editor.curve_press.is_none() {
            self.commit_spatial_if_pending();
        }
    }

    pub(crate) fn select_spatial_band(&mut self, index: usize) {
        if index >= self.spatial_editor.channel_bands().len() {
            return;
        }
        self.spatial_editor.selected_band = Some(index);
        self.spatial_editor.touch();
    }
}
