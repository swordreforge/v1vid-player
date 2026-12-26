//! Spatial message routing by state, assets, bands and view controls.

use iced::Task;

use v1vid_core::spatial::{ChannelMode, CrossfeedConfig, CrossfeedPreset, MatrixConfig};

use crate::app::eq::{freq_from_log, q_from_log};
use crate::app::spatial::{
    MatrixPreset, SPATIAL_HRTF_PATH_INPUT, SPATIAL_IR_PATH_INPUT, SPATIAL_PRESET_NAME_INPUT,
};
use crate::app::{App, EqSection, Message, SpatialMessage, View};

use super::*;

impl App {
    pub(crate) fn update_spatial(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::Loaded(result) => self.apply_spatial_loaded(result),
            SpatialMessage::Enable(enabled) => self.set_spatial_enabled(enabled),
            SpatialMessage::ToggleAdvanced => {
                self.spatial_editor.advanced = !self.spatial_editor.advanced;
                self.spatial_editor.touch();
            }
            SpatialMessage::Refresh => {
                self.commit_spatial_if_pending();
                return self.open_spatial();
            }
            SpatialMessage::Reset => self.reset_spatial(),
            SpatialMessage::CopyToB => self.spatial_copy_to_b(),
            SpatialMessage::ToggleAB => self.spatial_toggle_ab(),
            SpatialMessage::Undo => self.spatial_undo(),
            SpatialMessage::Redo => self.spatial_redo(),
            SpatialMessage::Commit => self.commit_spatial(),
            SpatialMessage::PreviewTick => self.preview_spatial(),
            message @ (SpatialMessage::ToggleEnhance(..)
            | SpatialMessage::Width(..)
            | SpatialMessage::Balance(..)
            | SpatialMessage::BassEnabled(..)
            | SpatialMessage::BassFreq(..)
            | SpatialMessage::CrossfeedPreset(..)
            | SpatialMessage::CrossfeedCutoff(..)
            | SpatialMessage::CrossfeedDelay(..)
            | SpatialMessage::CrossfeedGain(..)
            | SpatialMessage::CrossfeedDirectGain(..)
            | SpatialMessage::ConvolutionEnabled(..)
            | SpatialMessage::ConvolutionMix(..)
            | SpatialMessage::ConvolutionPreamp(..)
            | SpatialMessage::ConvolutionPreDelay(..)
            | SpatialMessage::ConvolutionNormalize(..)
            | SpatialMessage::ConvolutionChannelMode(..)
            | SpatialMessage::HrtfMix(..)
            | SpatialMessage::HrtfPreamp(..)
            | SpatialMessage::HrtfAngle(..)
            | SpatialMessage::HrtfElevation(..)
            | SpatialMessage::ChannelMode(..)
            | SpatialMessage::MatrixPreset(..)
            | SpatialMessage::MatrixLl(..)
            | SpatialMessage::MatrixLr(..)
            | SpatialMessage::MatrixRl(..)
            | SpatialMessage::MatrixRr(..)) => {
                return self.update_spatial_parameters(message);
            }
            message @ (SpatialMessage::IrPathChanged(..)
            | SpatialMessage::ImportIr
            | SpatialMessage::IrLoaded(..)
            | SpatialMessage::ClearIr
            | SpatialMessage::HrtfEnabled(..)
            | SpatialMessage::HrtfProfile(..)
            | SpatialMessage::HrtfPathChanged(..)
            | SpatialMessage::ImportHrtf
            | SpatialMessage::HrtfLoaded(..)
            | SpatialMessage::PresetNameChanged(..)
            | SpatialMessage::LoadPreset(..)
            | SpatialMessage::PresetLoaded(..)
            | SpatialMessage::SavePreset
            | SpatialMessage::RenamePreset
            | SpatialMessage::PresetSaved(..)
            | SpatialMessage::DeletePreset
            | SpatialMessage::PresetDeleted(..)) => {
                return self.update_spatial_assets(message);
            }
            message @ (SpatialMessage::SelectChannel(..)
            | SpatialMessage::SelectBand(..)
            | SpatialMessage::ToggleBand(..)
            | SpatialMessage::AddBand
            | SpatialMessage::RemoveBand
            | SpatialMessage::BandKind(..)
            | SpatialMessage::BandGain(..)
            | SpatialMessage::BandFreq(..)
            | SpatialMessage::BandQ(..)
            | SpatialMessage::CurvePress(..)
            | SpatialMessage::CurveDrag(..)
            | SpatialMessage::WheelQ(..)
            | SpatialMessage::WheelGain(..)) => {
                return self.update_spatial_bands(message);
            }
            message @ (SpatialMessage::View(..)
            | SpatialMessage::ResetView
            | SpatialMessage::NudgeKey(..)
            | SpatialMessage::NudgeRelease
            | SpatialMessage::PointerPressed
            | SpatialMessage::FocusChecked(..)
            | SpatialMessage::CancelPress) => {
                return self.update_spatial_view(message);
            }
        }
        Task::none()
    }

    fn update_spatial_parameters(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::ToggleEnhance(enabled) => {
                self.change_spatial(|preset| preset.enhance_enabled = enabled);
            }
            SpatialMessage::Width(value) => {
                self.edit_spatial_slider(|preset| preset.width = value.clamp(0.0, 2.0));
            }
            SpatialMessage::Balance(value) => {
                self.edit_spatial_slider(|preset| preset.balance = value.clamp(-1.0, 1.0));
            }
            SpatialMessage::BassEnabled(enabled) => {
                self.change_spatial(|preset| preset.bass_mono.enabled = enabled);
            }
            SpatialMessage::BassFreq(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.bass_mono.freq_hz = value.clamp(20.0, 500.0);
                });
            }
            SpatialMessage::CrossfeedPreset(preset) => {
                if self.spatial_editor.draft.crossfeed.preset != preset {
                    self.change_spatial(|spatial| {
                        spatial.crossfeed = CrossfeedConfig::with_preset(preset);
                    });
                }
            }
            SpatialMessage::CrossfeedCutoff(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cutoff_hz = value.clamp(100.0, 3_000.0);
                });
            }
            SpatialMessage::CrossfeedDelay(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.delay_ms = value.clamp(0.05, 2.0);
                });
            }
            SpatialMessage::CrossfeedGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.cross_gain = value.clamp(0.0, 0.8);
                });
            }
            SpatialMessage::CrossfeedDirectGain(value) => {
                self.edit_spatial_slider(|spatial| {
                    spatial.crossfeed.preset = CrossfeedPreset::Custom;
                    spatial.crossfeed.direct_gain_comp = value.clamp(0.0, 1.5);
                });
            }
            SpatialMessage::ConvolutionEnabled(enabled) => {
                let current = self
                    .spatial_editor
                    .convolution()
                    .is_some_and(|convolution| convolution.enabled);
                if current != enabled {
                    self.change_spatial(|preset| {
                        preset
                            .convolution
                            .get_or_insert_with(Default::default)
                            .enabled = enabled;
                    });
                }
            }
            SpatialMessage::ConvolutionMix(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.convolution.get_or_insert_with(Default::default).mix =
                        value.clamp(0.0, 1.0);
                });
            }
            SpatialMessage::ConvolutionPreamp(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .preamp_db = value.clamp(-60.0, 24.0);
                });
            }
            SpatialMessage::ConvolutionPreDelay(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .pre_delay_ms = value.clamp(0.0, 100.0);
                });
            }
            SpatialMessage::ConvolutionNormalize(enabled) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .normalize = enabled;
                });
            }
            SpatialMessage::ConvolutionChannelMode(mode) => {
                self.change_spatial(|preset| {
                    preset
                        .convolution
                        .get_or_insert_with(Default::default)
                        .channel_mode = mode;
                });
            }
            SpatialMessage::HrtfMix(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.hrtf.get_or_insert_with(Default::default).mix = value.clamp(0.0, 1.0);
                });
            }
            SpatialMessage::HrtfPreamp(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.hrtf.get_or_insert_with(Default::default).preamp_db =
                        value.clamp(-24.0, 24.0);
                });
            }
            SpatialMessage::HrtfAngle(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .hrtf
                        .get_or_insert_with(Default::default)
                        .speaker_angle_deg = value.clamp(0.0, 90.0);
                });
            }
            SpatialMessage::HrtfElevation(value) => {
                self.edit_spatial_slider(|preset| {
                    preset
                        .hrtf
                        .get_or_insert_with(Default::default)
                        .elevation_deg = value.clamp(-40.0, 40.0);
                });
            }
            SpatialMessage::ChannelMode(mode) => {
                self.change_spatial(|preset| preset.channel_mode = mode);
                self.spatial_editor.sync_channel_mode();
                self.spatial_editor.touch();
            }
            SpatialMessage::MatrixPreset(matrix) => {
                let values = match matrix {
                    MatrixPreset::Identity => MatrixConfig::default(),
                    MatrixPreset::Swap => MatrixConfig {
                        ll: 0.0,
                        lr: 1.0,
                        rl: 1.0,
                        rr: 0.0,
                    },
                    MatrixPreset::Mono => MatrixConfig {
                        ll: 0.5,
                        lr: 0.5,
                        rl: 0.5,
                        rr: 0.5,
                    },
                };
                self.change_spatial(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix = values;
                });
                self.spatial_editor.sync_channel_mode();
            }
            SpatialMessage::MatrixLl(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.ll = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixLr(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.lr = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixRl(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.rl = value.clamp(-2.0, 2.0);
                });
            }
            SpatialMessage::MatrixRr(value) => {
                self.edit_spatial_slider(|preset| {
                    preset.channel_mode = ChannelMode::Matrix;
                    preset.matrix.rr = value.clamp(-2.0, 2.0);
                });
            }
            _ => {}
        }
        Task::none()
    }

    fn update_spatial_assets(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::IrPathChanged(path) => self.spatial_set_ir_path(path),
            SpatialMessage::ImportIr => return self.spatial_import_ir(),
            SpatialMessage::IrLoaded(result) => self.apply_spatial_ir_loaded(result),
            SpatialMessage::ClearIr => return self.clear_spatial_ir(),
            SpatialMessage::HrtfEnabled(enabled) => return self.spatial_toggle_hrtf(enabled),
            SpatialMessage::HrtfProfile(profile) => {
                return self.spatial_select_hrtf_profile(profile);
            }
            SpatialMessage::HrtfPathChanged(path) => self.spatial_set_hrtf_path(path),
            SpatialMessage::ImportHrtf => return self.spatial_import_hrtf(),
            SpatialMessage::HrtfLoaded(result) => self.apply_spatial_hrtf_loaded(result),
            SpatialMessage::PresetNameChanged(name) => self.spatial_set_preset_name(name),
            SpatialMessage::LoadPreset(name) => return self.spatial_load_preset(name),
            SpatialMessage::PresetLoaded(name, result) => {
                self.apply_spatial_preset_loaded(name, result);
            }
            SpatialMessage::SavePreset => return self.spatial_save_preset(false),
            SpatialMessage::RenamePreset => return self.spatial_save_preset(true),
            SpatialMessage::PresetSaved(name, renamed, result) => {
                self.apply_spatial_preset_saved(name, renamed, result);
            }
            SpatialMessage::DeletePreset => return self.spatial_delete_preset(),
            SpatialMessage::PresetDeleted(name, result) => {
                self.apply_spatial_preset_deleted(name, result);
            }
            _ => {}
        }
        Task::none()
    }

    fn update_spatial_bands(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::SelectChannel(channel) => {
                self.spatial_editor.select_channel(channel);
            }
            SpatialMessage::SelectBand(index) => self.select_spatial_band(index),
            SpatialMessage::ToggleBand(index) => {
                if !self.spatial_ready() {
                    return Task::none();
                }
                let Some(enabled) = self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .map(|band| band.enabled)
                else {
                    return Task::none();
                };
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.enabled = !enabled;
                }
                self.spatial_editor.selected_band = Some(index);
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::AddBand => self.spatial_add_band(),
            SpatialMessage::RemoveBand => self.spatial_remove_band(),
            SpatialMessage::BandKind(kind) => {
                let Some(index) = self.spatial_editor.selected_band else {
                    return Task::none();
                };
                if self
                    .spatial_editor
                    .channel_bands()
                    .get(index)
                    .is_none_or(|band| band.kind == kind)
                {
                    return Task::none();
                }
                let snapshot = self.spatial_editor.draft.clone();
                if let Some(bands) = self.spatial_editor.channel_bands_mut()
                    && let Some(band) = bands.get_mut(index)
                {
                    band.kind = kind;
                }
                self.spatial_editor.push_undo(snapshot);
                self.spatial_editor.settle();
                self.send_spatial(true);
            }
            SpatialMessage::BandGain(value) => {
                self.spatial_edit_band(|band| band.gain_db = value.clamp(-24.0, 24.0));
            }
            SpatialMessage::BandFreq(log) => {
                let freq = freq_from_log(log);
                let previous = self
                    .spatial_editor
                    .selected_band
                    .and_then(|index| self.spatial_editor.channel_bands().get(index))
                    .map(|band| band.freq);
                self.spatial_edit_band(|band| band.freq = freq);
                if let Some(previous) = previous {
                    self.spatial_editor.settle_selected(previous);
                }
            }
            SpatialMessage::BandQ(log) => {
                let q = q_from_log(log);
                self.spatial_edit_band(|band| band.q = q);
            }
            SpatialMessage::CurvePress(hit, freq, gain) => {
                self.spatial_curve_press(hit, freq, gain);
            }
            SpatialMessage::CurveDrag(freq, gain) => {
                self.spatial_move_selected_band(freq, gain);
            }
            SpatialMessage::WheelQ(index, steps) => {
                if steps == 0.0 {
                    return Task::none();
                }
                self.spatial_step_band(index, |band| {
                    band.q = (band.q * Q_NOTCH.powf(steps)).clamp(Q_MIN, Q_MAX);
                });
            }
            SpatialMessage::WheelGain(index, steps) => {
                if steps == 0.0 {
                    return Task::none();
                }
                self.spatial_step_band(index, |band| {
                    band.gain_db = (band.gain_db + GAIN_NOTCH * steps).clamp(-24.0, 24.0);
                });
            }
            _ => {}
        }
        Task::none()
    }

    fn update_spatial_view(&mut self, message: SpatialMessage) -> Task<Message> {
        match message {
            SpatialMessage::View(x, y) => self.spatial_editor.set_view((x, y)),
            SpatialMessage::ResetView => self.spatial_editor.reset_view(),
            SpatialMessage::NudgeKey(key) => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    self.spatial_nudge_key(key);
                }
            }
            SpatialMessage::NudgeRelease => self.spatial_end_nudge(),
            SpatialMessage::PointerPressed => {
                if self.view == View::Eq && self.eq_section == EqSection::Spatial {
                    return iced::widget::operation::is_focused(SPATIAL_PRESET_NAME_INPUT).then(
                        |name_focused| {
                            iced::widget::operation::is_focused(SPATIAL_IR_PATH_INPUT).then(
                                move |ir_focused| {
                                    iced::widget::operation::is_focused(SPATIAL_HRTF_PATH_INPUT)
                                        .map(move |hrtf_focused| {
                                            Message::Spatial(SpatialMessage::FocusChecked(
                                                name_focused || ir_focused || hrtf_focused,
                                            ))
                                        })
                                },
                            )
                        },
                    );
                }
            }
            SpatialMessage::FocusChecked(focused) => {
                self.spatial_editor.text_focused = focused;
            }
            SpatialMessage::CancelPress => self.spatial_cancel_curve_press(),
            _ => {}
        }
        Task::none()
    }
}
