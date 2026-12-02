//! Curve gestures: press/drag, wheel Q, Shift+wheel gain, arrow nudges and
//! Esc cancel. These edit the selected band through `edit_selected_band` so
//! undo and the 60 ms preview behave like the sliders.

use iced::keyboard::key::Named;
use v1vid_core::eq::{EqBand, MAX_BANDS};

use super::super::super::App;
use super::super::super::eq::{CurvePress, MAX_FREQ, MIN_FREQ};

/// Each wheel notch scales Q by this factor.
const Q_NOTCH: f32 = 1.1;
/// Each Shift+wheel notch moves gain by this many dB.
const GAIN_NOTCH: f32 = 0.5;
/// One arrow-key press moves frequency by this many octaves (a twelfth).
const EQ_KEY_OCTAVES: f32 = 1.0 / 12.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 10.0;

impl App {
    pub(crate) fn eq_set_view(&mut self, view: (f32, f32)) {
        self.eq_editor.set_view(view);
    }

    pub(crate) fn eq_reset_view(&mut self) {
        self.eq_editor.reset_view();
    }

    /// Left press on the curve. A press on a band dot selects that band; a
    /// press on empty plot creates one at the pointer, or replaces the nearest
    /// band when the preset is full. The drag that follows moves the band.
    pub(crate) fn curve_press(&mut self, hit: Option<usize>, freq: f32, gain: f32) {
        if !self.eq_ready() {
            return;
        }
        // The whole press is one gesture: undo records the draft from before
        // it, and Esc restores that draft and the selection.
        self.eq_editor.gesture = Some(self.eq_editor.draft.clone());
        self.eq_editor.curve_press = Some(CurvePress {
            selected: self.eq_editor.selected,
            solo: self.eq_editor.solo,
        });
        if let Some(index) = hit {
            self.select_eq_band(index);
            self.move_selected_band(freq, gain);
            return;
        }
        if self.eq_editor.draft.bands.len() >= MAX_BANDS {
            self.replace_nearest_band(freq, gain);
        } else {
            self.insert_new_band(freq, gain);
        }
        self.eq_editor.preview_pending = true;
        self.eq_editor.touch();
    }

    /// Esc during a curve press: restores the draft and selection from before
    /// the press. The drag stops moving bands until the next press, and nothing
    /// reaches undo.
    pub(crate) fn cancel_curve_press(&mut self) {
        let Some(press) = self.eq_editor.curve_press.take() else {
            return;
        };
        let Some(origin) = self.eq_editor.gesture.take() else {
            return;
        };
        self.eq_editor.draft = origin;
        self.eq_editor.selected = press.selected;
        self.eq_editor.solo = press.solo;
        self.eq_editor.clamp_selection();
        self.eq_editor.dirty = false;
        self.eq_editor.preview_pending = false;
        self.eq_editor.touch();
        self.send_eq(true);
    }

    /// Drag step for the selected band: the band goes exactly where the
    /// pointer is, then moves within the list if its frequency crossed a
    /// neighbour.
    pub(crate) fn move_selected_band(&mut self, freq: f32, gain: f32) {
        // Only a live press moves bands; after Esc the pointer must not resume the cancelled drag.
        if !self.eq_ready() || self.eq_editor.curve_press.is_none() {
            return;
        }
        let Some(previous) = self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        self.edit_selected_band(|band| {
            band.freq = freq.clamp(MIN_FREQ, MAX_FREQ);
            band.gain_db = gain.clamp(-24.0, 24.0);
        });
        self.eq_editor.settle_selected(previous);
    }

    /// Wheel over a band dot adjusts Q.
    pub(crate) fn nudge_eq_q(&mut self, index: usize, steps: f32) {
        if steps == 0.0 {
            return;
        }
        self.step_eq_band(index, |band| {
            band.q = (band.q * Q_NOTCH.powf(steps)).clamp(Q_MIN, Q_MAX);
        });
    }

    /// Shift+wheel over a band dot adjusts gain.
    pub(crate) fn nudge_eq_gain(&mut self, index: usize, steps: f32) {
        if steps == 0.0 {
            return;
        }
        self.step_eq_band(index, |band| {
            band.gain_db = (band.gain_db + GAIN_NOTCH * steps).clamp(-24.0, 24.0);
        });
    }

    /// Arrow keys move the selected band: left/right by a twelfth of an octave,
    /// up/down by one gain notch. The key stays one gesture until release, so a
    /// held key is one undo step and one config write, like a slider drag.
    pub(crate) fn nudge_selected_eq(&mut self, key: Named) {
        let Some(previous) = self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
            .map(|band| band.freq)
        else {
            return;
        };
        let (octaves, gain_steps) = match key {
            Named::ArrowLeft => (-EQ_KEY_OCTAVES, 0.0),
            Named::ArrowRight => (EQ_KEY_OCTAVES, 0.0),
            Named::ArrowUp => (0.0, 1.0),
            Named::ArrowDown => (0.0, -1.0),
            _ => return,
        };
        self.edit_selected_band(|band| {
            band.freq = (band.freq * 2f32.powf(octaves)).clamp(MIN_FREQ, MAX_FREQ);
            band.gain_db = (band.gain_db + GAIN_NOTCH * gain_steps).clamp(-24.0, 24.0);
        });
        self.eq_editor.settle_selected(previous);
    }

    /// Arrow key released. A curve press that is still held owns its own release.
    pub(crate) fn end_nudge(&mut self) {
        if self.eq_editor.curve_press.is_none() {
            self.commit_eq();
        }
    }

    /// One discrete band edit from the wheel or the keys. Each call is one undo
    /// step and writes through, since these inputs have no release to commit on.
    pub(crate) fn step_eq_band(&mut self, index: usize, change: impl FnOnce(&mut EqBand)) {
        if !self.eq_ready() || index >= self.eq_editor.draft.bands.len() {
            return;
        }
        self.select_eq_band(index);
        let snapshot = self.eq_editor.draft.clone();
        let previous = self.eq_editor.draft.bands[index].freq;
        change(&mut self.eq_editor.draft.bands[index]);
        if self.eq_editor.draft == snapshot {
            return;
        }
        self.eq_editor.push_undo(snapshot);
        self.eq_editor.settle_selected(previous);
        self.eq_editor.settle();
        self.send_eq(true);
    }

    /// Replaces the band nearest in frequency with a fresh band at the pointer.
    /// Undo is recorded when the press ends, like any curve gesture.
    fn replace_nearest_band(&mut self, freq: f32, gain: f32) {
        let distance = |band: &EqBand| (band.freq.log2() - freq.log2()).abs();
        let Some(nearest) = self
            .eq_editor
            .draft
            .bands
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| distance(left).total_cmp(&distance(right)))
            .map(|(index, _)| index)
        else {
            return;
        };
        let previous = self.eq_editor.draft.bands[nearest].freq;
        let band = self.new_band_at(freq, gain);
        self.eq_editor.draft.bands[nearest] = band;
        self.eq_editor.selected = Some(nearest);
        self.eq_editor.settle_selected(previous);
        let shown = self.eq_editor.selected.unwrap_or(nearest) + 1;
        self.eq_editor.notice = Some(format!("已替换第 {shown} 段"));
    }

    /// A new band takes type and Q from the selected band, so it matches the
    /// filter the user was working on; with no selection it is a 1.4 peaking.
    fn new_band_at(&self, freq: f32, gain: f32) -> EqBand {
        match self
            .eq_editor
            .selected
            .and_then(|index| self.eq_editor.draft.bands.get(index))
        {
            Some(template) => EqBand {
                kind: template.kind,
                freq,
                gain_db: gain,
                q: template.q,
                enabled: true,
                dynamic: None,
            },
            None => EqBand::peaking(freq, gain, 1.4),
        }
    }

    /// Appends and then settles the band into its frequency position. Returns
    /// the final index.
    pub(crate) fn insert_new_band(&mut self, freq: f32, gain: f32) -> usize {
        let band = self.new_band_at(freq, gain);
        let appended = self.eq_editor.draft.bands.len();
        self.eq_editor.insert_band(appended, band);
        if self.eq_editor.solo.is_some() {
            self.eq_editor.solo = Some(appended);
        }
        self.eq_editor.settle_selected(f32::INFINITY);
        self.eq_editor.selected.unwrap_or(appended)
    }
}
