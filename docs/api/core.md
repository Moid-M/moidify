# Core API

Auth, tracks, browse, home, player, playlists, streaming. Admin endpoints
are in [admin.md](admin.md), Subsonic in [subsonic.md](subsonic.md), the
shared error contract in [errors.md](errors.md). Back to [index](../README.md).

## Authentication model (summary)

- Send the session token from `POST /api/auth/login` in the **`token`
  header** on every authenticated request (header name is
  case-insensitive). Not a query parameter, not a cookie.
- Sessions last **30 days**; `logout` revokes one, `logout-all` revokes all.
- **Read endpoints work without a token** (anonymous browsing). User-scoped
  writes and all `/api/admin/*` calls need one.
- Password policy: 8-128 characters containing lowercase, uppercase, digit
  and one of `!@#$%^&*(),.?":{}|<>_-`.

---

## Version and health

### `GET /api/version`

No auth.

```json
{"version": "3.1.0"}
```

### `GET /health`

No auth. Liveness probe:

```json
{"status": "ok"}
```

---

## Setup wizard API

### `GET /api/setup/status`

No auth.

```json
{"setup_needed": true, "has_admin": false}
```

### `POST /api/setup/init`

No auth, but only works while `setup_needed` is `true`. Body:
`{"username": "...", "password": "..."}` (password policy applies).

**Response `200`** (same shape as register - the caller is logged in):

```json
{"token": "<64 hex>", "user": {"id": 1, "username": "admin"}}
```

**Errors:** `400` `Setup already completed`, `400` `Username already taken`,
`400` + password-policy message.

---

## Sessions

### `POST /api/auth/login`

No auth. Body: `{"username": "...", "password": "..."}`.

**Response `200`:**

```json
{"token": "<64 hex>", "user": {"id": 1, "username": "admin", "email": null}}
```

**Errors:** `401 Invalid credentials`; `429` on rate limit or lockout (see
[errors.md](errors.md)).

### `POST /api/auth/register`

No auth, only while registration is open (see
[admin.md](admin.md#registration-control)). Body: `{"username": "...",
"password": "..."}` (`email` optional).

**Response `200`:**

```json
{"token": "<64 hex>", "user": {"id": 2, "username": "newuser"}}
```

**Errors:** `403 Registration is disabled`, `429` rate limit,
`400 Username already taken` / `400 Username is required` / policy message.

### `GET /api/auth/me`

Auth: user token. Validates a stored token cheaply.

```json
{"id": 1, "is_admin": 1, "username": "admin"}
```

`is_admin` is `1`/`0`. `email` is omitted when null. `401 Not logged in`
when the token is missing/invalid/expired.

### `POST /api/auth/password`

Auth: user token. Body: `{"current_password": "...", "new_password": "..."}`.

```json
{"ok": true}
```

**Errors:** `400 Current password is incorrect`, `400` policy message.
Changing the password revokes all *other* sessions of the user.

### `POST /api/auth/logout`

Auth: user token. `{"ok": true}` - revokes the current session.

### `POST /api/auth/logout-all`

Auth: user token.

```json
{"ok": true, "message": "All sessions revoked"}
```

---

## Track object

Returned by track lists, track detail, playlist tracks, favorites, similar,
shared playlists, etc.

| Field | Type | Notes |
|---|---|---|
| `id` | number | Primary key; used in `/api/stream/{id}` etc. |
| `title` | string | |
| `artist` | string \| null | |
| `album` | string \| null | |
| `album_artist` | string \| null | Overrides `artist` for album grouping when set |
| `artist_img_hash` | string \| null | Artist image cache key |
| `cover_hash` | string \| null | Cover cache key (cache-busting for `/api/cover/{id}`) |
| `created_at` | string | UTC `YYYY-MM-DD HH:MM:SS` (import time) |
| `disc_number` | number \| null | |
| `duration` | number | Seconds (float); `0.0` when unknown |
| `genre` | string \| null | |
| `has_cover` | number | `1` / `0` |
| `lyrics` | string \| null | Plain lyrics when stored inline |
| `play_count` | number | |
| `track_number` | number \| null | |
| `year` | number \| null | |
| `file_path` | string | **Detail endpoint only** - absolute path on the server |
| `file_hash` | string | **Detail endpoint only** - SHA-256 of the file |

---

## Tracks

### `GET /api/tracks`

No auth required. Query parameters:

| Param | Type | Default | Description |
|---|---|---|---|
| `search` | string | - | Case-insensitive match on title, artist or album |
| `limit` | number | `0` (all) | `<= 0` returns everything; positive values capped at 10000 |
| `offset` | number | `0` | Negative values clamped to 0 |

**Response `200`:**

```json
{
  "limit": 1,
  "offset": 0,
  "total": 6,
  "tracks": [
    {"album": "Paper Planes", "album_artist": null, "artist": "Analog Kids", "artist_img_hash": null, "cover_hash": "577aae11bff2708a", "created_at": "2026-12-19 00:27:29", "disc_number": null, "duration": 0.0, "genre": null, "has_cover": 1, "id": 1, "lyrics": null, "play_count": 3, "title": "Slow Sunday", "track_number": null, "year": null}
  ]
}
```

### `GET /api/tracks/{track_id}`

No auth. Returns the track object including `file_path` and `file_hash`.
`404 Track not found`.

### `GET /api/tracks/{track_id}/similar`

No auth. Query: `limit` (default 20, capped at 200). Returns a **bare
array** of track objects (same fields as list rows), matched by genre -
`[]` when nothing matches.

### `GET /api/tracks/{track_id}/gain`

No auth. Reads the ReplayGain tag live from the file:

```json
{"gain": "-6.20 dB"}
```

`{"gain": null}` when the file has no ReplayGain tag.

### `GET /api/tracks/{track_id}/lyrics`

No auth.

```json
{"lyrics": "Test line one"}
```

`{"lyrics": null}` when none is stored. Companion `.lrc` files and LRCLIB
results are resolved at scan time; this endpoint reads what is stored.

### `PUT /api/tracks/{track_id}/lyrics`

Auth: user token (admin workflow in the UI). Body: `{"lyrics": "..."}`.

```json
{"ok": true}
```

### `POST /api/play/{track_id}`

Auth: optional (attributed to the session user when present). Records a
play: increments `play_count`, appends to play history (powers the home
feed and admin trends).

```json
{"ok": true}
```

### `GET /api/duplicates`

No auth. Pairs of tracks with identical file hashes and near-identical
durations (< 2 s apart), sorted by title:

```json
[
  {"id1": 4, "id2": 7, "title": "Song", "artist": "Band", "album": "Album", "duration": 213.4, "file1": "/music/a.mp3", "file2": "/music/b.mp3"}
]
```

`[]` when the library has no duplicates.

---

## Browse

Album identity everywhere: **`(album, featured(COALESCE(NULLIF(album_artist,''), artist)))`**
- an album is its title plus its display artist (album artist if set);
- `featured()` strips a featured-artist suffix — `" ft. "`, `" ft "`,
  `" feat. "`, `" feat "`, `" featuring "` (case-insensitive, first marker
  wins): `"Korn ft. Ice Cube"` → `"Korn"`. One track tagged with a featured
  artist therefore stays inside its album instead of splitting it into a
  second album entry;
- artist listings (`/api/artists`, artist tracks, artist counts) use the
  **raw** key on purpose: `"Korn ft. Ice Cube"` remains its own artist
  entry, and album lookups accept either spelling of the artist.

### `GET /api/albums`

No auth. Query: `grouped` (`true`/`false`, default `false`).

- default: grouped by album **and** artist (two artists with the same album
  title get separate entries);
- `grouped=true`: grouped by album title alone.

**Response `200`** - bare array:

```json
[{"album": "Neon Circuits", "album_artist": null, "artist": "Vector Field", "cover_track_id": 2, "has_cover": 1, "track_count": 3}]
```

`cover_track_id` is a convenient track id for fetching cover art.

### `GET /api/albums/tracks`

No auth. Query: `album` (required), `artist` (recommended - without it the
result includes every track sharing the album *name*). Returns a bare array
of track objects ordered by disc/track number.

### `GET /api/artists`

No auth. Bare array:

```json
[{"artist": "Vector Field", "track_count": 3, "album_count": 1, "cover_track_id": 2}]
```

### `GET /api/artists/tracks`

No auth. Query: `artist` (required). Bare array of track objects.

### `GET /api/genres`

No auth. Bare array: `[{"genre": "Electronic", "track_count": 12, "album_count": 3}]`.

### `GET /api/genres/tracks`

No auth. Query: `genre` (required). Bare array ordered by album, disc,
track.

### `GET /api/artist-image/{artist_name}`

No auth. Wildcard path (URL-encode the name). Returns artist image bytes
(`image/jpeg`, cached 24 h) or an SVG placeholder (`image/svg+xml`,
cached 1 h) when none is cached - always HTTP 200 for known routes.

---

## Home and player

### `GET /api/home`

Token optional (anonymous gets empty user-specific sections).

```json
{
  "playlists": [],
  "recently_played": [],
  "recommended_albums": [],
  "recommended_artists": [],
  "recommended_tracks": []
}
```

Each value is an array (`playlists` of playlist objects, the rest of track
or artist objects as named).

### `GET /api/player/state`

Auth: user token. Full playback state for resume:

| Field | Type | Default when no state exists |
|---|---|---|
| `queue` | array (track ids/objects as saved) | `[]` |
| `current_index` | number | `-1` |
| `current_time` | number (seconds) | `0` |
| `shuffle` | bool | `false` |
| `repeat_mode` | string | `"off"` |
| `playback_speed` | number | `1.0` |
| `volume` | number | `0.7` |
| `shuffle_order` | array | `[]` |
| `shuffle_index` | number | `0` |

### `PUT /api/player/state`

Auth: user token. Body: any subset of the fields above (missing fields take
their defaults; non-finite numbers are rejected with `400`).

```json
{"ok": true}
```

### `DELETE /api/player/state`

Auth: user token. Clears the stored state. `{"ok": true}`.

### `GET /api/player/now-playing`

No auth. Summary of the current state's track:

```json
{"album": "Deep Current", "artist": "Tidal", "duration": 0.0, "id": 6, "title": "Salt and Static"}
```

With no player state every field is `null` (the object itself is always
returned):

```json
{"album": null, "artist": null, "duration": null, "id": null, "title": null}
```

---

## Playlists, folders, favorites, shares

All playlist mutations require the session of the **owner**; a missing or
not-owned playlist returns `404` (ownership failures never leak
existence).

### Endpoints

| Method + path | Auth | Body | Response |
|---|---|---|---|
| `GET /api/playlists` | user | - | array of `{"id", "name", "user_id", "folder_id", "created_at", "track_count"}` |
| `POST /api/playlists` | user | `{"name"}` | `{"id": 4, "name": "apidoc_tmp"}` |
| `DELETE /api/playlists/{id}` | user | - | `{"ok": true}` |
| `GET /api/playlists/{id}/tracks` | user or `?share=<token>` | - | array of track objects **plus `position`** (1-based) and `added_at` |
| `POST /api/playlists/{id}/tracks` | user (owner) | `{"track_id": 1}` | `{"ok": true}` |
| `DELETE /api/playlists/{id}/tracks/{track_id}` | user (owner) | - | `{"ok": true}` |
| `PUT /api/playlists/{id}/tracks/reorder` | user (owner) | `{"order": [track_id, ...]}` (full new order) | `{"ok": true}` |
| `PUT /api/playlists/{id}/folder` | user (owner) | `{"folder_id": 2}` or `{"folder_id": null}` | `{"ok": true}` |
| `GET /api/playlists/{id}/export` | user | - | `{"name", "username", "tracks": [...]}` |
| `POST /api/playlists/import` | user | `multipart/form-data`, field name **`file`** (playlist JSON) | `{"id": 6, "name": "..."}` |
| `GET /api/playlist-folders` | user | - | array of `{"id", "name", "user_id", "created_at"}` |
| `POST /api/playlist-folders` | user | `{"name"}` | `{"id": 2, "name": "apidoc_tmp"}` |
| `DELETE /api/playlist-folders/{id}` | user | - | `{"ok": true}` |

Playlist track example (note the two extra fields):

```json
{"added_at": "2026-12-20 11:53:00", "album": "Paper Planes", "artist": "Analog Kids", "id": 1, "position": 1, "title": "Slow Sunday"}
```

### Public share links

| Method + path | Auth | Body / params | Response |
|---|---|---|---|
| `POST /api/playlists/{id}/share` | user (owner) | - | `{"token": "XgOOdHgAwM-A_z0FnPTusg"}` (idempotent - reuses the existing token) |
| `GET /api/shared/{token}` | none | - | `{"name", "username", "tracks": [track + position]}` |
| `POST /api/albums/share` | user | `{"album": "...", "artist": "..."}` | `{"token": "..."}` |
| `DELETE /api/albums/share` | user | `{"album": "...", "artist": "..."}` | `{"ok": true}` |
| `GET /api/album-shared/{token}` | none | - | `{"album", "artist", "tracks": [...]}`; `404 {"detail": "Shared album not found"}` for unknown tokens |
| `GET /api/albums/share-status` | user | `?album=&artist=` | `{"shared": false, "token": null}` or `{"shared": true, "token": "..."}` |

Share pages are rendered for browsers at `/s/{token}` (playlist) and
`/a/{token}` (album); the JSON endpoints above are the API equivalent.

### Favorites

| Method + path | Auth | Response |
|---|---|---|
| `GET /api/favorites` | user | bare array of track objects |
| `POST /api/favorites/{track_id}` | user | `{"ok": true}` |
| `DELETE /api/favorites/{track_id}` | user | `{"ok": true}` |
| `GET /api/favorites/check/{track_id}` | user | `{"favorite": false}` |

---

## Streaming

### `GET /api/stream/{track_id}`

**No auth.** Query: `quality` - one of:

| `quality` | Codec | Bitrate | Notes |
|---|---|---|---|
| `original` | source file | as encoded | Served untouched |
| `high` (**default**) | Opus (libopus) in Ogg | 192 kbps | needs ffmpeg |
| `medium` | Opus in Ogg | 128 kbps | needs ffmpeg |
| `low` | Opus in Ogg | 96 kbps | needs ffmpeg |
| `voice` | Opus in Ogg | 64 kbps | needs ffmpeg |

Two modes, decided per request:

**1. Transcoded** (`quality != original` and `ffmpeg` found on the PATH via
`which ffmpeg`):

- `HTTP 200`, streamed (chunked), `Content-Type: audio/ogg`
- Headers: `x-transcoded: <quality>`, `Cache-Control: no-cache`,
  `Content-Disposition: inline`
- **`Range` is not honoured** in this mode - clients get the full stream;
  seeking means restarting the request
- Concurrency is capped (10 simultaneous ffmpeg jobs); on spawn failure the
  server falls back to mode 2

**2. Original** (`quality=original`, no ffmpeg, or fallback):

- Served from disk with native range support: `Accept-Ranges: bytes`,
  `206 Partial Content` + `Content-Range` for `Range` requests,
  `Last-Modified`
- `Content-Type` by extension: `mp3` -> `audio/mpeg`, `flac` ->
  `audio/flac`, `ogg`/`opus` -> `audio/ogg`, `m4a` -> `audio/mp4`, `wav` ->
  `audio/wav`, `wma` -> `audio/x-ms-wma`, `aac` -> `audio/aac`

```bash
# seekable request
curl -H 'Range: bytes=0-1048575' -o part.ogg \
  'http://localhost:8000/api/stream/42?quality=original'
# -> HTTP/1.1 206 Partial Content, content-range: bytes 0-1048575/8852
```

The chosen quality is remembered per browser in the web UI (Settings >
Stream Quality); API clients pass `quality` explicitly.

### `GET /api/cover/{track_id}`

No auth.

- Track with cover: `200`, `image/png`, `Cache-Control: public, max-age=86400`
- Missing track or no stored cover: `200` with an SVG placeholder,
  `image/svg+xml`, `Cache-Control: public, max-age=3600`

`cover_hash` on track objects can be appended as a query string for
cache-busting (`?v=<cover_hash>`).

### Downloads (authenticated)

All four require a valid session token - via the `token` header **or** a
`?token=` query parameter (players often cannot set headers):

| Endpoint | Parameters | Response |
|---|---|---|
| `GET /api/download/album` | `album` (required), `artist` (recommended) | `application/zip`, `Content-Disposition: attachment` |
| `GET /api/download/tracks-zip` | `ids` - comma-separated track ids, e.g. `ids=1,2,3` (empty list -> `400`) | same |
| `GET /api/download/track-zip/{track_id}` | - | same; e.g. `filename="Slow Sunday.zip"` |
| `GET /api/download/playlist/{playlist_id}` | - | same (owner or share context) |

```bash
curl -OJ -H "token: $TOKEN" \
  'http://localhost:8000/api/download/track-zip/1'
# content-type: application/zip
# content-disposition: attachment; filename="Slow Sunday.zip"
```

`401 Authentication required` without a token; `404` for unknown ids.
