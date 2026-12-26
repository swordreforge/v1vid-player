//! Resolution of scene channel declarations against the current cover and buffers.

use std::path::Path;

use crate::app::types::StageChannelsCache;
use crate::stage::scene::{
    Background, ChannelBuiltin, ChannelFilter, ChannelWrap, Scene, ShaderBuffers,
};
use crate::stage::shader::{ChannelKey, ChannelSpec, Channels, empty_channels};

/// Resolves declared channels against the current cover. With no channels
/// declared, channel 0 stays the album cover, which is what scenes written
/// before the channel system expect.
fn resolve_channels(
    declared: &[crate::stage::scene::ShaderChannel],
    cover: Option<&Path>,
    buffers: &ShaderBuffers,
) -> Channels {
    let mut channels = empty_channels();

    if declared.is_empty() {
        if let Some(path) = cover {
            channels[0] = ChannelSpec::file(path.to_path_buf());
        }
        return channels;
    }

    for (index, channel) in declared.iter().take(4).enumerate() {
        let spec = if let Some(source) = &channel.source {
            ChannelSpec::file(Scene::resolve_path(Path::new(source)))
        } else {
            match channel.builtin {
                Some(ChannelBuiltin::Noise) => ChannelSpec {
                    key: ChannelKey::Noise,
                    ..ChannelSpec::none()
                },
                Some(ChannelBuiltin::Cover) => cover
                    .map(|path| ChannelSpec::file(path.to_path_buf()))
                    .unwrap_or_else(ChannelSpec::none),
                Some(ChannelBuiltin::BufferA) => ChannelSpec::buffer(0),
                Some(ChannelBuiltin::BufferB) => ChannelSpec::buffer(1),
                Some(ChannelBuiltin::BufferC) => ChannelSpec::buffer(2),
                Some(ChannelBuiltin::BufferD) => ChannelSpec::buffer(3),
                None => ChannelSpec::none(),
            }
        };

        // A channel sampling a buffer takes the buffer's slice count: that
        // is what the target actually holds.
        let depth = crate::stage::scene::buffer_slot(channel.builtin)
            .and_then(|slot| buffers.iter()[slot])
            .map_or_else(
                || crate::stage::scene::channel_depth(channel),
                |buffer| {
                    buffer
                        .depth()
                        .clamp(1, crate::stage::shader::MAX_VOLUME_SLICES)
                },
            );
        channels[index] = spec
            .with_sampling(
                matches!(channel.wrap, ChannelWrap::Repeat),
                matches!(channel.filter, ChannelFilter::Linear),
            )
            .with_depth(depth);
    }

    channels
}

pub(super) fn resolve_stage_channels(
    scene: &Scene,
    revision: u64,
    cover: Option<&Path>,
) -> StageChannelsCache {
    let mut cache = StageChannelsCache {
        revision,
        cover: cover.map(Path::to_path_buf),
        image: empty_channels(),
        buffers: [None, None, None, None],
    };
    if let Background::Shader {
        channels, buffers, ..
    } = &scene.background
    {
        cache.image = resolve_channels(channels, cover, buffers);
        for (slot, buffer) in buffers.iter().iter().enumerate() {
            if let Some(buffer) = buffer {
                cache.buffers[slot] = Some(resolve_channels(buffer.channels(), cover, buffers));
            }
        }
    }
    cache
}

pub(crate) fn resolve_stage_channels_for_view(
    scene: &Scene,
    revision: u64,
    cover: Option<&Path>,
) -> StageChannelsCache {
    resolve_stage_channels(scene, revision, cover)
}
