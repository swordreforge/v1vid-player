//! Pure helpers and pointer mapping for the EQ curve.

use iced::{Point, Rectangle, Size};

use v1vid_core::eq::EqPreset;
use v1vid_core::spectrum::BANDS_PER_OCTAVE;

use super::*;
use crate::app::eq::{EqEditor, MAX_FREQ, MIN_FREQ};
use crate::app::view::eq::curve::*;
use crate::app::view::eq::format::*;
use v1vid_core::spectrum::BAND_COUNT;

#[test]
fn grid_covers_one_two_five_per_decade() {
    let frequencies = grid_frequencies((20.0, 20_000.0));
    for expected in [
        20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
    ] {
        assert!(
            frequencies
                .iter()
                .any(|freq| (freq - expected).abs() < 0.01),
            "missing {expected}"
        );
    }
    assert!(
        grid_frequencies((20.0, 100.0))
            .iter()
            .all(|freq| *freq <= 100.0)
    );
}

#[test]
fn axis_labels_stay_compact() {
    assert_eq!(format_axis_freq(20.0), "20");
    assert_eq!(format_axis_freq(1_000.0), "1k");
    assert_eq!(format_axis_freq(2_500.0), "2.5k");
    assert_eq!(format_freq(440.0), "440 Hz");
    assert_eq!(format_freq(1_000.0), "1.0 kHz");
    assert!(!format_axis_freq(30.25).ends_with(".0"));
}

#[test]
fn range_readout_mentions_both_ends_and_octaves() {
    let range = format_range((20.0, 200.0));
    assert!(range.contains("20 Hz"));
    assert!(range.contains("200 Hz"));
    assert!(range.contains("3.3 oct"));
}

#[test]
fn spectrum_interpolates_in_log_frequency() {
    let mut bands = vec![SPECTRUM_FLOOR_DB; BAND_COUNT];
    bands[0] = 0.0;
    bands[1] = -12.0;

    assert!((spectrum_db_at(&bands, 20.0) - 0.0).abs() < 0.01);
    let midpoint = 20.0 * 2f32.powf(0.5 / BANDS_PER_OCTAVE);
    assert!((spectrum_db_at(&bands, midpoint) + 6.0).abs() < 0.5);
    assert_eq!(spectrum_db_at(&[], 1_000.0), SPECTRUM_FLOOR_DB);
}

#[test]
fn band_dots_are_hit_tested_near_their_centre() {
    let cache = canvas::Cache::new();
    let preset = EqPreset::leteciel_mira();
    let program = CurveProgram {
        cache: &cache,
        preset: &preset,
        sample_rate: 48_000.0,
        view: (MIN_FREQ, MAX_FREQ),
        selected: Some(0),
        shift: false,
        loudness: LoudnessCurve {
            enabled: false,
            amount: 1.0,
            volume: 0.4,
        },
        spectrum: None,
        accent: Color::WHITE,
        muted: Color::from_rgb(0.5, 0.5, 0.5),
        text_color: Color::WHITE,
        label_size: 12.0,
        font: iced::Font::DEFAULT,
    };
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
    let plot = plot_rect(bounds);
    let band = &preset.bands[0];
    let point = Point::new(
        program.x_of(plot, band.freq),
        program.y_of(plot, band.gain_db),
    );

    assert_eq!(program.handle_at(bounds, point), Some(0));
    assert_eq!(
        program.handle_at(bounds, Point::new(plot.x + 1.0, plot.y + 1.0)),
        None
    );
}

#[test]
fn pointer_maps_to_frequency_and_gain_exactly() {
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
    let plot = plot_rect(bounds);
    let view = (MIN_FREQ, MAX_FREQ);

    let (freq, gain) = value_at(view, plot, Point::new(plot.x, plot.y));
    assert!((freq - MIN_FREQ).abs() < 1e-3);
    assert!((gain - MAX_DB).abs() < 1e-4);

    let (freq, gain) = value_at(
        view,
        plot,
        Point::new(plot.x + plot.width, plot.y + plot.height),
    );
    assert!((freq - MAX_FREQ).abs() < 1.0);
    assert!((gain - MIN_DB).abs() < 1e-4);

    let centre = Point::new(plot.x + plot.width * 0.5, plot.y + plot.height * 0.5);
    let (freq, gain) = value_at(view, plot, centre);
    assert!((freq - 632.5).abs() < 1.0, "{freq}");
    assert!(gain.abs() < 1e-3, "{gain}");

    let (freq, _) = value_at(view, plot, Point::new(plot.x - 50.0, plot.y));
    assert_eq!(freq, MIN_FREQ);
}

#[test]
fn plot_contains_excludes_the_axis_margins() {
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, CURVE_HEIGHT));
    let plot = plot_rect(bounds);
    assert!(plot_contains(plot, Point::new(plot.x + 1.0, plot.y + 1.0)));
    assert!(!plot_contains(plot, Point::new(plot.x - 1.0, plot.y + 1.0)));
    assert!(!plot_contains(
        plot,
        Point::new(plot.x + 1.0, bounds.height - 1.0)
    ));
}

#[test]
fn band_rows_label_every_kind() {
    for kind in [
        FilterKind::Peaking,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::BandPass,
        FilterKind::Notch,
        FilterKind::AllPass,
    ] {
        assert!(!kind_label(kind).is_empty());
    }
}

// Keep the viewport constants linked to the helpers in `app::eq`.
#[test]
fn viewport_constants_match_the_helper_range() {
    assert_eq!(MIN_FREQ, 20.0);
    assert_eq!(MAX_FREQ, 20_000.0);
    assert!(EqEditor::default().freq_view.0 >= 20.0);
}

#[test]
fn empty_and_flat_editors_build_a_page() {
    let mut app = App::default();

    // No bands, no selection: the empty branch must not panic.
    app.eq_editor.draft.bands.clear();
    app.eq_editor.selected = None;
    let _ = app.eq_page();

    app.eq_editor.draft = EqPreset::leteciel_mira();
    app.eq_editor.draft.bands[0].dynamic = Some(v1vid_core::eq::DynamicParams::default());
    app.eq_editor.selected = Some(0);
    app.eq_editor.slot_b = Some(EqPreset::flat());
    app.eq_editor.dirty = true;
    app.eq_editor.undo.push(EqPreset::flat());
    app.eq_editor.redo.push(EqPreset::flat());
    let _ = app.eq_page();
}
