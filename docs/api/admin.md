# Admin API

Every `/api/admin/*` endpoint. Back to [index](../README.md).

## Auth

All endpoints require a valid session token with **admin rights**, sent in
the `token` header (same as the rest of the JSON API). Non-admin sessions
get `403`; missing/invalid tokens get `401` - see [errors.md](errors.md).

Unless stated otherwise, requests are `GET` (read) or `POST` (mutate) with
an empty or JSON body, and successful mutations answer `{"ok": true}`.

## Library and scanning

### `GET /api/admin/scanner` and `POST /api/admin/rescan`

Scanner state. `POST` (empty JSON body) triggers a full rescan and returns
the same shape:

```json
{"errors": [], "files_found": 6, "files_imported": 6, "last_scan": "2026-12-20 12:53:00", "running": false}
```

`last_scan` is a UTC `YYYY-MM-DD HH:MM:SS` string or `null`.

### `GET /api/admin/schedule-rescan` and `POST /api/admin/schedule-rescan`

`GET` reads the periodic-rescan configuration:

```json
{"interval_hours": 0.0, "last_scan": null}
```

`POST` sets it. Body: `{"interval_hours": 24}` (hours, `>= 0`, `0` =
disabled). Response: `{"interval_hours": 24.0, "ok": true}`; `400
Interval must be >= 0` for negatives.

### `POST /api/admin/re-extract-covers`

Re-extracts cover art for the whole library. Returns a job/scan status
object.

### Lyrics endpoints

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/lyrics/scan-all` | POST | empty | starts background scan; poll `scan-status` |
| `/api/admin/lyrics/scan-status` | GET | - | `{"done": false, "errors": 0, "found": 0, "running": false, "scanned": 0, "status": "idle", "total": 0}` (`status`: `idle` / running states) |
| `/api/admin/tracks/{track_id}/lyrics/fetch` | POST | none (path only) | `{"ok": true, "lyrics": null}` - `lyrics` holds the fetched text when LRCLIB found one |
| `/api/admin/tracks/{track_id}/lyrics-upload` | POST | `multipart/form-data`, first field = the `.lrc`/text file | JSON status object |

### Track maintenance

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/tracks/{track_id}` | DELETE | - | `{"deleted": 42}` - removes the database row **and the audio file on disk** (missing file is tolerated) |
| `/api/admin/tracks/{track_id}/lyrics` | DELETE | - | `{"ok": true}` - clears stored lyrics |
| `/api/admin/tracks/{track_id}/metadata` | PATCH | partial track fields, all optional: `title`, `artist`, `album_artist`, `album`, `genre`, `year`, `track_number`, `disc_number` | `{"ok": true, "updated": ["title = ?"]}` - `updated` lists the applied column assignments (only provided fields change) |

### Browse helpers (admin views)

| Endpoint | Method | Response |
|---|---|---|
| `/api/admin/albums` | GET | array of `{"album", "artist", "has_cover", "total_duration", "track_count"}` |
| `/api/admin/albums/{album_name}` | GET | array of simplified tracks: `{"album", "artist", "duration", "has_cover", "id", "title", "track_number"}` |
| `/api/admin/artists` | GET | array of `{"album_count", "artist", "total_duration", "track_count"}` |
| `/api/admin/search-album?q=` | GET | **YouTube search proxy** (yt-dlp) for import picking: array of `{"duration", "thumbnail", "title", "uploader", "url", "view_count"}` |

### Uploads

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/upload` | POST | `multipart/form-data`; first field carries the audio file (filename taken from the part) | JSON with imported entries |
| `/api/admin/upload-json` | POST | JSON `{"files": [{"name": "song.mp3", "data": "<base64 audio>"}]}` - `name` may be a relative path (`Album (1999)/01 - Track.mp3`, kept as subfolders under the music dir; absolute paths and `..` are rejected) or a `.zip` archive that is extracted server-side (entry paths validated the same way, `__MACOSX`/`._*` junk skipped, audio entries magic-sniffed, expansion capped at `max_upload_size`). Multiple files allowed; body cap scales with `max_upload_size` | `{"imported": ["song.mp3"]}` - one entry per file: the filename on success, `filename: error - reason` on failure; archives report `album.zip: extracted N file(s)` |

### URL imports (async jobs)

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/import-url` | POST | `{"url": "...", "format": "mp3"}` (`format` optional, default `mp3`) | `{"job_id": "...", "status": "queued"}` |
| `/api/admin/import-album` | POST | `{"url": "...", "artist": "...", "album": "...", "format": "mp3"}` (`format` optional) | `{"job_id": "...", "status": "queued"}` |
| `/api/admin/import-status/{job_id}` | GET | - | `{"status": "queued", "progress": 0.0, "title": null, "error": null}` |

Poll `import-status` until `status` is terminal; `error` carries the failure
message. Imports shell out to the `yt-dlp` binary.

## Users and security

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/users` | GET | - | array of `{"created_at", "email", "id", "is_admin", "username"}` |
| `/api/admin/users` | POST | `{"username", "password", "is_admin": false}` | `{"ok": true, "username": "...", "is_admin": false}`; `400` if the name is taken; password policy applies |
| `/api/admin/users/{user_id}` | DELETE | - | `{"ok": true, "username": "..."}`; `404` unknown id |
| `/api/admin/users/{user_id}/admin` | POST | `{"is_admin": true}` | `{"ok": true, "username": "...", "is_admin": true}` |
| `/api/admin/users/{user_id}/password` | POST | `{"password": "..."}` | `{"ok": true, "username": "..."}` |
| `/api/admin/users/{user_id}/unlock` | POST | empty | `{"ok": true}` (clears failed-login lockout) |
| `/api/admin/users/{user_id}/sessions` | GET | - | array of `{"created_at", "expires_at", "token", "user_id"}` (`expires_at` = unix seconds) |
| `/api/admin/users/{user_id}/sessions` | DELETE | - | `{"ok": true, "message": "All sessions revoked"}` - revokes every session of that user |
| `/api/admin/failed-logins` | GET | - | array of failed-login records (empty when none) |

Root-admin protection: the bootstrap administrator account cannot be
demoted or deleted through these endpoints.

### Registration control

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/admin/registration-status` | GET | - | `{"registration_open": true}` |
| `/api/admin/registration-toggle` | POST | none (flips the current value) | `{"registration_open": false}` |

## Stats and system

| Endpoint | Method | Response (captured) |
|---|---|---|
| `/api/admin/stats` | GET | `{"albums": 3, "artists": 3, "disk_usage_bytes": 53170, "total_duration": 0.0, "tracks": 6}` |
| `/api/admin/dashboard` | GET | `{"disk_by_format": [{"bytes": 53170, "format": "MP3"}], "disk_free": 331352055808, "genres": [{"count": 6, "genre": "Unknown"}], "monthly_adds": [{"count": 6, "month": "2026-12"}], "plays_per_day": [{"count": 38, "day": "2026-12-19"}], "total_users": 1, ...}` |
| `/api/admin/listening-trends` | GET | `{"by_day": [{"count": 38, "day": "Sat"}], "by_hour": [{"count": 12, "hour": 0}]}` |
| `/api/admin/plays` | GET | `{"top_albums": [{"album": "...", "artist": "...", "play_count": 24}], "top_artists": [{"artist": "...", "play_count": 24}], ...}` |
| `/api/admin/resources` | GET | `{"disk": {"free_bytes", "music_dir", "total_bytes", "used_bytes"}, "process": {"cpu_percent", "rss_bytes", "threads", "uptime_seconds"}}` |
| `/api/admin/server-info` | GET | `{"base_dir", "music_dir", "mutagen_version", "platform", "process_uptime", ...}` |
| `/api/admin/db/stats` | GET | `{"db_size_bytes": 147456, "db_size_display": "144.0 KB", "play_history_count": 39, "playlist_count": 0, "track_count": 6, "user_count": 1}` |
| `/api/admin/db/integrity` | GET | `{"ok": true, "result": "ok"}` |
| `/api/admin/db/vacuum` | POST | empty; runs SQLite `VACUUM`, returns JSON status |

Dashboards may gain fields over time (stability contract: additive only).

## Last.fm

These live under `/api/lastfm/*` but follow the same auth rules as admin
endpoints in practice only where noted - **all five require a user session**
(`token` header), not admin rights.

| Endpoint | Method | Body | Response |
|---|---|---|---|
| `/api/lastfm/status` | GET | - | `{"connected": false}` or `{"connected": true, "username": "..."}` - never 401 when unauthenticated |
| `/api/lastfm/connect` | POST | `{"username": "...", "password": "..."}` (Last.fm credentials) | `{"ok": true, "username": "..."}`; `400 Last.fm API not configured on server` when keys are missing |
| `/api/lastfm/disconnect` | POST | empty | `{"ok": true}` |
| `/api/lastfm/now-playing` | POST | `{"artist", "track", "album"?, "duration"?}` | `{"ok": true}` or the error shape below |
| `/api/lastfm/scrobble` | POST | `{"artist", "track", "album"?, "timestamp"?, "duration"?}` | `{"ok": true}` or the error shape below |

**Last.fm exception to the error envelope:** upstream failures return
HTTP 200 with

```json
{"error": 999, "message": "human-readable cause"}
```

The server needs `MOIDIFY_LASTFM_KEY` / `MOIDIFY_LASTFM_SECRET` (or the
`config.json` equivalents) before `connect` can succeed.
