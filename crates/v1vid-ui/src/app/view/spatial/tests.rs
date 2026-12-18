//! Page construction and pure-view helpers for the spatial section.

use super::*;
use crate::app::{App, EqSection, Message, SpatialMessage, View};
use v1vid_core::spatial::{
    ChannelMode, ConvolutionChannelMode, ConvolutionConfig, IrInfo, IrResponsePoint, MatrixConfig,
    SpatialEqBand, SpatialPreset, SpatialStatus,
};

fn loaded_ir_status() -> SpatialStatus {
    SpatialStatus {
        ir_loaded: true,
        ir_path: Some("/music/room.wav".into()),
        ir_error: None,
        ir_info: Some(IrInfo {
            path: "/music/room.wav".into(),
            sample_rate: 44_100,
            stream_rate: 48_000,
            channels: 2,
            frames: 48_000,
            duration_ms: 1_088.4,
            normalized_peak_gain_db: -3.2,
            response: (0..16)
                .map(|index| IrResponsePoint {
                    freq_hz: 20.0 * 1000f32.powf(index as f32 / 15.0),
                    gain_db: -(index as f32) * 0.8,
                })
                .collect(),
            note: None,
        }),
        latency_frames: 2_656,
        latency_ms: 55.33,
        sample_rate: 48_000,
    }
}

#[test]
fn spatial_page_builds_in_simple_advanced_matrix_and_error_states() {
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.player.output_rate = 48_000;
    app.player.spatial_enabled = true;
    app.player.status = v1vid_core::model::PlaybackStatus::Playing;
    app.spatial_editor.loaded = true;
    app.spatial_editor.enabled = true;
    app.spatial_editor.draft = SpatialPreset {
        width: 1.25,
        balance: -0.25,
        bass_mono: v1vid_core::spatial::BassMonoConfig {
            enabled: true,
            freq_hz: 120.0,
        },
        crossfeed: v1vid_core::spatial::CrossfeedConfig::with_preset(
            v1vid_core::spatial::CrossfeedPreset::Strong,
        ),
        convolution: Some(ConvolutionConfig {
            enabled: true,
            ir_path: "/music/room.wav".into(),
            mix: 0.8,
            preamp_db: -2.0,
            pre_delay_ms: 5.0,
            channel_mode: ConvolutionChannelMode::TrueStereo,
            normalize: true,
        }),
        ..SpatialPreset::default()
    };
    app.spatial_editor.status = loaded_ir_status();
    app.spatial_editor.ir_path_input = "/music/room.wav".into();
    let _ = app.eq_page();

    // Advanced: per-channel bands, custom crossfeed, matrix and IR errors.
    app.spatial_editor.advanced = true;
    app.spatial_editor.draft.left_eq = vec![
        SpatialEqBand::peaking(1_000.0, 3.0, 1.4),
        SpatialEqBand::peaking(4_000.0, -2.0, 2.0),
    ];
    app.spatial_editor.draft.right_eq = vec![SpatialEqBand::peaking(250.0, 1.0, 1.0)];
    app.spatial_editor.draft.crossfeed.preset = v1vid_core::spatial::CrossfeedPreset::Custom;
    app.spatial_editor.draft.crossfeed.cutoff_hz = 1_200.0;
    app.spatial_editor.selected_band = Some(0);
    app.spatial_editor.ir_error = Some("missing file".into());
    let _ = app.eq_page();

    app.spatial_editor.ir_error = None;
    app.spatial_editor.draft.channel_mode = ChannelMode::MidSide;
    app.spatial_editor.channel = crate::app::spatial::SpatialChannel::Side;
    app.spatial_editor.draft.side_eq = vec![SpatialEqBand::peaking(800.0, 2.0, 1.0)];
    let _ = app.eq_page();

    app.spatial_editor.draft.channel_mode = ChannelMode::Matrix;
    app.spatial_editor.draft.matrix = MatrixConfig {
        ll: 0.5,
        lr: 0.5,
        rl: 0.5,
        rr: 0.5,
    };
    let _ = app.eq_page();

    // Master off + bit-perfect hints and missing IR status must also render.
    app.player.audio_mode = v1vid_core::model::AudioMode::Bitperfect;
    app.spatial_editor.enabled = false;
    app.spatial_editor.status = SpatialStatus {
        ir_path: Some("/music/missing.wav".into()),
        ir_error: Some("no such file".into()),
        ..SpatialStatus::default()
    };
    let _ = app.eq_page();
}

#[test]
fn spatial_page_handles_empty_channels_and_no_convolution() {
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.spatial_editor.loaded = true;
    app.spatial_editor.advanced = true;
    app.spatial_editor.draft.channel_mode = ChannelMode::Stereo;
    app.spatial_editor.selected_band = None;
    let _ = app.eq_page();
}

#[test]
fn ir_status_switches_between_unloaded_loading_error_and_loaded() {
    let mut editor = crate::app::SpatialEditor::default();
    let color = iced::Color::BLACK;
    assert_eq!(ir_status(&editor, color).0, "未加载");

    editor.ir_loading = true;
    assert!(ir_status(&editor, color).0.contains("加载中"));
    editor.ir_loading = false;
    editor.ir_error = Some("bad file".into());
    assert!(ir_status(&editor, color).0.contains("导入失败"));
    editor.ir_error = None;
    editor.status = loaded_ir_status();
    editor.draft.convolution = Some(ConvolutionConfig {
        enabled: true,
        ir_path: "/music/room.wav".into(),
        ..ConvolutionConfig::default()
    });
    editor.ir_path_input = "/music/room.wav".into();
    let (line, _) = ir_status(&editor, color);
    assert!(line.contains("已加载"), "{line}");
    assert!(line.contains("44.1 kHz"), "{line}");

    editor.ir_path_input = "/music/other.wav".into();
    assert!(ir_status(&editor, color).0.contains("尚未导入"));
}

#[test]
fn spatial_messages_route_through_update_without_a_daemon_side_effect_for_pure_edits() {
    // Pure editor actions (advanced toggle, path typing) must not call the
    // daemon; drive them through the real message router.
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.spatial_editor.loaded = true;
    app.spatial_editor.draft = SpatialPreset::default();

    let _ = app.update(Message::Spatial(SpatialMessage::ToggleAdvanced));
    assert!(app.spatial_editor.advanced);
    let _ = app.update(Message::Spatial(SpatialMessage::IrPathChanged(
        "/tmp/room.wav".into(),
    )));
    assert_eq!(app.spatial_editor.ir_path_input, "/tmp/room.wav");
    let _ = app.update(Message::Spatial(SpatialMessage::ToggleAdvanced));
    assert!(!app.spatial_editor.advanced);
}
