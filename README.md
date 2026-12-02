# MD Tracklist Studio

**English** · [简体中文](README.zh-CN.md)

**Live app: https://sherlock721.github.io/md-tracklist/**

A local music player and album duration calculator for **MiniDisc (MD) SP-mode burning**.

MD capacity isn't measured in megabytes — it's measured in **time**. In SP mode a 74-minute disc is exactly 74:00, and an 80-minute disc is exactly 80:00. Before you burn, you need to know whether the tracks you picked actually fit. That's the one job this tool does.

Single file, zero dependencies, vanilla JavaScript. Double-click to run.

![MD Tracklist Studio — English interface, dark theme](docs/screenshots/en-dark.png)

| Light theme | Sepia eye-care theme |
|---|---|
| ![Light theme](docs/screenshots/en-light.png) | ![Sepia eye-care theme](docs/screenshots/zh-eye.png) |

Push a disc over capacity and the gauge turns red, telling you exactly how much to remove:

![Over-capacity warning](docs/screenshots/en-over.png)

## Language

The interface ships in **Chinese and English**. Use the **中 / EN** switch in the top right corner, right next to the theme dots — it takes effect immediately and the choice is remembered along with everything else.

The UI language is independent of your data: track titles, artist names and tags are never translated.

## Why not just use a normal player

A normal player tells you "this batch is 320 MB". MD wants to know "this batch runs 68:12, an 80-minute disc has 11:48 left, and track 17 is where it overflows."

And you can't fill a disc to the last second. The recorder has to write a track marker and a gap between tracks, and a disc crammed right to the rim tends to burn badly. So the budget subtracts two reserves by default:

- **Safety margin: 30 s** (applied once to the whole disc)
- **Per-track overhead: 1 s** (TOC entry plus inter-track gap)

Both values are adjustable in the UI.

## Features

**Playback**
- mp3 / flac / wav
- Play, pause, previous, next, seek, volume
- Sequential, repeat-all, repeat-one, shuffle
- Keyboard: `Space` play/pause, `←` `→` seek 5 s, `Shift + ←` `→` previous/next track

**Library**
- Drag in files, multi-selections, or whole folders
- Reads ID3v2, FLAC Vorbis Comments, and WAV LIST-INFO tags automatically
- Falls back to filename parsing (`Artist - Title`, `01 Title`, and similar)
- Any title, artist, or duration can be corrected by hand

**Sorting**
- Sort by title, artist, album, duration, or import order
- One-click ascending / descending; Chinese sorts by pinyin
- Search matches title, artist, album, and tags at the same time

**Tags**
- Tag any track — 经典, 怀旧, citypop, whatever. Tags are free-form
- The tag bar orders tags by usage; selecting several filters with AND (`经典` + `怀旧` = tracks that have both)
- Click a tag chip on a track row to filter by it directly
- Batch tagging: `⌘/Ctrl + click` to pick tracks individually, `Shift + click` for a range
- When batch tagging, checked tags are added to every selected track; unchecking a tag shared by all of them removes it — each track's own unique tags are left alone

**Appearance**
- Four themes: dark, grey, light, and a warm sepia eye-care mode
- Bilingual interface — Chinese and English, switched from the top right corner
- Both choices are remembered across sessions

**Albums (custom discs)**
- Create, rename, duplicate, and delete multiple albums
- Drag tracks in or click `＋`; drag rows to reorder
- Live track count and total duration
- **Running total per track**: see exactly which track hits the end of the disc; overflowing rows dim out
- Auto-fill: picks tracks to fill the remaining space
- Export the tracklist as TXT or CSV, ready for writing the disc label

**Packing an album to a folder**
- **Pack to folder** creates a new folder named after the album and copies the tracks into it **in album order**, numbered `01`, `02`, `03`…
- You pick the destination folder once, in the normal system dialog
- Each file is named `01 Title - Artist.flac`, keeping its original extension; characters that are illegal on Windows/macOS are replaced and over-long names are trimmed
- `tracklist.txt` and `playlist.m3u8` are written into the same folder, so a burning tool or player picks up the running order directly
- Tracks whose audio file isn't currently mounted are skipped and reported — the rest still pack
- If the folder already exists, same-named files are overwritten and everything else is left alone

![Packing an album to a folder](docs/screenshots/en-pack.png)

**Capacity accounting**
- One-click switch between 60 / 74 / 80-minute discs
- Remaining time, pure audio time, reserved overhead, and percentage used
- When over capacity the gauge turns red and tells you either "delete about X min Y s" or, if an 80-minute disc would fit it, suggests switching discs

## Usage

Open `index.html` directly, or serve it:

```bash
python3 -m http.server 8000
# then open http://localhost:8000
```

Serving over HTTP is recommended: Safari refuses to write to `localStorage` on `file://`, so data won't be saved automatically when opened that way (the app warns you). Chrome generally has no such restriction.

### Desktop app (macOS) — the version without compromises

A web page may only write into a folder you pick when it is served from `https` or `localhost` in Chromium. That restriction is not something the app can work around. The desktop build is a real macOS application: it asks for a folder with the native panel and copies the files itself, so there is no ZIP, no origin juggling, no "open this page in Chrome".

```bash
cd desktop
npm install
npm run build          # -> desktop/dist/MD 刻录排曲-darwin-arm64/MD 刻录排曲.app
```

Drag the resulting `.app` into **/Applications**. Or run straight from source:

```bash
cd desktop && npm start
```

What the desktop build adds:

- **Pack to folder** opens the native macOS folder chooser and writes the album folder directly, then offers **Show in Finder**
- **The library remounts itself** — each track remembers its absolute path, so after relaunching you can hit play immediately instead of re-selecting files
- No browser permission prompts, no `file://` limits, works offline

The UI source is shared: `desktop/scripts/sync.js` copies the single `index.html` into the app before every build, so the browser and desktop versions never drift apart.

The prebuilt bundle is **Apple Silicon (arm64)**. On Intel, change `--arch=arm64` to `--arch=x64` in `desktop/package.json`.

### Running the browser version with a folder picker

**Pack to folder** needs a real HTTP origin. On macOS, double-click **`start.command`** — it starts a local server on port 8123 and opens Chrome at `http://127.0.0.1:8123`, which is the only combination that lets the page write into a folder you choose.

Or do it by hand:

```bash
python3 -m http.server 8123
# then open http://127.0.0.1:8123 in Chrome or Edge
```

Note that `http://127.0.0.1:8123` is a **different origin** from `file://`, so the library starts out empty there. Export a JSON backup from the old page and restore it in the new one.

### Deploying to GitHub Pages

The repo is a single `index.html`, so just point Pages at the `main` branch root (Settings → Pages).

## About data persistence

- Track info, durations, and album structure live in `localStorage` and survive closing the browser.
- **Audio files themselves are not stored** — a single lossless disc can run to hundreds of megabytes, which the browser can't hold. After a refresh your tracks and duration math still work, but playback will report the file as unmounted. Click "重新挂载" (remount) in the top right and pick the file or folder again; tracks are matched back by filename and size. **The desktop app skips this step** — it records each file's path and remounts the whole library as soon as it launches.
- Moving machines or clearing the cache: use Backup to export JSON, then Restore to load it back.

## Format support

| Format | Playback | Tags |
|---|---|---|
| mp3 | ✓ | ID3v2.2 / 2.3 / 2.4 (including GBK fallback) |
| flac | ✓ | Vorbis Comments, duration from STREAMINFO |
| wav | ✓ | LIST-INFO / embedded ID3 |
| ape / wma / dsf / m4a | ✗ | — |

Older Chinese MP3s very often declare `ISO-8859-1` in ID3 while actually storing GBK bytes. The parser probes for this: if the bytes decode to valid Chinese under GBK it uses GBK, otherwise it falls back to latin1.

## Browsers

Current Chrome, Edge, and Safari. Built on the native `<audio>` element, the File API, and drag and drop — no build step, no third-party libraries.

Packing writes straight into the folder you pick in **Chromium browsers (Chrome, Edge)**, served over `https://` or `http://localhost`. Two situations block it, and neither is the app's fault:

- **Safari and Firefox** expose no API that lets a page write into a folder you choose. The app offers a ZIP instead — but only after asking, never silently.
- **`file://`** — double-clicking `index.html` — is blocked by Chrome itself; browsers forbid directory writes from local files, in every browser.

When the folder picker can't open, the app tells you exactly which case it hit and offers **Try again** or **Download ZIP**. It never quietly degrades.

## License

MIT
