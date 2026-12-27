# CLI examples

```bash
v1vid ctl status
v1vid ctl dac            # read-only LETECIEL USB DAC status
v1vid ctl dac set filter 4   # stop playback first; filter 0..4
v1vid ctl dac balance 0 5    # left/right attenuation, 0..200
v1vid ctl output              # list output sinks (★ = preferred)
v1vid ctl output set <sink>   # switch system default and remember as preferred
v1vid ctl output preferred    # show the preferred sink and whether it is plugged in
v1vid ctl output preferred off
v1vid ctl list
v1vid ctl scan
v1vid ctl roots                  # list scan roots
v1vid ctl roots add /music/extra # save and scan immediately
v1vid ctl roots remove /music/extra
v1vid ctl play /path/to/song.flac
v1vid ctl queue 0 /path/a.flac /path/b.flac
v1vid ctl pause
v1vid ctl resume
v1vid ctl stop
v1vid ctl next
v1vid ctl prev
v1vid ctl seek 42000
v1vid ctl loop all       # off = stop after current; all = loop queue; one = repeat current
v1vid ctl crossfade 3000
v1vid ctl dsd auto        # auto / pcm / native / dop (dop: Windows)
v1vid ctl quality follow  # fixed48 / follow / bitperfect (no arg: show)
v1vid ctl eq on           # on / off
v1vid ctl eq get          # current preset + saved presets
v1vid ctl eq import /path/to/ParametricEQ.txt
v1vid ctl eq band 1 low_shelf 120 3.5 0.7
v1vid ctl eq dyn 1 -30 3 5 120 8 cut   # band, threshold, ratio, attack, release, range, cut/boost
v1vid ctl eq preset save my-room
v1vid ctl eq preset list   # load <name> / delete <name>
v1vid ctl eq preset bind my-eq my-room  # bind an EQ preset to a spatial preset
v1vid ctl spatial on      # on / off / get / set <file>
v1vid ctl spatial ir /path/to/room.wav  # load/apply an FIR room-correction IR
v1vid ctl spatial preset save my-room   # list / load <name> / delete <name>
v1vid ctl loudness on      # on / off / amount <0..1>
v1vid ctl crossfeed off|weak|strong
v1vid ctl replaygain track # off / track / album
v1vid ctl replaygain target -18
v1vid ctl analyze          # background EBU R128 scan
v1vid ctl analyze status   # progress/status
v1vid ctl analyze force    # re-analyze everything
v1vid ctl vocal            # vocal/instrumental snapshot (revision + entries)
v1vid ctl vocal analyze    # user-initiated classification; waits for progress
v1vid ctl vocal analyze force  # re-run model rows (manual rows are kept)
v1vid ctl vocal status     # progress/counters
v1vid ctl vocal cancel     # stop before the next track
v1vid ctl vocal set /path/to/song.flac vocal       # vocal / instrumental / unknown
v1vid ctl organize plan          # album-directory dry-run plan (whole Album dirs by default)
v1vid ctl organize plan file     # legacy per-file plan (人声/纯音乐/未判定)
v1vid ctl organize apply         # confirm latest album plan token and wait for the move
v1vid ctl organize apply file    # apply legacy per-file plan (or pass an explicit token)
v1vid ctl organize status        # move/rollback progress and last/rollback journals
v1vid ctl organize rollback      # restore the most recent applied move (stop playback first)
v1vid ctl volume 0.6
v1vid ctl hwvolume 0.6   # native DSD hardware volume (persisted in config.json)
v1vid ctl lyric
v1vid ctl ui on
v1vid ctl lyrics on
v1vid ctl lyrics background   # overlay (default) or background layer
v1vid ctl quit
```

## Library slimming and album references

```bash
v1vid ctl slim analyze [--no-fingerprint] [--quality lossless|bitrate]
v1vid ctl slim status | result | cancel
v1vid ctl slim plan --remove <audio> --keeper <audio> [--preserve-album-entry] [...]
v1vid ctl slim apply <token> --confirm
v1vid ctl slim rollback [<journal-id>]
v1vid ctl slim quarantine [list | plan (--all|--id <id>...) | purge <token> --confirm]

v1vid ctl refs list                  # DB album-reference projection (active/invalid + reason)
v1vid ctl refs verify                # read-only manifest/disk/identity/DB diagnostic (non-zero on problems)
v1vid ctl refs remove <path|id> --confirm  # explicit: remove manifest entry + virtual row only

v1vid ctl organize archive [<id>] --confirm  # retire old applied organize rollback history
v1vid ctl metadata archive [<id>] --confirm  # retire old applied metadata rollback history
```

`refs remove` accepts a virtual path or 32-hex reference id (also `--path`/`--id`), requires
stopped playback and no running scan/analysis/vocal/organize/metadata/slim job, and never deletes
audio files. Removing the last declaration deletes only the hidden `.v1vid-album-refs.bin`;
corrupt or externally modified manifests are refused rather than overwritten. See the
troubleshooting table in `docs/library-slim-album-references-impl-plan.md` §12 for invalid
reason codes (`keeper_missing`, `keeper_changed`, `keeper_ambiguous`, `keeper_outside_root`,
`virtual_collision`, `reference_chain`, `manifest_unwritable`) and recovery steps.

`organize archive`/`metadata archive` require explicit `--confirm` (after stopping playback? no
playback requirement; no background job running) and move settled `applied` journal JSON files to
`data_dir/organize/archive/` or `data_dir/metadata/archive/`. Archived history can no longer be
rolled back, but no audio/tag/DB state changes happen and slim's cross-journal blocker stops
blocking those paths. Pending (`applying`/`rolling_back`) or corrupt journals are refused. The
UI exposes the same two-click `归档旧日志（放弃回滚）` button on the 按分类整理 and 元数据补全 cards.
