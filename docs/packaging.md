# Packaging and desktop entry

## Desktop entry

`packaging/v1vid.desktop` runs `v1vid open`: with a daemon already running it
asks it for the main window, otherwise it starts the daemon with the UI shown.

`scripts/package.sh` builds the install tree — binary, desktop file, icon,
AppStream metadata and the LETECIEL udev rule — and optionally the tarball the
release workflow publishes:

```bash
./scripts/package.sh target/release/v1vid /tmp/v1vid-x86_64.tar.gz
sudo cp -a dist/v1vid-*/usr/ /
```

Pushing a `v<version>` tag builds the four Linux tarballs and the static-CRT
Windows zip, then attaches them to a GitHub Release together with
`SHA256SUMS`. The tag must match the workspace version; a suffix such as
`-rc1` is also accepted for a prerelease. After downloading the assets, verify
them from the directory containing the files:

```bash
sha256sum -c SHA256SUMS
```

`packaging/aur/` holds the two AUR packages: `v1vid` builds from source with
the distribution's stable rust, `v1vid-bin` installs the release tarball.
`assets/icon/v1vid.svg` is the icon source (original geometry, accent taken
from `palette.rs`); `./scripts/icons.sh` rasterises the committed hicolor sizes
after editing it.

**Noctalia's launcher in this setup only launches system-installed entries/binaries.**
User-level install (`~/.local/share/applications` + `~/.local/bin`) may appear but
clicking it does nothing because Noctalia does not inherit that PATH. Use the
system-wide install (the binary copy needs root):

```bash
./scripts/package.sh target/release/v1vid
sudo cp -a dist/v1vid-*/usr/ /
sudo update-desktop-database /usr/share/applications 2>/dev/null || true
```

The release tarball carries `LICENSE`/`THIRD_PARTY_NOTICES.md` at its root; the
`v1vid-bin` AUR package moves both files into its license directory. The AAC
decoder's license requires this text to accompany binary distributions. See
[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md).

For launchers that do see user-level entries, install to `~/.local/bin` and
`~/.local/share` instead; ensure `~/.local/bin` is on `PATH`.

## v1vid-lite

The CPU-only companion binary is built separately with
`cargo build --release -p v1vid-lite`. It is not yet included in
`scripts/package.sh`, the AUR packages or the daemon supervisor; it can be
launched directly next to the installed `v1vid` binary (or with
`V1VID_DAEMON=/path/to/v1vid`).
