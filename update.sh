#!/usr/bin/env bash
# Update an existing install.
#
# Default: download the latest precompiled release - the server binary and
# the frontend/CLI files come from the SAME release tag, verified against
# the release's SHA256SUMS.txt, with no Rust toolchain needed. Answering
# "y" to the prompt (or passing --from-source) keeps the old behaviour:
# pull a git branch and rebuild on this machine. --branch <name> always
# implies a source build, because git branches have no release equivalent.
set -euo pipefail

APP_DIR="/opt/moidify"
SERVICE_USER="moidify"
REPO_URL="https://github.com/Moid-M/moidify"
GIT_REPO_URL="${REPO_URL}.git"
BRANCH="main"
BRANCH_SET=false
FORCE_MODE=""

info() { echo "  :: $1"; }
ok()   { echo "  ok $1"; }
warn() { echo "  !! $1"; }
err()  { echo "  xx $1" >&2; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --branch) BRANCH="$2"; BRANCH_SET=true; shift 2 ;;
    --branch=*) BRANCH="${1#*=}"; BRANCH_SET=true; shift ;;
    --from-source) FORCE_MODE="source"; shift ;;
    --precompiled) FORCE_MODE="precompiled"; shift ;;
    *) shift ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  echo "This must be run as root (sudo)."
  exit 1
fi

# ─── Release helpers (keep in sync with install.sh) ────────────────────────────
# Asset names are stable across releases (see .github/workflows/release.yml),
# so releases/latest/download/<asset> always resolves to the newest build.
RELEASE_ASSET=""
_detect_release_asset() {
  case "$(uname -m)" in
    x86_64)               RELEASE_ASSET="moidify-linux-x86_64" ;;
    aarch64)              RELEASE_ASSET="moidify-linux-aarch64" ;;
    armv7l|armv7|armv8l)  RELEASE_ASSET="moidify-linux-armv7" ;;
    *)                    RELEASE_ASSET="" ;;
  esac
}

# Resolve the latest published release tag (RELEASE_TAG) without any API
# call: /releases/latest redirects straight to /releases/tag/<tag>.
RELEASE_TAG=""
_resolve_latest_release() {
  local tag
  tag="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "${REPO_URL}/releases/latest" 2>/dev/null | sed 's#.*/tag/##' || true)"
  if [[ -z "$tag" || "$tag" == *"/"* || "$tag" == *" "* ]]; then
    return 1
  fi
  RELEASE_TAG="$tag"
}

# Download the precompiled server for this machine and verify it against
# the release's SHA256SUMS.txt. Never falls back to a source build on
# failure - a failed download must not turn into a surprise hour-long
# compile on a Raspberry Pi.
_fetch_release_binary() {
  local dest="$1" dir
  dir="$(dirname "$dest")"
  if [[ -z "$RELEASE_TAG" ]] && ! _resolve_latest_release; then
    err "No published release found at ${REPO_URL}/releases."
    err "Compile instead: run 'moidify update --from-source'."
    return 1
  fi
  info "Downloading ${RELEASE_ASSET} (${RELEASE_TAG})"
  if ! curl -fL --retry 3 --connect-timeout 10 -o "$dest" \
      "${REPO_URL}/releases/download/${RELEASE_TAG}/${RELEASE_ASSET}"; then
    err "Download failed: ${REPO_URL}/releases/download/${RELEASE_TAG}/${RELEASE_ASSET}"
    err "Check your connection and retry, or run 'moidify update --from-source'."
    rm -f "$dest"
    return 1
  fi
  if curl -fsSL --retry 3 -o "$dir/SHA256SUMS.txt" \
      "${REPO_URL}/releases/download/${RELEASE_TAG}/SHA256SUMS.txt"; then
    if command -v sha256sum >/dev/null 2>&1; then
      # The sums file names the asset (moidify-linux-x86_64) while the file on
      # disk has already been written under its destination name, so
      # `sha256sum -c` would look up a filename that does not exist and fail
      # every time. Compare the hashes directly instead.
      local expected actual
      expected="$(awk -v f="${RELEASE_ASSET}" '$2 == f { print $1; exit }' "$dir/SHA256SUMS.txt" || true)"
      actual="$(sha256sum "$dest" 2>/dev/null | awk '{ print $1 }' || true)"
      if [[ -z "$expected" || "$actual" != "$expected" ]]; then
        err "Checksum verification failed for ${RELEASE_ASSET} - discarding it."
        rm -f "$dest" "$dir/SHA256SUMS.txt"
        return 1
      fi
      ok "Checksum verified."
    else
      warn "sha256sum not found - skipping checksum verification."
    fi
    rm -f "$dir/SHA256SUMS.txt"
  else
    warn "Could not download SHA256SUMS.txt - skipping checksum verification."
  fi
  chmod 755 "$dest"
}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

# ─── Mode resolution ───────────────────────────────────────────────────────────
# 1. explicit flags win (--branch implies a source build; combining it with
#    --precompiled is a contradiction and is rejected)
# 2. running from a source checkout compiles that checkout (dev flow, the
#    local tree is what the operator wants installed)
# 3. otherwise ask, defaulting to the precompiled binary
if [[ -n "$FORCE_MODE" && "$FORCE_MODE" == "precompiled" && "$BRANCH_SET" == "true" ]]; then
  err "--branch tracks a git branch and requires a source build (use --from-source)."
  exit 1
fi
if [[ -z "$FORCE_MODE" ]]; then
  if [[ "$BRANCH_SET" == "true" ]]; then
    FORCE_MODE="source"
  elif [[ -f "$SCRIPT_DIR/Cargo.toml" && "$SCRIPT_DIR" != "$APP_DIR" ]]; then
    FORCE_MODE="source"
    info "Local source checkout detected at $SCRIPT_DIR - compiling it."
  else
    input=""
    if [[ -t 0 || -c /dev/tty ]]; then
      # read -p prints its prompt to stderr, so a 2>/dev/null here would
      # swallow the question and leave the script looking hung on input.
      printf '  Do you want to compile the app from source? [no]: ' >&2
      read -r input </dev/tty 2>/dev/null || input=""
    fi
    input="${input:-no}"
    input="${input,,}"
    if [[ "$input" == "y" || "$input" == "yes" ]]; then
      FORCE_MODE="source"
    else
      FORCE_MODE="precompiled"
    fi
  fi
fi

if [[ "$FORCE_MODE" == "source" ]] && ! command -v cargo >/dev/null 2>&1; then
  echo "Error: cargo not found. Install Rust first: https://rustup.rs"
  exit 1
fi

# ─── Stage the new version somewhere that is not the install dir, so a ─────────
# ─── partially downloaded tree can never be what the service is running. ──────
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

SERVER_BIN=""
if [[ "$FORCE_MODE" == "source" ]]; then
  echo "Updating Moidify from source (branch: $BRANCH)..."

  if [[ -f "$SCRIPT_DIR/Cargo.toml" && "$SCRIPT_DIR" != "$APP_DIR" ]]; then
    echo "Using local source files from $SCRIPT_DIR"
    rsync -a --exclude=target --exclude=venv --exclude=music \
      --exclude=data --exclude=covers "$SCRIPT_DIR/" "$STAGE/"
  elif [[ -f "$APP_DIR/Cargo.toml" && -d "$APP_DIR/.git" ]]; then
    cd "$APP_DIR"
    git stash --include-untracked 2>/dev/null || true
    git pull origin "$BRANCH" 2>/dev/null || git pull "$GIT_REPO_URL" "$BRANCH"
    rsync -a --exclude=target "$APP_DIR/" "$STAGE/"
  else
    echo "Downloading ${REPO_URL} (${BRANCH})..."
    if ! curl -fsSL "${REPO_URL}/archive/refs/heads/${BRANCH}.tar.gz" \
        | tar -xz -C "$STAGE" --strip-components=1; then
      echo "Error: failed to download the ${BRANCH} sources - nothing changed."
      exit 1
    fi
  fi

  if [[ ! -f "$STAGE/Cargo.toml" ]]; then
    echo "Error: no Cargo.toml in the fetched sources - aborting, nothing changed."
    exit 1
  fi

  echo "Building (release)..."
  (cd "$STAGE" && cargo build --release --locked)
  SERVER_BIN="$STAGE/target/release/moidify-server"
else
  echo "Updating Moidify (precompiled release)..."

  _detect_release_asset
  if [[ -z "$RELEASE_ASSET" ]]; then
    err "No precompiled binary for architecture '$(uname -m)'."
    err "Update from source instead: run 'moidify update --from-source'."
    exit 1
  fi
  if ! _resolve_latest_release; then
    err "No published release found at ${REPO_URL}/releases."
    err "Update from source instead: run 'moidify update --from-source'."
    exit 1
  fi

  CURRENT="$(cat "$APP_DIR/version.txt" 2>/dev/null || echo unknown)"
  TAG_VERSION="${RELEASE_TAG#v}"
  if [[ "$CURRENT" == "$TAG_VERSION" ]]; then
    echo "Moidify is already up to date (${RELEASE_TAG})."
    exit 0
  fi
  # Never silently downgrade a newer install (e.g. a --from-source build
  # that is ahead of the latest release).
  if [[ "$CURRENT" != "unknown" ]] \
      && printf '%s\n%s\n' "$TAG_VERSION" "$CURRENT" | sort -V | tail -1 | grep -qx "$CURRENT"; then
    echo "Installed version ($CURRENT) is newer than the latest release (${RELEASE_TAG})."
    echo "Nothing to do - run 'moidify update --from-source' to track the git branch instead."
    exit 0
  fi

  # Binary and static files from the same tag: mixing main-branch statics
  # with an older release binary is the mismatch that bites during rollouts.
  info "Fetching ${RELEASE_TAG} sources..."
  if ! curl -fsSL "${REPO_URL}/archive/refs/tags/${RELEASE_TAG}.tar.gz" \
      | tar -xz -C "$STAGE" --strip-components=1; then
    echo "Error: failed to download the ${RELEASE_TAG} sources - nothing changed."
    exit 1
  fi
  if [[ ! -f "$STAGE/version.txt" ]]; then
    echo "Error: the ${RELEASE_TAG} archive has no version.txt - aborting, nothing changed."
    exit 1
  fi

  SERVER_BIN="$STAGE/moidify-server"
  if ! _fetch_release_binary "$SERVER_BIN"; then
    exit 1
  fi
  ok "Release ${RELEASE_TAG} staged."
fi

echo "Installing..."
install -m 755 "$SERVER_BIN" "$APP_DIR/moidify-server"
install -m 755 "$STAGE/moidify" /usr/local/bin/moidify 2>/dev/null || true
rsync -a --delete "$STAGE/static/" "$APP_DIR/static/"
rsync -a --delete "$STAGE/moidify-commands/" "$APP_DIR/moidify-commands/"
install -m 755 "$STAGE/update.sh" "$APP_DIR/update.sh"
install -m 755 "$STAGE/uninstall.sh" "$APP_DIR/uninstall.sh"
[[ -f "$STAGE/version.txt" ]] && cp "$STAGE/version.txt" "$APP_DIR/version.txt"

chown -R "$SERVICE_USER":"$SERVICE_USER" "$APP_DIR" 2>/dev/null || true

if systemctl list-unit-files moidify.service >/dev/null 2>&1; then
  systemctl restart moidify.service
  echo ""
  echo "Moidify updated and restarted."
  echo "Check status: systemctl status moidify"
else
  echo ""
  echo "Moidify updated. No systemd unit found - restart it yourself."
fi
