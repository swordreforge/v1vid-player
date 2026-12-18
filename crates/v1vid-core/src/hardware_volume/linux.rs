use alsa::mixer::{Mixer, SelemChannelId, SelemId};

use crate::error::{Error, Result};

#[derive(Clone, Debug)]
pub struct HardwareVolume {
    card: u32,
    control: String,
}

impl HardwareVolume {
    pub fn open(card: u32) -> Option<Self> {
        crate::alsa_log::install();
        let mixer = Mixer::new(&format!("hw:{card}"), false).ok()?;

        for control in ["PCM", "Master", "Speaker", "Headphone"] {
            let Some(selem) = mixer.find_selem(&SelemId::new(control, 0)) else {
                continue;
            };

            if selem.has_playback_volume() {
                return Some(Self {
                    card,
                    control: control.to_string(),
                });
            }
        }

        None
    }

    /// The ALSA mixer of the current default sink's card.
    pub fn open_default() -> Option<Self> {
        crate::sink::default_sink_alsa_card().and_then(Self::open)
    }

    /// ALSA card this mixer belongs to, so the player can notice when the
    /// output moved to another card.
    pub fn card(&self) -> u32 {
        self.card
    }

    pub fn read(&self) -> Option<f32> {
        crate::alsa_log::install();
        let mixer = Mixer::new(&format!("hw:{}", self.card), false).ok()?;
        let selem = mixer.find_selem(&SelemId::new(&self.control, 0))?;
        let (min, max) = selem.get_playback_volume_range();

        if max <= min {
            return None;
        }

        if selem.has_playback_switch()
            && selem.get_playback_switch(SelemChannelId::FrontLeft).ok() == Some(0)
        {
            return Some(0.0);
        }

        let value = selem.get_playback_volume(SelemChannelId::FrontLeft).ok()?;
        Some(((value - min) as f32 / (max - min) as f32).clamp(0.0, 1.0))
    }

    pub fn set(&self, volume: f32) -> Result<()> {
        crate::alsa_log::install();
        let mixer = Mixer::new(&format!("hw:{}", self.card), false)
            .map_err(|error| Error::Audio(format!("hardware mixer: {error}")))?;
        let selem = mixer
            .find_selem(&SelemId::new(&self.control, 0))
            .ok_or_else(|| Error::Audio(format!("hardware mixer: no {} control", self.control)))?;
        let (min, max) = selem.get_playback_volume_range();

        if max <= min {
            return Err(Error::Audio("hardware mixer: invalid volume range".into()));
        }

        let volume = volume.clamp(0.0, 1.0);
        let value = min + ((max - min) as f32 * volume).round() as i64;
        selem
            .set_playback_volume_all(value)
            .map_err(|error| Error::Audio(format!("hardware mixer volume: {error}")))?;

        if selem.has_playback_switch() {
            let _ = selem.set_playback_switch_all(if volume > 0.0001 { 1 } else { 0 });
        }

        Ok(())
    }
}
