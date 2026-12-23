# Moidify documentation

Everything about how the server works and how to build a client against it.

| Document | Contents |
|---|---|
| [api/](api/) | Endpoint reference (below) |
| [architecture.md](architecture.md) | How the server is put together: modules, request pipeline, database, scanner, transcoding |
| [configuration.md](configuration.md) | Environment variables, `config.json`, install layout |
| [clients.md](clients.md) | Step-by-step guide for writing a native client (auth, streaming, paging, errors) |

## API reference

| File | Covers |
|---|---|
| [api/errors.md](api/errors.md) | Error envelope, status codes, rate limiting, lockout |
| [api/core.md](api/core.md) | Auth/sessions, tracks, browse, home, player, playlists, favorites, shares, streaming, downloads |
| [api/admin.md](api/admin.md) | Admin dashboard, library, users, uploads, URL imports, lyrics, DB maintenance, Last.fm |
| [api/subsonic.md](api/subsonic.md) | The Subsonic `/rest/*.view` surface (23 endpoints) and its auth modes |

Every endpoint below the HTML pages (`/`, `/setup`, `/admin`, `/s/{token}`,
`/a/{token}`, `/track/{id}`) and the static assets under `/static/` is
covered by these files. The HTML pages are a web UI, not an API - do not
scrape them.

---

## API stability contract

This section is the promise client authors may rely on. It applies to
everything documented in `api/`.

**Server version:** `3.1.0` (`version.txt`, `Cargo.toml`, and
`GET /api/version` -> `{"version": "3.1.0"}`).

### What will not change within a major version

1. **Documented endpoints keep their path and method.** No renaming, no
   moving, no removal.
2. **Documented request parameters keep their name and meaning.** New
   optional parameters may be added; existing ones keep working with the
   same defaults.
3. **Documented response fields keep their name and meaning.** New fields
   may be added to any response at any time.
4. **The auth scheme stays as documented**: the `token` header issued by
   `POST /api/auth/login`, plus the separate Subsonic auth modes.
5. **The error envelope stays `{"detail": "<message>"}`** for the regular
   JSON API, and the documented status codes keep their meaning.
6. **The stream quality names** (`original`, `high`, `medium`, `low`,
   `voice`) keep their meaning; `high` stays the default.

### What may change freely

- Anything not documented here (internal endpoints, HTML pages, `/static/`
  layout, log formats).
- The *content* of list responses (which albums exist, sort order of
  recommendations, wording of `detail` messages).
- New fields, new endpoints, new optional parameters.
- Performance, caching headers, and compression.

### What counts as a breaking change

Removing/renaming an endpoint or field, changing a field's type, changing a
default, changing which status code an error returns, or changing the auth
scheme. Breaking changes require a **major version bump** in `version.txt`
and a note in this file describing the migration.

### Deprecation policy

Before anything documented here is removed it is marked `Deprecated` in its
endpoint section for at least one minor release, with the replacement named.
Deprecated endpoints keep working during that period.

### Rules for client implementations

- **Ignore unknown fields.** Responses will gain fields; that is not a
  reason to fail parsing.
- **Treat unknown enum-like values as "unknown"**, not as an error (for
  example a stream quality or a track flag you do not recognise).
- **Do not rely on array ordering** unless a file states the sort order.
- **Do not depend on undocumented endpoints** - they can change at any time.
- **Check `GET /api/version`** if you need to feature-detect (compare
  major.minor).

---

## Conventions used by every endpoint file

| Topic | Rule |
|---|---|
| Base URL | `http://<host>:8000` (configurable via `MOIDIFY_PORT` / `config.json`) |
| Encoding | UTF-8 JSON for requests and responses |
| Field naming | `snake_case`; object keys are serialized alphabetically (irrelevant to clients) |
| Optional fields | May be present as `null` or omitted entirely; handle both |
| Timestamps | `"YYYY-MM-DD HH:MM:SS"` in UTC for `created_at`-style fields; unix seconds for session expiry and `expires_at`; Subsonic uses unix seconds where applicable |
| Paging | `?limit=&offset=` where supported. `limit <= 0` means "everything", positive limits are capped at 10000, negative `offset` is clamped to 0 |
| Envelope | List responses carry their own paging keys, e.g. `{"limit":..,"offset":..,"total":..,"tracks":[..]}` |
| Auth | Header `token: <64-hex>` (header name is case-insensitive), obtained from `POST /api/auth/login`; sessions last 30 days unless logged out |
| Errors | HTTP status + `{"detail": "..."}` - see [api/errors.md](api/errors.md) |
| CORS | Off by default; enable with `MOIDIFY_CORS_ORIGINS`. Native clients are unaffected |

## Auth quickstart

Most read endpoints (track lists, browse, streaming, cover art, the home
feed) work **without** a token - the server allows anonymous browsing by
default. A token is required for anything tied to a user (playlists you
write, favorites, player state) and for **every** `/api/admin/*` endpoint.
Each endpoint section states its auth requirement explicitly.

```bash
# 1. Log in (the first account is created in the setup wizard at /setup)
TOKEN=$(curl -s -X POST http://localhost:8000/api/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"..."}' | jq -r .token)

# 2. Call an authenticated endpoint
curl -s 'http://localhost:8000/api/tracks?limit=5' -H "token: $TOKEN"

# 3. Log out when done (revokes the session server-side)
curl -s -X POST http://localhost:8000/api/auth/logout -H "token: $TOKEN"
```

Audio streaming works without a token as well - see
[api/core.md](api/core.md#streaming).

New to client development? Read [clients.md](clients.md) next.
