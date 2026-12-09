# v1vid patch: DirectComposition presentation

Source: `iced_wgpu` 0.14.0 from crates.io, MIT, <https://github.com/iced-rs/iced>.

The changes are in `src/window/compositor.rs`:

```rust
backends: wgpu::Backends::from_env().unwrap_or(settings.backends),
backend_options: wgpu::BackendOptions::from_env_or_default(),
```

The first makes the window path honour `WGPU_BACKEND` (upstream only reads it in
the headless instance), so `WGPU_BACKEND=dx12` really selects the DX12 backend.
The second selects wgpu's DirectComposition presentation system from
`WGPU_DX12_PRESENTATION_SYSTEM`. A Windows-only `eprintln!` also reports the
chosen format and alpha mode, because the GUI-subsystem launcher has no console.

so `WGPU_DX12_PRESENTATION_SYSTEM=Visual` can select wgpu's DirectComposition
visual path. That is the only DX12 presentation path whose surface advertises
`PreMultiplied`/`PostMultiplied`, which iced_wgpu already prefers; an ordinary
HWND surface is always `Opaque`.

`src/lib.rs` also raises `recursion_limit` to 256: path dependencies are linted
without cap-lints, and wgpu's generic types trip the default limit.

Remove this directory and the `[patch.crates-io]` entry once iced passes
`BackendOptions::from_env_or_default()` itself (or exposes the backend options
on its window settings).
