//! Spatial page actions: load, enable, preview/commit, undo/redo, per-channel
//! EQ edits, crossfeed/matrix controls and asynchronous FIR import.

mod bands;
mod dispatch;
mod ir;
mod lifecycle;
mod presets;

const GAIN_NOTCH: f32 = 0.5;
const Q_NOTCH: f32 = 1.1;
const KEY_OCTAVES: f32 = 1.0 / 12.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 10.0;
