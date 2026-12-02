//! Lyrics stage: scene runtime, layout and rendering.
//!
//! This module is a leaf. It knows about `v1vid_core` lyrics and iced types,
//! not about `App`, so the main window and the `lyrics` process can both host
//! it. See `docs/lyrics-stage.md`.

pub mod scene;
pub mod spring;
pub mod timeline;
