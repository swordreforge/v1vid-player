# v1vid patch: DirectComposition presentation

Source: `iced_wgpu` 0.14.0 from crates.io, MIT, <https://github.com/iced-rs/iced>.

The only change is in `src/window/compositor.rs`: the `wgpu::InstanceDescriptor`
now sets

```rust
backend_options: wgpu::BackendOptions::from_env_or_default(),
```

so `WGPU_DX12_PRESENTATION_SYSTEM=Visual` can select wgpu's DirectComposition
visual path. That is the only DX12 presentation path whose surface advertises
`PreMultiplied`/`PostMultiplied`, which iced_wgpu already prefers; an ordinary
HWND surface is always `Opaque`.

`src/lib.rs` also raises `recursion_limit` to 256: path dependencies are linted
without cap-lints, and wgpu's generic types trip the default limit.

Remove this directory and the `[patch.crates-io]` entry once iced passes
`BackendOptions::from_env_or_default()` itself (or exposes the backend options
on its window settings).
