use super::*;
use crate::stage::scene::{ImageElement, TextElement, TokensElement};
use crate::stage::spring::{Ease, Property};

#[test]
fn a_dead_exit_is_flagged_in_the_details() {
    let element = SceneElement::Text(TextElement {
        exit: Motion::Tween {
            ms: 240,
            ease: Ease::default(),
            to: Property::default(),
        },
        ..TextElement::default()
    });

    let lines = detail_lines(&element, None);

    assert!(
        lines
            .iter()
            .any(|(line, warning)| *warning && line.contains("未绘制")),
        "{lines:?}"
    );
}

#[test]
fn a_tokens_element_shows_style_and_motion() {
    let element = SceneElement::Tokens(TokensElement::default());

    let lines = detail_lines(&element, None);

    assert!(
        lines.iter().any(|(line, _)| line.contains("间距")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|(line, _)| line.contains("抬升")),
        "{lines:?}"
    );
}

#[test]
fn an_image_has_no_motion_line() {
    let element = SceneElement::Image(ImageElement {
        source: "x.png".into(),
        ..ImageElement::default()
    });

    let lines = detail_lines(&element, None);

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].0.contains("不透明度"), "{lines:?}");
}

#[test]
fn numbers_are_shown_without_float_noise() {
    assert_eq!(format_number(120.0), "120");
    assert_eq!(format_number(-30.0), "-30");
    assert_eq!(format_number(0.18), "0.18");
}

#[test]
fn a_token_index_past_the_current_line_is_flagged() {
    let element = SceneElement::Text(TextElement {
        bind: TextBind::Token { index: 3 },
        ..TextElement::default()
    });

    let lines = detail_lines(&element, Some(2));

    assert!(
        lines
            .iter()
            .any(|(line, warning)| *warning && line.contains("当前行只有 2 个 token")),
        "{lines:?}"
    );
    assert!(
        detail_lines(&element, Some(5))
            .iter()
            .all(|(_, warning)| !*warning),
        "a valid index is not a warning"
    );
}

#[test]
fn a_layer_role_follows_its_content() {
    assert_eq!(layer_role(&[]), "空");
    assert_eq!(
        layer_role(&[SceneElement::Tokens(TokensElement::default())]),
        "歌词"
    );
    assert_eq!(
        layer_role(&[SceneElement::Image(ImageElement {
            source: "x.png".into(),
            ..ImageElement::default()
        })]),
        "元素"
    );
}

/// The editor is a centred window, not the 320 px card pinned to the right
/// edge it used to be. The pane's own fill matches the theme background, so
/// the test measures its accent border, which is the only edge that shows.
#[test]
fn the_scene_editor_is_a_centred_pane() {
    let app = App::default();
    let theme = app.theme();
    let element: Element<'_, Message> = container(app.stage_editor_panel())
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .padding(16)
        .into();

    let mut ui = iced_test::simulator(element);
    let snapshot = ui.snapshot(&theme).unwrap();

    // `matches_image` names the file after the renderer, so read the
    // directory back instead of assuming the path.
    let dir = std::env::temp_dir().join(format!("v1vid-scene-pane-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("pane.png");
    assert!(snapshot.matches_image(&target).unwrap());
    let written = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "png"))
        .expect("iced_test writes the snapshot");
    let image = image::open(written).unwrap().to_rgba8();
    let _ = std::fs::remove_dir_all(&dir);

    // `iced_test` renders at scale 2, and the element carries no safe
    // inset, so one physical pixel row is outside the pane.
    let (width, height) = image.dimensions();
    let outside = *image.get_pixel(width / 2, 1);
    let row = height / 2;
    let differs = |x: u32| {
        let pixel = image.get_pixel(x, row);
        pixel
            .0
            .iter()
            .zip(outside.0.iter())
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>()
            > 8
    };

    let left = (0..width).find(|x| differs(*x)).expect("left border");
    let right = (0..width)
        .rev()
        .find(|x| differs(*x))
        .expect("right border");
    let pane = right - left;

    // `iced_test` renders a 1024x768 window, and the pane's maximum is
    // wider than the margins leave; the old 320 px card failed this.
    assert!(
        pane > width * 4 / 5,
        "the pane should fill the window up to its maximum, got {left}..{right} of {width}"
    );
    let centre_offset = (left + right) as i64 / 2 - width as i64 / 2;
    assert!(
        centre_offset.abs() < width as i64 / 10,
        "the pane should be centred, off by {centre_offset}px"
    );
}
