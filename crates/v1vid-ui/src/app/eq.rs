//! EQ editor state and frequency-viewport maths.
//!
//! The page lives in `view/eq.rs`; this module keeps the draft, the canvas
//! cache and the pure zoom/pan helpers so they can be tested without a window.

use iced::widget::canvas;
use v1vid_core::eq::{EqBand, EqConfig, EqPreset};
use v1vid_core::spectrum::{Spectrum, SpectrumStatus};

pub(crate) const MIN_FREQ: f32 = 20.0;
pub(crate) const MAX_FREQ: f32 = 20_000.0;

/// A sixth of an octave is the tightest zoom. Narrower than that mostly shows
/// interpolation artefacts in a response sampled a few hundred times.
const MIN_SPAN_OCTAVES: f32 = 1.0 / 6.0;
const MAX_SPAN_OCTAVES: f32 = 9.965_784; // log2(20_000 / 20)
/// One wheel notch changes the frequency span by 30%.
pub(crate) const ZOOM_STEP: f32 = 1.3;
/// In-memory undo/redo depth; enough for a few minutes of band tuning.
const MAX_HISTORY: usize = 32;

/// Ids of the EQ page's text fields, so arrow keys can tell when one is focused.
pub(crate) const PRESET_NAME_INPUT: &str = "eq-preset-name";
pub(crate) const IMPORT_PATH_INPUT: &str = "eq-import-path";

/// Selection at the moment a curve press started.
#[derive(Clone, Copy)]
pub(crate) struct CurvePress {
    pub(crate) selected: Option<usize>,
    pub(crate) solo: Option<usize>,
}

pub(crate) struct EqEditor {
    /// Latest `player.eq.get`; `saved` is the preset picker source.
    pub(crate) config: Option<EqConfig>,
    /// Names of `config.saved`, in the same order, cached for the preset
    /// picker so the page does not rebuild a Vec<String> on every redraw.
    saved_names: Vec<String>,
    pub(crate) draft: EqPreset,
    pub(crate) enabled: bool,
    pub(crate) selected: Option<usize>,
    /// Visible frequency range in Hz.
    pub(crate) freq_view: (f32, f32),
    /// Rate the curve is drawn for; follows `output_rate` while a stream runs.
    pub(crate) rate: f32,
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) status: Option<String>,
    /// The draft has changes the daemon has not been told about yet.
    pub(crate) dirty: bool,
    /// A 60 ms preview tick is due; the subscription only runs while set.
    pub(crate) preview_pending: bool,
    /// Draft before the current slider gesture, pushed to undo on release.
    pub(crate) gesture: Option<EqPreset>,
    /// Set while a left press on the curve is held: its selection before the
    /// press, which Esc restores together with `gesture`.
    pub(crate) curve_press: Option<CurvePress>,
    /// Either text field on the page has keyboard focus, so arrows belong to it.
    pub(crate) text_focused: bool,
    pub(crate) undo: Vec<EqPreset>,
    pub(crate) redo: Vec<EqPreset>,
    /// Bumped whenever the cached curve inputs change.
    pub(crate) revision: u64,
    pub(crate) cache: canvas::Cache,
    /// Static average spectrum of the track the page is showing.
    pub(crate) spectrum: Option<Spectrum>,
    pub(crate) spectrum_status: SpectrumStatus,
    /// Track key the cached bands belong to; a different current track means
    /// the old grey area must not be reused.
    pub(crate) spectrum_key: Option<String>,
    /// Key with a `player.spectrum` request in flight, so the 500 ms tick does
    /// not stack requests while the daemon is analysing.
    pub(crate) spectrum_requested_for: Option<String>,
    pub(crate) spectrum_message: Option<String>,
    /// User-facing switch for the grey area; the analysis is still cached.
    pub(crate) show_spectrum: bool,
    /// Temporary preview of one band; never written to config.json.
    pub(crate) solo: Option<usize>,
    /// A/B memory snapshots. `slot_a` is filled when switching away from A,
    /// `slot_b` by "copy to B" or when switching away from B.
    pub(crate) slot_a: Option<EqPreset>,
    pub(crate) slot_b: Option<EqPreset>,
    pub(crate) on_b: bool,
    /// Name field for save-as/rename.
    pub(crate) preset_name: String,
    pub(crate) import_path: String,
    /// Non-error feedback (saved, copied to B, …).
    pub(crate) notice: Option<String>,
}

impl Default for EqEditor {
    fn default() -> Self {
        Self {
            config: None,
            saved_names: Vec::new(),
            draft: EqPreset::flat(),
            enabled: false,
            selected: Some(0),
            freq_view: (MIN_FREQ, MAX_FREQ),
            rate: 48_000.0,
            loaded: false,
            loading: false,
            status: None,
            dirty: false,
            preview_pending: false,
            gesture: None,
            curve_press: None,
            text_focused: false,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            cache: canvas::Cache::new(),
            spectrum: None,
            spectrum_status: SpectrumStatus::Unavailable,
            spectrum_key: None,
            spectrum_requested_for: None,
            spectrum_message: None,
            show_spectrum: true,
            solo: None,
            slot_a: None,
            slot_b: None,
            on_b: false,
            preset_name: "Flat".into(),
            import_path: String::new(),
            notice: None,
        }
    }
}

impl EqEditor {
    pub(crate) fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.cache.clear();
    }

    /// Installs a fresh `player.eq.get` answer. A selected band index that no
    /// longer exists falls back to the first band.
    pub(crate) fn apply_config(&mut self, config: EqConfig) {
        self.enabled = config.enabled;
        self.draft = config.preset.clone();
        self.preset_name = config.preset.name.clone();
        self.clamp_selection();
        self.config = Some(config);
        self.refresh_saved_names();
        self.loaded = true;
        self.loading = false;
        self.status = None;
        self.notice = None;
        self.dirty = false;
        self.preview_pending = false;
        self.gesture = None;
        self.curve_press = None;
        self.solo = None;
        self.slot_a = None;
        self.slot_b = None;
        self.on_b = false;
        self.undo.clear();
        self.redo.clear();
        self.touch();
    }

    /// Rebuilds the cached picker names after the saved list changes.
    pub(crate) fn refresh_saved_names(&mut self) {
        self.saved_names.clear();
        if let Some(config) = &self.config {
            self.saved_names
                .extend(config.saved.iter().map(|preset| preset.name.clone()));
        }
    }

    pub(crate) fn saved_names(&self) -> &[String] {
        &self.saved_names
    }

    /// Keeps `selected` pointing at an existing band after a preset change.
    pub(crate) fn clamp_selection(&mut self) {
        let count = self.draft.bands.len();
        self.selected = match self.selected {
            Some(index) if index < count => Some(index),
            _ if count > 0 => Some(0),
            _ => None,
        };
        self.solo = self.solo.filter(|index| *index < count);
    }

    pub(crate) fn push_undo(&mut self, snapshot: EqPreset) {
        self.push_undo_history(snapshot);
        self.redo.clear();
    }

    /// Pushes undo without clearing redo; redo itself needs this when it moves
    /// the current draft back onto the undo stack.
    pub(crate) fn push_undo_history(&mut self, snapshot: EqPreset) {
        if self.undo.len() >= MAX_HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(snapshot);
    }

    pub(crate) fn push_redo(&mut self, snapshot: EqPreset) {
        if self.redo.len() >= MAX_HISTORY {
            self.redo.remove(0);
        }
        self.redo.push(snapshot);
    }

    /// Clears per-gesture state after a discrete change (preset load, band
    /// toggle, undo) or after a completed slider drag.
    pub(crate) fn settle(&mut self) {
        self.dirty = false;
        self.preview_pending = false;
        self.gesture = None;
        self.curve_press = None;
        self.touch();
    }

    pub(crate) fn set_view(&mut self, view: (f32, f32)) {
        let view = normalize_view(view);
        if (view.0 - self.freq_view.0).abs() > 0.01 || (view.1 - self.freq_view.1).abs() > 0.01 {
            self.freq_view = view;
            self.touch();
        }
    }

    /// Inserts a band and keeps selection/solo pointing at the same musical
    /// band. Returns the new index.
    pub(crate) fn insert_band(&mut self, index: usize, band: EqBand) -> usize {
        let index = index.min(self.draft.bands.len());
        self.draft.bands.insert(index, band);
        self.solo = self
            .solo
            .map(|solo| if solo >= index { solo + 1 } else { solo });
        self.selected = Some(index);
        index
    }

    /// Moves the selected band past the neighbours its frequency crossed, from
    /// `previous` to its current value. A neighbour that was already out of
    /// order is not crossed, so a preset loaded unsorted keeps its order
    /// everywhere the band did not travel. `f32::INFINITY` as `previous` places
    /// a freshly inserted band among the bands above it.
    pub(crate) fn settle_selected(&mut self, previous: f32) {
        let Some(from) = self.selected else {
            return;
        };
        let bands = &mut self.draft.bands;
        if from >= bands.len() {
            return;
        }
        let freq = bands[from].freq;
        let mut to = from;
        while to > 0 && bands[to - 1].freq > freq && bands[to - 1].freq <= previous {
            bands.swap(to - 1, to);
            to -= 1;
        }
        while to + 1 < bands.len() && bands[to + 1].freq < freq && bands[to + 1].freq >= previous {
            bands.swap(to, to + 1);
            to += 1;
        }
        self.selected = Some(to);
        self.solo = self.solo.map(|solo| moved_index(solo, from, to));
        if to != from {
            self.touch();
        }
    }

    /// Removes a band, refusing to empty the preset. Returns whether it ran.
    pub(crate) fn remove_band(&mut self, index: usize) -> bool {
        let len = self.draft.bands.len();
        if len <= 1 || index >= len {
            return false;
        }
        self.draft.bands.remove(index);
        self.solo = match self.solo {
            Some(solo) if solo == index => None,
            Some(solo) if solo > index => Some(solo - 1),
            solo => solo,
        };
        self.selected = Some(index.min(self.draft.bands.len() - 1));
        true
    }

    /// Swaps the draft with the other A/B slot. Returns false when the target
    /// slot has not been filled yet.
    pub(crate) fn swap_ab(&mut self) -> bool {
        if !self.on_b {
            let Some(target) = self.slot_b.clone() else {
                return false;
            };
            let snapshot = self.draft.clone();
            self.slot_a = Some(snapshot.clone());
            self.draft = target;
            self.on_b = true;
            self.push_undo(snapshot);
        } else {
            self.slot_b = Some(self.draft.clone());
            let Some(target) = self.slot_a.clone() else {
                return false;
            };
            let snapshot = self.draft.clone();
            self.draft = target;
            self.on_b = false;
            self.push_undo(snapshot);
        }

        self.preset_name = self.draft.name.clone();
        self.solo = None;
        self.clamp_selection();
        self.settle();
        true
    }

    pub(crate) fn reset_view(&mut self) {
        self.set_view((MIN_FREQ, MAX_FREQ));
    }

    pub(crate) fn sync_rate(&mut self, rate: u32) {
        let rate = if rate == 0 { 48_000.0 } else { rate as f32 };
        if (rate - self.rate).abs() > 0.5 {
            self.rate = rate;
            self.touch();
        }
    }
}

/// Clamps a frequency range to 20 Hz–20 kHz and to the allowed octave span.
/// Endpoints are fixed at the edges; an inverted or non-finite range falls
/// back to the full audible range.
fn clamp_log_view(min: f32, max: f32) -> (f32, f32) {
    let full_min = MIN_FREQ.log2();
    let full_max = MAX_FREQ.log2();
    let mut log_min = min.log2();
    let mut log_max = max.log2();

    if !log_min.is_finite() || !log_max.is_finite() || log_max <= log_min {
        return (MIN_FREQ, MAX_FREQ);
    }

    let span = (log_max - log_min).clamp(MIN_SPAN_OCTAVES, MAX_SPAN_OCTAVES);
    let center = (log_min + log_max) * 0.5;
    log_min = center - span * 0.5;
    log_max = center + span * 0.5;

    if log_min < full_min {
        log_min = full_min;
        log_max = log_min + span;
    }
    if log_max > full_max {
        log_max = full_max;
        log_min = log_max - span;
    }

    (2f32.powf(log_min), 2f32.powf(log_max))
}

pub(crate) fn normalize_view(view: (f32, f32)) -> (f32, f32) {
    clamp_log_view(view.0, view.1)
}

/// Zooms around `at`, keeping the frequency under the cursor at the same
/// horizontal position. `factor` below one zooms in.
pub(crate) fn zoom_view(view: (f32, f32), at: f32, factor: f32) -> (f32, f32) {
    let view = normalize_view(view);
    let log_min = view.0.log2();
    let log_max = view.1.log2();
    let span = log_max - log_min;
    let at = at.clamp(view.0, view.1).log2();
    let fraction = ((at - log_min) / span).clamp(0.0, 1.0);
    let new_span = (span * factor).clamp(MIN_SPAN_OCTAVES, MAX_SPAN_OCTAVES);
    let new_min = at - fraction * new_span;

    clamp_log_view(2f32.powf(new_min), 2f32.powf(new_min + new_span))
}

/// Pans by a horizontal drag. The range keeps its span and stops at the
/// audible edges; dragging right reveals lower frequencies.
pub(crate) fn pan_view(view: (f32, f32), dx_pixels: f32, width: f32) -> (f32, f32) {
    let view = normalize_view(view);
    if width <= 0.0 {
        return view;
    }

    let log_min = view.0.log2();
    let log_max = view.1.log2();
    let span = log_max - log_min;
    let shift = -(dx_pixels / width) * span;

    clamp_log_view(2f32.powf(log_min + shift), 2f32.powf(log_max + shift))
}

/// Frequency at a horizontal fraction of the plot, used for wheel zoom.
/// Slider positions are log10 Hz, so the low decade gets as much room as the
/// high one. Clamped to the editor's visible range.
pub(crate) fn freq_from_log(log: f32) -> f32 {
    10f32.powf(log).clamp(MIN_FREQ, MAX_FREQ)
}

pub(crate) fn q_from_log(log: f32) -> f32 {
    10f32.powf(log).clamp(0.1, 10.0)
}

/// Where an index ends up after the band at `from` is moved to `to`.
pub(crate) fn moved_index(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < to && index > from && index <= to {
        index - 1
    } else if from > to && index >= to && index < from {
        index + 1
    } else {
        index
    }
}

pub(crate) fn frequency_at(view: (f32, f32), fraction: f32) -> f32 {
    let log_min = view.0.log2();
    let log_max = view.1.log2();
    2f32.powf(log_min + (log_max - log_min) * fraction.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::eq::EqBand;

    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-2, "{actual} vs {expected}");
    }

    #[test]
    fn zoom_keeps_the_frequency_under_the_cursor() {
        let view = (MIN_FREQ, MAX_FREQ);
        let at: f32 = 1_000.0;
        let fraction = (at.log2() - view.0.log2()) / (view.1.log2() - view.0.log2());

        let zoomed = zoom_view(view, at, 1.0 / ZOOM_STEP);
        assert_close(frequency_at(zoomed, fraction), at);
        assert!(zoomed.1.log2() - zoomed.0.log2() < view.1.log2() - view.0.log2());
    }

    #[test]
    fn zoom_stops_at_the_minimum_span_and_the_audible_edges() {
        let mut view = (MIN_FREQ, MAX_FREQ);
        for _ in 0..20 {
            view = zoom_view(view, 1_000.0, 1.0 / ZOOM_STEP);
        }
        assert!((view.1.log2() - view.0.log2() - MIN_SPAN_OCTAVES).abs() < 1e-3);
        assert!(view.0 >= MIN_FREQ - 1e-3 && view.1 <= MAX_FREQ + 1e-3);

        for _ in 0..20 {
            view = zoom_view(view, 1_000.0, ZOOM_STEP);
        }
        assert_close(view.0, MIN_FREQ);
        assert_close(view.1, MAX_FREQ);
    }

    #[test]
    fn pan_keeps_the_span_and_clamps_at_the_edges() {
        let view: (f32, f32) = (100.0, 1_000.0);
        let span = view.1.log2() - view.0.log2();

        let left = pan_view(view, 10_000.0, 800.0);
        assert_close(left.0, MIN_FREQ);
        assert!((left.1.log2() - left.0.log2() - span).abs() < 1e-2);

        let right = pan_view(view, -10_000.0, 800.0);
        assert_close(right.1, MAX_FREQ);
        assert!((right.1.log2() - right.0.log2() - span).abs() < 1e-2);
    }

    #[test]
    fn inserting_and_removing_bands_keeps_solo_and_selection_valid() {
        let mut editor = EqEditor {
            draft: EqPreset::leteciel_mira(),
            selected: Some(2),
            solo: Some(3),
            ..EqEditor::default()
        };

        let index = editor.insert_band(3, EqBand::peaking(1_000.0, 0.0, 1.4));
        assert_eq!(index, 3);
        assert_eq!(editor.selected, Some(3));
        assert_eq!(editor.solo, Some(4));
        assert_eq!(editor.draft.bands.len(), 11);

        assert!(editor.remove_band(0));
        assert_eq!(editor.selected, Some(0));
        assert_eq!(editor.solo, Some(3));
        assert_eq!(editor.draft.bands.len(), 10);

        editor.draft.bands.truncate(1);
        assert!(!editor.remove_band(0));
    }

    fn freqs_of(editor: &EqEditor) -> Vec<f32> {
        editor.draft.bands.iter().map(|band| band.freq).collect()
    }

    fn editor_with_freqs(freqs: &[f32], selected: usize) -> EqEditor {
        let bands = freqs
            .iter()
            .map(|&freq| EqBand::peaking(freq, 0.0, 1.0))
            .collect();
        EqEditor {
            draft: EqPreset {
                bands,
                ..EqPreset::flat()
            },
            selected: Some(selected),
            ..EqEditor::default()
        }
    }

    #[test]
    fn dragging_a_band_across_sorted_neighbours_moves_it_and_its_selection() {
        let mut editor = editor_with_freqs(&[100.0, 200.0, 400.0, 800.0, 1_600.0], 1);
        editor.solo = Some(1);
        let previous = 200.0;
        editor.draft.bands[1].freq = 1_000.0;
        editor.settle_selected(previous);

        assert_eq!(
            freqs_of(&editor),
            vec![100.0, 400.0, 800.0, 1_000.0, 1_600.0]
        );
        assert_eq!(editor.selected, Some(3));
        assert_eq!(editor.solo, Some(3));
    }

    #[test]
    fn unsorted_preset_only_moves_the_bands_that_actually_cross() {
        let original = vec![488.0, 2_156.0, 4_608.0, 20.0, 35.0, 8_957.0];

        let mut stays = editor_with_freqs(&original, 3);
        stays.draft.bands[3].freq = 30.0;
        stays.settle_selected(20.0);
        assert_eq!(
            freqs_of(&stays),
            vec![488.0, 2_156.0, 4_608.0, 30.0, 35.0, 8_957.0]
        );
        assert_eq!(stays.selected, Some(3));

        let mut crosses = editor_with_freqs(&original, 3);
        crosses.draft.bands[3].freq = 40.0;
        crosses.settle_selected(20.0);
        assert_eq!(
            freqs_of(&crosses),
            vec![488.0, 2_156.0, 4_608.0, 35.0, 40.0, 8_957.0]
        );
        assert_eq!(crosses.selected, Some(4));
    }

    #[test]
    fn appended_band_settles_into_its_frequency_position() {
        let mut editor = editor_with_freqs(&[100.0, 200.0, 400.0], 0);
        editor.insert_band(3, EqBand::peaking(300.0, 0.0, 1.0));
        editor.settle_selected(f32::INFINITY);

        assert_eq!(freqs_of(&editor), vec![100.0, 200.0, 300.0, 400.0]);
        assert_eq!(editor.selected, Some(2));
    }

    #[test]
    fn moved_index_follows_the_band_in_both_directions() {
        assert_eq!(moved_index(2, 2, 5), 5);
        assert_eq!(moved_index(4, 2, 5), 3);
        assert_eq!(moved_index(5, 2, 5), 4);
        assert_eq!(moved_index(6, 2, 5), 6);
        assert_eq!(moved_index(5, 5, 2), 2);
        assert_eq!(moved_index(2, 5, 2), 3);
        assert_eq!(moved_index(1, 5, 2), 1);
        assert_eq!(moved_index(6, 5, 2), 6);
    }

    #[test]
    fn ab_swaps_keep_both_drafts() {
        let mut editor = EqEditor::default();
        let mut a = EqPreset::leteciel_mira();
        a.name = "A".into();
        editor.draft = a;
        let mut b = EqPreset::flat();
        b.name = "B".into();
        editor.slot_b = Some(b);

        assert!(editor.swap_ab());
        assert!(editor.on_b);
        assert_eq!(editor.draft.name, "B");
        assert_eq!(
            editor.slot_a.as_ref().map(|preset| preset.name.as_str()),
            Some("A")
        );

        assert!(editor.swap_ab());
        assert!(!editor.on_b);
        assert_eq!(editor.draft.name, "A");
        assert_eq!(
            editor.slot_b.as_ref().map(|preset| preset.name.as_str()),
            Some("B")
        );
    }

    #[test]
    fn undo_history_is_capped_and_clears_redo() {
        let mut editor = EqEditor::default();
        for index in 0..(MAX_HISTORY + 5) {
            let mut preset = EqPreset::flat();
            preset.name = format!("p{index}");
            editor.push_undo(preset);
        }
        assert_eq!(editor.undo.len(), MAX_HISTORY);

        editor.redo.push(EqPreset::flat());
        editor.push_undo(EqPreset::flat());
        assert!(editor.redo.is_empty());
    }

    #[test]
    fn slider_conversions_clamp_to_the_valid_ranges() {
        assert_close(freq_from_log(3.0), 1_000.0);
        assert_close(freq_from_log(-10.0), MIN_FREQ);
        assert_close(freq_from_log(10.0), MAX_FREQ);
        assert_close(q_from_log(0.0), 1.0);
        assert_close(q_from_log(-10.0), 0.1);
        assert_close(q_from_log(10.0), 10.0);
    }

    #[test]
    fn saved_preset_names_are_cached_with_the_config() {
        let mut editor = EqEditor::default();
        let config = EqConfig {
            saved: vec![
                EqPreset {
                    name: "Warm".into(),
                    ..EqPreset::flat()
                },
                EqPreset {
                    name: "Bright".into(),
                    ..EqPreset::flat()
                },
            ],
            ..EqConfig::default()
        };
        editor.apply_config(config);
        assert_eq!(editor.saved_names(), ["Warm", "Bright"]);
    }

    #[test]
    fn installs_a_config_and_clamps_the_selection() {
        let mut editor = EqEditor::default();
        let mut config = EqConfig::default();

        config.preset.bands.clear();
        editor.apply_config(config.clone());
        assert_eq!(editor.selected, None);
        assert!(editor.loaded);
        assert!(!editor.loading);

        config.preset.bands = vec![EqBand::peaking(100.0, 0.0, 1.0); 2];
        editor.apply_config(config.clone());
        assert_eq!(editor.selected, Some(0));

        editor.selected = Some(1);
        editor.apply_config(config);
        assert_eq!(editor.selected, Some(1));
    }

    #[test]
    fn inverted_or_degenerate_views_fall_back_to_full_range() {
        assert_eq!(normalize_view((20_000.0, 20.0)), (MIN_FREQ, MAX_FREQ));
        assert_eq!(normalize_view((f32::NAN, 1_000.0)), (MIN_FREQ, MAX_FREQ));
        assert_eq!(normalize_view((1_000.0, 1_000.0)), (MIN_FREQ, MAX_FREQ));
    }
}
