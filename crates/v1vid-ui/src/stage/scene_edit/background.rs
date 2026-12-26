//! Background kind and parameter edits.

use std::path::Path;

use super::*;
use crate::stage::scene::{Background, Scene};

/// The background variants the panel can switch between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackgroundKind {
    Frost,
    Cover,
    Color,
    Shader,
}

impl BackgroundKind {
    pub const ALL: [Self; 4] = [Self::Frost, Self::Cover, Self::Color, Self::Shader];

    pub fn of(background: &Background) -> Self {
        match background {
            Background::Frost { .. } => Self::Frost,
            Background::Cover { .. } => Self::Cover,
            Background::Color { .. } => Self::Color,
            Background::Shader { .. } => Self::Shader,
        }
    }
}

impl std::fmt::Display for BackgroundKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Frost => "模糊封面",
            Self::Cover => "封面",
            Self::Color => "纯色",
            Self::Shader => "着色器",
        })
    }
}

/// Switches the background variant. Frost and cover keep the current dim;
/// cover also keeps its zoom when it was already a cover. Shader needs a
/// source path, creates it from the image template when it is missing, and
/// starts with no channels, buffers or Common.
pub fn set_background_kind(
    scene_path: &Path,
    kind: BackgroundKind,
    source: Option<&str>,
) -> Result<(), String> {
    edit_scene(scene_path, |scene| {
        if BackgroundKind::of(&scene.background) == kind {
            return Ok(());
        }
        let dim = match &scene.background {
            Background::Frost { dim } | Background::Cover { dim, .. } => *dim,
            _ => Background::default().dim(),
        };
        let zoom = match &scene.background {
            Background::Cover { zoom, .. } => *zoom,
            _ => 1.0,
        };
        scene.background = match kind {
            BackgroundKind::Frost => Background::Frost { dim },
            BackgroundKind::Cover => Background::Cover { dim, zoom },
            BackgroundKind::Color => Background::Color {
                rgba: [0.0, 0.0, 0.0, 1.0],
            },
            BackgroundKind::Shader => {
                let source = source.unwrap_or_default().trim();
                if source.is_empty() {
                    return Err("着色器背景需要一个文件路径".into());
                }
                // The scene must never point at a file that is not there: the
                // stage would fail to load and the editor could not open it.
                ensure_shader_file(&Scene::resolve_path(Path::new(source)), IMAGE_TEMPLATE)?;
                Background::Shader {
                    source: source.to_owned(),
                    channels: Vec::new(),
                    buffers: Default::default(),
                    common: None,
                }
            }
        };
        Ok(())
    })
}

/// Sets the dim of a frost or cover background.
pub fn set_background_dim(scene_path: &Path, dim: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Frost { dim: value } | Background::Cover { dim: value, .. } => {
            *value = dim;
            Ok(())
        }
        _ => Err("当前背景没有压暗参数".into()),
    })
}

/// Sets both cover parameters. One write keeps dim and zoom from landing in
/// two separate scene rewrites.
pub fn set_background_cover(scene_path: &Path, dim: f32, zoom: f32) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Cover {
            dim: value,
            zoom: scale,
        } => {
            *value = dim;
            *scale = zoom;
            Ok(())
        }
        _ => Err("当前背景不是封面".into()),
    })
}

/// Sets the fill of a colour background.
pub fn set_background_color(scene_path: &Path, rgba: [f32; 4]) -> Result<(), String> {
    edit_scene(scene_path, |scene| match &mut scene.background {
        Background::Color { rgba: value } => {
            *value = rgba;
            Ok(())
        }
        _ => Err("当前背景不是纯色".into()),
    })
}
