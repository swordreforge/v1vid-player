use super::*;
use std::time::Duration;

/// A stale entry is what tells `apply_stage_scene` to drop the undo
/// history: a file that no longer holds the entry's `after` cannot be
/// restored from it.
#[test]
fn an_entry_matches_only_while_its_files_still_hold_the_new_text() {
    let directory = std::env::temp_dir().join(format!("v1vid-match-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("scene.json");
    std::fs::write(&path, "after").unwrap();

    let entry = StageUndo {
        scene: path.clone(),
        edits: vec![StageFileEdit {
            path: path.clone(),
            before: Some("before".into()),
            after: Some("after".into()),
        }],
    };
    assert!(stage_entry_matches(&entry));

    std::fs::write(&path, "elsewhere").unwrap();
    assert!(
        !stage_entry_matches(&entry),
        "an outside edit makes it stale"
    );

    std::fs::remove_file(&path).unwrap();
    assert!(!stage_entry_matches(&entry), "a missing file is stale too");

    std::fs::remove_dir_all(&directory).unwrap();
}

/// Only a missing file is "no text". Any other read error has to surface,
/// or the panel would treat an unreadable scene as an empty one and write
/// over it.
#[test]
fn only_a_missing_file_reads_as_absent() {
    let directory = std::env::temp_dir().join(format!("v1vid-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();

    assert_eq!(read_optional(&directory.join("nope")).unwrap(), None);
    assert!(
        read_optional(&directory).is_err(),
        "a directory is not a missing file"
    );

    std::fs::remove_dir_all(&directory).unwrap();
}

/// The verification runs before anything is written, so a creation whose
/// file was already removed is refused rather than silently skipped: the
/// file was changed underneath, which is exactly what the check is for.
#[test]
fn undoing_a_creation_whose_file_is_gone_is_refused() {
    let directory = std::env::temp_dir().join(format!("v1vid-gone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let scene = directory.join("scene.json");
    std::fs::write(&scene, "scene").unwrap();
    let created = directory.join("gone.glsl");

    let entry = StageUndo {
        scene,
        edits: vec![StageFileEdit {
            path: created.clone(),
            before: None,
            after: Some("text".into()),
        }],
    };

    assert!(!created.exists());
    assert!(
        restore_stage_undo(&entry).is_err(),
        "the file changed underneath, so the undo is refused"
    );

    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn undo_refuses_when_the_file_changed_after_the_edit() {
    let directory = std::env::temp_dir().join(format!("v1vid-undo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("scene.json");
    std::fs::write(&path, "after").unwrap();

    let entry = StageUndo {
        scene: path.clone(),
        edits: vec![StageFileEdit {
            path: path.clone(),
            before: Some("before".into()),
            after: Some("after".into()),
        }],
    };
    restore_stage_undo(&entry).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
    restore_stage_redo(&entry).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");

    std::fs::write(&path, "external").unwrap();
    assert!(restore_stage_undo(&entry).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    std::fs::remove_dir_all(&directory).unwrap();
}

fn temp_scene(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let directory = std::env::temp_dir().join(format!("v1vid-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let scene = directory.join("scene.json");
    let text = serde_json::to_string_pretty(&Scene::default()).unwrap();
    std::fs::write(&scene, text).unwrap();
    (directory, scene)
}

/// The switch itself creates the image pass. It has to ride in the same
/// entry as the scene edit, or undo restores the background and leaves an
/// orphan `image.glsl` behind.
#[test]
fn undoing_a_switch_to_shader_removes_the_template_it_created() {
    let (directory, scene) = temp_scene("undo-switch");
    // An absolute source keeps `resolve_path` on the temporary file while
    // storing the same string; the relative form is the production case.
    let image = directory.join("shaders").join("demo").join("image.glsl");
    let source = image.display().to_string();

    let edits = switch_to_shader(&scene, &source, &image).unwrap();
    assert!(image.exists(), "the template is written");
    assert_eq!(edits.len(), 1);
    assert!(edits[0].before.is_none(), "the file was not there before");
    assert!(
        edits[0]
            .after
            .as_deref()
            .is_some_and(|text| text.contains("mainImage"))
    );

    let mut app = App::default();
    app.remember_stage_files(&scene, edits);
    assert_eq!(app.stage_undo.len(), 1);

    let entry = app.stage_undo[0].clone();
    restore_stage_undo(&entry).unwrap();
    assert!(!image.exists(), "undo removes the template again");
    restore_stage_redo(&entry).unwrap();
    assert!(image.exists(), "redo puts it back");

    std::fs::remove_dir_all(&directory).unwrap();
}

/// Switching when the file is already there changes only the scene, so the
/// file must not become part of the entry (undo would delete the work).
#[test]
fn switching_to_shader_keeps_an_existing_file_out_of_the_undo_entry() {
    let (directory, scene) = temp_scene("undo-switch-existing");
    let image = directory.join("shaders").join("demo").join("image.glsl");
    std::fs::create_dir_all(image.parent().unwrap()).unwrap();
    std::fs::write(&image, "// mine\n").unwrap();
    let source = image.display().to_string();

    let edits = switch_to_shader(&scene, &source, &image).unwrap();
    assert_eq!(std::fs::read_to_string(&image).unwrap(), "// mine\n");

    let mut app = App::default();
    app.remember_stage_files(&scene, edits);
    assert!(
        app.stage_undo.is_empty(),
        "an unchanged file is not an undo target"
    );

    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn undo_deletes_a_created_shader_and_redo_recreates_it() {
    let directory = std::env::temp_dir().join(format!("v1vid-undo-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let scene = directory.join("scene.json");
    let shader = directory.join("a.glsl");
    std::fs::write(&scene, "scene").unwrap();
    std::fs::write(&shader, "new").unwrap();

    let entry = StageUndo {
        scene,
        edits: vec![StageFileEdit {
            path: shader.clone(),
            before: None,
            after: Some("new".into()),
        }],
    };
    restore_stage_undo(&entry).unwrap();
    assert!(!shader.exists());
    restore_stage_redo(&entry).unwrap();
    assert_eq!(std::fs::read_to_string(&shader).unwrap(), "new");
    std::fs::remove_dir_all(&directory).unwrap();
}

fn auto_scale_app(scale: f32, ceiling: f32) -> App {
    App {
        auto_scale: true,
        shader_scale: scale,
        stage_auto_scale: scale,
        stage_scale_ceiling: ceiling,
        ..App::default()
    }
}

/// Feed `frames` frames `step` apart, starting at `origin`, and return the
/// last instant fed.
fn feed(
    app: &mut App,
    origin: std::time::Instant,
    step: Duration,
    frames: u32,
) -> std::time::Instant {
    let mut now = origin;
    for _ in 0..frames {
        now += step;
        app.adapt_stage_scale(now);
    }
    now
}

#[test]
fn the_loudness_follower_attacks_fast_and_releases_slowly() {
    // From silence the orb reaches ~55% in one sample, and falls ~12% per
    // sample, so a hit is visible immediately but does not flicker.
    assert!((follow_loudness(0.0, 1.0) - 0.55).abs() < 1e-6);
    assert!((follow_loudness(1.0, 0.0) - 0.88).abs() < 1e-6);
    assert!((follow_loudness(0.4, 0.4) - 0.4).abs() < 1e-6);
}

#[test]
fn the_loudness_follower_is_silent_when_not_playing() {
    let mut app = App {
        loudness: 0.5,
        ..App::default()
    };
    app.player.status = PlaybackStatus::Paused;

    app.stage_level_from(Some(0.5));

    assert_eq!(app.loudness, 0.0, "paused means quiet, not a slow decay");
}

/// With no daemon the sample is `None`, so a playing app decays to silence.
#[test]
fn a_missing_level_sample_decays_toward_silence() {
    let mut app = App {
        loudness: 1.0,
        ..App::default()
    };
    app.player.status = PlaybackStatus::Playing;

    app.stage_level_from(None);

    assert!((app.loudness - 0.88).abs() < 1e-6, "got {}", app.loudness);
}

#[test]
fn a_sampled_level_is_followed() {
    let mut app = App {
        loudness: 0.0,
        ..App::default()
    };
    app.player.status = PlaybackStatus::Playing;

    app.stage_level_from(Some(2.0));

    // Clamped to 1.0, then the attack step from silence.
    assert!((app.loudness - 0.55).abs() < 1e-6, "got {}", app.loudness);
}

#[test]
fn auto_scale_off_follows_the_chosen_scale() {
    let mut app = auto_scale_app(0.75, 1.0);
    app.auto_scale = false;
    app.stage_auto_scale = 0.25;
    app.stage_frame_ema = 40.0;

    app.adapt_stage_scale(std::time::Instant::now());

    assert_eq!(app.stage_auto_scale, 0.75, "the chosen scale wins");
    assert_eq!(app.stage_frame_ema, 0.0, "the average is cleared");
    assert!(app.stage_last_frame.is_none(), "the next frame starts over");
}

#[test]
fn auto_scale_lowers_the_buffer_while_frames_run_long() {
    let mut app = auto_scale_app(1.0, 1.0);
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);

    // 40 ms frames for two seconds: well over the 22 ms budget and past the
    // 1.2 s window a step needs.
    feed(&mut app, start, Duration::from_millis(40), 50);

    assert!(
        app.stage_auto_scale < 1.0,
        "slow frames should lower the buffer, got {}",
        app.stage_auto_scale
    );
    assert!(
        app.stage_auto_scale >= crate::app::prefs::MIN_SHADER_SCALE,
        "it never drops below the floor"
    );
}

#[test]
fn auto_scale_raises_the_buffer_but_not_past_the_chosen_scale() {
    let mut app = auto_scale_app(1.0, 1.0);
    app.stage_auto_scale = 0.5;
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);

    // 5 ms frames for six seconds: fast enough to climb, and long enough
    // for more than one raise.
    feed(&mut app, start, Duration::from_millis(5), 1_200);

    assert!(
        app.stage_auto_scale > 0.5,
        "fast frames should raise the buffer, got {}",
        app.stage_auto_scale
    );
    assert!(
        app.stage_auto_scale <= app.shader_scale,
        "never above what the user chose"
    );
}

#[test]
fn the_frame_average_weights_the_latest_sample_by_a_tenth() {
    let mut app = auto_scale_app(1.0, 1.0);
    let start = std::time::Instant::now();

    app.adapt_stage_scale(start);
    app.adapt_stage_scale(start + Duration::from_millis(100));
    assert!(
        (app.stage_frame_ema - 100.0).abs() < 0.001,
        "first sample is the average"
    );

    app.adapt_stage_scale(start + Duration::from_millis(120));
    assert!(
        (app.stage_frame_ema - 92.0).abs() < 0.001,
        "100 * 0.9 + 20 * 0.1, got {}",
        app.stage_frame_ema
    );
}

#[test]
fn a_step_waits_for_the_one_point_two_second_window() {
    let mut app = auto_scale_app(1.0, 1.0);
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);
    // The second frame opens the window; 40 ms frames are over budget.
    app.adapt_stage_scale(start + Duration::from_millis(40));

    // Exactly 1.2 s later: the step is due on this very frame, not the next.
    feed(
        &mut app,
        start + Duration::from_millis(40),
        Duration::from_millis(40),
        30,
    );

    assert!(
        app.stage_auto_scale < 1.0,
        "a step is due at exactly 1.2 s, got {}",
        app.stage_auto_scale
    );
}

#[test]
fn a_frame_exactly_on_budget_does_not_step() {
    let mut app = auto_scale_app(1.0, 1.0);
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);

    // The budget is 22 ms: 22.0 is not "over".
    feed(&mut app, start, Duration::from_millis(22), 60);

    assert_eq!(app.stage_auto_scale, 1.0, "on budget is fine");
}

#[test]
fn a_raise_waits_five_seconds_and_multiplies_by_1_33() {
    let mut app = auto_scale_app(1.0, 1.0);
    app.stage_auto_scale = 0.5;
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);

    // One second of fast frames: not long enough to raise.
    let after_one_second = feed(&mut app, start, Duration::from_millis(5), 200);
    assert_eq!(app.stage_auto_scale, 0.5, "no raise inside five seconds");

    // Six more seconds: exactly one raise, by 33%.
    feed(&mut app, after_one_second, Duration::from_millis(5), 1_200);
    assert!(
        (app.stage_auto_scale - 0.665).abs() < 0.001,
        "0.5 * 1.33, got {}",
        app.stage_auto_scale
    );
}

#[test]
fn a_long_pause_clears_the_frame_average() {
    let mut app = auto_scale_app(1.0, 1.0);
    let start = std::time::Instant::now();
    app.adapt_stage_scale(start);
    app.adapt_stage_scale(start + Duration::from_millis(40));
    assert!(app.stage_frame_ema > 0.0);

    // A pause says nothing about the frame cost, so it is not an average.
    app.adapt_stage_scale(start + Duration::from_millis(40) + Duration::from_secs(2));
    assert_eq!(app.stage_frame_ema, 0.0);
    assert_eq!(app.stage_auto_scale, 1.0, "no step from a pause");
}

#[test]
fn auto_scale_drops_when_frames_run_long() {
    let mut app = App {
        auto_scale: true,
        shader_scale: 0.75,
        stage_auto_scale: 0.75,
        stage_scale_ceiling: 0.75,
        ..App::default()
    };

    let now = Instant::now();
    app.stage_last_frame = Some(now - Duration::from_millis(40));
    app.stage_scale_changed = Some(now - Duration::from_secs(2));
    app.adapt_stage_scale(now);

    assert!(app.stage_auto_scale < 0.75, "{}", app.stage_auto_scale);
}

#[test]
fn a_failed_raise_lowers_the_ceiling() {
    let mut app = App {
        auto_scale: true,
        shader_scale: 1.0,
        stage_auto_scale: 0.5,
        stage_scale_ceiling: 1.0,
        ..App::default()
    };

    let now = Instant::now();
    app.stage_last_raise = Some(now - Duration::from_secs(1));
    app.stage_last_frame = Some(now - Duration::from_millis(40));
    app.stage_scale_changed = Some(now - Duration::from_secs(2));
    app.adapt_stage_scale(now);

    assert_eq!(app.stage_scale_ceiling, app.stage_auto_scale);
    assert!(app.stage_auto_scale < 0.5);
}

#[test]
fn turning_auto_off_restores_the_chosen_scale() {
    let mut app = App {
        auto_scale: false,
        shader_scale: 0.75,
        stage_auto_scale: 0.25,
        ..App::default()
    };

    app.adapt_stage_scale(Instant::now());

    assert_eq!(app.stage_auto_scale, 0.75);
}
