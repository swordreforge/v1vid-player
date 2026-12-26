use super::*;
use crate::app::App;

#[test]
fn selecting_the_library_tab_leaves_an_open_album() {
    let mut app = App {
        wall_album: Some("album-key".into()),
        ..App::default()
    };

    let _ = update(&mut app, Message::SelectView(View::Library));

    assert!(app.wall_album.is_none());
}

#[test]
fn wall_scroll_press_and_navigation_dismiss_the_album_info() {
    let info = || {
        Some(crate::app::WallInfo {
            key: "album-key".into(),
            anchor: [10.0, 20.0],
        })
    };

    let mut app = App {
        wall_info: info(),
        ..App::default()
    };
    let _ = update(&mut app, Message::WallWheel(0.0, 1.0));
    assert!(app.wall_info.is_none());

    app.wall_info = info();
    let _ = update(&mut app, Message::WallPress);
    assert!(app.wall_info.is_none());

    app.wall_info = info();
    let _ = update(&mut app, Message::SelectView(View::Player));
    assert!(app.wall_info.is_none());
}
