# Writing a native client

A practical path from zero to a working Moidify client, in any language.
Endpoint details live in [api/](api/); the guarantees live in the
[stability contract](README.md#api-stability-contract).

## Step 0 - pick your API surface

Moidify exposes two APIs:

| Surface | Use it when |
|---|---|
| **JSON API** (`/api/*`) | You want the full feature set: playlists, favorites, home feed, lyrics, uploads, admin. This is what the web UI uses. |
| **Subsonic API** (`/rest/*.view`) | You are building an audio player and want a *standard* with existing client libraries, wide format support, and simple token auth. Most third-party Subsonic clients work against Moidify unchanged. |

You can mix them: Subsonic for playback, JSON API for extras. Both are
covered by the same stability contract.

## Step 1 - reach the server

```bash
curl -s http://localhost:8000/health          # {"status":"ok"}
curl -s http://localhost:8000/api/version     # {"version":"3.1.0"}
```

`GET /health` is unauthenticated and cheap - use it as your liveness probe.
Store the version: it is what you compare against when you need to
feature-detect.

## Step 2 - first-run setup

A fresh server has no accounts. Ask before assuming:

```bash
curl -s http://localhost:8000/api/setup/status
# {"setup_needed":true,"has_admin":false}
```

When `setup_needed` is `true`, an admin must complete `POST /api/setup/init`
(username + password). The password policy is: **8-128 characters,
containing a lowercase letter, an uppercase letter, a digit and one of
`!@#$%^&*(),.?"':{}|<>_-`** - in practice a client should tell the user to
open `/setup` in a browser rather than implement the wizard itself. After
that the API is ready.

## Step 3 - authenticate

```bash
curl -s -X POST http://localhost:8000/api/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"..."}'
# {"token":"<64 hex>","user":{"id":1,"username":"admin","is_admin":true,...}}
```

- Send the token on every authenticated request as the **`token` header**
  (name is case-insensitive). It is not a query parameter and not a cookie.
- Sessions last **30 days**; `POST /api/auth/logout` revokes the current
  one, `POST /api/auth/logout-all` revokes every session of the user.
- On **401** treat the token as dead: re-prompt for credentials (or re-run
  your stored-credential login) and retry once.
- Store credentials or tokens in your platform's secure store; the token
  grants full account access.
- `GET /api/auth/me` is a cheap way to validate a stored token.

Read endpoints (track lists, browse, home feed, streaming) work **without**
a token - anonymous clients are supported. Writes tied to a user (playlists,
favorites, player state) and all `/api/admin/*` endpoints need one.

## Step 4 - browse and page

```bash
curl -s 'http://localhost:8000/api/tracks?limit=50&offset=0' -H "token: $TOKEN"
```

- Paging keys come back in the envelope:
  `{"limit":50,"offset":0,"total":123,"tracks":[...]}`
- `limit <= 0` means "no paging, return everything"; positive limits are
  capped at **10000**; a negative `offset` is clamped to `0`.
- Fields are `snake_case`; optional fields may be `null` **or absent** -
  handle both.
- Timestamps of the form `created_at` are UTC strings
  (`"2026-12-19 00:27:29"`); session expiry is unix seconds.

Typical first screens: `GET /api/home` (feed), `GET /api/albums`,
`GET /api/artists`, `GET /api/genres` - all in [api/browse.md](api/browse.md).

## Step 5 - stream audio

```bash
curl -s -o song.ogg -H 'Range: bytes=0-1048575' \
  'http://localhost:8000/api/stream/42?quality=high'
```

- **`?quality=`** = `original` (untouched source file) or a transcoded tier:
  `high` (192k, default), `medium` (128k), `low` (96k), `voice` (64k).
  Transcoded tiers are **Opus in an Ogg container**; `original` keeps the
  source format (MP3/FLAC/...). Without ffmpeg on the server, everything is
  served as `original`.
- **`Range` is supported**: `206 Partial Content` + `Accept-Ranges: bytes`
  for `original`, which is what makes seeking work. Use it; do not download
  a whole file to start playback.
- No token is required for streaming.
- Cover art: `GET /api/cover/{track_id}` (and `cover_hash` on track objects
  for cache-busting).

Practical advice: prefer `quality=original` when the client can play the
source format (no server CPU cost, full seek fidelity), and fall back to a
transcoded tier when it cannot (e.g. a client without FLAC support).

## Step 6 - handle errors like the server does

Every JSON API error is an HTTP status plus:

```json
{"detail": "human-readable message"}
```

| Status | Meaning | What to do |
|---|---|---|
| 400 | Validation failed (bad params, weak password) | Fix the request; do not retry blindly |
| 401 | Missing/invalid/expired token | Re-authenticate, retry once |
| 403 | Authenticated but not allowed (non-admin calling `/api/admin/*`) | Show "not permitted" |
| 404 | Unknown id/path | Drop the item from your list |
| 409 | Conflict (e.g. duplicate username) | Surface the `detail` |
| 413 / 415 | Upload too large / wrong media type | Check before uploading |
| 429 | Too many failed logins | Back off exponentially (the server sends **no** `Retry-After`; wait and retry later) |
| 500 | Server-side failure | Log `detail`, retry with backoff, do not hammer |

Full table and the lockout rules: [api/errors.md](api/errors.md).

## Step 7 - the rest of the feature set

- **Resume playback**: `GET/PUT /api/player/state` stores position per user.
- **Favorites and playlists**: [api/playlists.md](api/playlists.md).
- **Lyrics**: `GET /api/tracks/{id}/lyrics` (synced lines when available).
- **Share links**: a playlist/album share token renders at `/s/{token}` /
  `/a/{token}` (HTML) and is readable via the JSON API.
- **Admin operations**: [api/admin.md](api/admin.md) - only if your client
  is an admin tool.

## Checklist for a new client

- [ ] Probe `GET /health` and record `GET /api/version`
- [ ] Handle `setup_needed` before login
- [ ] Send the `token` header (not a query param, not a cookie)
- [ ] Re-authenticate once on 401; back off on 429
- [ ] Ignore unknown JSON fields; tolerate `null` **and** missing optionals
- [ ] Page with `limit`/`offset`, respect `total`, never assume `limit=0` is safe on huge libraries
- [ ] Use `Range` requests for seeking; pick `quality` by codec support
- [ ] Cache cover art by `cover_hash`
- [ ] Log out on user sign-out (`/api/auth/logout`)
- [ ] Nothing outside the documented contract is required

## Verifying against a local server

```bash
git clone https://github.com/Moid-M/moidify.git && cd moidify
./start.sh                     # debug build on http://localhost:8000
# create the admin account in /setup, drop files into ./music
```

The test suite (`cargo test`) exercises every contract documented here; if
your client disagrees with the docs, the docs win - please open an issue.
