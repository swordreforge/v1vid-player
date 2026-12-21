# v1vid patch: honour iced_wgpu redraw actions

Source: `iced_exwlshell` 0.21.4 from crates.io, MIT,
<https://github.com/waycrate/exwlshelleventloop>.

The changes are in `src/window.rs`, in `run_action`'s `Action::Window` match:

```rust
WindowAction::RedrawAll => {
    ev.request_refresh_all(RefreshRequest::NextFrame);
}
WindowAction::RelayoutAll => {
    for (id, window) in window_manager.iter_mut() {
        if let Some(ui) = user_interfaces.ui_mut(&id) {
            ui.relayout(
                window.state.viewport().logical_size(),
                &mut window.renderer,
            );
        }
    }
    ev.request_refresh_all(RefreshRequest::NextFrame);
}
```

iced_wgpu's image worker calls `Shell::invalidate_layout` / `Shell::request_redraw`
when a texture upload finishes, and the default winit backend handles the
resulting `Action::Window(RelayoutAll | RedrawAll)` by relaying out and
requesting a redraw. iced_exwlshell forwarded those actions through
`IcedProxy` but fell into `_ => {}` here, so a completed image upload never
scheduled a Wayland frame refresh in layer-shell/wallpaper mode. The image then
stayed transparent until another event happened to refresh the layer. Handling
both actions makes the uploaded texture present on the next frame.

Remove this directory and the `[patch.crates-io]` entry when `iced_exwlshell`
handles `RedrawAll` / `RelayoutAll` itself.
