mod appearance;
mod audio_test;
mod clipboard;
mod device;
mod eq;
mod library;
mod metadata;
mod organize;
mod playback;
mod playlists;
mod references;
mod session;
mod settings;
mod slim;
mod spatial;
mod stage;
mod vocal;

pub(crate) use library::{LibraryPrepared, prepare_library};
pub(crate) use stage::resolve_stage_channels_for_view;
#[cfg(test)]
pub(crate) use vocal::derive_vocal;
pub(crate) use vocal::{VocalDerived, VocalPrepared};
