# Moidify — recommendations & future work (kept for later)

These are NOT committed tasks; they are ideas to revisit when time permits.

Items that were already implemented during the Rust port are listed at the
bottom under "Done" so they are not re-proposed.

## Reliability / backend
- WebSocket (or SSE) progress for scanning, transcoding and lyrics fetching;
  the scan itself already runs in the background with a polling status route.
- Pluggable lyrics providers (LRCLIB, embedded tags, manual) with confidence
  scoring and caching. LRCLIB throttling (300 ms gap + Retry-After backoff)
  is already implemented in `src/services/lyrics.rs`.
- Richer metadata via MusicBrainz/Discogs + album/artist images.
- Multi-user permissions, sharing, and collaborative playlists.
- ffmpeg tier caching and on-the-fly transcode profiles; avoid re-transcoding.
- Metrics/observability (Prometheus/tracing subscribers) and richer health checks.
- Automated integration tests against real Subsonic clients (Sonixd, Sublime,
  Symfonium, DSub).

## Frontend / UX
- Mobile/PWA + offline cache.
- Lyrics editor improvements and source attribution.
- Continue the visual refresh (remaining views, empty states).

## Architecture
- Separate API (axum) and scanner into worker processes communicating via a queue.
- Centralize error handling and consistent JSON shapes; reduce `unwrap`/`expect`.
- Add DB migrations versioning (today `src/db/schema.rs` only appends missing
  columns) and backup/restore commands.

## Subsonic
- Keep id/SQL parity with Python; verify against real clients.
- Investigate empty-list omission vs. clients expecting arrays.

## Lyrics normalization
- Add a lyrics manager that normalizes LRC/Lyricsfile pauses: merge
  consecutive empty/silence lines and implicit gaps between lines into a
  single silence row, so the player shows one stable pause instead of
  flickering or duplicate silences.

## Done (was recommended earlier, now implemented)
- Background scan instead of blocking the request handler (`src/state.rs`
  scan status + `/api/admin/scan-status`).
- LRCLIB throttling and Retry-After handling.
- Runtime install path instead of the compile-time
  `env!("CARGO_MANIFEST_DIR")` (`config::base_dir()`, Phase 5 — `env!`
  remains only as a last-resort fallback).
- Progress/desync fixes and the word-level (SpicyLyrics-style) lyrics
  animation + overlapping duet lines in Cinema View (Phase 6 frontend pass).
