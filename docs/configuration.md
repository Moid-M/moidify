# Configuration

Everything that can be configured, where it lives, and which one wins.

## Resolution order

Highest priority first:

1. **Environment variables** (`MOIDIFY_*`)
2. **Config file** - `/etc/moidify/config.json` when that file exists
   (installed mode), otherwise `config.json` in the base directory
   (development mode)
3. **Built-in defaults**

A config file may contain only the keys you want to override; anything
absent falls back to the default. Invalid JSON is logged and ignored rather
than crashing the server.

The **install root** ("base directory") is resolved by `base_dir()` in
`src/config.rs` in this order:

1. `MOIDIFY_BASE_DIR` if set and non-empty
2. The directory of the running executable
3. The current working directory

A directory only qualifies if it actually contains `static/`, `version.txt`
or `config.json`, which keeps `cargo run` and the test suite pointed at the
repository. The base directory is where the default `music/`, `covers/`,
`data/` and `config.json` live.

## Environment variables

| Variable | Default | Description |
|---|---|---|
| `MOIDIFY_BASE_DIR` | auto-detected | Install root holding `static/`, `version.txt`, `config.json` |
| `MOIDIFY_BIND` | `0.0.0.0` | Interface to bind to (`127.0.0.1` for local-only) |
| `MOIDIFY_PORT` | `8000` | HTTP port |
| `MOIDIFY_MUSIC_DIR` | `<base>/music` | Folder scanned for audio files |
| `MOIDIFY_COVERS_DIR` | `<base>/covers` | Extracted cover-art cache |
| `MOIDIFY_DB_PATH` | `<base>/data/music.db` | SQLite database file (the Fernet key file `.moidify_secret_key` sits next to it) |
| `MOIDIFY_MAX_UPLOAD_SIZE` | `2684354560` (2.5 GiB) | Maximum total upload size in bytes, checked at upload time |
| `MOIDIFY_LASTFM_KEY` | *(empty)* | Last.fm API key |
| `MOIDIFY_LASTFM_SECRET` | *(empty)* | Last.fm shared secret |
| `MOIDIFY_CORS_ORIGINS` | *(unset)* | Comma/space-separated origins allowed to call the API from a browser. Unset = no CORS headers at all (same-origin only). Native clients are unaffected either way |

`RUST_LOG` (standard `tracing` filter) also works, e.g.
`RUST_LOG=debug`; the default filter is `moidify=info,tower_http=info`.

## Config file

Installed mode: `/etc/moidify/config.json`. Development mode:
`<base>/config.json`. All keys are optional:

```json
{
  "bind": "0.0.0.0",
  "port": 8000,
  "music_dir": "/var/lib/moidify/music",
  "covers_dir": "/var/lib/moidify/covers",
  "db_path": "/var/lib/moidify/music.db",
  "max_upload_size": 2684354560,
  "lastfm_api_key": "your_lastfm_api_key",
  "lastfm_api_secret": "your_lastfm_shared_secret"
}
```

| Key | Type | Notes |
|---|---|---|
| `bind` | string | Same as `MOIDIFY_BIND` |
| `port` | number | Same as `MOIDIFY_PORT`; the systemd unit does **not** hardcode a port, so changing it here is enough |
| `music_dir` | string | Absolute path recommended |
| `covers_dir` | string | Created on demand |
| `db_path` | string | Parent directory is created on demand |
| `max_upload_size` | number (bytes) | The admin UI may also override this at runtime via the `settings` table, which is checked first |
| `lastfm_api_key`, `lastfm_api_secret` | string | Or `MOIDIFY_LASTFM_KEY` / `MOIDIFY_LASTFM_SECRET` |

After changing the config file, restart:
`sudo systemctl restart moidify`.

## What is NOT in config.json

| Setting | Where it lives |
|---|---|
| Theme, accent colour, language, animation preferences, stream-quality default | `settings` table in the database, written by the web UI at runtime |
| User accounts, playlists, history | Database |
| Cover art | `covers_dir` (regenerable by re-extracting) |
| Last.fm session keys | `lastfm_settings` table (per user) |

## Install layout (systemd installs)

| Path | Contents |
|---|---|
| `/opt/moidify/` | `moidify-server` binary, `static/`, `version.txt`, `moidify-commands/`, `update.sh`, `uninstall.sh` |
| `/etc/moidify/config.json` | Configuration (mode 750, root:moidify) |
| `/var/lib/moidify/` | `music/` (default music folder), `covers/`, `music.db` |
| `/etc/systemd/system/moidify.service` | Unit file (`MOIDIFY_BASE_DIR=/opt/moidify`, runs as user `moidify`) |
| `/usr/local/bin/moidify` | CLI wrapper |
| `/var/log/moidify-install.log` | Installer log |

Useful commands:

```bash
sudo systemctl status moidify      # is it running
sudo systemctl restart moidify     # apply config changes
journalctl -u moidify -f           # live logs
moidify config                     # print the effective configuration
```

## Docker

`docker-compose.yml` maps host folders into the container and sets the
equivalent environment variables:

| Host path | Container | Variable |
|---|---|---|
| `./music` | `/app/music` | `MOIDIFY_MUSIC_DIR` |
| `./covers` | `/app/covers` | `MOIDIFY_COVERS_DIR` |
| `./data` | `/app/data` | `MOIDIFY_DB_PATH` |
| host port | `8000` | `MOIDIFY_PORT` (compose `${MOIDIFY_PORT:-8000}`) |

The image runs as the non-root `moidify` user and health-checks
`GET /api/home`. Add extra `environment:` entries for any variable in the
table above.

## Development

```bash
./start.sh                 # cargo build (debug) + run in background, log /tmp/moidify.log
# or
cargo run                  # foreground
MOIDIFY_PORT=8001 cargo run
```

No environment variables are required for development: defaults resolve to
`./music`, `./covers`, `./data/music.db` inside the repository.

See [architecture.md](architecture.md) for how the pieces fit together, and
[README.md](../README.md) for installation.
