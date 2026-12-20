# Errors API

How failures look across the JSON API. Back to [index](../README.md).

## Error envelope

Every non-2xx response of the regular JSON API (`/api/*`, `/health`) is:

```json
{"detail": "human-readable message"}
```

The `detail` string is meant for end users and logs; clients should branch
on the **HTTP status**, not on the message text (messages may be reworded).

Two documented exceptions:

- **Subsonic** (`/rest/*`) uses its own envelope and HTTP 200 for failures -
  see [subsonic.md](subsonic.md).
- **Last.fm endpoints** return `{"error": 999, "message": "..."}` with
  HTTP 200 when the upstream call fails - see [admin.md](admin.md#lastfm).

## Status codes

| Status | Meaning | Typical `detail` | Typical cause |
|---|---|---|---|
| 400 | Validation or state error | `Username is required`, `Password must be at least 8 characters`, `Current password is incorrect`, `Username already taken`, `Setup already completed` | Bad request body, password policy, wrong current password, duplicate name |
| 401 | Not authenticated | `Authentication required`, `Not logged in`, `Invalid credentials` | Missing/invalid/expired `token` header; wrong login credentials |
| 403 | Authenticated but forbidden | `Registration is disabled`, `Forbidden` | Non-admin calling `/api/admin/*`; registration closed; stream path outside the music dir |
| 404 | Not found | `Track not found`, `File not found on disk`, `User not found` | Unknown id, deleted file. Ownership failures on playlists also return 404 (existence is never leaked) |
| 409 | Conflict | - | Reserved; duplicate names currently surface as 400 |
| 413 | Payload too large | upload size message | Upload exceeds `MOIDIFY_MAX_UPLOAD_SIZE` (or the runtime `settings` override) |
| 415 | Unsupported media type | media type message | Upload with the wrong content type |
| 429 | Rate limited or locked out | see table below | Too many failed attempts |
| 500 | Server error | `Internal server error` | Unexpected failure; details go to the server log, not the client |

## Rate limiting and lockout

All counters count **failed attempts only** - successful calls never consume
budget. There is **no `Retry-After` header**; clients must back off on their
own.

| Surface | Limit | Window | Response |
|---|---|---|---|
| `POST /api/auth/login` per username | 10 failed | 15 min | `429` `Too many login attempts. Try again later.` |
| `POST /api/auth/login` per IP | 30 failed | 15 min | `429` `Too many login attempts. Try again later.` |
| Account lockout (per username) | 5 failed logins | until expiry | `429` `Account locked. Try again in N seconds.` |
| `POST /api/auth/register` per username | 3 | 1 hour | `429` `Too many registration attempts. Try again later.` |
| `POST /api/auth/register` per IP | 20 | 1 hour | `429` `Too many registration attempts. Try again later.` |
| Subsonic auth per username | 30 failed | 15 min | Subsonic error `40` (HTTP 200) |

**Lockout escalation:** once a username reaches 5 failed logins it is locked
for 30 minutes; each additional failure doubles the delay (1 h, 2 h, 4 h, ...)
up to a maximum of 24 hours. A successful login resets both the counter and
the lock. Admins can clear it with
`POST /api/admin/users/{user_id}/unlock` ([admin.md](admin.md)).

## Client guidance

| Status | What a client should do |
|---|---|
| 400 | Fix the request; do not retry as-is |
| 401 | Re-authenticate once (refresh token or re-login); if it fails again, prompt for credentials |
| 403 | Show "not permitted"; do not retry |
| 404 | Remove the item from local state |
| 413 / 415 | Check size/content type before uploading |
| 429 | Exponential backoff; for `Account locked` wait at least the seconds named in `detail` |
| 500 | Log, retry with backoff, do not hammer |
