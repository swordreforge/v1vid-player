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
