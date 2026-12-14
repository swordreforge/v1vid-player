# Windows wallpaper mode

Status: **implemented, with a DirectComposition path for hardware adapters and
an opaque-child fallback that paints the wallpaper for software adapters**.
Linux keeps the `wlr-layer-shell` surface; Windows parents the same iced window
behind the desktop icons through Explorer's undocumented wallpaper layer.
Expect this page to grow as real 24H2 machines are tested.

## Why there is no API

Windows exposes `IDesktopWallpaper` only for the static image. A live,
interactive surface has to live inside Explorer's desktop window tree:

- `Progman` is the "Program Manager" top-level window;
- `SHELLDLL_DefView` owns the icon list (`SysListView32`);
- the wallpaper is painted behind them.

Sending the undocumented message `0x052C` to `Progman` asks Explorer to split
the desktop into an icon host and a wallpaper host. `crates/v1vid-ui/src/
wallpaper.rs` then re-parents the iced window into that host.

## Two layouts

Windows 10 and Windows 11 up to 23H2:

```text
Progman
  ├ SHELLDLL_DefView      (icons)
  └ WorkerW               (icon host)
WorkerW                    (wallpaper host, next in Z-order)
```

The window is parented to the second `WorkerW`, or to the first one when
Explorer did not create a second.

Windows 11 24H2 and later:

```text
Progman
  ├ SHELLDLL_DefView      (icons stay here)
  ├ WorkerW               (child wallpaper host, when present)
  └ WorkerW               (static wallpaper)
```

24H2 changed two things that matter:

1. a direct child of `Progman` only composites when it has `WS_EX_LAYERED`;
2. `Progman` is created with `WS_EX_NOREDIRECTIONBITMAP`, so an OpenGL
   swapchain renders but DWM never picks it up (a known black-screen failure).

The code therefore tries the **child WorkerW** first and only falls back to
`Progman + WS_EX_LAYERED` when no child WorkerW exists. This matters for wgpu:
DXGI flip-model swapchains and layered windows do not mix, so the WorkerW path
is the one that should work on 24H2; the layered fallback is best-effort. wgpu
stays on DX12.

## Attach sequence

1. `FindWindowW("Progman")`, send `0x052C`, find `SHELLDLL_DefView`;
2. choose the host and insert position from the layout above;
3. clear `WS_POPUP`, set `WS_CHILD`, add `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
   (and `WS_EX_LAYERED` only for the Progman fallback);
4. `SetParent`, then `SetWindowPos` to the primary monitor rectangle in the
   host's client coordinates; `SWP_SHOWWINDOW | SWP_FRAMECHANGED`;
5. log the host class, start the watcher and the input hook.

The generated `SetParent` wrapper reports an error when the previous parent was
NULL, even though the call succeeded, so the code verifies with `GetParent`
instead of trusting the result.

## Transparency and the `iced_wgpu` patch

A normal DX12 HWND swapchain only advertises `CompositeAlphaMode::Opaque`, so
`transparent: true` (winit's DWM blur-behind) cannot make an iced window
per-pixel transparent. That is why `frost = off` used to show the theme colour
instead of the live desktop wallpaper.

wgpu 27 has a second DX12 presentation path, `Dx12SwapchainKind::DxgiFromVisual`,
which builds the swapchain from a DirectComposition visual and advertises
`PostMultiplied`/`PreMultiplied`; iced_wgpu already prefers `PostMultiplied`
when the surface offers it. The only missing piece was that iced_wgpu created
its instance with `InstanceDescriptor::default()` (the HWND path) and never read
`WGPU_DX12_PRESENTATION_SYSTEM`.

`vendor/iced_wgpu` is an MIT copy of iced_wgpu 0.14.0 with one behavioural
change (see `vendor/iced_wgpu/PATCH.md`):

```rust
backend_options: wgpu::BackendOptions::from_env_or_default(),
```

`v1vid-ui` sets, before iced creates the instance:

```text
WGPU_DX12_PRESENTATION_SYSTEM=Visual
WGPU_BACKEND=dx12
```

so the whole UI — the normal window and the wallpaper host — can have an alpha
channel. The default theme background is already translucent
(`palette::WINDOW_OPACITY = 0.72`; a theme file can set `palette.window_opacity`);
with frost off it now shows whatever is actually behind the window, including a
live Wallpaper Engine or video wallpaper, without reading or snapshotting it.

Fallbacks and limits:

- An explicit `WGPU_DX12_PRESENTATION_SYSTEM=Hwnd` or `WGPU_BACKEND=vulkan`
  overrides the defaults and returns to the old opaque behaviour.
- DirectComposition itself is available on virtual/RDP adapters, but
  `CreateSwapChainForComposition` returns `DXGI_ERROR_INVALID_CALL` on a
  software DX12 adapter (the Microsoft Basic Render Driver that hangs off
  VirtIO/RDP). wgpu then panics in `Surface::configure`.
- `run_ui` therefore enumerates the DX12 adapters before iced starts. If none
  is hardware (`DeviceType::Cpu` only), it selects the HWND presentation path
  instead of `Visual` and records the fallback for the UI.
- The DComp path is not supported by RenderDoc (tooling only).
- The wallpaper window is a child of `WorkerW`; DComp on a child HWND needs
  hardware testing. The ordinary window path is the one to check first.

## Software-adapter fallback

An opaque child window cannot show the parent `WorkerW`'s wallpaper through
itself, and the composition swap chain that would make it per-pixel
transparent is unavailable on the Basic Render Driver. In that case the UI
paints the wallpaper itself, behind every page:

1. `%LOCALAPPDATA%\rs-shell\wallpaper.bmp` — the current desktop shell caches
   its wallpaper here;
2. `%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper` — the Windows
   wallpaper;
3. the file returned by `SPI_GETDESKWALLPAPER`.

The image is decoded once and written to `~/.cache/v1vid/wallpaper.png`; the
cache is regenerated when the source is newer. The window stays a child of
`WorkerW`, so icons, `Win+D` and normal windows behave the same. The result is
visually identical to letting the desktop show through, but it is a static
copy: a live Wallpaper Engine or animated wallpaper is not reflected. Hardware
adapters keep the DirectComposition path and show the real live wallpaper.

## Input

A window below the icon view receives no mouse messages. The hook thread
installs `WH_MOUSE_LL` and:

- forwards `WM_MOUSEMOVE` while the foreground window is the desktop, so hover
  and the toolbar reveal work;
- forwards and swallows button events only inside the top strip
  (`safe_inset + 96` logical px), leaving clicks on icons alone;
- forwards and swallows the wheel in the same strip;
- keeps forwarding a drag after the button went down, even outside the strip;
- stops forwarding while the UI thread holds capture (winit would get the real
  messages anyway, and forwarding would double them).

Keyboard input is not forwarded: a wallpaper window cannot take focus without
also stealing it from the desktop. The toolbar buttons and volume work with the
mouse; text fields do not.

## Lifecycle and limits

- The first `Tick` asks iced for `window::raw_id` and attaches. The window is
  created hidden and borderless so the attach does not flash a 1100x720 window.
- A watcher polls once a second, keeps the client size current, and re-attaches
  if the parent changed.
- Explorer recreating its windows destroys the child window with the host, so
  the UI process exits. The supervisor then clears `ui`, and the wallpaper does
  not automatically come back. Reopening it from settings or the tray starts a
  new host. Recreating the iced window inside the same process is future work.
- Only the primary monitor is covered. Per-monitor hosts, virtual-desktop
  switching and HDR are untested.
- If the attach fails, the UI asks the daemon for a normal window and shows the
  borderless one until the restart lands; it never leaves an invisible window.
- `v1vid-ui.exe` has no console, so the attach result is written to
  `%LOCALAPPDATA%\v1vid\wallpaper.log` (`~/.cache/v1vid/wallpaper.log` on Linux;
  the file only exists on Windows). It records the chosen host class and the
  layered fallback flag.
- This is an unsupported API. Security suites that also touch the desktop layer
  (360 Desktop Assistant is a known one) can break the WorkerW hierarchy.
- The input hook is global. It only acts while the desktop is foreground, but
  it is still a hook; antivirus products may notice it.

## Test checklist

1. Windows 10 or 11 ≤23H2: settings → 显示模式 → 壁纸层; icons stay on top,
   desktop wallpaper is replaced, tooltip/toolbar interactions work.
2. Windows 11 24H2/25H2: same, and check the log line for the host class
   (`WorkerW` preferred, `Progman` layered fallback) plus no black screen.
3. Click an icon over the wall: it must still open. Click the top toolbar: it
   must reach the app.
4. `Win+D`, virtual desktop switch, display unplug/re-plug: note what survives.
5. Explorer restart (`taskkill /f /im explorer.exe` then start it): the
   wallpaper is expected to disappear; confirm switching back works.
6. Switch back to 窗口 in settings and confirm a normal decorated window.
