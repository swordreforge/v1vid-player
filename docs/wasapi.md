# WASAPI backend

Design for the Windows audio path. Status: **P3e code done, not
hardware-tested**. The block processor is in `output/process.rs`; endpoint
enumeration, properties and format negotiation are in
`platform/windows/audio.rs` plus the pure `platform/format.rs`;
`player/output/windows.rs` opens a shared client at 48 kHz f32 for `fixed48`,
probes exclusive formats at the track rate for `follow`, uses the source bit
depth for `bitperfect`, and packs DSD into 24-bit DoP when `DsdMode::Dop` is
selected. Volume in bit-perfect and DoP modes goes through
`platform/windows/volume.rs` (`IAudioEndpointVolume`). A notification-driven
monitor in `player/hotplug/windows.rs` applies the shared claim policy, and
the render thread re-acquires the default endpoint when it changes. Every
exclusive rejection falls back to shared/PCM with a visible note.

The goal is to keep the existing player state machine and DSP chain and replace
only the three platform pieces: opening a stream, filling its buffer, and
watching the device. Queueing, gapless mixing, the ring, EQ, loudness
compensation, crossfeed and ReplayGain stay where they are.

## Object graph

WASAPI is a COM interface chain, not an audio graph:

```text
IMMDeviceEnumerator
  |- EnumAudioEndpoints(eRender) -> IMMDevice
  |    |- OpenPropertyStore -> IPropertyStore
  |    |- Activate -> IAudioEndpointVolume
  |- GetDefaultAudioEndpoint(eRender, eMultimedia) -> IMMDevice
  |- RegisterEndpointNotificationCallback -> IMMNotificationClient

IMMDevice -> Activate(IID_IAudioClient) -> IAudioClient
  |- GetMixFormat / IsFormatSupported
  |- Initialize(share_mode, flags, format, buffer, period)
  |- SetEventHandle(event)
  |- GetService(IID_IAudioRenderClient)
  |- Start / Stop / Reset

IAudioRenderClient
  |- GetBuffer(frames) -> *mut u8
  |- ReleaseBuffer(frames, flags)
```

The backend needs four capabilities:

1. enumerate render endpoints, read the default, report changes;
2. open a stream from a `StreamSpec`;
3. run one render thread that fills `IAudioRenderClient` from the ring;
4. report device loss so the existing policy pauses playback and shows a
   notice.

## Mode mapping

| v1vid mode | WASAPI |
|---|---|
| `fixed48` | shared mode, `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM` + `SRC_DEFAULT_QUALITY`, 48 kHz f32 input |
| `follow` | exclusive mode at the track rate, f32 first and integer fallbacks; shared 48 kHz fallback with a status note if every candidate is rejected |
| `bitperfect` | exclusive mode at the track rate with the source-width integer container; no software volume/EQ/loudness/crossfeed/ReplayGain; volume goes to `IAudioEndpointVolume` |
| DSD | `DsdMode::Dop` opt-in: DoP over exclusive PCM, 176.4 or 352.8 kHz, 24-bit; `auto`/`native` use the FIR PCM path. WASAPI has no raw DSD endpoint |

Shared mode must not assume the mix format. `GetMixFormat` can return 44.1 kHz
or 16-bit; `fixed48` asks the engine to convert from our 48 kHz f32 stream
instead of resampling in two places.

Exclusive mode constructs a `WAVEFORMATEXTENSIBLE`:

- `wFormatTag = WAVE_FORMAT_EXTENSIBLE`;
- `SubFormat = KSDATAFORMAT_SUBTYPE_PCM`;
- stereo `dwChannelMask = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT`;
- 16/24/32-bit according to the source.

24-bit has two common layouts: packed 3-byte frames, and 24 valid bits in a
32-bit container (`wValidBitsPerSample = 24`). Some drivers accept only one;
the opening code must try both before falling back. The valid bits are
left-aligned in the container, so a 24-in-32 sample keeps its low byte clear.

`follow` starts at f32 because the DSP chain already produces f32: that is the
only conversion-free choice. If the endpoint refuses float, the candidates
fall back to 24-in-32, packed 24, 32-bit and 16-bit PCM, quantised by
`format.rs::write_stereo_frame`. The first format that both
`IsFormatSupported(EXCLUSIVE)` and `Initialize` accept wins. The integer
fallback rounds to nearest without dither; it is a compatibility path, not a
bit-perfect one.

`bitperfect` uses `exclusive_candidates(rate, source_bits)` instead, so a
16-bit source asks for a 16-bit container, a 24-bit source for 24-in-32 (then
packed 24), and a wider source for 32-bit PCM. `decode::Reader::output_bits()`
supplies the width; FLAC/WavPack/APE report their declared depth, Symphonia
codecs use `bits_per_sample`, and DSD's FIR-to-PCM path reports 24. The ring
is still f32, but 16- and 24-bit integer values are exactly representable in
f32, so the round trip back to the same container does not change a sample.
Sources wider than 24 bits have already been rounded by the f32 decoder
before the writer sees them.

## Thread and data flow

```text
decoder thread -- rtrb ring --> WASAPI render thread
                                   |- WaitForSingleObject(event)
                                   |- GetCurrentPadding
                                   |- GetBuffer(available)
                                   |- process block (EQ, loudness, ...)
                                   |- ReleaseBuffer

UI / engine -- AudioControl atomics --> render thread
```

The render thread owns every COM interface it creates. It calls
`CoInitializeEx(COINIT_MULTITHREADED)` first (tolerating
`RPC_E_CHANGED_MODE`), enters MMCSS with `AvSetMmThreadCharacteristicsW`
(`"Pro Audio"`), and reverts on exit. `IAudioClient`, `IAudioRenderClient` and
`IMMDevice` are not sent to another thread.

Startup:

1. create an auto-reset event and pass it to `SetEventHandle`;
2. fill one buffer before `Start` so the first wait does not underrun;
3. `Start`, then loop on the event.

Each iteration:

1. `GetCurrentPadding` -> writable frames = buffer size - padding;
2. take that many frames from the ring;
3. if the ring is short, fill silence and remember the underrun;
4. `ReleaseBuffer` with `AUDCLNT_BUFFERFLAGS_SILENT` when the block is silent;
5. observe `flush_epoch` / `flush_ack`: a seek drops the stale ring content,
   exactly like the PipeWire callback;
6. on device loss or `AUDCLNT_E_DEVICE_INVALIDATED`, close the client,
   re-acquire the default endpoint and retry every 200 ms; the monitor pauses
   playback with a notice and never resumes it automatically.

## Module layout

```text
crates/v1vid-core/src/player/
  output.rs              dispatcher: linux / windows / stub
  output/linux.rs        PipeWire (existing)
  output/windows.rs      WASAPI run_audio
  output/stub.rs         other platforms
  output/process.rs      backend-neutral block processing
  hotplug.rs             platform monitor dispatcher
  hotplug/watch.rs       shared OutputWatch/claim_step policy
  hotplug/linux.rs       PipeWire registry/metadata monitor
  hotplug/windows.rs     IMMNotificationClient monitor
crates/v1vid-core/src/platform/
  format.rs              pure PcmFormat selection, shared/exclusive/DoP, DoP packer
  windows/audio.rs       COM setup, endpoint enumeration, PKEY mapping, WAVEFORMATEX
  windows/notify.rs      IMMNotificationClient -> monitor wakeup
  windows/policy.rs      optional IPolicyConfig SetDefaultEndpoint
  windows/volume.rs      IAudioEndpointVolume
```

Use the `windows` crate directly. `cpal` hides exclusive mode and its format
conversion; the `wasapi` wrapper has its own callback model that does not fit
the existing ring and `AudioControl` state. The raw interfaces are the smaller
abstraction here.

## Prerequisite: extract the block processor

`output/linux.rs` currently mixes the PipeWire callback with the DSP chain.
Copying that into a Windows backend would duplicate EQ, loudness, crossfeed,
the limiter and the level meter, and the two copies would drift.

Before WASAPI, move the per-block work into `output/process.rs`:

```rust
pub(super) struct Processor {
    eq: EqProcessor,
    eq_control: Arc<EqControl>,
    equal_loudness: EqualLoudness,
    crossfeed: Crossfeed,
    // volume, soft_limit, level, rate tracking
}

impl Processor {
    fn process(&mut self, block: &mut [f32], rate: u32, control: &AudioControl);
}
```

Both backends then do the same thing: take interleaved f32, call `process`,
write the result. The Linux tests are the regression net for this move.

## COM and threading rules

- One COM apartment per thread that touches WASAPI. The render thread is MTA.
- Do not share `IAudioClient` across threads, even if a wrapper claims `Send`.
- Device enumeration can run on its own MTA thread; send only plain
  `DeviceInfo` values back through a channel.
- Releasing the last interface must happen on the thread that created it, or
  after a deliberate marshal. Keep ownership on the render thread.
- MMCSS is per-thread. `AvRevertMmThreadCharacteristics` runs on every exit
  path, including errors.

## Format negotiation

Shared mode:

- `GetMixFormat` returns memory owned by the caller; free it with
  `CoTaskMemFree`.
- For `fixed48`, initialize with a 48 kHz f32 `WAVEFORMATEXTENSIBLE` and
  `AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`.
- Buffer duration is a few mix periods; the 3-second ring stays the decoder
  buffer, not the WASAPI buffer.

Exclusive mode:

- `IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, format)` first;
- `GetDevicePeriod` gives the default and minimum periods; use the default
  period for the initial buffer and let the event drive the loop;
- on `AUDCLNT_E_UNSUPPORTED_FORMAT` or
  `AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED`, fall back to shared `fixed48` and
  surface the reason in the player state.

The `WAVEFORMATEXTENSIBLE` must stay alive and be passed whole. Its
`WAVEFORMATEX.cbSize` is 22, so `Initialize` and `IsFormatSupported` read
`Samples`, `dwChannelMask` and `SubFormat` from the bytes after the 18-byte
base. Copying the `Format` field into a local `WAVEFORMATEX` and passing that
makes every probe fail with `AUDCLNT_E_UNSUPPORTED_FORMAT` and shared
`Initialize` fail with `E_INVALIDARG`. `platform/windows/audio.rs` asserts the
18/40-byte layout at compile time; callers pass `&wave.Format`.

A rate change is not gapless: `Stop`, drop the initialized client, activate a
fresh `IAudioClient` from the same `IMMDevice`, `Initialize` with the new
format, refill one buffer, then `Start`. WASAPI rejects a second `Initialize`
on the same client (`AUDCLNT_E_ALREADY_INITIALIZED`), so the client must be
re-created rather than reused. This matches the existing PipeWire rate-change
behaviour.

If the exclusive candidates are all rejected, the backend opens shared 48 kHz
again, writes `requested_rate = 48 kHz` so the decoder resamples to what the
stream actually runs at, and exposes a short note in `output_notice`
("设备不支持独占 N Hz，已回退到共享 48 kHz"; `bitperfect` adds
"（非 bit-perfect）"). The note is a status line, not an output loss: playback
keeps running. The full per-format HRESULT list is logged at `warn`.

## Device identity and policy

Windows' stable key is the endpoint ID returned by `IMMDevice::GetId`; node
names are not unique and friendly names change with the UI language.

Map into the existing `OutputPreference`:

| Field | Windows source |
|---|---|
| `node_name` | endpoint ID |
| `description` | `PKEY_Device_FriendlyName` |
| `card_name` | `PKEY_DeviceInterface_FriendlyName` |

`player/hotplug/windows.rs` runs one MTA monitor thread. It registers an
`IMMNotificationClient` (`platform/windows/notify.rs`) and also ticks once a
second as a safety net. The callback only wakes the thread through a
capacity-one channel; endpoint and default queries stay on the monitor thread.
The monitor feeds the same `OutputWatch`/`claim_step` state machine as Linux
(`player/hotplug/watch.rs`), so startup, appearance, broken-default and
override handling cannot drift between the platforms.

Setting the system default has no public API. `platform/windows/policy.rs`
declares the undocumented `IPolicyConfig` vtable and calls
`SetDefaultEndpoint` with the multimedia role for the `CPolicyConfigClient`
class. The interface is probed once at startup: if it cannot be created, the
monitor logs the fact, stops claiming, and follows the system default. The
`output.sinks`/`output.select`/`output.preferred` engine methods use WASAPI
enumeration and the same claim path, so the device page and `ctl output` work
on Windows too.

When the default changes, or the preferred output is claimed, the monitor bumps
`output_epoch`. The render thread sees it, re-acquires
`GetDefaultAudioEndpoint(eRender, eMultimedia)`, and rebuilds the client. A
client error such as `AUDCLNT_E_DEVICE_INVALIDATED` enters a re-acquire/retry
loop instead of killing the audio thread, so a re-plugged DAC can resume.
Device loss still pauses playback through `PlayerState.output_notice`;
recovery rewrites it to the "press play" hint and never resumes on its own.

## Volume

Two different controls:

- `ISimpleAudioVolume`: this process' session, meaningful in shared mode;
- `IAudioEndpointVolume`: the device, system-wide.

Mapping:

- `fixed48` / `follow`: keep the software volume in the DSP, as on PipeWire;
- `bitperfect`: bypass the DSP volume and write `IAudioEndpointVolume`; the
  main slider moves the endpoint level;
- the native-DSD hardware-volume slider writes the endpoint volume as well.

`platform/windows/volume.rs` implements the player's `HardwareVolume` on top of
`IAudioEndpointVolume`. `GetMasterVolumeLevelScalar` /
`SetMasterVolumeLevelScalar` map directly to the player's 0..1 volume, and
mute follows the level: zero mutes, anything else unmutes. The type stores
only the endpoint id and opens COM inside the caller's MTA on every read and
write, keeping the apartment guard alive until the interface has been
released. That is deliberate: `IMMDevice` is not documented as safe to move
between apartments, and the control thread reads the level while IPC handlers
write it. Re-opening is cheap at the status poll's cadence and falls back to
the current default endpoint if the stored id disappeared.

The endpoint volume is global, not per application. In exclusive mode whether
the driver applies it in hardware is device-dependent; the UI must not promise
otherwise. The main slider is labelled as hardware volume while `bitperfect`
is active so it is clear which control is moving.

If every exclusive integer format is rejected, `bitperfect` falls back to
shared 48 kHz with the DSP still bypassed and the endpoint volume still in
charge, and the note says explicitly that the stream is not bit-perfect.
`PlayerState.bitperfect` follows the stream, not the request: it is true only
after an exclusive open (or active DoP) and stays false after the fallback,
while `output_notice` explains why. `dsp_bypassed()` remains true, because the
volume slider still drives the endpoint and EQ is still off.

## DSD and DoP

WASAPI exposes no raw DSD endpoint. DSD is delivered with DoP:

- exclusive mode, 24-bit PCM, 176.4 or 352.8 kHz;
- every 16 DSD bits become one 24-bit sample, with the top byte alternating
  `0x05` / `0xFA`;
- the DAC unwraps the markers.

`DsdMode::Dop` is the explicit opt-in (`ctl dsd dop`, or 设置 → 音质 →
DSD 输出 → DoP; the player toolbar's DSD button cycles the same state). `Auto`
keeps the FIR-to-PCM path so a DAC without DoP support is never fed markers by
accident; `Native` is a Linux/PipeWire concept and also uses PCM here.

The implementation splits into a pure packer and a thin reader:

- `platform/format.rs::DopPacker` turns one `DSD_U32_BE` block (four bytes per
  channel in turn, MSB-first) into 24-bit words and keeps the marker phase
  across blocks. It emits f32 words scaled by 2^-23, so the existing f32 ring
  and `write_stereo_frame` reproduce the 24-bit word byte-for-byte.
- `decode/dop.rs` (Windows only) wraps `DsdRawSource` and exposes the normal
  `Reader` API at the DoP rate. DSF (`0x96` silence / bit reversal) and DSDIFF
  (including DST) therefore share the same path as native passthrough.
- The Windows output opens `I24In32` first, then `I24Packed`, at 176.4 kHz for
  DSD64 and 352.8 kHz for DSD128. The stream is marked `dop_active`; the
  processor bypasses volume, EQ, crossfeed, loudness and ReplayGain, and the
  player routes volume to `IAudioEndpointVolume` instead.

Two constraints remain:

1. Windows cannot detect DoP support; `IsFormatSupported` only proves the
   sample rate and format. A DAC that accepts the format but does not decode
   DoP outputs noise. The backend therefore shows a persistent note while DoP
   is active: "DoP 已启用：DAC 需支持 DoP，否则可能输出噪声".
2. A rejected rate or format falls back to the FIR-to-PCM reader with a visible
   note. This includes DSD256 and higher, because DoP 1.0 tops out at 352.8 kHz. CUE spans
   of DSD files also stay on PCM: the raw reader always starts at the first
   block and cannot honour a span.

PCM and DoP words must never share one ring. The decoder flushes the ring at a
PCM→DoP or DoP→PCM track boundary, which makes that boundary a cut; same-rate
DoP→DoP keeps the ring and is gapless apart from the new file's packer starting
its marker phase at `0x05` again. DoP also changes the client format without
necessarily changing the rate, so the decoder bumps `format_epoch` and waits
for the render thread's `format_ack` before queueing the first DoP word.

A device change in the middle of a DoP track is the one hotplug case that is
not seamless: if the new endpoint rejects the DoP format, the decoder is still
producing DoP words, so playback has to be stopped and restarted. The PCM,
follow and bit-perfect paths recover through the render thread's reopen loop.

## Errors and recovery

| HRESULT | Handling |
|---|---|
| `AUDCLNT_E_DEVICE_INVALIDATED` | close the client, re-acquire the default endpoint and retry; the monitor pauses playback with a notice |
| `AUDCLNT_E_BUFFER_ERROR` | rebuild the client |
| `AUDCLNT_E_BUFFER_SIZE_ERROR` | clamp to `GetBufferSize` and rebuild |
| `AUDCLNT_E_UNSUPPORTED_FORMAT` | exclusive -> shared fallback |
| `AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED` | shared fallback, keep the notice |
| `AUDCLNT_E_DEVICE_IN_USE` | shared fallback, keep the notice |
| `AUDCLNT_S_BUFFER_EMPTY` | normal underrun path |

Recovery never resumes playback automatically; it sets a "press play" notice,
matching the PipeWire behaviour.

## Testing

GitHub's `windows-latest` has no audio endpoint, so WASAPI integration tests
cannot run in hosted CI.

- CI: `cargo check --workspace --all-targets` for MSVC, plus pure unit tests
  for format selection, DoP marker phase and 24-bit round trip, property
  mapping, `write_stereo_frame` byte layout, the decoder's reported source
  width and the shared claim state machine;
- `NullBackend`: exercises the processor, ring, flush and level logic without
  a device;
- real hardware: a Windows machine with a DAC, checking shared, exclusive,
  bitperfect, DoP and hotplug;
- device tests are `#[ignore]`d and run locally.

Bit-exactness itself cannot be proven from software on the same machine:
WASAPI loopback is shared-mode and captures the post-mixer stream, and a VM
with a paravirtual endpoint either rejects exclusive mode or resamples in the
host after the guest. The honest end-to-end test is hardware: play a known file
and compare the DAC's S/PDIF or I2S output sample-for-sample. The ring is f32,
so 16- and 24-bit inputs and DoP words round-trip exactly; a 32-bit integer
source loses its low byte before the writer and is therefore not bit-exact.

## Implementation order

| Step | Work | Exit criterion |
|---|---|---|
| **P2a** | extract `output/process.rs`; Linux uses it | **done**: Linux tests unchanged, processor unit tests added |
| **P2b** | `platform/windows/audio.rs`: enumeration, properties, format selection | **done**: endpoint IDs/names mapped, format candidates and DoP rates unit-tested on Linux, Windows `cargo check` green |
| **P3a** | shared `fixed48`, event-driven render loop | **code done**: shared client, event loop, ring prefill; `follow`/`bitperfect` rejected; hardware check still pending |
| **P3b** | exclusive `follow`, format probe and fallback | **code done**: exclusive candidates, client re-creation on rate change, shared fallback with a status note; hardware check still pending |
| **P3c** | `bitperfect` + `IAudioEndpointVolume` | **code done**: exclusive source-width integer stream, DSP bypass already shared, endpoint volume via `HardwareVolume`, non-bit-perfect shared fallback; hardware check still pending |
| **P3d** | DoP | **code done**: `DsdMode::Dop`, pure marker packer, Windows raw-DSD reader, 24-bit exclusive stream, DSP/volume bypass, PCM fallback and warning; hardware check still pending |
| **P3e** | `IMMNotificationClient`, optional `IPolicyConfig` claim | **code done**: MTA monitor, shared claim policy, optional `IPolicyConfig` probe/fallback, epoch-driven client re-acquisition and retry loop; hardware check still pending |

## Open questions

- Which common drivers accept packed 24-bit versus 32-bit containers; test on
  at least one USB DAC and one motherboard codec.
- Whether `IAudioEndpointVolume` is applied by the driver in exclusive mode on
  the target DACs.
- Whether `IPolicyConfig` still works on Windows 11 24H2 and later; keep the
  claim path optional.
- Shared-mode APOs: `fixed48` goes through the Windows audio engine, so it is
  not bit-perfect by definition. The UI must keep that distinction clear.
