# `FileInfo::audio_data_end()` overflows on a hostile header

## Summary

`audio_data_end()` in `src/file_header.rs` is an unchecked `u64` addition of a
header-declared length and the parsed offset:

```rust
/// Absolute end of the compressed frame payload within the parsed
/// buffer.
pub fn audio_data_end(&self) -> u64 {
    self.audio_data_offset as u64 + self.audio_data_len
}
```

`audio_data_len` comes straight from the new-era descriptor
(`desc.frame_data_len()`, i.e. the attacker-controlled
`ape_frame_data_bytes | high << 32`). Nothing bounds it against the buffer the
header was parsed from, so a 89-byte file can make this add overflow.

Found with a libFuzzer target over `FileInfo::parse` +
`ApeDecoder::decode_frame_pcm`.

## Impact

Two different behaviours depending on the build profile, both bad:

* **Debug / `overflow-checks = true`: panic.** `attempt to add with overflow`
  inside the dependency, so a malformed download kills the process. A parser
  should never panic on untrusted input — this is the case my fuzzer caught.
* **Release / `overflow-checks = false`: silent wraparound.** The sum wraps to
  a value *below* `audio_data_offset`, and `ApeDecoder::audio_region()` then
  rejects it with `Error::Truncated` because `start > end`. So it is
  memory-safe today, but it only fails by accident of the follow-up guard, and
  release and debug disagree on a hostile input.

Related, same root cause: several other header fields are used without
validation and produce nonsense instead of an error. In this input `sample_rate`
is `0` (so `total_blocks() * 1000 / sample_rate` needs a caller-side divide
guard), `channels` is `0`, and `bits_per_sample` is `6144`.

## Reproduction

Version: `oxideav-ape 0.0.5` (also present on `master`).

A minimal 89-byte file is attached below as a hex dump. It also lives in my
project corpus; happy to attach it as a binary if that is easier.

```
62 4d 41 43 20 96 0f 00 00 34 00 00 00 18 00 00
00 07 00 00 00 05 00 00 00 ff ff ff ff ff ff ff
ff 07 00 00 00 a5 25 a5 a5 a5 a5 a5 a5 a5 a5 a5
a5 a5 a5 a5 a5 a5 d0 07 00 00 00 41 43 20 1e 96
0f 00 00 38 00 00 00 18 00 00 00 00 00 00 1e 96
0f 00 00 38 04 00 00 18 00 41
```

Decoded fields (note the 1-byte junk prefix before `MAC `, which
`FileInfo::find_magic` skips as designed):

| field | value |
|---|---|
| `junk_bytes` | 1 |
| `version` | 3990 (new era) |
| `descriptor_bytes` | 52 |
| `header_bytes` | 24 |
| `seek_table_bytes` | 7 |
| `header_data_bytes` | 5 |
| `ape_frame_data_bytes` | `0xFFFFFFFF` |
| `ape_frame_data_bytes_high` | `0xFFFFFFFF` |
| `audio_data_len` | `0xFFFFFFFF_FFFFFFFF` (`u64::MAX`) |
| `total_frames` | 14336 |
| `channels` | 0 |
| `sample_rate` | 0 |
| `bits_per_sample` | 6144 |
| `audio_data_offset` | 92 |

`92 + u64::MAX` overflows.

```rust
// Debug build: panics inside the dependency.
let bytes = include_bytes!("crash.ape");
let info = FileInfo::parse(bytes).unwrap();
let decoder = ApeDecoder::from_parsed(bytes, info).unwrap();
decoder.decode_frame_pcm(0).unwrap();
```

```
thread 'main' panicked at ~/.cargo/registry/src/.../oxideav-ape-0.0.5/src/file_header.rs:451:9:
attempt to add with overflow
   4: oxideav_ape::file_header::FileInfo::audio_data_end
   5: <oxideav_ape::decoder::ApeDecoder>::audio_region
   6: <oxideav_ape::decoder::ApeDecoder>::frame_residuals
   7: <oxideav_ape::decoder::ApeDecoder>::decode_frame_pcm
```

## Suggested fix

Smallest change, in `audio_data_end()`:

```rust
pub fn audio_data_end(&self) -> u64 {
    (self.audio_data_offset as u64).saturating_add(self.audio_data_len)
}
```

But `audio_region()` would then slice `data[92..u64::MAX]` and hit the
`end > self.data.len()` guard, so the error is `Truncated` rather than a
clear diagnosis. Two things I would suggest in addition:

1. **Bound `audio_data_len` against the buffer at parse time.**
   `FileInfo` already records `data_len`, and the new era has a
   `terminating_data_bytes` field, so the declared frame payload can be
   checked against what the buffer can actually hold:

   ```rust
   let declared_end = (audio_data_offset as u64)
       .checked_add(audio_data_len)
       .ok_or(Error::Malformed("frame data length overflows the offset"))?;
   if declared_end > data.len() as u64 {
       return Err(Error::Malformed("frame data length past the end of the buffer"));
   }
   ```

   `Error::Malformed` matches how the existing layout invariants are reported
   (descriptor < 52, header < 24, seek entry outside the payload).

2. **Validate the fields that are currently accepted as-is.** `sample_rate == 0`
   makes `total_blocks() * 1000 / sample_rate` a division the caller has to
   guard; `channels == 0` and `bits_per_sample == 0` (or absurd values like
   6144 here) cannot describe a real stream. The old era derives bits-per-sample
   from flags, but the new era stores it verbatim. Rejecting these at parse time
   would make `FileInfo` mean "this is a decodable stream" rather than "these
   are the bytes I read".

If you would rather keep `FileInfo` a pure layout reader and put these checks in
`ApeDecoder::from_parsed`, that works for me too — the important part is that
the failure is an `Err` in every build profile, and that `audio_data_end()`
cannot overflow.

## Note on `#[non_exhaustive]` (0.0.6, PR #7)

I checked whether upgrading covers this: it does not. The 0.0.6 changes are API
hygiene only (`#[non_exhaustive]`, `#[doc(hidden)]` internals, builder setters),
and `audio_data_end()` is unchanged on `master`. Also worth knowing downstream:
0.0.6 is not on crates.io yet — the release PR is still open.

## Workaround on my side

I validate the header before the first frame decode, so my reader refuses this
input at `open` with a clean error in both profiles. That is a workaround, not a
fix — the dependency still panics for any other caller that goes straight to
`ApeDecoder::new(...).decode_frame_pcm(0)`.

## How this was found

A libFuzzer target of my own, driving `FileInfo::parse` + `ApeDecoder` from the
public API of `oxideav-ape 0.0.5` as published on crates.io. Nothing beyond the
crate itself and the fuzzer was involved.

The crashing input is fuzzer output, not third-party media, but per
CONTRIBUTING I am not assuming it belongs in your tree — I can attach it to this
issue if you would like, or the 89-byte hex dump above is enough to reconstruct
it exactly.

Happy to open a PR with the parse-time check if that is useful. I would write the
test fixture synthetically (build the header field by field in the test, the way
`file_header.rs`'s existing `build_new_era` helper does) rather than commit a
binary.

