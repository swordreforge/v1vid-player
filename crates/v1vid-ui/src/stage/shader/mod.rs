//! Background shaders: Shadertoy-style GLSL compiled to WGSL at load time.
//!
//! iced's shader widget only draws on the wgpu backend; on the tiny-skia
//! fallback nothing is drawn, which is why the canvas backdrop stays behind
//! it. The shader cannot sample other layers, so it generates its own pixels.
//!
//! A Shadertoy file defines `mainImage(out vec4, in vec2)` and reads
//! `iTime`, `iResolution`, `iFrame`, `iMouse`, `iChannelResolution` and
//! `iChannel0..3`. We prepend those declarations and append the real `main`,
//! then let naga turn the result into WGSL. Naga cannot parse combined
//! `sampler2D` uniforms, so each channel is a macro over a separate texture
//! and sampler; that is transparent to the shader source.
//!
//! Multi-pass shaders follow Shadertoy's model: buffers A → B → C → D render
//! to offscreen textures first, then the image pass draws to the screen. A
//! pass reads an earlier buffer through a channel. Feedback (a pass sampling
//! itself) is rejected at load time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use iced::wgpu;
use iced::widget::shader::{self, Pipeline, Primitive};
use iced::{Rectangle, Size};

mod compile;
mod headers;
mod render;
mod runtime;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
use compile::*;
use headers::*;
use render::*;
use runtime::*;

pub use compile::{
    compile, compile_common, compile_common_depths, compile_with_common,
    compile_with_common_depths, compile_with_depths, is_unsupported_declaration,
};
pub use render::{BackgroundPipeline, BackgroundPrimitive};
pub use runtime::{
    BackgroundShader, BufferPass, ChannelKey, ChannelSpec, Channels, Globals, MAX_VOLUME_SLICES,
    MIN_IMAGE_SCALE, empty_channels, load,
};
