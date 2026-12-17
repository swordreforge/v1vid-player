//! The static average spectrum the page shows behind the curves: request,
//! apply and toggle. The daemon owns the analysis and its cache.

use iced::Task;
use v1vid_core::api;
use v1vid_core::spectrum::{self, Spectrum, SpectrumResponse, SpectrumStatus};

use crate::app::{App, EqMessage, Message};
use crate::background;

impl App {
    /// Asks the daemon for the current track's average spectrum.
    ///
    /// Only the EQ page and a visible grey area trigger analysis. A ready,
    /// unavailable or failed answer for the same track stops the polling; the
    /// daemon owns the expensive work and its in-memory cache.
    pub(crate) fn request_spectrum(&mut self) -> Task<Message> {
        if self.view != crate::app::View::Eq || !self.eq_editor.show_spectrum {
            return Task::none();
        }

        let Some(track) = self.player.track.as_ref() else {
            self.discard_spectrum();
            return Task::none();
        };
        let key = spectrum::track_key(track);

        if self.eq_editor.spectrum_key.as_deref() != Some(key.as_str()) {
            self.discard_spectrum();
        }

        if self.eq_editor.spectrum_key.as_deref() == Some(key.as_str())
            && matches!(
                self.eq_editor.spectrum_status,
                SpectrumStatus::Ready | SpectrumStatus::Unavailable | SpectrumStatus::Error
            )
        {
            return Task::none();
        }
        if self.eq_editor.spectrum_requested_for.as_deref() == Some(key.as_str()) {
            return Task::none();
        }

        self.eq_editor.spectrum_requested_for = Some(key);
        background::task(
            || api::player_spectrum().map_err(|error| error.to_string()),
            |result| Message::Eq(EqMessage::SpectrumLoaded(result)),
        )
    }

    /// Applies a `player.spectrum` answer, ignoring one that was overtaken by a
    /// track change.
    pub(crate) fn apply_spectrum(&mut self, result: Result<SpectrumResponse, String>) {
        self.eq_editor.spectrum_requested_for = None;
        let current = self
            .player
            .track
            .as_ref()
            .map(|track| spectrum::track_key(track));

        match result {
            Ok(response) => {
                if response.key != current {
                    return;
                }
                let bands = (response.status == SpectrumStatus::Ready)
                    .then_some(response.bands)
                    .filter(|bands| !bands.is_empty());
                self.eq_editor.spectrum = bands.map(|bands| Spectrum {
                    bands,
                    coverage_ms: response.coverage_ms,
                });
                self.eq_editor.spectrum_status = response.status;
                self.eq_editor.spectrum_key = response.key;
                self.eq_editor.spectrum_message = response.message;
                self.eq_editor.touch();
            }
            Err(error) => {
                // Keep the current key so a dead daemon is not retried twice a
                // second; the refresh button and the toggle call restart.
                self.eq_editor.spectrum_key = current;
                self.eq_editor.spectrum_status = SpectrumStatus::Error;
                self.eq_editor.spectrum = None;
                self.eq_editor.spectrum_message = Some(error);
                self.eq_editor.touch();
            }
        }
    }

    pub(crate) fn toggle_spectrum(&mut self) {
        self.eq_editor.show_spectrum = !self.eq_editor.show_spectrum;
        if self.eq_editor.show_spectrum {
            self.restart_spectrum();
        } else {
            self.eq_editor.touch();
        }
    }

    /// Drops the local answer so the next tick requests it again.
    pub(crate) fn restart_spectrum(&mut self) {
        let editor = &mut self.eq_editor;
        editor.spectrum = None;
        editor.spectrum_key = None;
        editor.spectrum_status = SpectrumStatus::Unavailable;
        editor.spectrum_message = None;
        editor.spectrum_requested_for = None;
        editor.touch();
    }

    fn discard_spectrum(&mut self) {
        let editor = &mut self.eq_editor;
        let had_data = editor.spectrum.is_some()
            || editor.spectrum_key.is_some()
            || editor.spectrum_status != SpectrumStatus::Unavailable
            || editor.spectrum_message.is_some()
            || editor.spectrum_requested_for.is_some();

        editor.spectrum = None;
        editor.spectrum_key = None;
        editor.spectrum_status = SpectrumStatus::Unavailable;
        editor.spectrum_message = None;
        editor.spectrum_requested_for = None;

        if had_data {
            editor.touch();
        }
    }
}
