//! Revision tracking for the lazily cached form pages.
//!
//! The settings, device and about pages are large widget trees that change
//! only when one of their fields changes. `iced::widget::lazy` avoids rebuilding
//! such a tree when its dependency hash is unchanged, so each page receives a
//! monotonically increasing revision number as its dependency.
//!
//! The revision is bumped centrally after every update by fingerprinting the
//! fields those pages read. That keeps every mutation site (services, poll,
//! messages) in sync without each one having to remember a `touch()` call.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use iced::Color;

use v1vid_core::dac::DacStatus;
use v1vid_core::sink::SinkInfo;

use crate::app::{App, AudioTestPickerMode, View};
use crate::watermark::{WatermarkConfig, WatermarkKind};

/// Pages rendered through `iced::widget::lazy`.
pub(crate) fn is_form_page(view: View) -> bool {
    matches!(
        view,
        View::Device | View::Settings | View::About | View::Tools
    )
}

impl App {
    /// Recomputes the fingerprint of the current form page and bumps the lazy
    /// revision when anything it renders changed. Non-form pages clear the
    /// cached fingerprint so returning to a form page always starts fresh.
    pub(crate) fn sync_form_revision(&mut self) {
        let Some(page) = is_form_page(self.view).then_some(self.view) else {
            self.form_fingerprint = None;
            return;
        };

        let fingerprint = self.form_fingerprint_for(page);
        if self.form_fingerprint != Some((page, fingerprint)) {
            self.form_fingerprint = Some((page, fingerprint));
            self.form_revision = self.form_revision.wrapping_add(1);
        }
    }

    fn form_fingerprint_for(&self, page: View) -> u64 {
        let mut fingerprint = Fingerprint::new();

        // Common form styling: palette colours, text scale and the global UI
        // font all bake into the cached widget tree.
        fingerprint.color(self.accent());
        fingerprint.color(self.muted());
        fingerprint.raw(self.text_scale.key());
        fingerprint.raw(&self.font_family);

        match page {
            View::About => self.fingerprint_about(&mut fingerprint),
            View::Device => self.fingerprint_device(&mut fingerprint),
            View::Settings => self.fingerprint_settings(&mut fingerprint),
            View::Tools => self.fingerprint_tools(&mut fingerprint),
            _ => unreachable!("only form pages are cached"),
        }

        fingerprint.finish()
    }

    fn fingerprint_about(&self, fingerprint: &mut Fingerprint) {
        fingerprint.raw(self.about_query.as_str());
        fingerprint.raw(&self.about_expanded);
        fingerprint.raw(self.about_groups.len());
    }

    fn fingerprint_device(&self, fingerprint: &mut Fingerprint) {
        fingerprint.raw(self.player.status.as_str());
        fingerprint.raw(self.dac.as_ref().map(hash_dac_status));
        fingerprint.raw(self.sinks.len());
        for sink in &self.sinks {
            fingerprint.raw(hash_sink(sink));
        }
        fingerprint.f32_option(self.balance_drag);
    }

    fn fingerprint_tools(&self, fingerprint: &mut Fingerprint) {
        fingerprint.raw(self.vocal_supported);
        fingerprint.raw(self.vocal_error.as_deref());
        fingerprint.raw(self.vocal_snapshot.revision);
        fingerprint.raw(self.vocal_derived.total);
        fingerprint.raw(self.vocal_derived.vocal);
        fingerprint.raw(self.vocal_derived.instrumental);
        fingerprint.raw(self.vocal_derived.unknown);
        fingerprint.raw(self.vocal_derived.unclassified);
        fingerprint.raw(self.vocal_derived.manual);
        fingerprint.raw(self.vocal_derived.pending);
        fingerprint.raw(self.vocal_derived.has_any_data());
        fingerprint.raw(self.tools_tab.label());
        fingerprint.raw(self.correction_open);
        fingerprint.raw(self.vocal_running);
        fingerprint.raw(self.vocal_starting);
        fingerprint.raw(self.vocal_cancelling);
        fingerprint.raw(self.vocal_status.running);
        fingerprint.raw(self.vocal_status.total);
        fingerprint.raw(self.vocal_status.done);
        fingerprint.raw(self.vocal_status.analyzed);
        fingerprint.raw(self.vocal_status.skipped);
        fingerprint.raw(self.vocal_status.errors);
        fingerprint.raw(self.vocal_status.current.as_deref());
        fingerprint.raw(self.vocal_status.last_error.as_deref());
        fingerprint.raw(self.vocal_status.cancelled);
        fingerprint.raw(self.organize_supported);
        fingerprint.raw(self.organize_error.as_deref());
        fingerprint.raw(self.organize_planning);
        fingerprint.raw(self.organize_action_in_flight);
        fingerprint.raw(self.organize_running);
        fingerprint.raw(self.organize_rollback_armed);
        fingerprint.raw(self.organize_archive_armed);
        fingerprint.raw(self.organize_archive_in_flight);
        fingerprint.raw(self.organize_status.running);
        fingerprint.raw(self.organize_status.operation.as_deref());
        fingerprint.raw(self.organize_status.total);
        fingerprint.raw(self.organize_status.done);
        fingerprint.raw(self.organize_status.moved);
        fingerprint.raw(self.organize_status.errors);
        fingerprint.raw(self.organize_status.current.as_deref());
        fingerprint.raw(self.organize_status.last_error.as_deref());
        fingerprint.raw(self.organize_status.journal_id.as_deref());
        fingerprint.raw(self.organize_status.last_journal.is_some());
        fingerprint.raw(self.organize_status.rollback_journal.is_some());
        if let Some(summary) = &self.organize_status.last_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
            fingerprint.raw(summary.files);
            fingerprint.raw(summary.tracks);
        }
        if let Some(summary) = &self.organize_status.rollback_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
        }
        if let Some(plan) = &self.organize_plan {
            fingerprint.raw(plan.token.as_str());
            fingerprint.raw(plan.entries.len());
            fingerprint.raw(plan.summary.movable);
            fingerprint.raw(plan.summary.skipped);
            fingerprint.raw(plan.summary.conflicts);
            fingerprint.raw(plan.summary.files);
            fingerprint.raw(plan.summary.tracks);
            fingerprint.raw(plan.summary.bytes);
            fingerprint.raw(plan.space_ok);
            fingerprint.raw(plan.space_error.as_deref());
        }
        fingerprint.raw(self.metadata_online);
        fingerprint.raw(self.metadata_sidecar);
        fingerprint.raw(self.metadata_supported);
        fingerprint.raw(self.metadata_error.as_deref());
        fingerprint.raw(self.metadata_status_error.as_deref());
        fingerprint.raw(self.metadata_inventory_in_flight);
        fingerprint.raw(self.metadata_planning);
        fingerprint.raw(self.metadata_action_in_flight);
        fingerprint.raw(self.metadata_running);
        fingerprint.raw(self.metadata_rollback_armed);
        fingerprint.raw(self.metadata_archive_armed);
        fingerprint.raw(self.metadata_archive_in_flight);
        fingerprint.raw(self.metadata_status.running);
        fingerprint.raw(self.metadata_status.planning);
        fingerprint.raw(self.metadata_status.operation.as_deref());
        fingerprint.raw(self.metadata_status.total);
        fingerprint.raw(self.metadata_status.done);
        fingerprint.raw(self.metadata_status.stage_done);
        fingerprint.raw(self.metadata_status.stage_total);
        fingerprint.raw(self.metadata_status.changed);
        fingerprint.raw(self.metadata_status.errors);
        fingerprint.raw(self.metadata_status.current.as_deref());
        fingerprint.raw(self.metadata_status.last_error.as_deref());
        fingerprint.raw(self.metadata_status.journal_id.as_deref());
        fingerprint.raw(self.metadata_status.last_journal.is_some());
        fingerprint.raw(self.metadata_status.rollback_journal.is_some());
        if let Some(summary) = &self.metadata_status.last_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
            fingerprint.raw(summary.files);
            fingerprint.raw(summary.fields);
            fingerprint.raw(summary.covers);
        }
        if let Some(summary) = &self.metadata_status.rollback_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
        }
        if let Some(inventory) = &self.metadata_inventory {
            fingerprint.raw(inventory.files);
            fingerprint.raw(inventory.folders);
            fingerprint.raw(inventory.missing.total());
            fingerprint.raw(inventory.missing.title);
            fingerprint.raw(inventory.missing.artist);
            fingerprint.raw(inventory.missing.album);
            fingerprint.raw(inventory.missing.cover);
            fingerprint.raw(inventory.skipped.len());
        }
        if let Some(plan) = &self.metadata_plan {
            fingerprint.raw(plan.token.as_str());
            fingerprint.raw(plan.entries.len());
            fingerprint.raw(plan.summary.albums);
            fingerprint.raw(plan.summary.proposed_albums);
            fingerprint.raw(plan.summary.files);
            fingerprint.raw(plan.summary.changed_files);
            fingerprint.raw(plan.summary.field_changes);
            fingerprint.raw(plan.summary.covers);
            fingerprint.raw(plan.summary.skipped);
            fingerprint.raw(plan.summary.ambiguous);
            fingerprint.raw(plan.summary.unsupported);
        }
        fingerprint.raw(self.slim_fingerprint);
        fingerprint.raw(self.slim_quality_preference.as_str());
        fingerprint.raw(self.slim_supported);
        fingerprint.raw(self.slim_error.as_deref());
        fingerprint.raw(self.slim_status_error.as_deref());
        fingerprint.raw(self.slim_starting);
        fingerprint.raw(self.slim_planning);
        fingerprint.raw(self.slim_action_in_flight);
        fingerprint.raw(self.slim_result_in_flight);
        fingerprint.raw(
            self.slim_open_category
                .map(v1vid_core::api::SlimKind::as_str),
        );
        fingerprint.raw(self.slim_running);
        fingerprint.raw(self.slim_cancel_in_flight);
        fingerprint.raw(self.slim_rollback_armed);
        fingerprint.raw(self.slim_active_operation.as_deref());
        fingerprint.raw(self.slim_status.running);
        fingerprint.raw(self.slim_status.result_ready);
        fingerprint.raw(self.slim_status.cancelled);
        fingerprint.raw(self.slim_status.operation.as_deref());
        fingerprint.raw(self.slim_status.stage.as_deref());
        fingerprint.raw(self.slim_status.total);
        fingerprint.raw(self.slim_status.done);
        fingerprint.raw(self.slim_status.moved);
        fingerprint.raw(self.slim_status.bytes);
        fingerprint.raw(self.slim_status.current.as_deref());
        fingerprint.raw(self.slim_status.last_error.as_deref());
        if let Some(summary) = &self.slim_status.last_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
            fingerprint.raw(summary.phase.as_deref());
            fingerprint.raw(summary.files);
            fingerprint.raw(summary.moved);
            fingerprint.raw(summary.bytes);
            fingerprint.raw(summary.error.as_deref());
        }
        if let Some(summary) = &self.slim_status.rollback_journal {
            fingerprint.raw(summary.id.as_str());
            fingerprint.raw(summary.state.as_str());
            fingerprint.raw(summary.files);
            fingerprint.raw(summary.moved);
            fingerprint.raw(summary.bytes);
        }
        for path in &self.slim_selected {
            fingerprint.raw(path.as_str());
        }
        for (group, keeper) in &self.slim_group_keepers {
            fingerprint.raw(group.as_str());
            fingerprint.raw(keeper.as_str());
        }
        if let Some(result) = &self.slim_result {
            fingerprint.raw(result.revision);
            fingerprint.raw(result.options.fingerprint);
            fingerprint.raw(result.options.quality_preference.as_str());
            fingerprint.raw(result.summary.groups);
            fingerprint.raw(result.summary.bytes_reclaimable);
            fingerprint.raw(result.summary.exact_files);
            fingerprint.raw(result.summary.audio_identical);
            fingerprint.raw(result.summary.same_song_variants);
            fingerprint.raw(result.summary.cross_album);
            fingerprint.raw(result.summary.hardlinks);
            fingerprint.raw(result.summary.review);
            fingerprint.raw(result.groups.len());
            for group in &result.groups {
                fingerprint.raw(group.id.as_str());
                fingerprint.raw(group.kind.as_str());
                fingerprint.raw(group.keeper.as_deref());
                fingerprint.raw(group.bytes_reclaimable);
                fingerprint.raw(group.reasons.len());
                fingerprint.raw(group.conflicts.len());
                for entry in &group.entries {
                    fingerprint.raw(entry.path.as_str());
                    fingerprint.raw(entry.title.as_str());
                    fingerprint.raw(entry.artist.as_str());
                    fingerprint.raw(entry.album.as_str());
                    fingerprint.raw(entry.quality_label.as_str());
                    fingerprint.raw(entry.quality_hint.as_deref());
                    fingerprint.raw(entry.size);
                    fingerprint.raw(entry.keeper);
                }
            }
        }
        if let Some(plan) = &self.slim_plan {
            fingerprint.raw(plan.revision);
            fingerprint.raw(plan.token.as_str());
            fingerprint.raw(plan.quarantine_root.as_str());
            fingerprint.raw(plan.entries.len());
            fingerprint.raw(plan.conflicts.len());
            fingerprint.raw(plan.summary.files);
            fingerprint.raw(plan.summary.bytes);
            fingerprint.raw(plan.summary.conflicts);
            fingerprint.raw(plan.summary.playlist_items);
            for entry in &plan.entries {
                fingerprint.raw(entry.remove.as_str());
                fingerprint.raw(entry.keeper.as_str());
                fingerprint.raw(entry.group_id.as_str());
                fingerprint.raw(entry.kind.as_str());
                fingerprint.raw(entry.size);
                fingerprint.raw(entry.keeper_size);
                fingerprint.raw(entry.quarantine_path.as_str());
                fingerprint.raw(entry.playlist_items);
            }
            for conflict in &plan.conflicts {
                fingerprint.raw(conflict.path.as_str());
                fingerprint.raw(conflict.code.as_str());
                fingerprint.raw(conflict.message.as_str());
            }
        }
        fingerprint.raw(self.slim_quarantine_supported);
        fingerprint.raw(self.slim_quarantine_error.as_deref());
        fingerprint.raw(self.slim_quarantine_in_flight);
        fingerprint.raw(self.slim_purge_planning);
        fingerprint.raw(self.slim_purge_armed);
        if let Some(list) = &self.slim_quarantine {
            fingerprint.raw(list.operations.len());
            fingerprint.raw(list.total_files);
            fingerprint.raw(list.total_bytes);
            fingerprint.raw(list.purgeable_files);
            fingerprint.raw(list.purgeable_bytes);
            for operation in &list.operations {
                fingerprint.raw(operation.id.as_str());
                fingerprint.raw(operation.state.as_str());
                fingerprint.raw(operation.quarantined_files);
                fingerprint.raw(operation.quarantined_bytes);
                fingerprint.raw(operation.purgeable);
                fingerprint.raw(operation.error.as_deref());
                for entry in &operation.entries {
                    fingerprint.raw(entry.quarantine_path.as_str());
                    fingerprint.raw(entry.remove_path.as_str());
                    fingerprint.raw(entry.size);
                    fingerprint.raw(entry.status.as_str());
                    fingerprint.raw(entry.detail.as_deref());
                }
            }
        }
        if let Some(plan) = &self.slim_purge_plan {
            fingerprint.raw(plan.token.as_str());
            fingerprint.raw(plan.quarantine_root.as_str());
            fingerprint.raw(plan.summary.operations);
            fingerprint.raw(plan.summary.files);
            fingerprint.raw(plan.summary.bytes);
            fingerprint.raw(plan.summary.conflicts);
            for id in &plan.ids {
                fingerprint.raw(id.as_str());
            }
            for entry in &plan.entries {
                fingerprint.raw(entry.journal_id.as_str());
                fingerprint.raw(entry.remove_path.as_str());
                fingerprint.raw(entry.quarantine_path.as_str());
                fingerprint.raw(entry.size);
            }
            for conflict in &plan.conflicts {
                fingerprint.raw(conflict.path.as_str());
                fingerprint.raw(conflict.code.as_str());
                fingerprint.raw(conflict.message.as_str());
            }
        }
        fingerprint.raw(self.audio_test_supported);
        fingerprint.raw(self.audio_test_error.as_deref());
        fingerprint.raw(self.audio_test_status_error.as_deref());
        fingerprint.raw(self.audio_test_starting);
        fingerprint.raw(self.audio_test_cancelling);
        fingerprint.raw(self.audio_test_running);
        fingerprint.raw(self.audio_test_cursor);
        fingerprint.raw(self.audio_test_chart_entry.as_deref());
        fingerprint.raw(self.audio_test_chart_channel);
        fingerprint.raw(self.audio_test_mode == v1vid_core::api::AudioTestMode::Quick);
        fingerprint.raw(self.audio_test_picker.map(AudioTestPickerMode::label));
        fingerprint.raw(self.audio_test_picker_query.as_str());
        fingerprint.raw(self.audio_test_picker_high_rate_only);
        for path in &self.audio_test_selected_paths {
            fingerprint.raw(path.as_str());
        }
        for album in &self.audio_test_selected_albums {
            fingerprint.raw(album.as_str());
        }
        fingerprint.raw(self.audio_test_status.running);
        fingerprint.raw(self.audio_test_status.cancelled);
        fingerprint.raw(self.audio_test_status.job_id.as_deref());
        fingerprint.raw(self.audio_test_status.report_id.as_deref());
        fingerprint.raw(self.audio_test_status.report_ready);
        fingerprint.raw(self.audio_test_status.stage.as_deref());
        fingerprint.raw(self.audio_test_status.total);
        fingerprint.raw(self.audio_test_status.done);
        fingerprint.raw(self.audio_test_status.analyzed);
        fingerprint.raw(self.audio_test_status.skipped);
        fingerprint.raw(self.audio_test_status.errors);
        fingerprint.raw(self.audio_test_status.current.as_deref());
        fingerprint.raw(self.audio_test_status.last_error.as_deref());
        fingerprint.raw(&self.audio_test_query);
        fingerprint.raw(self.audio_test_search_draft.as_str());
        if let Some(page) = &self.audio_test_page {
            fingerprint.raw(page.report.report_id.as_str());
            fingerprint.raw(page.report.library_revision);
            fingerprint.raw(page.report.algorithm_version.as_str());
            fingerprint.raw(page.cursor);
            fingerprint.raw(page.report.read_only);
            fingerprint.raw(page.report.calibrated);
            fingerprint.raw(page.report.complete);
            fingerprint.raw(page.report.created_at);
            fingerprint.raw(page.report.total);
            fingerprint.raw(page.report.analyzed);
            fingerprint.raw(page.report.skipped);
            fingerprint.raw(page.report.errors);
            fingerprint.raw(page.next_cursor);
            fingerprint.raw(page.matched);
            fingerprint.raw(&page.query);
            fingerprint.raw(page.entries.len());
            for entry in &page.entries {
                fingerprint.raw(entry.entry_id.as_str());
                fingerprint.raw(entry.path.as_str());
                fingerprint.raw(entry.title.as_deref());
                fingerprint.raw(entry.media_path.as_deref());
                fingerprint.raw(entry.reference_id.as_deref());
                fingerprint.raw(entry.span_ms.map(|span| (span.start_ms, span.end_ms)));
                fingerprint.raw(entry.declared_sample_rate);
                fingerprint.raw(entry.declared_channels);
                fingerprint.raw(entry.status == v1vid_core::api::AudioTestEntryStatus::Ok);
                fingerprint.raw(entry.status == v1vid_core::api::AudioTestEntryStatus::Skipped);
                fingerprint.raw(entry.error_code.as_deref());
                fingerprint.raw(entry.error.as_deref());
                if let Some(evidence) = &entry.evidence {
                    fingerprint.raw(evidence.analyzer.as_str());
                    fingerprint.raw(evidence.sample_rate);
                    fingerprint.raw(evidence.sample_format);
                    fingerprint.raw(evidence.lossy);
                    fingerprint.raw(evidence.downmixed_from_channels);
                    fingerprint.raw(evidence.dsd.is_some());
                    if let Some(dsd) = &evidence.dsd {
                        fingerprint.raw(dsd.dsd_multiple);
                        fingerprint.raw(dsd.channels);
                        fingerprint.raw(dsd.compression);
                        fingerprint.raw(dsd.spectral_analysis);
                    }
                    fingerprint.raw(evidence.bits_per_sample);
                    fingerprint.raw(evidence.source_frames);
                    fingerprint.raw(evidence.insufficient);
                    fingerprint.raw(evidence.coverage.is_some());
                    if let Some(coverage) = &evidence.coverage {
                        fingerprint.raw(coverage.source_ms);
                        fingerprint.raw(coverage.sampled_ms);
                        fingerprint.raw(coverage.analyzed_frames);
                        fingerprint.raw(coverage.sampled_segments);
                        fingerprint.raw(coverage.coverage_fraction.to_bits());
                        fingerprint.raw(coverage.silence_fraction.to_bits());
                        for range in &coverage.ranges {
                            fingerprint.raw(range.start_ms);
                            fingerprint.raw(range.end_ms);
                        }
                    }
                    fingerprint.raw(evidence.channels.len());
                    for channel in &evidence.channels {
                        fingerprint.raw(channel.channel);
                        fingerprint.raw(channel.active_seconds.to_bits());
                        fingerprint.raw(channel.excitation_fraction.to_bits());
                        fingerprint.raw(channel.insufficient);
                        fingerprint.raw(channel.insufficient_reasons.len());
                        fingerprint.raw(channel.spectrum_curve_dbfs.len());
                        if let Some(first) = channel.spectrum_curve_dbfs.first()
                            && let Some(last) = channel.spectrum_curve_dbfs.last()
                        {
                            fingerprint.raw(first.to_bits());
                            fingerprint.raw(last.to_bits());
                        }
                        fingerprint.raw(channel.band_limit_cliffs.len());
                        for cliff in &channel.band_limit_cliffs {
                            fingerprint.raw(cliff.frequency_hz.to_bits());
                            fingerprint.raw(cliff.drop_db.to_bits());
                            fingerprint.raw(cliff.source_rate_candidates.len());
                        }
                        fingerprint.raw(channel.mirror_images.len());
                        fingerprint.raw(channel.fixed_conversion_tones.present);
                        fingerprint.raw(channel.fixed_conversion_tones.tones.len());
                        fingerprint.raw(channel.ultrasonic_content.above_24khz_rms_dbfs.to_bits());
                    }
                }
            }
        }
    }

    fn fingerprint_settings(&self, fingerprint: &mut Fingerprint) {
        fingerprint.raw(self.palette.is_some());
        if self.palette.is_none() {
            fingerprint.raw(self.idle_source);
        }
        fingerprint.raw(self.default_view.map(View::label));
        fingerprint.raw(self.window_mode.key());
        fingerprint.raw(self.frost_enabled);
        fingerprint.raw(self.bar_blur);
        fingerprint.raw(self.bar_blur_pending);
        fingerprint.raw(self.quality_pref.as_str());
        fingerprint.raw(self.natural_scroll);
        fingerprint.raw(self.player.audio_mode.as_u8());
        fingerprint.raw(self.player.dsd_mode.as_u8());
        fingerprint.raw(self.player.dsd_max);
        fingerprint.raw(self.player.dsd_form.as_str());
        fingerprint.raw(self.player.dsd_convert);
        fingerprint.raw(self.player.loudness_enabled);
        fingerprint.f32(self.player.loudness_amount);
        fingerprint.raw(self.player.spatial_enabled);
        fingerprint.raw(self.meting_url.as_str());
        fingerprint.raw(self.font_query.as_str());
        fingerprint.raw(self.fonts_loaded);
        fingerprint.raw(self.font_families.len());
        fingerprint.raw(self.ui_theme_name());
        fingerprint.raw(self.ui_theme_file());
        fingerprint.raw(self.ui_theme_source());
        fingerprint.raw(&self.ui_theme_files);
        fingerprint.raw(self.ui_theme_error());
        fingerprint.watermark(&self.watermark_draft);
        fingerprint.raw(self.watermark_notice());
        fingerprint.raw(&self.music_roots);
        fingerprint.raw(self.daemon_online);
        fingerprint.raw(self.root_draft.as_str());
        fingerprint.raw(self.strict_covers);
        fingerprint.raw(self.wall_effect.key());
        fingerprint.raw(self.bar_hint);
        fingerprint.f32(self.safe_inset);
    }
}

/// A small deterministic hasher wrapper for non-`Hash` fields (floats, colours
/// and core enums whose stable label already exists).
struct Fingerprint(DefaultHasher);

impl Fingerprint {
    fn new() -> Self {
        Self(DefaultHasher::new())
    }

    fn finish(self) -> u64 {
        self.0.finish()
    }

    fn raw(&mut self, value: impl Hash) {
        value.hash(&mut self.0);
    }

    fn f32(&mut self, value: f32) {
        value.to_bits().hash(&mut self.0);
    }

    fn f32_option(&mut self, value: Option<f32>) {
        match value {
            Some(value) => {
                1u8.hash(&mut self.0);
                self.f32(value);
            }
            None => 0u8.hash(&mut self.0),
        }
    }

    fn color(&mut self, color: Color) {
        self.f32(color.r);
        self.f32(color.g);
        self.f32(color.b);
        self.f32(color.a);
    }

    fn watermark(&mut self, watermark: &WatermarkConfig) {
        self.raw(watermark.enabled);
        self.raw(match watermark.kind {
            WatermarkKind::Text => "text",
            WatermarkKind::Image => "image",
        });
        self.raw(watermark.text.as_str());
        self.raw(&watermark.font);
        self.f32(watermark.size);
        self.f32(watermark.opacity);
        self.f32(watermark.angle);
        self.f32(watermark.spacing[0]);
        self.f32(watermark.spacing[1]);
        self.raw(watermark.repeat);
        self.raw(watermark.group);
        self.f32(watermark.position[0]);
        self.f32(watermark.position[1]);
        self.raw(&watermark.image);
        self.f32(watermark.image_scale);
        self.raw(&watermark.color);
    }
}

fn hash_dac_status(status: &DacStatus) -> u64 {
    let mut fingerprint = Fingerprint::new();
    fingerprint.raw(status.detected);
    fingerprint.raw(status.vendor_id);
    fingerprint.raw(status.product_id);
    fingerprint.raw(&status.manufacturer);
    fingerprint.raw(&status.product);
    fingerprint.raw(&status.serial);
    fingerprint.raw(&status.usb_version);
    fingerprint.raw(&status.bus_id);
    fingerprint.raw(&status.firmware);
    fingerprint.raw(&status.sample_rate);
    fingerprint.raw(&status.filter);
    fingerprint.raw(status.filter_code);
    fingerprint.raw(&status.output);
    fingerprint.raw(status.output_code);
    fingerprint.raw(&status.led);
    fingerprint.raw(status.led_code);
    fingerprint.raw(&status.dac_class);
    fingerprint.raw(status.dac_class_code);
    fingerprint.raw(&status.hvc);
    fingerprint.raw(status.hvc_code);
    fingerprint.raw(&status.volume);
    fingerprint.raw(&status.balance);
    fingerprint.raw(status.balance_left);
    fingerprint.raw(status.balance_right);
    fingerprint.raw(status.permission);
    fingerprint.raw(&status.error);
    fingerprint.finish()
}

fn hash_sink(sink: &SinkInfo) -> u64 {
    let mut fingerprint = Fingerprint::new();
    fingerprint.raw(sink.node_name.as_str());
    fingerprint.raw(sink.description.as_str());
    fingerprint.raw(sink.is_default);
    fingerprint.raw(sink.is_virtual);
    fingerprint.raw(sink.supports_dsd);
    fingerprint.raw(&sink.card_name);
    fingerprint.raw(sink.is_preferred);
    fingerprint.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update::update;
    use crate::app::{DeviceUpdate, Message};

    fn app_on(view: View) -> App {
        let mut app = App {
            view,
            ..App::default()
        };
        app.sync_form_revision();
        app
    }

    #[test]
    fn cached_form_revision_ignores_unrelated_messages() {
        let mut app = app_on(View::About);
        let before = app.form_revision;

        let _ = update(&mut app, Message::LyricHover(None));
        assert_eq!(app.form_revision, before);

        let _ = update(&mut app, Message::AboutToggle("MIT".into()));
        assert_ne!(app.form_revision, before);
    }

    #[test]
    fn settings_revision_tracks_form_fields() {
        let mut app = app_on(View::Settings);
        let before = app.form_revision;

        let _ = update(
            &mut app,
            Message::MetingUrlChanged("https://example.invalid/meting/".into()),
        );
        assert_ne!(app.form_revision, before);

        let after = app.form_revision;
        let _ = update(&mut app, Message::LyricHover(None));
        assert_eq!(app.form_revision, after);
    }

    #[test]
    fn device_revision_tracks_status() {
        let mut app = app_on(View::Device);
        let before = app.form_revision;

        let _ = update(&mut app, Message::Resized(900.0, 600.0));
        assert_eq!(app.form_revision, before);

        let _ = update(
            &mut app,
            Message::DeviceChanged(DeviceUpdate {
                dac: Some(DacStatus {
                    detected: true,
                    ..DacStatus::default()
                }),
                ..DeviceUpdate::default()
            }),
        );
        assert_ne!(app.form_revision, before);
    }

    #[test]
    fn tools_revision_tracks_vocal_status() {
        let mut app = app_on(View::Tools);
        let before = app.form_revision;

        let _ = update(
            &mut app,
            Message::VocalStatusLoaded(Ok(v1vid_core::vocal::VocalStatus {
                running: true,
                total: 3,
                done: 1,
                ..Default::default()
            })),
        );
        assert_ne!(app.form_revision, before);

        let after = app.form_revision;
        let _ = update(&mut app, Message::LyricHover(None));
        assert_eq!(app.form_revision, after);
    }

    #[test]
    fn tools_revision_tracks_slim_options_selection_and_plan() {
        let mut app = app_on(View::Tools);
        app.tools_tab = crate::app::ToolsTab::Slim;
        app.sync_form_revision();
        let before = app.form_revision;

        let _ = update(&mut app, Message::SlimToggleFingerprint);
        assert_ne!(app.form_revision, before);

        let after_options = app.form_revision;
        app.slim_selected.insert("/music/b.flac".into());
        app.sync_form_revision();
        assert_ne!(app.form_revision, after_options);

        let after_selection = app.form_revision;
        let _ = update(&mut app, Message::SlimClearSelection);
        assert_ne!(app.form_revision, after_selection);

        let after_selection_clear = app.form_revision;
        app.slim_quarantine = Some(v1vid_core::api::SlimQuarantineList {
            total_files: 1,
            total_bytes: 100,
            ..Default::default()
        });
        app.sync_form_revision();
        assert_ne!(app.form_revision, after_selection_clear);

        let after_quarantine = app.form_revision;
        app.slim_purge_armed = true;
        app.sync_form_revision();
        assert_ne!(app.form_revision, after_quarantine);

        let after_arm = app.form_revision;
        app.slim_open_category = Some(v1vid_core::api::SlimKind::ExactFile);
        app.sync_form_revision();
        assert_ne!(app.form_revision, after_arm);
    }

    #[test]
    fn leaving_and_returning_to_a_form_page_refreshes() {
        let mut app = app_on(View::About);
        let before = app.form_revision;

        app.view = View::Library;
        app.sync_form_revision();
        assert_eq!(app.form_revision, before);

        app.view = View::About;
        app.sync_form_revision();
        assert_ne!(app.form_revision, before);
    }
}
