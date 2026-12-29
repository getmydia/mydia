# Marketing videos

One command makes the two product videos, `mydia-server.mp4` and
`mydia-player.mp4` (1080p, 60 fps, about 45 and 40 seconds), from the real apps:

```
node site/videos/make.mjs
```

It downloads the server binary of the `:master` image, starts it on a demo
library with real titles and posters, records the web UI and the web player,
edits the recordings and adds music. The videos end up in
`~/.cache/mydia-videos/out`, each with a `.png` contact sheet to check at a
glance. The first run takes about 17 minutes on four cores; later ones reuse the
library and take about 14. Nothing is written to the repository, and the website
does not use the videos.

It needs Node 22 or newer, ffmpeg, a Playwright Chromium that plays H.264, curl,
unzip and Python with numpy (or `uv`), and says what is missing. The dev shell
has the first three (after `pnpm -C web install`); add the rest with `nix-shell
-p unzip 'python3.withPackages (p: [ p.numpy ])'`. It downloads the server
image, the metadata and one film, and uses about 5 GB of disk. The media files
look like 150 GB, but they are mostly holes.

On macOS the image's binary does not run, so pass a release build of your own with
`--server`.

## After a UI change

Everything is kept between runs, so repeat only what changed:

| You changed | Run |
| --- | --- |
| The UI, now on `master` | `make.mjs` |
| The UI, only on your machine | `make.mjs --server <path to a release build of mydia>` |
| One screen | `make.mjs record --only movies`, then `make.mjs render server` |
| A caption, the order or the length of a scene | `make.mjs render server` |
| The titles in `library.json` | `make.mjs library`, then `make.mjs` |

`make.mjs --help` lists the options.

## Where things are

| File | What it holds |
| --- | --- |
| `library.json` | the titles, what is half watched, the shows in the calendar, the title that gets added |
| `scenes/server.mjs`, `scenes/player.mjs` | what the pointer does in each recording |
| `film/server.js`, `film/player.js` | the edit: scenes in order, with their length, zooms and captions |
| `film/kit.js`, `film/stage.*` | the window, captions, poster wall and background they share |
| `music.py` | the music, synthesised, so there is nothing to license |
| `lib.mjs`, `library.mjs`, `recorder.mjs`, `render.mjs` | the machinery |

The page's clock is stopped while recording and moved one frame at a time, so
the result is smooth on any machine. Each scene has its own copy of the server
and its data, so scenes do not affect each other.

## What goes stale

- **The calendar.** It needs shows that are on air. The library step warns when
  fewer than six episodes are coming up; replace the TMDB ids in `library.json`.
- **The player's click positions.** The player draws on a canvas, so
  `scenes/player.mjs` clicks at coordinates, listed at the top of the file. When
  the layout moves, some scenes notice and fail; others show the wrong page, so
  check the contact sheet.
- **The claims in the captions**, such as the number of themes and the list of
  platforms.
- **The searched title.** `Dune: Part Three` should be something people wait for.

## Rights

The posters are the studios' artwork, served by TMDB. Before publishing a video,
decide whether showing them is acceptable, and credit TMDB as its terms ask.
The film that plays is Sintel, © Blender Foundation, CC BY 3.0; its credit is
part of the picture and must stay. No other film footage is used.
