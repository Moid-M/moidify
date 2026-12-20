# Architecture

How the Moidify server is put together. Read this before [configuration.md](configuration.md)
or the [API reference](api/).

## Big picture

Moidify is a **single asynchronous process**: an axum HTTP server that serves
the JSON API, the HTML pages, the static frontend, and the audio streams.
State lives in **one SQLite database** (WAL mode) plus two directories
(music files, cover-art cache). There are no external services, no message
queue, no frontend build step.

```
                 +--------------------------------------------------+
 browser  -----> | axum Router (src/lib.rs: build_router)           |
 native   -----> |   JSON API  +  HTML pages  +  /static  +  audio  |
 client   -----> |                                                  |
                 +---------+-------------------+--------------------+
                           |                   |
                    SQLite (WAL)         file system
                    data/music.db         music/  covers/
                           |
                     ffmpeg (only for transcoded stream tiers)
                     yt-dlp (only for URL imports)
```

## Request pipeline

`build_router()` in `src/lib.rs` wraps every route in this order (outermost
last in code, first to see the request):

| Layer | Purpose |
|---|---|
| `routes::api_router()` | All `/api/*` and `/health` endpoints |
| `routes::pages::router()` | HTML pages (`/`, `/setup`, `/admin`, `/s/{token}`, `/a/{token}`, `/track/{id}`), wrapped in `revalidate_cache()` |
| `nest_service("/static", ServeDir)` | Frontend assets, also with `revalidate_cache()` - answers `If-Modified-Since` with a cheap `304` |
| `fallback(routes::not_found)` | JSON 404 for anything unmatched |
| `security_headers` middleware | `X-Content-Type-Options`, `X-Frame-Options`, CSP, referrer/permissions policy |
| `client_ip` middleware | Resolves the peer IP for rate limiting and per-IP login rules |
| `CompressionLayer` | gzip / brotli negotiation |
| `configured_cors()` | Only active when `MOIDIFY_CORS_ORIGINS` is set |
| `TraceLayer` | Request logging via `tracing` |
| `with_state(AppState)` | Shared state: pool, config, Fernet key, rate limiter, transcode semaphore, scanner status, download jobs |

`revalidate_cache()` sets `Cache-Control: no-cache` on pages and assets:
the browser may cache them but must revalidate, which keeps a changed
`style.css` or `app.js` from staying stale for hours.

## Module map

| Module | Responsibility |
|---|---|
| `src/main.rs` | Entry point: config load, DB init, listener, graceful shutdown (Ctrl-C / SIGTERM), and the `serve` / `reset-password` / `help` subcommands |
| `src/lib.rs` | `build_router()`, CORS, cache policy - shared by the binary and the test suite |
| `src/config.rs` | Config resolution (env > config file > defaults), `base_dir()` install-root detection, `version.txt` |
| `src/state.rs` | `AppState`: DB pool, config, Fernet, rate limiter, transcode semaphore (max 10 concurrent ffmpeg jobs), scanner status, download-job registry, lyrics-scan progress |
| `src/error.rs` | `AppError` -> HTTP status + `{"detail": ...}` mapping (`AppResult<T>` alias) |
| `src/auth/` | `password.rs` (PBKDF2-SHA256, 600k iterations, Python-compatible), `session.rs` (30-day tokens, hashed at rest, hourly prune), `fernet.rs` (pure-Rust Fernet for the Subsonic password copy), `ratelimit.rs`, `extractors.rs` (`OptionalUser` / `AuthUser` / `AdminUser` / `DownloadUser` / `RawToken`) |
| `src/db/` | `schema.rs` (create-table-if-missing + column-append migrations), `models.rs` (serde structs), pool setup |
| `src/routes/` | One file per API area plus `admin/` and `subsonic/` subdirectories |
| `src/scanner/` | Library import: `lofty` metadata extraction, cover extraction, plus a filesystem watcher (`notify`) that picks up added/removed files while running |
| `src/services/` | `lyrics.rs` (LRCLIB with a 300 ms global throttle and Retry-After backoff, `.lrc` files, embedded-tag fallback), `artist_image.rs`, `resources.rs` (system stats for the admin dashboard) |
| `src/util/` | `security.rs` (headers, client IP, path-safety helpers), `win32.rs` (Windows counterparts for `/proc`-style stats) |

## Authentication model

- **Web sessions**: `POST /api/auth/login` returns a random 64-hex token.
  Authentication looks the session up **by hash** (`sessions.token_hash`),
  with `expires_at` = now + 30 days. Clients send the token in the `token`
  header (case-insensitive). Expired rows are pruned by a background task
  every hour, and invalid tokens always yield `401 {"detail": ...}`.
- **Passwords**: PBKDF2-SHA256 with 600k iterations and a 32-hex-char salt -
  byte-compatible with the original Python server, so existing databases
  keep working. The admin CLI (`moidify-server reset-password`) computes the
  same values natively.
- **Subsonic**: a separate credential path. The account password is also
  stored Fernet-encrypted (key file `<db_dir>/.moidify_secret_key`, mode
  0600) so token-style Subsonic auth (`t` = MD5(password + salt)) can be
  verified without ever seeing the plaintext. See [api/subsonic.md](api/subsonic.md).
- **Rate limiting**: failed logins are counted per IP (and per username) with
  a temporary lockout; details in [api/errors.md](api/errors.md).
- **Anonymous access**: read endpoints work without a token by default;
  user-scoped writes require a session, `/api/admin/*` requires an admin
  session.

## Database

One file (`data/music.db` by default), WAL mode, opened by SQLx. Tables:

| Table | Purpose |
|---|---|
| `users` | Accounts: `password_hash`, `salt`, `password_encrypted` (Subsonic), `is_admin`, `failed_attempts`, `locked_until` |
| `sessions` | Token hashes, user id, `expires_at` (unix seconds) |
| `tracks` | The library: path, tags, duration, `cover_hash`, `play_count`, `has_cover` |
| `playlists`, `playlist_tracks`, `playlist_folders` | Playlists, ordered membership, folder grouping |
| `favorites` | Per-user liked tracks |
| `play_history` | Listening history per user (powers the home feed and admin trends) |
| `shared_playlists`, `shared_albums` | Public share tokens |
| `settings` | Key/value settings (theme, accent, registration flag, ...) |
| `player_state` | Last playback position per user, for resume |
| `lastfm_settings` | Last.fm session key per user |

Migrations are intentionally simple: `schema.rs` runs `CREATE TABLE IF
NOT EXISTS` for every table and appends any missing columns (with a
hard-coded list). There is **no versioned migration framework**; schema
changes must stay additive.

## Library scanning and watching

1. On startup a background task scans the music directory (the HTTP server
   starts immediately - scanning never blocks requests).
2. Metadata comes from `lofty` (tags, duration, embedded pictures); cover
   art is extracted into the covers directory and referenced by `cover_hash`.
3. A `notify` watcher observes the music directory while the server runs, so
   files dropped in later appear without a manual rescan.
4. `POST /api/admin/rescan` triggers a manual pass (optionally `clean` to
   drop rows for deleted files); `GET /api/admin/scanner` reports progress.
5. The admin panel polls `/api/admin/scanner` and `/api/admin/lyrics/scan-status`
   for long-running jobs.

## Streaming pipeline

`GET /api/stream/{id}?quality=...`

- `quality=original` (or no ffmpeg available): the file is served directly
  with `ServeFile`, which gives native `Range`/`206` and `Accept-Ranges`.
- Any other tier (`high`/`medium`/`low`/`voice`): a child `ffmpeg` process
  transcodes to **libopus in an Ogg container** at 192/128/96/64 kbps.
  Concurrency is capped by a semaphore (10) so a burst of clients cannot
  fork-bomb the host.
- Cover art is served from `covers/` by hash; album/playlist downloads are
  zipped on the fly.

Details and exact headers: [api/streaming.md](api/streaming.md).

## Lyrics

`src/services/lyrics.rs` tries, in order: a companion `.lrc` file next to
the audio, word-synced LRCLIB results, line-synced LRCLIB results, plain
LRCLIB results, then embedded tags. LRCLIB calls are serialized behind a
global 300 ms gap with Retry-After-aware backoff. A batch endpoint scans the
whole library in the background.

## Frontend

Vanilla HTML/CSS/JS under `static/` - no bundler, no framework, no build
step. It talks to the same JSON API documented here, which is exactly why
the API contract matters: third-party clients use the same surface.

## Configuration

Resolution order and every key: [configuration.md](configuration.md).
