//! Lyrics fetching — LRCLIB (word-synced Lyricsfile preferred, then
//! LRC line-sync, then plain) with embedded-tag fallback helpers.
//!
//! LRCLIB rules honored: sequential requests with a 300 ms gap, User-Agent
//! set, and `Retry-After` respected on 429/503 — including an actual retry
//! (Phase 5: the old code slept out `Retry-After` and then gave up, paying
//! the delay for nothing).

use std::time::{Duration, Instant};

use lofty::file::TaggedFileExt;
use serde::Deserialize;

/// LRCLIB asks for 200–500 ms between requests.
const LRCLIB_GAP: Duration = Duration::from_millis(300);
/// Phase 5: how many times a throttled request is retried before giving up.
const LRCLIB_ATTEMPTS: u32 = 3;
/// Hard cap on any single backoff so one slow endpoint can't stall a caller
/// (an on-demand lyrics fetch must stay interactive).
const LRCLIB_MAX_BACKOFF: Duration = Duration::from_secs(5);

static LAST_REQUEST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

#[derive(Deserialize, Default)]
struct LyricsFile {
    #[serde(default)]
    lines: Vec<LyricsLine>,
}

#[derive(Deserialize, Default)]
struct LyricsLine {
    #[serde(default)]
    text: String,
    #[serde(default)]
    start_ms: Option<u64>,
    #[serde(default)]
    words: Vec<LyricsWord>,
}

#[derive(Deserialize, Default)]
struct LyricsWord {
    #[serde(default)]
    text: String,
    #[serde(default)]
    start_ms: u64,
}

/// Phase 5: reserve the next request slot, then sleep until it arrives.
///
/// The old version read the timestamp, **dropped the lock**, slept, and only
/// then wrote a new timestamp — concurrent callers all computed the same
/// delay and went out together, defeating the throttle entirely. The slot is
/// now reserved while the lock is held; the guard is dropped before the
/// `.await` (holding a `std::sync::Mutex` guard across a yield point would
/// make the future non-`Send`).
async fn throttle() {
    let wait = {
        let mut guard = LAST_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let slot = match *guard {
            Some(prev) => prev
                .checked_add(LRCLIB_GAP)
                .filter(|earliest| *earliest > now)
                .unwrap_or(now),
            None => now,
        };
        *guard = Some(slot);
        slot.saturating_duration_since(now)
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
}

/// Phase 5: `Retry-After` is delta-seconds *or* an HTTP-date; anything we
/// can't parse falls back to exponential backoff, and both are capped.
fn backoff_for(resp: &reqwest::Response, attempt: u32) -> Duration {
    let header = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_retry_after);
    header
        .unwrap_or_else(|| {
            Duration::from_millis(500)
                .saturating_mul(1u32 << attempt.saturating_sub(1))
                .min(LRCLIB_MAX_BACKOFF)
        })
        .min(LRCLIB_MAX_BACKOFF)
}

fn parse_retry_after(v: &str) -> Option<Duration> {
    let v = v.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = chrono::DateTime::parse_from_rfc2822(v).ok()?;
    let delta = when.timestamp() - chrono::Utc::now().timestamp();
    Some(Duration::from_secs(delta.max(0) as u64))
}

pub async fn fetch_from_lrclib(
    artist: &str,
    title: &str,
    album: &str,
    duration: Option<f64>,
) -> Option<String> {
    if title.is_empty() && artist.is_empty() {
        return None;
    }

    let mut url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}&album_name={}",
        urlencode(artist),
        urlencode(title),
        urlencode(album),
    );
    if let Some(d) = duration {
        if d > 0.0 {
            url.push_str(&format!("&duration={}", d.round() as i64));
        }
    }

    let client = reqwest::Client::builder()
        .user_agent("Moidify/1.0 (https://github.com/Moid-M/moidify)")
        .build()
        .ok()?;

    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        throttle().await;

        let resp = match client
            .get(&url)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return None,
        };

        let status = resp.status();
        if status.is_success() {
            return parse_lrclib_body(resp).await;
        }

        // Phase 5: honor `Retry-After` by actually retrying — the old code
        // slept it out and then returned `None`.
        if (status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status == reqwest::StatusCode::SERVICE_UNAVAILABLE)
            && attempt < LRCLIB_ATTEMPTS
        {
            tokio::time::sleep(backoff_for(&resp, attempt)).await;
            continue;
        }
        return None;
    }
}

async fn parse_lrclib_body(resp: reqwest::Response) -> Option<String> {
    let data: serde_json::Value = resp.json().await.ok()?;

    // Prefer word-synced Lyricsfile when available.
    if let Some(lyricsfile) = data.get("lyricsfile").and_then(|v| v.as_str()) {
        if let Some(lrc) = lyricsfile_to_lrc(lyricsfile) {
            return Some(lrc);
        }
    }

    let synced = data.get("syncedLyrics").and_then(|v| v.as_str());
    let plain = data.get("plainLyrics").and_then(|v| v.as_str());
    synced.or(plain).map(|s| s.to_string())
}

/// Convert a LRCLIB Lyricsfile YAML document into enhanced LRC with
/// `<mm:ss.xx>` word tags when word timings are present, otherwise plain
/// LRC line entries.
fn lyricsfile_to_lrc(yaml: &str) -> Option<String> {
    let lf: LyricsFile = serde_yaml::from_str(yaml).ok()?;
    if lf.lines.is_empty() {
        return None;
    }
    let mut out = String::new();
    for line in &lf.lines {
        let start = line.start_ms.unwrap_or(0);
        let (m, s, c) = ms_to_lrc(start);
        if !line.words.is_empty() {
            let mut body = String::new();
            for w in &line.words {
                let (wm, ws, wc) = ms_to_lrc(w.start_ms);
                body.push_str(&format!("<{wm:02}:{ws:02}.{wc:02}>{}", w.text));
            }
            out.push_str(&format!("[{m:02}:{s:02}.{c:02}]{body}\n"));
        } else if !line.text.trim().is_empty() {
            out.push_str(&format!("[{m:02}:{s:02}.{c:02}]{}\n", line.text.trim()));
        }
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn ms_to_lrc(ms: u64) -> (u64, u64, u64) {
    let m = ms / 60000;
    let s = (ms % 60000) / 1000;
    let c = (ms % 1000) / 10;
    (m, s, c)
}

/// Extract unsynced lyrics from an audio file's tags (USLT/Lyrics).
pub fn extract_embedded_lyrics(path: &str) -> Option<String> {
    let tagged = lofty::read_from_path(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    for key in [
        lofty::tag::ItemKey::Lyrics,
        lofty::tag::ItemKey::UnsyncLyrics,
    ] {
        if let Some(text) = tag.get_string(key) {
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
