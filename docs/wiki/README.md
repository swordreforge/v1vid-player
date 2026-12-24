# v1vid Wiki source

This directory contains the bilingual user wiki for v1vid, ready to copy into the GitHub Wiki repository.

## Pages

| English | 中文 |
| --- | --- |
| `Home.md` | `Home-zh.md` |
| `Quick-Start.md` | `Quick-Start-zh.md` |
| `Features.md` | `Features-zh.md` |
| `Usage.md` | `Usage-zh.md` |
| `Screenshots.md` | `Screenshots-zh.md` |
| `FAQ.md` | `FAQ-zh.md` |
| `Platform-Notes.md` | `Platform-Notes-zh.md` |

GitHub Wiki also uses `_Sidebar.md` and `_Footer.md`; both are included here.

## Screenshots

The real captures under `images/` are WebP files and are shown on the `Screenshots` page:

- `main-window.webp` — player page with synced lyrics
- `wallpaper.webp` — wallpaper mode cover wall
- `eq-spatial.webp` — equalizer page
- `stage.webp` — lyrics stage
- `lite.webp` — `v1vid-lite`

## Publish to GitHub Wiki

The GitHub Wiki git repository is created after the first page exists. If `git ls-remote https://github.com/swordreforge/v1vid-player.wiki.git` reports "Repository not found":

1. Open <https://github.com/swordreforge/v1vid-player/wiki>.
2. Click **Create the first page**, title it `Home`, save it.
3. Then sync this directory:

```bash
git clone https://github.com/swordreforge/v1vid-player.wiki.git /tmp/v1vid-wiki
cp docs/wiki/Home.md docs/wiki/Home-zh.md \
   docs/wiki/Quick-Start.md docs/wiki/Quick-Start-zh.md \
   docs/wiki/Features.md docs/wiki/Features-zh.md \
   docs/wiki/Usage.md docs/wiki/Usage-zh.md \
   docs/wiki/Screenshots.md docs/wiki/Screenshots-zh.md \
   docs/wiki/FAQ.md docs/wiki/FAQ-zh.md \
   docs/wiki/Platform-Notes.md docs/wiki/Platform-Notes-zh.md \
   docs/wiki/_Sidebar.md docs/wiki/_Footer.md \
   /tmp/v1vid-wiki/
cp -r docs/wiki/images /tmp/v1vid-wiki/
cd /tmp/v1vid-wiki
git add .
git commit -m "docs: add bilingual user wiki"
git push
```

After the wiki is published, the main repository README can link to `https://github.com/swordreforge/v1vid-player/wiki`.

## Keeping it accurate

The wiki is a user-facing overview. Verified behavior and limitations belong in `docs/feature-status.md`; CLI commands in `docs/cli.md`; packaging in `docs/packaging.md`; platform details in `docs/cross-platform.md`. Update those first, then mirror user-visible changes here in both languages.
