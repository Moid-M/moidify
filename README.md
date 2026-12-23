<div align="center">
  <br>
  <img src="static/logo.png" width="80" alt="Moidify">
  <h1 align="center">Moidify</h1>
  <p align="center">
    <strong>Your music. Anywhere. No strings attached.</strong>
    <br>
    A self-hosted music server, written in Rust, that streams your collection to any browser.
    <br>
    Drop files. Listen instantly. No algorithms. No ads.
    <br>
    <strong>No telemetry. No tracking. Everything stays on your server.</strong>
  </p>
  <p align="center">
    <a href="#installation">Installation</a>
    ·
    <a href="#features">Features</a>
    ·
    <a href="#commands">Commands</a>
    ·
    <a href="#configuration">Configuration</a>
    ·
    <a href="#development">Development</a>
  </p>
  <p align="center">
    <img src="https://img.shields.io/badge/rust-stable-orange?style=flat-square&logo=rust">
    <img src="https://img.shields.io/badge/version-3.1.0-blue?style=flat-square">
    <img src="https://img.shields.io/badge/license-MIT-green?style=flat-square">
    <img src="https://img.shields.io/badge/platform-linux-lightgrey?style=flat-square">
  </p>
  <br>
</div>

<div align="center">
  <img src="screenshots/desktop/screenshot-desktop-homepage.png" width="800" alt="Moidify Screenshot">
  <br>
  <br>
</div>

---

## Features

<table>
<tr>
<td width="50%">

**Streaming** - MP3, FLAC, OGG, M4A, WAV out of the box (the scanner also picks up AAC, WMA and Opus files)

**On-the-fly transcoding** - serve reduced-quality streams via ffmpeg; see the table below for the exact tiers

**Pop-out mini player** - detach playback into a separate small window (desktop; mobile uses the persistent player bar)

**Browse by album / artist / genre** - grid and list views with cover art

**Playlists** - create, pin to the sidebar, organize into folders, reorder by drag-and-drop, export and import; favorites included

**Shareable links** - generate a public link for a playlist or album (`/s/<token>`, `/a/<token>`) that anyone can open and listen to without an account

**10-band equalizer** - with presets (Normal, Rock, Jazz, Dance, Classical, ...)

**Lyrics** - fetched from LRCLIB (word-synced preferred, then line-synced, then plain, then embedded tags), companion `.lrc` file support, synced scrolling and a Cinema View overlay; admins can upload lyrics per track and batch-scan the library for missing ones

**Home feed** - recently played (per user) plus randomly recommended albums, tracks and artists on login

**Admin dashboard** - rescan the library, manage users, view play stats and listening trends, upload files via drag-and-drop, manage lyrics, inspect server resources and database stats

</td>
<td width="50%">

**Subsonic API** - 23 endpoints under `/rest/` for third-party clients, with `f=xml|json|jsonp` responses and the `.view` suffix; auth via token (`t`/`s`), plaintext password (`p`) or hex password (`p=enc:`)

**URL import** - download audio from YouTube, SoundCloud and similar sites through the admin panel or `moidify download <url>`; uses the `yt-dlp` binary and targets 192 kbps output

**Last.fm scrobbling** - connect an account, send now-playing updates and scrobbles

**Setup wizard** - first-run wizard at `/setup` creates the admin account and walks you through configuration

**Optional auth** - browsing works without an account; user accounts with admin roles are optional and admin can toggle open registration

**Discord Rich Presence** - companion script shows your currently playing track on your Discord profile

**Responsive** - layout adapts to desktop and mobile browsers; UI available in English and German

**Themes** - light/dark (follows the system) plus an optional Liquid Glass theme with frosted-glass effects

**No telemetry** - zero tracking, zero analytics; the only outbound network calls are optional features you enable (LRCLIB for lyrics, Deezer for artist images, Last.fm for scrobbling)

**Dedicated system user** - installed services run as the `moidify` user, not root; the Docker image also runs as a non-root user

</td>
</tr>
</table>

### Stream quality

`/api/stream/{id}?quality=` accepts the following values. Every transcoded tier is Opus in an Ogg container; transcoding requires `ffmpeg` on the server's PATH. Without ffmpeg the original file is served instead.

| `quality=` | Codec | Bitrate |
|---|---|---|
| `original` | source file, untouched | as encoded |
| `high` (default) | Opus (libopus) in Ogg | 192 kbps |
| `medium` | Opus (libopus) in Ogg | 128 kbps |
| `low` | Opus (libopus) in Ogg | 96 kbps |
| `voice` | Opus (libopus) in Ogg | 64 kbps |

The chosen quality is remembered per browser (Settings > Stream Quality).

---

## Installation

### Quick install (Linux with systemd)

```bash
curl -sSL https://raw.githubusercontent.com/Moid-M/moidify/main/install.sh | sudo bash
```

The installer asks `Do you want to compile the app from source? [no]` -
press Enter to take the default, which downloads the **precompiled
binary** for your machine: no build tools, no rustup, no long compile
(a Raspberry Pi would grind for a long time otherwise). Answer `y` to
build from source instead. Both choices are also available as flags for
non-interactive runs:

```bash
curl -sSL https://raw.githubusercontent.com/Moid-M/moidify/main/install.sh | sudo bash -s -- --from-source
curl -sSL https://raw.githubusercontent.com/Moid-M/moidify/main/install.sh | sudo bash -s -- --precompiled
```

<details>
<summary><b>What the installer does (14 steps)</b></summary>
<br>

| Step | What happens |
|---|---|
| 1 | Checks preconditions: root, internet access, distro detection (`apt`/`dnf`/`pacman`/`zypper`/`apk`), reinstall guard; in precompiled mode it resolves the latest release before anything is installed |
| 2 | Installs base packages (curl, git, rsync, ca-certificates) plus build tools (build-essential/gcc) only when compiling |
| 3 | Installs rustup (minimal profile, stable toolchain) only when compiling from source |
| 4 | Creates the `moidify` system user (no login shell, no home) |
| 5 | Prepares `/opt/moidify`, `/var/lib/moidify` and `/etc/moidify`, plus the music folder |
| 6 | Fetches the sources: local copy, shallow git clone, or release tarball - in precompiled mode pinned to the same release tag as the binary, so frontend and server always match |
| 7 | Downloads the precompiled server binary (SHA-256 verified) or, when compiling, builds it with `cargo build --release --locked` |
| 8 | Installs the binary, `static/`, `version.txt`, the `moidify` CLI and `moidify-commands/` |
| 9 | Installs `ffmpeg` (transcoded stream qualities) |
| 10 | Installs `yt-dlp` (distro package, otherwise the official standalone binary) |
| 11 | Writes `/etc/moidify/config.json` (port 8000, music dir `/var/lib/moidify/music`, max upload 2.5 GB; override the music dir with `install.sh --music-dir /path`) |
| 12 | Installs the systemd unit (`moidify.service`) |
| 13 | Optionally opens the firewall port (`ufw`/`firewalld`), after a `[Y/n]` prompt |
| 14 | Enables and starts the service |

The admin account is created afterwards in the browser setup wizard at `/setup`, not by the installer.

</details>

### Precompiled releases

Every version tag publishes binaries on the
[Releases page](https://github.com/Moid-M/moidify/releases):

| File | Platform |
|---|---|
| `moidify-linux-x86_64` | Linux x86_64 (static build, any distro) |
| `moidify-linux-aarch64` | Linux ARM64 (Raspberry Pi 3/4/5 with a 64-bit OS) |
| `moidify-linux-armv7` | Linux ARMv7 (32-bit Raspberry Pi OS) |
| `moidify-windows-x86_64.exe` | Windows 10/11 x64 |
| `SHA256SUMS.txt` | SHA-256 checksums for all files |

The Linux binaries are static musl builds, so they run on older
Debian/Ubuntu releases without a glibc version check. The installer and
`moidify update` download the matching file automatically and verify its
checksum; architectures without a precompiled binary are told to re-run
with `--from-source`.

`moidify update` behaves the same way: it asks the same question
(default: no) and downloads the latest release, with the binary and the
frontend files coming from the same tag. `moidify update --from-source`
keeps the old behaviour of pulling a git branch and rebuilding on the
machine, and `--branch dev` implies it.

> [!TIP]
> After installation, open `http://your-server-ip:8000` in a browser. If no admin account exists yet, you will be guided through the setup wizard at `/setup`. Drop music into the music folder - the server watches the directory and picks up new files automatically.

### Docker

```bash
git clone https://github.com/Moid-M/moidify.git
cd moidify
docker compose up -d
```

Then open `http://localhost:8000`. Music goes in `./music`, data in `./data`, covers in `./covers`. The image is a multi-stage build (`rust:1-bookworm` builder, `debian:bookworm-slim` runtime with ffmpeg), runs as a non-root `moidify` user and ships a health check against `/api/home`. The host port can be changed with `MOIDIFY_PORT`.

### Manual build (any platform with Rust)

```bash
git clone https://github.com/Moid-M/moidify.git
cd moidify
cargo build --release
./target/release/moidify-server
```

Run the binary from the repository root so it finds the frontend and `version.txt`. The install root is resolved in this order (see `base_dir()` in `src/config.rs`): `MOIDIFY_BASE_DIR` if set, otherwise the executable's own directory, otherwise the current working directory - and only when the directory actually contains `static/`, `version.txt` or `config.json`. Then open `http://localhost:8000`.

For development there is a shortcut that builds the debug binary and runs it in the background, logging to `/tmp/moidify.log`:

```bash
./start.sh
```

> [!NOTE]
> **Moidify is built with AI-assisted coding.**
> Most of the code was written through natural language prompts rather than manual typing.
> If something feels off, please [open an issue](https://github.com/Moid-M/moidify/issues).

---

## Commands

### CLI (`moidify`)

After installation a `moidify` CLI is available globally. The help menu is generated from a command registry in `moidify-commands/`, so run `moidify help` for the always-up-to-date list.

| Command | Description |
|---|---|
| `moidify help` | Show the help menu |
| `moidify status` | Show service status |
| `moidify stop` | Stop the service |
| `moidify restart` | Restart the service |
| `moidify reload` | Reload (restart) the service |
| `moidify enable` | Enable the service on boot |
| `moidify disable` | Disable the service on boot |
| `moidify logs` | Tail server logs |
| `moidify config` | Print the current configuration |
| `moidify version` | Print the version |
| `moidify url` | Print the server URL |
| `moidify update` | Update to the latest version (`--branch dev` for the dev branch) |
| `moidify rescan` | Rescan the music folder (`--clean` also removes dead tracks) |
| `moidify download <url>` | Download and import audio via yt-dlp (`--format mp3\|flac\|opus\|aac\|wav`, default mp3) |
| `moidify reset-password` | Reset the admin password |
| `moidify uninstall` | Uninstall Moidify |

There is no `moidify start` command; start the service with systemd (below). `moidify reset-password` feeds the new password to the `moidify-server reset-password` subcommand (implemented natively in Rust, no Python involved).

### Service management (systemd)

| Action | Command |
|---|---|
| Start | `sudo systemctl start moidify` |
| Stop | `sudo systemctl stop moidify` |
| Restart | `sudo systemctl restart moidify` |
| Status | `sudo systemctl status moidify` |
| Logs | `journalctl -u moidify.service -f` |
| Enable at boot | `sudo systemctl enable moidify` |
| Update | `moidify update` |
| Uninstall | `moidify uninstall` |

---

## Configuration

Settings are resolved in this order (highest priority first):

1. **Environment variables**
2. **Config file**: `/etc/moidify/config.json` when present (installed mode), otherwise `config.json` in the base directory (dev mode)
3. **Built-in defaults**

### Environment variables

| Variable | Default | Description |
|---|---|---|
| `MOIDIFY_BASE_DIR` | auto-detected | Install root holding `static/`, `version.txt` and `config.json`. Without it, the executable's directory and then the current working directory are probed |
| `MOIDIFY_BIND` | `0.0.0.0` | Interface to bind to |
| `MOIDIFY_PORT` | `8000` | HTTP port |
| `MOIDIFY_MUSIC_DIR` | `<base>/music` | Music folder |
| `MOIDIFY_COVERS_DIR` | `<base>/covers` | Cover art cache |
| `MOIDIFY_DB_PATH` | `<base>/data/music.db` | SQLite database path |
| `MOIDIFY_MAX_UPLOAD_SIZE` | `2684354560` (2.5 GiB) | Maximum total upload size in bytes |
| `MOIDIFY_LASTFM_KEY` | *(empty)* | Last.fm API key |
| `MOIDIFY_LASTFM_SECRET` | *(empty)* | Last.fm shared secret |
| `MOIDIFY_CORS_ORIGINS` | *(unset)* | Comma/space-separated browser origins allowed to call the API cross-origin. Unset means no CORS headers are sent (same-origin only); native clients are unaffected |

### Config file

When installed, settings live in `/etc/moidify/config.json`. All keys are optional; anything absent falls back to the built-in default:

```json
{
  "bind": "0.0.0.0",
  "port": 8000,
  "music_dir": "/var/lib/moidify/music",
  "covers_dir": "/var/lib/moidify/covers",
  "db_path": "/var/lib/moidify/music.db",
  "max_upload_size": 2684354560,
  "lastfm_api_key": "your_lastfm_api_key",
  "lastfm_api_secret": "your_lastfm_shared_secret"
}
```

`max_upload_size` is additionally checked against the database `settings` table at runtime. After changing a path, restart with `sudo systemctl restart moidify` - the collection is re-scanned automatically.

---

## Requirements

**To run:**

- **ffmpeg** - optional at startup, required for the transcoded stream qualities (`high`/`medium`/`low`/`voice`). Without it the server serves the original file for every quality setting.
- **yt-dlp** - required only for URL imports (`moidify download`, admin panel import).
- No Python runtime is needed for the server, the installer or the CLI.

**To build:**

- A stable **Rust toolchain** (cargo). The installer sets up rustup automatically; locally install it from [rustup.rs](https://rustup.rs).

**Resource footprint:**

Moidify is a single async Rust process with no external services: no database daemon, no queue, no cache - just one SQLite file (SQLx, WAL mode) and the filesystem. The frontend is plain HTML/CSS/JavaScript with no build step and no node_modules. This keeps it comfortable to run on small hardware such as a Raspberry Pi, though exact usage depends on your library size and how many transcoded streams you serve.

---

## Development

```bash
git clone https://github.com/Moid-M/moidify.git
cd moidify
cargo build --release        # or: ./start.sh (debug build, background, /tmp/moidify.log)
./target/release/moidify-server
```

Quality checks (also worth running before opening a PR):

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

### Project structure

```
moidify/
├── src/
│   ├── main.rs              # Entry point, signal handling, CLI subcommands
│   ├── lib.rs               # Library crate shared by the binary and tests
│   ├── cli.rs               # `moidify-server reset-password` subcommand
│   ├── config.rs            # Config loading, base_dir() resolution, version.txt
│   ├── state.rs             # Shared AppState
│   ├── error.rs             # Error types and HTTP mapping
│   ├── auth/                # Sessions, PBKDF2 passwords, Fernet, rate limiting,
│   │                        #   request extractors (anonymous / user / admin)
│   ├── db/                  # SQLite connect (WAL), schema/migrations, models
│   ├── scanner/             # Metadata extraction (lofty) + directory watcher (notify)
│   ├── services/            # Lyrics (LRCLIB), artist images (Deezer), system stats
│   ├── routes/              # axum routers
│   │   ├── auth.rs          #   login, register, setup wizard API
│   │   ├── tracks.rs        #   tracks, albums, artists, genres, home feed, lyrics
│   │   ├── playlists.rs     #   playlists, folders, favorites, share links, album share
│   │   ├── streaming.rs     #   /api/stream (original + Opus tiers), covers, zip download
│   │   ├── player.rs        #   now-playing and player state
│   │   ├── pages.rs         #   HTML pages: /, /setup, /admin, /s/{token}, /a/{token}
│   │   ├── lastfm.rs        #   Last.fm connect / now-playing / scrobble
│   │   ├── admin/           #   dashboard, users, rescan, upload, lyrics, URL import
│   │   └── subsonic/        #   Subsonic REST API (23 endpoints, xml/json/jsonp)
│   └── util/                # Security helpers, Windows counterparts for /proc reads
├── tests/                   # Integration tests (auth, admin, streaming, subsonic, ...)
├── static/                  # Frontend - vanilla HTML/CSS/JS, no build step
│   ├── index.html           #   main app, setup.html, admin.html, shared pages
│   ├── css/                 #   styles split by feature (player, queue, responsive, ...)
│   ├── js/                  #   api client, player, lyrics, views/, ui/
│   └── lang/                #   en.json, de.json
├── moidify                  # CLI wrapper (bash, no Python)
├── moidify-commands/        # One script per CLI command
├── install.sh               # 14-step system installer
├── Dockerfile               # Multi-stage container build
├── docker-compose.yml       # Container orchestration
├── start.sh                 # Dev launcher (debug build, background)
├── version.txt              # Single source of truth for the version
└── contrib/
    └── discord-presence.py  # Discord Rich Presence companion script
```

---

## Screenshots

<details>
<summary><b>Desktop</b></summary>
<br>

<div align="center">
  <img src="screenshots/desktop/screenshot-desktop-homepage.png" width="700" alt="Homepage">
  <br>
  <em>Home feed</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-albums.png" width="700" alt="Albums">
  <br>
  <em>Album browser</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-artists.png" width="700" alt="Artists">
  <br>
  <em>Artist grid</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-all_tracks.png" width="700" alt="All Tracks">
  <br>
  <em>Track list with sortable columns</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-genres.png" width="700" alt="Genres">
  <br>
  <em>Genre browsing</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-lyrics.png" width="700" alt="Lyrics">
  <br>
  <em>Synced lyrics overlay</em>
  <br><br>
  <img src="screenshots/desktop/screenshot-desktop-settings.png" width="700" alt="Settings">
  <br>
  <em>Settings modal with equalizer</em>
</div>
</details>

<details>
<summary><b>Mobile</b></summary>
<br>

<div align="center">
  <img src="screenshots/mobile/screenshot-mobile-homepage.jpg" width="320" alt="Homepage">
  <br>
  <em>Home feed</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-albums.jpg" width="320" alt="Albums">
  <br>
  <em>Album browser</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-artists.jpg" width="320" alt="Artists">
  <br>
  <em>Artist grid</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-tracks.jpg" width="320" alt="Tracks">
  <br>
  <em>Track list</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-genres.jpg" width="320" alt="Genres">
  <br>
  <em>Genre browsing</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-lyrics.jpg" width="320" alt="Lyrics">
  <br>
  <em>Lyrics view</em>
  <br><br>
  <img src="screenshots/mobile/screenshot-mobile-media_player.jpg" width="320" alt="Now Playing">
  <br>
  <em>Now playing</em>
</div>
</details>

---

## Discord Rich Presence

Show what you are listening to on your Discord profile with the companion script in `contrib/`:

```bash
python contrib/discord-presence.py --url http://your-server:8000
```

The script polls `/api/player/now-playing` and updates your Discord status via RPC. It requires the `pypresence` package, the Discord desktop app and a Discord application ID (create one at the [Discord Developer Portal](https://discord.com/developers/applications)). This is an optional extra; the server itself does not depend on Python.

---

## Documentation

Full documentation lives in [`docs/`](docs/):

| Start here | |
|---|---|
| [docs/README.md](docs/README.md) | Index plus the **API stability contract** for client authors |
| [docs/api/](docs/api/) | Endpoint reference (auth, tracks, browse, playlists, streaming, home/player, admin, Last.fm, Subsonic, errors) |
| [docs/clients.md](docs/clients.md) | Step-by-step guide to writing a native client |
| [docs/architecture.md](docs/architecture.md) | How the server works internally |
| [docs/configuration.md](docs/configuration.md) | Environment variables and `config.json` |

The JSON API is the same surface the web frontend uses; third-party
clients (native apps, other platforms) are explicitly supported and covered
by the stability contract in `docs/README.md`.

## Tech Stack

| Layer | Technology |
|---|---|
| **HTTP framework** | [axum](https://github.com/tokio-rs/axum) 0.8 with tower / tower-http (gzip + brotli compression, CORS, static files) |
| **Runtime** | [Tokio](https://tokio.rs/) |
| **Database** | SQLite via [SQLx](https://github.com/launchbadge/sqlx) (async, WAL mode, single file) |
| **Metadata / file watching** | [lofty](https://crates.io/crates/lofty) for tags, [notify](https://crates.io/crates/notify) for directory changes |
| **Logging** | [tracing](https://crates.io/crates/tracing) |
| **HTTP client** | reqwest (rustls) for LRCLIB, Deezer and Last.fm |
| **Transcoding** | [ffmpeg](https://ffmpeg.org/) - Opus in Ogg for all tiers |
| **URL import** | [yt-dlp](https://github.com/yt-dlp/yt-dlp) |
| **Subsonic API** | Built-in `/rest/*` endpoints for third-party clients |
| **Frontend** | Vanilla HTML/CSS/JavaScript, no framework and no build step |

---

## License

[MIT](LICENSE) - free to use, modify, share and sell.

---

<div align="center">
  <p>
    <a href="https://github.com/Moid-M/moidify/issues">Report a bug</a>
    ·
    <a href="https://github.com/Moid-M/moidify/issues">Request a feature</a>
  </p>
</div>
