//! Non-Linux hardware volume stub. Linux uses the ALSA mixer.

use crate::error::Result;

#[derive(Clone, Debug)]
pub struct HardwareVolume;

impl HardwareVolume {
    pub fn open(_card: u32) -> Option<Self> {
        None
    }

    pub fn open_default() -> Option<Self> {
        None
    }

    pub fn for_output(_output: &crate::sink::DefaultOutput) -> Option<Self> {
        None
    }

    pub fn key(&self) -> &str {
        ""
    }

    pub fn read(&self) -> Option<f32> {
        None
    }

    pub fn set(&self, _volume: f32) -> Result<()> {
        Ok(())
    }
}
