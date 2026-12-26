use super::*;

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

#[test]
fn parses_capture_options_and_seconds() {
    let options = parse_args(args(&[
        "--scene",
        "player",
        "--out",
        "frames",
        "--width",
        "1100",
        "--height",
        "720",
        "--fps",
        "24",
        "--seconds",
        "2",
        "--scale",
        "0.5",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(options.scene, CaptureScene::Player);
    assert_eq!(options.out, PathBuf::from("frames"));
    assert_eq!(options.width, 1100.0);
    assert_eq!(options.height, 720.0);
    assert_eq!(options.frames, 48);
    assert!((options.scale - 0.5).abs() < 1e-6);
}

#[test]
fn parses_capture_data_source_flags() {
    let default = parse_args(args(&["--scene", "wall"])).unwrap().unwrap();
    assert!(matches!(default.source, CaptureSource::Auto));
    let synthetic = parse_args(args(&["--scene", "wall", "--synthetic"]))
        .unwrap()
        .unwrap();
    assert!(matches!(synthetic.source, CaptureSource::Synthetic));
    let data_dir = std::env::temp_dir().join("v1vid");
    let data_arg = data_dir.to_string_lossy().into_owned();
    let data = parse_args(args(&["--scene", "wall", "--data-dir", &data_arg]))
        .unwrap()
        .unwrap();
    assert!(matches!(data.source, CaptureSource::DataDir(path) if path == data_dir));
}

#[test]
fn rejects_bad_capture_arguments() {
    let data_arg = std::env::temp_dir()
        .join("v1vid")
        .to_string_lossy()
        .into_owned();
    assert!(parse_args(args(&["--scene", "nope"])).is_err());
    assert!(parse_args(args(&["--frames", "0"])).is_err());
    assert!(parse_args(args(&["--frames", "2", "--seconds", "1"])).is_err());
    assert!(parse_args(args(&["--unknown"])).is_err());
    assert!(parse_args(args(&["--synthetic", "--data-dir", &data_arg])).is_err());
}
