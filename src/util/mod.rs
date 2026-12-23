//! Utility functions (normalization, escaping) and security headers.

pub mod security;
#[cfg(windows)]
pub mod win32;

/// Unicode NFKD normalization + combining-mark removal (same as Python
/// `_normalize`: NFKD then drop every `unicodedata.category` starting with "M").
pub fn normalize(s: &str) -> String {
    use std::sync::OnceLock;
    static MARKS: OnceLock<regex::Regex> = OnceLock::new();
    let re = MARKS.get_or_init(|| regex::Regex::new(r"\p{M}").expect("mark regex"));
    let nfkd: String = {
        use unicode_normalization::UnicodeNormalization;
        s.nfkd().collect()
    };
    re.replace_all(&nfkd, "").into_owned()
}

/// Escape LIKE wildcards (same as Python `escape_like`).
pub fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

// ── Album identity: featured-artist stripping ────────────────────────────────
//
// Bug (user report 2026-12-23): one track tagged "Korn ft. Ice Cube" on an
// otherwise "Korn" album split the album into two album cards, because the
// album identity key `(album, COALESCE(NULLIF(album_artist,''), artist))`
// differed per track. The fix strips featured-artist suffixes from the key
// **for album identity only** — artist listings keep the raw value, so
// "Korn ft. Ice Cube" still exists as its own artist entry (user request).

/// Markers that separate the main artist from a featured one, checked in
/// this exact order (the SQL twin in `strip_featured_sql` must iterate the
/// same list, first match wins, or Rust-bound parameters and SQL columns
/// would disagree).
pub const FEATURED_MARKERS: [&str; 5] = [" featuring ", " feat. ", " feat ", " ft. ", " ft "];

/// Album-artist key used by every `tracks` album query.
pub const ALBUM_KEY: &str = "COALESCE(NULLIF(album_artist,''), artist)";

/// Rust twin of `strip_featured_sql`: cut at the first marker found in
/// `FEATURED_MARKERS` order (mirroring SQL `CASE WHEN ... THEN`), so both
/// sides normalise identically. ASCII-case-insensitive; the byte scan can
/// only land on a char boundary because every marker byte is ASCII.
pub fn strip_featured_artist(name: &str) -> String {
    let nb = name.as_bytes();
    for m in FEATURED_MARKERS {
        let mb = m.as_bytes();
        if mb.len() > nb.len() {
            continue;
        }
        for i in 0..=nb.len() - mb.len() {
            if nb[i..i + mb.len()].eq_ignore_ascii_case(mb) {
                return name[..i].trim().to_string();
            }
        }
    }
    name.to_string()
}

/// SQL twin of `strip_featured_artist` over the key expression `key`
/// (e.g. [`ALBUM_KEY`], the `t.`-prefixed join variant, or a bare
/// `artist` for `shared_albums`). `NULL` keys fall through `ELSE` as
/// `NULL`, matching the previous behaviour.
pub fn strip_featured_sql(key: &str) -> String {
    let mut sql = String::from("CASE");
    for m in FEATURED_MARKERS {
        sql.push_str(&format!(
            " WHEN instr(lower({key}),'{m}')>0 \
             THEN trim(substr({key},1,instr(lower({key}),'{m}')-1))"
        ));
    }
    sql.push_str(&format!(" ELSE {key} END"));
    sql
}

/// Album identity for plain `tracks` queries.
pub fn album_key_sql() -> String {
    strip_featured_sql(ALBUM_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Row;

    #[test]
    fn normalize_strips_combining_marks() {
        assert_eq!(normalize("café"), "cafe");
        assert_eq!(normalize("naïve"), "naive");
        assert_eq!(normalize("Müller"), "Muller");
        assert_eq!(normalize("plain"), "plain");
    }

    #[test]
    fn normalize_strips_non_latin_marks() {
        // Category-M marks outside the Latin blocks (Python filters all of M*).
        assert_eq!(normalize("Дмитрий\u{486}"), "Дмитрии"); // NFKD: й→и+breve, ҆ dropped
        assert_eq!(normalize("שָׁלוֹם"), "שלום");
        assert_eq!(normalize("Ćirić"), "Ciric");
    }

    #[test]
    fn escape_like_escapes_wildcards() {
        assert_eq!(escape_like("50% off"), "50\\% off");
        assert_eq!(escape_like("a_b"), "a\\_b");
        assert_eq!(escape_like("back\\slash"), "back\\\\slash");
        assert_eq!(escape_like("plain"), "plain");
    }

    #[test]
    fn strip_featured_variants() {
        assert_eq!(strip_featured_artist("Korn ft. Ice Cube"), "Korn");
        assert_eq!(strip_featured_artist("Korn ft Ice Cube"), "Korn");
        assert_eq!(strip_featured_artist("Korn feat. Ice Cube"), "Korn");
        assert_eq!(strip_featured_artist("Korn feat Ice Cube"), "Korn");
        assert_eq!(strip_featured_artist("Korn featuring Ice Cube"), "Korn");
        assert_eq!(strip_featured_artist("KORN FT. ICE CUBE"), "KORN");
        // First marker in list order wins (SQL CASE semantics), not earliest.
        assert_eq!(strip_featured_artist("A ft. B feat. C"), "A ft. B");
        // No marker → untouched (artist entries keep the raw value).
        assert_eq!(strip_featured_artist("Korn"), "Korn");
        assert_eq!(strip_featured_artist(""), "");
        // Marker must be space-surrounded: no leading space, no cutting.
        assert_eq!(strip_featured_artist("ft. Ice Cube"), "ft. Ice Cube");
        assert_eq!(
            strip_featured_artist("Kornft. Ice Cube"),
            "Kornft. Ice Cube"
        );
        // Non-ASCII names stay byte-safe.
        assert_eq!(strip_featured_artist("Motörhead ft. Lemmy"), "Motörhead");
    }

    #[tokio::test]
    async fn strip_featured_sql_matches_rust() {
        // The SQL expression and the Rust function MUST agree on every
        // input: parameters are bound after Rust normalisation while the
        // column is normalised in SQL — any drift silently drops tracks.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("memory db");
        sqlx::query("CREATE TABLE names (v TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        let corpus = [
            "Korn ft. Ice Cube",
            "Korn ft Ice Cube",
            "Korn feat. Ice Cube",
            "Korn feat Ice Cube",
            "Korn featuring Ice Cube",
            "KORN FT. ICE CUBE",
            "A ft. B feat. C",
            "Korn",
            "",
            "   ",
            "ft. Ice Cube",
            "Kornft. Ice Cube",
            "Motörhead ft. Lemmy",
            "Daft Punk & Pharrell",
        ];
        for n in corpus {
            sqlx::query("INSERT INTO names (v) VALUES (?)")
                .bind(n)
                .execute(&pool)
                .await
                .unwrap();
        }
        let sql = format!(
            "SELECT v, {} as stripped FROM names",
            strip_featured_sql("v")
        );
        let rows = sqlx::query(&sql).fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), corpus.len());
        for row in rows {
            let raw: String = row.get("v");
            let stripped: String = row.get("stripped");
            assert_eq!(
                stripped,
                strip_featured_artist(&raw),
                "SQL/Rust disagree on {raw:?}"
            );
        }
    }

    #[tokio::test]
    async fn featured_track_stays_in_one_album_but_keeps_artist_entry() {
        // The user's exact scenario: one "Korn ft. Ice Cube" track among
        // "Korn" tracks of the same album. Album queries (normalised key)
        // must return ONE album with all tracks; artist queries (raw key)
        // must keep TWO artist entries.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("memory db");
        sqlx::query(
            "CREATE TABLE tracks (id INTEGER PRIMARY KEY, title TEXT, album TEXT,
                                  artist TEXT, album_artist TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        for i in 1..=4 {
            sqlx::query(
                "INSERT INTO tracks VALUES (?, 'Got the Life', 'Follow the Leader', 'Korn', NULL)",
            )
            .bind(i)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO tracks VALUES (5, 'All in the Family', 'Follow the Leader',
                                       'Korn ft. Ice Cube', NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO tracks VALUES (6, 'Bohemian', 'Greatest Hits', 'Queen', NULL)")
            .execute(&pool)
            .await
            .unwrap();

        // Album grouping (as in list_albums): one row per album.
        let sql = format!(
            "SELECT album, COUNT(*) as n FROM tracks WHERE album IS NOT NULL
             GROUP BY album, {} ORDER BY album",
            album_key_sql()
        );
        let rows = sqlx::query(&sql).fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 2, "albums must not split");
        assert_eq!(rows[0].get::<String, _>("album"), "Follow the Leader");
        assert_eq!(
            rows[0].get::<i64, _>("n"),
            5,
            "all five tracks in one album"
        );

        // Artist grouping (as in list_artists, unchanged raw key): stays split.
        let rows = sqlx::query(
            "SELECT COALESCE(NULLIF(album_artist,''), artist) as artist FROM tracks
             GROUP BY COALESCE(NULLIF(album_artist,''), artist) ORDER BY artist",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let artists: Vec<String> = rows.iter().map(|r| r.get("artist")).collect();
        assert_eq!(
            artists,
            vec!["Korn", "Korn ft. Ice Cube", "Queen"],
            "featured artist stays its own artist entry"
        );

        // Album detail (as in list_album_tracks): the client sends the
        // merged row's artist ("Korn") and must still get all five tracks.
        let sql = format!(
            "SELECT id FROM tracks WHERE album = ? AND {} = ?",
            album_key_sql()
        );
        let rows = sqlx::query(&sql)
            .bind("Follow the Leader")
            .bind(strip_featured_artist("Korn"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 5, "album detail must include the ft. track");
        // ...and the raw featured artist also resolves to the same album.
        let rows = sqlx::query(&sql)
            .bind("Follow the Leader")
            .bind(strip_featured_artist("Korn ft. Ice Cube"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 5);
    }
}
