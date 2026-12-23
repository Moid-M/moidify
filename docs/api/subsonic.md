# Subsonic API

The standard Subsonic REST surface (`/rest/*.view`) - the recommended API for
audio players. Back to [index](../README.md).

## Overview

- **23 endpoints** under `/rest/`, e.g. `GET /rest/ping.view`.
- The `.view` suffix is optional (it is stripped); `/rest/ping` works too.
- Requests may use `GET` or `POST`, all parameters in the query string.
- Response format: `f=xml` (**default**), `f=json`, or `f=jsonp` with
  `callback=<name>`.
- **Failures are HTTP 200** with `status="failed"` in the envelope (the
  Subsonic convention). Only malformed required parameters (missing `id`
  where mandatory) return HTTP 422 with a FastAPI-style `{"detail": [...]}`
  body.
- Protocol version reported by the server: **1.16.1**.

## Envelopes

Success, JSON (`f=json`):

```json
{"subsonic-response": {"status": "ok", "version": "1.16.1"}}
```

Success, XML (default when `f` is omitted):

```xml
<?xml version='1.0' encoding='UTF-8'?>
<subsonic-response status="ok" version="1.16.1" xmlns="http://subsonic.org/restapi">
  ...
</subsonic-response>
```

Failure, JSON (captured from the server):

```json
{"subsonic-response": {"error": {"code": "40", "message": "Wrong username or password"}, "status": "failed", "version": "1.16.1"}}
```

Note: in JSON the `code` is a **string**; in XML it is an attribute.

## Authentication

All parameters travel in the query string. The server tries these branches
**in order** and returns error `40` if none succeeds:

| # | Mode | Parameters | How it verifies |
|---|---|---|---|
| 1 | Username required | `u` | Empty/missing `u` fails immediately |
| 2 | Hex password | `p=enc:<hex(password)>` | Decodes hex, then PBKDF2-compares |
| 3 | Token (standard) | `u`, `t`, `s` | `t` must equal `MD5(password + salt)` (lowercase hex); compared against the stored Fernet-encrypted password copy |
| 4 | Token (legacy name) | `u`, `token`, `s` | Same as `t`, under the alternate parameter name |
| 5 | Plaintext | `u`, `p` | PBKDF2-verify of the plaintext (also backfills the encrypted copy so later token auth works) |

Additional rules:

- **Rate limit:** 30 *failed* attempts per username per 15 minutes ->
  error `40`. Successful calls do not count (a deliberate fix over the
  Python server, which locked out working clients).
- **`ping` and `getAvatar` do not require authentication.**
- Example token computation:

```bash
SALT="$(head -c16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
T="$(printf '%s%s' 'YOUR_PASSWORD' "$SALT" | md5sum | cut -d' ' -f1)"
curl -s "http://localhost:8000/rest/ping.view?u=YOUR_USERNAME&t=$T&s=$SALT&f=json"
```

## Identifiers

| Entity | Format | Example |
|---|---|---|
| Song | Plain database id (decimal string) | `42` |
| Artist (directory) | `ar_` + first 12 hex chars of `md5(artist_name)` | `ar_899894a0846e` |
| Album (directory) | `al_` + first 12 hex chars of `md5("{album}_{artist}")` where *artist* = `MIN(COALESCE(NULLIF(album_artist,''), artist))` over the album's tracks; albums are grouped by the featured-normalised key (featured suffixes stripped — see Browse in `core.md`), so a single id covers the whole album | `al_7f97e0a6bf2d` |
| Playlist | Plain database id | `7` |

## Error codes

| Code | Meaning | Returned when |
|---|---|---|
| `10` | Missing track id | `scrobble` with absent or non-numeric `id`/`trackId` |
| `40` | Wrong username or password | Any auth failure, including rate limiting |
| `70` | Data not found | Referenced entity does not exist |
| HTTP 422 | Missing required parameter | `id` absent on endpoints that mandate it (FastAPI-compatible `detail` array) |

Quirk kept from Python: `scrobble`/`star` with a *syntactically valid but
unknown* track id raises the database foreign-key error -> HTTP 500.

## Endpoints - session

| Endpoint | Auth | Parameters | Response element |
|---|---|---|---|
| `GET /rest/ping.view` | none | - | `subsonic-response` (ok) |
| `GET /rest/getLicense.view` | yes | - | `license` |
| `GET /rest/scrobble.view` | yes | `id` or `trackId` (decimal) | ok; increments `play_count`, appends play history |
| `GET /rest/star.view` | yes | `id` (song id) | ok; adds to favorites |
| `GET /rest/unstar.view` | yes | `id` (song id) | ok; removes from favorites |
| `GET /rest/getStarred.view` | yes | - | `starred` with `song` children |
| `GET /rest/getRandomSongs.view` | yes | `size` (default 10) | `randomSongs` with `song` children |
| `GET /rest/getNowPlaying.view` | yes | - | `nowPlaying` |

## Endpoints - browsing

| Endpoint | Auth | Parameters | Response element |
|---|---|---|---|
| `GET /rest/getMusicFolders.view` | yes | - | `musicFolders` (the configured music dir) |
| `GET /rest/getIndexes.view` | yes | - | `indexes` -> `index` (letter) -> artist children |
| `GET /rest/getMusicDirectory.view` | yes | `id` (required, `ar_`/`al_`) | `directory` with `child` entries |
| `GET /rest/getArtists.view` | yes | - | `artists` -> `artist` -> nested `album` children |
| `GET /rest/getArtist.view` | yes | `id` (`ar_...`) | `artist` with `album` children |
| `GET /rest/getAlbum.view` | yes | `id` (`al_...`) | `album` with `song` children |
| `GET /rest/getSong.view` | yes | `id` (song id) | `song` |
| `GET /rest/search3.view` | yes | `query` (default `""`), `artistCount` / `albumCount` / `songCount` (each default 20) | `searchResult3` (`totalHits` = song hits) with artist/album/song children |
| `GET /rest/getAlbumList2.view` | yes | `type`, `size` (default 50), `offset` (default 0) | `albumList2` with `album` children |
| `GET /rest/getPlaylists.view` | yes | - | `playlists` with `playlist` children |
| `GET /rest/getPlaylist.view` | yes | `id` (playlist id) | `playlist` with `entry` children |

`getAlbumList2` `type` values:

| `type` | Ordering |
|---|---|
| `newest`, `recent` | by `created_at` descending |
| `alphabeticalByName` | by album title |
| `alphabeticalByArtist` | by displayed artist (album artist fallback) |
| `frequent` | by `play_count` descending |
| anything else / omitted | random |

## Endpoints - media

| Endpoint | Auth | Parameters | Behaviour |
|---|---|---|---|
| `GET /rest/stream.view` | yes | `id` (required) | Serves the **original file**: `Range` supported (`206` + `Accept-Ranges: bytes`), `Content-Type` per extension, `Content-Disposition: inline`. Transcoding parameters (`maxBitRate`, `format`, ...) are **not read** - the original is always returned |
| `GET /rest/download.view` | yes | `id` (required) | Same as `stream` but intended for download |
| `GET /rest/getCoverArt.view` | yes | `id` (required); `size` accepted but **ignored** | Cover image bytes (`image/png` for extracted covers) |
| `GET /rest/getAvatar.view` | none | - | Always `204 No Content` (no avatars are stored) |

Example (`f=json`, valid token):

```bash
curl -s "http://localhost:8000/rest/stream.view?u=admin&t=$T&s=$SALT&id=1"
# HTTP 200, content-type: audio/mpeg, accept-ranges: bytes, content-length: 8852
```

## Divergences from the Python server (deliberate, tested)

1. Nested lists are real XML elements / JSON arrays. The Python server
   stringified them into attributes, so listing endpoints returned nothing
   usable.
2. The rate limiter counts failed attempts only (see Authentication).
3. `star` works: the Python version selected a non-existent `id` column and
   returned 500 for every call.

Unknown query parameters are ignored everywhere (Subsonic clients may send
many that Moidify does not implement).
