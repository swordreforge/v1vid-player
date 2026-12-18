//! Page construction and pure-view helpers for the spatial section.

use super::*;
use crate::app::{App, EqSection, Message, SpatialMessage, View};
use v1vid_core::spatial::{
    ChannelMode, ConvolutionChannelMode, ConvolutionConfig, HrtfConfig, HrtfInfo, HrtfProfile,
    IrInfo, IrResponsePoint, MatrixConfig, SpatialEqBand, SpatialPreset, SpatialStatus,
};

fn loaded_state(ir_response: Vec<IrResponsePoint>) -> v1vid_core::spatial::SpatialState {
    v1vid_core::spatial::SpatialState {
        config: v1vid_core::spatial::SpatialConfig {
            enabled: true,
            preset: SpatialPreset::default(),
            saved: Vec::new(),
            version: 1,
        },
        status: SpatialStatus {
            ir_loaded: !ir_response.is_empty(),
            ir_path: None,
            ir_error: None,
            ir_info: None,
            hrtf_loaded: false,
            hrtf_error: None,
            hrtf_info: None,
            latency_frames: 0,
            latency_ms: 0.0,
            sample_rate: 48_000,
        },
    }
}

fn hrtf_response() -> Vec<IrResponsePoint> {
    (0..16)
        .map(|index| IrResponsePoint {
            freq_hz: 20.0 * 1000f32.powf(index as f32 / 15.0),
            gain_db: -(index as f32) * 0.5,
        })
        .collect()
}

fn loaded_ir_status() -> SpatialStatus {
    SpatialStatus {
        ir_loaded: true,
        ir_path: Some("/music/room.wav".into()),
        ir_error: None,
        ir_info: Some(IrInfo {
            path: "/music/room.wav".into(),
            sample_rate: 44_100,
            stream_rate: 48_000,
            channels: 4,
            frames: 48_000,
            duration_ms: 1_088.4,
            normalized_peak_gain_db: -3.2,
            response: (0..16)
                .map(|index| IrResponsePoint {
                    freq_hz: 20.0 * 1000f32.powf(index as f32 / 15.0),
                    gain_db: -(index as f32) * 0.8,
                })
                .collect(),
            note: Some("4-channel IR mapped in file order to true-stereo LL/LR/RL/RR paths".into()),
        }),
        hrtf_loaded: false,
        hrtf_error: None,
        hrtf_info: None,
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
    app.spatial_editor.slot_b = Some(app.spatial_editor.draft.clone());
    app.spatial_editor.ir_path_input = "/music/room.wav".into();
    app.spatial_editor.merge_saved(
        vec![
            SpatialPreset {
                name: "Room".into(),
                width: 1.25,
                ..SpatialPreset::default()
            },
            SpatialPreset {
                name: "Wide".into(),
                width: 1.5,
                ..SpatialPreset::default()
            },
        ],
        1,
    );
    let _ = app.eq_page();
    app.spatial_editor.preset_name = "Renamed".into();
    app.spatial_editor.preset_busy = true;
    let _ = app.eq_page();
    app.spatial_editor.preset_busy = false;
    app.spatial_editor.draft.name = "live".into();
    app.spatial_editor.draft.width = 1.3;
    app.spatial_editor.preset_name = "live".into();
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
        ll: 0.75,
        lr: 0.2,
        rl: -0.1,
        rr: 0.65,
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
fn spatial_page_builds_hrtf_none_off_loaded_custom_and_error_states() {
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.spatial_editor.loaded = true;

    // No HRTF config yet: only the enable switch renders.
    let _ = app.eq_page();

    app.spatial_editor.draft.hrtf = Some(HrtfConfig {
        enabled: false,
        ..HrtfConfig::default()
    });
    let _ = app.eq_page();

    let hrtf = HrtfConfig {
        enabled: true,
        profile: HrtfProfile::KemarNormal,
        ..HrtfConfig::default()
    };
    app.spatial_editor.draft.hrtf = Some(hrtf);
    app.spatial_editor.draft.crossfeed = v1vid_core::spatial::CrossfeedConfig::with_preset(
        v1vid_core::spatial::CrossfeedPreset::Weak,
    );
    app.spatial_editor.status.hrtf_loaded = true;
    app.spatial_editor.status.hrtf_info = Some(HrtfInfo {
        source: "MIT KEMAR Normal Pinna".into(),
        source_rate: 44_100,
        stream_rate: 48_000,
        filter_len: 558,
        measurements: 710,
        note: Some("Gardner & Martin (1995)".into()),
        response: hrtf_response(),
    });
    let _ = app.eq_page();

    // The CC BY 4.0 Meta SS2 profiles render the same loaded/frequency-preview
    // state; the label must not claim an ethnicity.
    app.spatial_editor.draft.hrtf.as_mut().unwrap().profile = HrtfProfile::MetaSs2A;
    if let Some(info) = app.spatial_editor.status.hrtf_info.as_mut() {
        info.source = "Meta SS2 A (MQJ641)".into();
        info.source_rate = 48_000;
        info.stream_rate = 48_000;
        info.filter_len = 384;
        info.measurements = 1625;
        info.note = Some(
            "Warnecke et al. (2024), Sound Sphere 2: A High-resolution HRTF Database, AES AVAR 2024; CC BY 4.0"
                .into(),
        );
    }
    let _ = app.eq_page();

    app.spatial_editor.advanced = true;
    app.spatial_editor
        .draft
        .hrtf
        .as_mut()
        .unwrap()
        .speaker_angle_deg = 45.0;
    app.spatial_editor
        .draft
        .hrtf
        .as_mut()
        .unwrap()
        .elevation_deg = -10.0;
    app.spatial_editor.draft.hrtf.as_mut().unwrap().profile = HrtfProfile::Custom;
    app.spatial_editor.draft.hrtf.as_mut().unwrap().sofa_path = "/music/custom.sofa".into();
    app.spatial_editor.hrtf_path_input = "/music/custom.sofa".into();
    let _ = app.eq_page();

    app.spatial_editor.hrtf_loading = true;
    let _ = app.eq_page();
    app.spatial_editor.hrtf_loading = false;
    app.spatial_editor.hrtf_error = Some("bad sofa".into());
    let _ = app.eq_page();
    app.spatial_editor.hrtf_error = None;
    app.spatial_editor.status.hrtf_loaded = false;
    app.spatial_editor.status.hrtf_info = None;
    app.spatial_editor.status.hrtf_error = Some("parse failed".into());
    let _ = app.eq_page();
    let color = iced::Color::BLACK;
    assert!(
        hrtf_status(&app.spatial_editor, color)
            .0
            .contains("parse failed")
    );
    app.spatial_editor.status.hrtf_error = None;
    assert!(hrtf_status(&app.spatial_editor, color).0.contains("未加载"));
    app.spatial_editor.hrtf_loading = true;
    assert!(hrtf_status(&app.spatial_editor, color).0.contains("加载中"));
}

#[test]
fn hrtf_path_and_loaded_results_route_without_a_daemon_side_effect() {
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.spatial_editor.loaded = true;
    app.spatial_editor.draft.hrtf = Some(HrtfConfig::default());
    let _ = app.update(Message::Spatial(SpatialMessage::HrtfPathChanged(
        "/tmp/custom.sofa".into(),
    )));
    assert_eq!(app.spatial_editor.hrtf_path_input, "/tmp/custom.sofa");
    let _ = app.update(Message::Spatial(SpatialMessage::HrtfMix(0.5)));
    assert!((app.spatial_editor.draft.hrtf.as_ref().unwrap().mix - 0.5).abs() < 1e-6);
    assert!(app.spatial_editor.preview_pending);

    let mut loaded = loaded_state(Vec::new());
    loaded.config.preset.hrtf = Some(HrtfConfig {
        enabled: true,
        profile: HrtfProfile::Custom,
        sofa_path: "/tmp/custom.sofa".into(),
        mix: 0.4,
        ..HrtfConfig::default()
    });
    loaded.status.hrtf_loaded = true;
    loaded.status.hrtf_info = Some(HrtfInfo {
        source: "Custom".into(),
        source_rate: 48_000,
        stream_rate: 48_000,
        filter_len: 256,
        measurements: 100,
        note: None,
        response: hrtf_response(),
    });
    app.spatial_editor.hrtf_loading = true;
    let _ = app.update(Message::Spatial(SpatialMessage::HrtfLoaded(Ok(loaded))));
    assert!(!app.spatial_editor.hrtf_loading);
    assert_eq!(app.spatial_editor.hrtf_path_input, "/tmp/custom.sofa");
    assert_eq!(app.spatial_editor.draft.hrtf.as_ref().unwrap().mix, 0.4);
    assert!(app.spatial_editor.status.hrtf_loaded);
    assert!(
        app.spatial_editor
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("HRTF"))
    );

    let before = app.spatial_editor.draft.clone();
    app.spatial_editor.hrtf_loading = true;
    let _ = app.update(Message::Spatial(SpatialMessage::HrtfLoaded(Err(
        "bad sofa".into(),
    ))));
    assert_eq!(app.spatial_editor.draft, before);
    assert!(!app.spatial_editor.hrtf_loading);
    assert_eq!(app.spatial_editor.hrtf_error.as_deref(), Some("bad sofa"));
}

#[test]
fn preset_loaded_deleted_and_failed_results_update_editor_state() {
    let mut app = App {
        view: View::Eq,
        eq_section: EqSection::Spatial,
        ..App::default()
    };
    app.spatial_editor.loaded = true;
    app.spatial_editor.preset_busy = true;

    let mut loaded = loaded_state(Vec::new());
    loaded.config.preset.name = "Room".into();
    loaded.config.preset.width = 0.8;
    loaded.config.saved = vec![
        SpatialPreset {
            name: "Room".into(),
            width: 0.8,
            ..SpatialPreset::default()
        },
        SpatialPreset {
            name: "Wide".into(),
            width: 1.5,
            ..SpatialPreset::default()
        },
    ];
    let _ = app.update(Message::Spatial(SpatialMessage::PresetLoaded(
        "Room".into(),
        Ok(loaded),
    )));
    assert!(!app.spatial_editor.preset_busy);
    assert!(app.spatial_editor.enabled);
    assert_eq!(app.spatial_editor.draft.name, "Room");
    assert_eq!(app.spatial_editor.preset_name, "Room");
    assert_eq!(app.spatial_editor.draft.width, 0.8);
    assert_eq!(app.spatial_editor.saved_names(), ["Room", "Wide"]);
    assert!(app.player.spatial_enabled);
    assert!(
        app.spatial_editor
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("已加载空间预设「Room」"))
    );

    let before = app.spatial_editor.draft.clone();
    app.spatial_editor.preset_busy = true;
    let _ = app.update(Message::Spatial(SpatialMessage::PresetLoaded(
        "Missing".into(),
        Err("unknown spatial preset".into()),
    )));
    assert_eq!(app.spatial_editor.draft, before);
    assert!(!app.spatial_editor.preset_busy);
    assert!(
        app.spatial_editor
            .ui_error
            .as_deref()
            .is_some_and(|error| error.contains("unknown spatial preset"))
    );

    let mut deleted = loaded_state(Vec::new());
    deleted.config.saved = vec![SpatialPreset {
        name: "Wide".into(),
        width: 1.5,
        ..SpatialPreset::default()
    }];
    app.spatial_editor.preset_busy = true;
    let _ = app.update(Message::Spatial(SpatialMessage::PresetDeleted(
        "Room".into(),
        Ok(deleted),
    )));
    assert!(!app.spatial_editor.preset_busy);
    assert_eq!(app.spatial_editor.saved_names(), ["Wide"]);
    assert!(app.spatial_editor.draft.name == "Room");
    assert!(!app.spatial_editor.preset_is_saved());
    assert!(
        app.spatial_editor
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("EQ 绑定"))
    );

    app.spatial_editor.preset_busy = true;
    let _ = app.update(Message::Spatial(SpatialMessage::PresetSaved(
        "Room".into(),
        false,
        Err("disk full".into()),
    )));
    assert!(!app.spatial_editor.preset_busy);
    assert!(
        app.spatial_editor
            .ui_error
            .as_deref()
            .is_some_and(|error| error.contains("disk full"))
    );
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
    let _ = app.update(Message::Spatial(SpatialMessage::PresetNameChanged(
        "Living Room".into(),
    )));
    assert_eq!(app.spatial_editor.preset_name, "Living Room");
    let _ = app.update(Message::Spatial(SpatialMessage::ToggleAdvanced));
    assert!(!app.spatial_editor.advanced);

    // A/B copy and the custom matrix sliders are local editor actions until
    // the 60 ms preview/commit reaches the daemon.
    let _ = app.update(Message::Spatial(SpatialMessage::CopyToB));
    assert!(app.spatial_editor.slot_b.is_some());
    assert!(
        app.spatial_editor
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("B 槽"))
    );
    app.spatial_editor.draft.channel_mode = ChannelMode::Matrix;
    let _ = app.update(Message::Spatial(SpatialMessage::MatrixLl(0.4)));
    let _ = app.update(Message::Spatial(SpatialMessage::MatrixLr(-0.25)));
    let _ = app.update(Message::Spatial(SpatialMessage::MatrixRl(0.1)));
    let _ = app.update(Message::Spatial(SpatialMessage::MatrixRr(0.9)));
    assert_eq!(
        app.spatial_editor.draft.matrix,
        MatrixConfig {
            ll: 0.4,
            lr: -0.25,
            rl: 0.1,
            rr: 0.9,
        }
    );
    assert!(app.spatial_editor.dirty);
    assert!(app.spatial_editor.preview_pending);
    assert!(app.spatial_editor.gesture.is_some());
}
