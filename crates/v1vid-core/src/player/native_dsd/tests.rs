use super::*;
use crate::decode::dsd::{DsdLayout, open_raw};
use crate::model::{LoopMode, PlaybackStatus};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::sync::Mutex;

/// 0.1 s of DSD64 per channel. Written here rather than taken from
/// `testdata/`, which is gitignored and absent on a fresh checkout.
fn write_dff(path: &Path) -> DsdLayout {
    let rate = 2_822_400u32;
    let channels = 2u16;
    let channel_bytes = 35_280usize;

    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    prop.extend_from_slice(b"FS  ");
    prop.extend_from_slice(&4u64.to_be_bytes());
    prop.extend_from_slice(&rate.to_be_bytes());
    prop.extend_from_slice(b"CHNL");
    prop.extend_from_slice(&10u64.to_be_bytes());
    prop.extend_from_slice(&channels.to_be_bytes());
    prop.extend_from_slice(b"SLFTSRGT");
    prop.extend_from_slice(b"CMPR");
    prop.extend_from_slice(&4u64.to_be_bytes());
    prop.extend_from_slice(b"DSD ");

    let data_len = (channel_bytes * usize::from(channels)) as u64;
    let mut form = Vec::new();
    form.extend_from_slice(b"FRM8");
    form.extend_from_slice(&0u64.to_be_bytes());
    form.extend_from_slice(b"DSD ");
    form.extend_from_slice(b"PROP");
    form.extend_from_slice(&(prop.len() as u64).to_be_bytes());
    form.extend_from_slice(&prop);
    form.extend_from_slice(b"DSD ");
    form.extend_from_slice(&data_len.to_be_bytes());
    // 0x69 is DSD silence, so a reader that decodes this hears nothing.
    form.resize(form.len() + data_len as usize, 0x69);

    let form_size = (form.len() - 12) as u64;
    form[4..12].copy_from_slice(&form_size.to_be_bytes());
    std::fs::write(path, form).unwrap();

    DsdLayout {
        channels: usize::from(channels),
        sample_rate: rate,
    }
}

fn state(name: &str, rx: Receiver<PlayerCommand>) -> NativeDsdState {
    let dir = std::env::temp_dir().join(format!("v1vid-native-dsd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample.dff");
    let layout = write_dff(&path);
    let (_block_tx, block_rx) = unbounded::<Chunk>();
    let (seek_tx, _seek_rx) = unbounded::<u64>();

    NativeDsdState {
        blocks: Some(block_rx),
        seek: seek_tx,
        track: Arc::new(Track {
            path: path.display().to_string(),
            ..Track::default()
        }),
        channels: layout.channels,
        frame_rate: layout.sample_rate / 32,
        buffer: Vec::new(),
        buffer_offset: 0,
        frames_done: 0,
        paused: false,
        started: false,
        start_deadline: Instant::now() + START_DEADLINE,
        setup_ready: Arc::new(AtomicBool::new(false)),
        setup_error: Arc::new(Mutex::new(None)),
        result: None,
        error: None,
        rx,
        shared: Shared::for_test(),
    }
}

fn harness(name: &str) -> (NativeDsdState, Sender<PlayerCommand>) {
    let (tx, rx) = unbounded();
    (state(name, rx), tx)
}

/// Same state, plus the receiving end of the producer's seek channel, so a
/// test can check what the player asked it to do.
fn harness_with_seeks(name: &str) -> (NativeDsdState, Sender<PlayerCommand>, Receiver<u64>) {
    let (tx, rx) = unbounded();
    let (seek_tx, seek_rx) = unbounded::<u64>();
    let mut stream = state(name, rx);
    stream.seek = seek_tx;

    (stream, tx, seek_rx)
}

#[test]
fn the_producer_serves_blocks_and_seeks() {
    let dir = std::env::temp_dir().join(format!("v1vid-native-producer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample.dff");
    let layout = write_dff(&path);

    let stop = Arc::new(AtomicBool::new(false));
    let (blocks, seek, producer) = spawn_source(open_raw(&path).unwrap(), stop.clone());

    // The whole file arrives, then an explicit end-of-stream marker.
    let expected = 35_280 * layout.channels;
    let mut bytes = 0;
    loop {
        match blocks.recv_timeout(Duration::from_secs(2)) {
            Ok(Chunk::Data(block)) => bytes += block.len(),
            Ok(Chunk::Eof) => break,
            Ok(Chunk::Error(error)) => panic!("{error}"),
            Err(error) => panic!("producer stalled: {error}"),
        }
    }
    assert_eq!(bytes, expected, "every byte reaches the callback");

    // A seek is served by the same thread, from the new position.
    seek.send(50).unwrap();
    let mut after = 0;
    loop {
        match blocks.recv_timeout(Duration::from_secs(2)) {
            Ok(Chunk::Data(block)) => after += block.len(),
            Ok(Chunk::Eof) => break,
            Ok(Chunk::Error(error)) => panic!("{error}"),
            Err(error) => panic!("producer stalled after seek: {error}"),
        }
    }
    assert!(after < expected, "a seek drops what it passed ({after})");
    assert!(after > 0, "but still has audio after it");

    stop.store(true, Ordering::Release);
    let _ = producer.join();
}

#[test]
fn a_finished_or_failed_stream_quits_at_once() {
    let (mut done, _tx) = harness("done");
    done.result = Some(Flow::Stop);
    assert!(native_tick(&mut done), "a pending flow ends the loop");

    let (mut failed, _tx) = harness("failed");
    failed.error = Some("stream died".into());
    assert!(native_tick(&mut failed), "an error ends the loop");
}

#[test]
fn a_setup_failure_becomes_a_stream_error() {
    let (mut stream, _tx) = harness("setup-error");
    *stream.setup_error.lock().unwrap() = Some("link timeout".into());

    assert!(native_tick(&mut stream));
    assert_eq!(stream.error.as_deref(), Some("link timeout"));
}

#[test]
fn the_ceiling_gates_every_supported_rate() {
    // DSD512 is the case that made this necessary: PipeWire advertises up to
    // 3072000 (a range, not a capability), the DAC played noise, and the
    // default ceiling must keep it out of the passthrough path.
    assert!(exceeds_limit(22_579_200, 256), "DSD512 above DSD256");
    assert!(exceeds_limit(45_158_400, 512), "DSD1024 above DSD512");
    assert!(!exceeds_limit(22_579_200, 512), "DSD512 at its own ceiling");
    assert!(!exceeds_limit(11_289_600, 256), "DSD256 at its own ceiling");
    assert!(!exceeds_limit(2_822_400, 64), "DSD64 at its own ceiling");
    assert!(exceeds_limit(5_644_800, 64), "DSD128 above DSD64");
}

#[test]
fn a_link_that_never_starts_ends_the_attempt() {
    let (mut stream, _tx) = harness("start-deadline");
    stream.start_deadline = Instant::now() - Duration::from_millis(1);

    assert!(
        native_tick(&mut stream),
        "a link that never starts must not keep playback in native mode"
    );
    assert!(stream.error.is_some());
    assert!(!stream.started);
}

#[test]
fn the_stream_starts_only_once_the_ports_are_linked() {
    let (mut stream, _tx) = harness("start");

    native_tick(&mut stream);
    assert!(!stream.started, "setup has not reported ready yet");

    stream.setup_ready.store(true, Ordering::Release);
    assert!(
        !native_tick(&mut stream),
        "starting is not a reason to quit"
    );
    assert!(stream.started);

    let state = stream.shared.state.lock().unwrap();
    assert_eq!(state.status, PlaybackStatus::Playing);
    assert_eq!(
        state.track.as_ref().map(|track| track.path.clone()),
        Some(stream.track.path.clone())
    );
}

#[test]
fn stop_and_shutdown_end_the_tick() {
    let (mut stream, tx) = harness("stop");
    tx.send(PlayerCommand::Stop).unwrap();
    assert!(native_tick(&mut stream));
    assert!(matches!(stream.result, Some(Flow::Stop)));

    let (mut stream, tx) = harness("shutdown");
    tx.send(PlayerCommand::Shutdown).unwrap();
    assert!(native_tick(&mut stream));
    assert!(matches!(stream.result, Some(Flow::Shutdown)));
}

#[test]
fn a_seek_repositions_without_quitting() {
    let (mut stream, tx, seeks) = harness_with_seeks("seek");
    let frame_rate = stream.frame_rate;

    tx.send(PlayerCommand::Seek(50)).unwrap();
    assert!(!native_tick(&mut stream), "a seek keeps the stream alive");
    assert_eq!(
        seeks.try_recv(),
        Ok(50),
        "the seek must reach the producer thread"
    );

    assert_eq!(stream.frames_done, 50 * frame_rate as u64 / 1000);
    assert!(stream.buffer.is_empty());
    assert_eq!(stream.buffer_offset, 0);
    assert!(stream.error.is_none());
    assert_eq!(
        stream.shared.position.load(Ordering::Relaxed),
        50 * 48_000 / 1000
    );
}

#[test]
fn pause_and_resume_drive_the_shared_state() {
    let (mut stream, tx) = harness("pause");

    tx.send(PlayerCommand::Pause).unwrap();
    native_tick(&mut stream);
    assert!(stream.paused);
    assert!(stream.shared.paused.load(Ordering::Relaxed));

    tx.send(PlayerCommand::Resume).unwrap();
    native_tick(&mut stream);
    assert!(!stream.paused);
    assert!(!stream.shared.paused.load(Ordering::Relaxed));
}

#[test]
fn loop_and_volume_commands_reach_the_shared_state() {
    let (mut stream, tx) = harness("settings");

    tx.send(PlayerCommand::SetLoop(LoopMode::All)).unwrap();
    tx.send(PlayerCommand::SetVolume(0.25)).unwrap();
    assert!(!native_tick(&mut stream));

    assert_eq!(
        stream.shared.loop_mode.load(Ordering::Relaxed),
        LoopMode::All.as_u8()
    );
    assert_eq!(
        stream.shared.volume.load(Ordering::Relaxed),
        0.25f32.to_bits()
    );
}
