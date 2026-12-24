#!/usr/bin/env bash
set -euo pipefail

APP_NAME="Moidify"
APP_DIR="/opt/moidify"
DATA_DIR="/var/lib/moidify"
CONFIG_DIR="/etc/moidify"
SERVICE_USER="moidify"
SERVICE_FILE="/etc/systemd/system/moidify.service"
PORT=8000
MAX_UPLOAD_SIZE_GB="2.5"
REPO_URL="https://github.com/Moid-M/moidify"
GIT_REPO_URL="${REPO_URL}.git"
YT_DLP_URL="https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp"

# ─── Parse flags ─────────────────────────────────────────────────────────────
VERBOSE=false
CLI_MUSIC_DIR=""
# "" = ask the user (default: precompiled), "source" / "precompiled" = forced
# by --from-source / --precompiled.
FORCE_MODE=""
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
while [[ $# -gt 0 ]]; do
  case "$1" in
    -v|--verbose) VERBOSE=true; shift ;;
    --music-dir) CLI_MUSIC_DIR="$2"; shift 2 ;;
    --music-dir=*) CLI_MUSIC_DIR="${1#*=}"; shift ;;
    --from-source) FORCE_MODE="source"; shift ;;
    --precompiled) FORCE_MODE="precompiled"; shift ;;
    *) shift ;;
  esac
done

# ─── Visual helpers ───────────────────────────────────────────────────────────
RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'; CYAN='\033[0;36m'
GREY='\033[90m'; BOLD='\033[1m'; DIM='\033[2m'; NC='\033[0m'

TOTAL_STEPS=14
CUR_STEP=0

step() {
  CUR_STEP=$((CUR_STEP + 1))
  echo ""
  echo -e "  ${BOLD}${CYAN}> [${CUR_STEP}/${TOTAL_STEPS}]${NC} ${BOLD}$1${NC}"
}

info()  { echo -e "     ${CYAN}::${NC} $1"; }
ok()    { echo -e "     ${GREEN}ok${NC}  $1"; }
warn()  { echo -e "     ${YELLOW}!!${NC} $1"; }
err()   { echo -e "     ${RED}xx${NC} $1"; }

_spinner() {
  local pid=$1 frames="|/-\\" i=0
  while kill -0 "$pid" 2>/dev/null; do
    printf "\r\033[K     ${GREY}%s${NC}" "${frames:i++%4:1}"
    sleep 0.1
  done
  printf "\r\033[K"
}

# run_cmd "label" cmd... — shows a spinner (non-verbose) or live output (verbose)
run_cmd() {
  local label="$1"; shift
  if $VERBOSE; then
    echo -e "     ${CYAN}..${NC} $label"
    "$@"
    return $?
  fi
  printf "     ${GREY}..${NC} %s" "$label"
  "$@" >/dev/null 2>&1 &
  local pid=$!
  _spinner "$pid"
  wait "$pid"
  local rc=$?
  if [ "$rc" -eq 0 ]; then echo -e "${GREEN} ok${NC} $label"
  else echo -e "${RED} xx${NC} $label"; fi
  return $rc
}

# quick GitHub reachability check (silent, non-fatal by caller)
_check_connectivity() {
  curl -fsS --max-time 8 -o /dev/null https://github.com 2>/dev/null \
    || curl -fsS --max-time 8 -o /dev/null https://api.github.com 2>/dev/null
}

# Read a [Y/n] answer from /dev/tty; falls back to the default when non-interactive.
_confirm() {
  local q="$1" default="${2:-Y}" input=""
  if [[ -t 0 ]] || [[ -c /dev/tty ]]; then
    # Prompt explicitly: read -p writes to stderr, which used to be sent to
    # /dev/null together with this read - the question never reached the user.
    printf '  %s [%s]: ' "$q" "$default" >&2
    read -r input </dev/tty 2>/dev/null || input="$default"
  fi
  input="${input:-$default}"; input="${input,,}"
  [[ "$input" == "y" || "$input" == "yes" ]]
}

# Ask for an explicit single-letter choice; loops until valid. Returns 1 if no
# terminal is available, so the caller can apply a safe non-interactive default.
_ask_choice() {
  local q="$1" allowed="$2" input=""
  while true; do
    if [[ -t 0 ]] || [[ -c /dev/tty ]]; then
      printf '  %s%s%s%s %s %s%s%s: ' "${BOLD}" "${YELLOW}" ">" "${NC}" "$q" "${DIM}" "(type one, then press Enter)" "${NC}" >&2
      read -r input </dev/tty 2>/dev/null || input=""
    else
      input=""
    fi
    input="${input,,}"
    if [[ -z "$input" ]]; then return 1; fi
    if [[ "$allowed" == *"$input"* ]]; then CHOICE="$input"; return 0; fi
    warn "Please answer with one of: ${allowed}."
  done
}

# Read a flat string/number value out of a JSON file without jq or python.
_json_file_get() {
  local key="$1" file="$2" def="${3:-}" v=""
  v=$(sed -e 's/,[[:space:]]*$//' \
      -e 's/.*"'"$key"'"[[:space:]]*:[[:space:]]*"\{0,1\}\([^",}]*\)"\{0,1\}.*/\1/p' \
      "$file" 2>/dev/null | head -n 1)
  printf '%s' "${v:-$def}"
}

# Map this machine to a release asset name (see .github/workflows/release.yml;
# asset names are stable across releases, so releases/latest/download works).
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
# failure - the caller reports an actionable error instead, so a failed
# download can never turn into an hour-long surprise compile.
_fetch_release_binary() {
  local dest="$1" dir sums
  dir="$(dirname "$dest")"
  if [[ -z "$RELEASE_TAG" ]] && ! _resolve_latest_release; then
    err "No published release found at ${REPO_URL}/releases."
    err "Compile instead: re-run with --from-source (or answer 'y' to the prompt)."
    return 1
  fi
  info "Downloading ${RELEASE_ASSET} (${RELEASE_TAG})"
  if ! curl -fL --retry 3 --connect-timeout 10 -o "$dest" \
      "${REPO_URL}/releases/download/${RELEASE_TAG}/${RELEASE_ASSET}"; then
    err "Download failed: ${REPO_URL}/releases/download/${RELEASE_TAG}/${RELEASE_ASSET}"
    err "Check your connection and retry, or compile with --from-source."
    rm -f "$dest"
    return 1
  fi
  sums="$dir/SHA256SUMS.txt"
  if curl -fsSL --retry 3 -o "$sums" \
      "${REPO_URL}/releases/download/${RELEASE_TAG}/SHA256SUMS.txt"; then
    if command -v sha256sum >/dev/null 2>&1; then
      # The sums file names the asset (moidify-linux-x86_64) while the file on
      # disk has already been written under its destination name, so
      # `sha256sum -c` would look up a filename that does not exist and fail
      # every time. Compare the hashes directly instead.
      local expected actual
      expected="$(awk -v f="${RELEASE_ASSET}" '$2 == f { print $1; exit }' "$sums" || true)"
      actual="$(sha256sum "$dest" 2>/dev/null | awk '{ print $1 }' || true)"
      if [[ -z "$expected" || "$actual" != "$expected" ]]; then
        err "Checksum verification failed for ${RELEASE_ASSET} - discarding it."
        rm -f "$dest" "$sums"
        return 1
      fi
      ok "Checksum verified."
    else
      warn "sha256sum not found - skipping checksum verification."
    fi
    rm -f "$sums"
  else
    warn "Could not download SHA256SUMS.txt - skipping checksum verification."
  fi
  chmod 755 "$dest"
}

# Fail fast before any prompt or system change.
if [[ $EUID -ne 0 ]]; then
  err "This installer must be run as root (sudo)."
  exit 1
fi

cleanup() {
  if [[ -n "${TMPDIR:-}" && "${TMPDIR:-}" != "$SCRIPT_DIR" ]]; then
    rm -rf "$TMPDIR"
  fi
}
trap cleanup EXIT

# ─── Install log ───────────────────────────────────────────────────────────────
LOGFILE="/var/log/moidify-install.log"
if [[ -w "$(dirname "$LOGFILE")" ]]; then
  exec > >(tee -a "$LOGFILE") 2>&1
fi

# ─── Banner ────────────────────────────────────────────────────────────────────
echo ""
echo -e "${CYAN}  ============================================${NC}"
echo -e "${CYAN}  ${NC}             ${BOLD}MOIDIFY INSTALLER${NC}             ${CYAN}${NC}"
echo -e "${CYAN}  ============================================${NC}"
echo -e "     ${DIM}Your music. Anywhere. No strings attached.${NC}"

# ─── Installation mode ─────────────────────────────────────────────────────────
# Precompiled is the default: the release binary for this architecture -
# no build tools, no rustup, no long compile (a Raspberry Pi would grind
# for a long time otherwise). "y" or --from-source keeps the old flow:
# fetch the Rust toolchain and build the server on this machine.
if [[ -z "$FORCE_MODE" ]]; then
  if _confirm "Do you want to compile the app from source?" "no"; then
    FORCE_MODE="source"
  else
    FORCE_MODE="precompiled"
  fi
fi
COMPILE_FROM_SOURCE=false
if [[ "$FORCE_MODE" == "source" ]]; then
  COMPILE_FROM_SOURCE=true
  echo -e "     ${CYAN}::${NC} Mode: compile from source."
else
  echo -e "     ${CYAN}::${NC} Mode: precompiled binary (default)."
fi

# ─── Trust preamble ────────────────────────────────────────────────────────────
echo -e "  ${BOLD}This installer will:${NC}"
if $COMPILE_FROM_SOURCE; then
  echo -e "    ${DIM}-${NC} install build tools and runtime dependencies (gcc, ffmpeg, yt-dlp)"
  echo -e "    ${DIM}-${NC} download Moidify and compile the Rust server into ${BOLD}${APP_DIR}${NC}"
else
  echo -e "    ${DIM}-${NC} install runtime dependencies (ffmpeg, yt-dlp)"
  echo -e "    ${DIM}-${NC} download the precompiled Moidify server for $(uname -m) into ${BOLD}${APP_DIR}${NC}"
fi
echo -e "    ${DIM}-${NC} create a '${SERVICE_USER}' service user + systemd service"
echo -e "  ${DIM}Open source - review the code at ${REPO_URL}${NC}"
echo ""
echo -e "  ${DIM}Install log: ${LOGFILE}${NC}"
echo ""

# ─── Step 1: preconditions ─────────────────────────────────────────────────────
step "Checking preconditions"

# Idempotency guard - don't silently clobber an existing install
REINSTALL=false
KEEP_CONFIG=false
if [[ -f "$APP_DIR/moidify-server" ]]; then
  echo -e "  ${YELLOW}!!${NC} An existing Moidify installation was found at ${BOLD}$APP_DIR${NC}."
  if _ask_choice "Reinstall over it or cancel? [R]einstall / [C]ancel" "rc"; then
    case "$CHOICE" in
      r) info "Reinstalling over the existing installation."; REINSTALL=true ;;
      c) info "Aborting as requested."; exit 0 ;;
    esac
  else
    info "Non-interactive run - defaulting to Cancel (no changes made)."
    exit 0
  fi
fi

# Make sure a just-installed rustup toolchain is visible to every step below.
export PATH="$HOME/.cargo/bin:$PATH"

if ! _check_connectivity; then
  err "No internet connection detected."
  err "An internet connection is required to download dependencies and Moidify."
  exit 1
fi
ok "Internet connection: ok"

# Precompiled mode: resolve the release early so an unpublished release
# fails here, before any package is installed or file is written.
if ! $COMPILE_FROM_SOURCE; then
  if _resolve_latest_release; then
    ok "Latest release: ${RELEASE_TAG}"
  else
    err "No published precompiled release found at ${REPO_URL}/releases."
    err "Install from source instead: re-run with --from-source (or answer 'y')."
    exit 1
  fi
fi

# ─── Detect distro ─────────────────────────────────────────────────────────────
PKG_MANAGER=""
INSTALL_CMD=""
if command -v apt &>/dev/null; then
  PKG_MANAGER="apt"; INSTALL_CMD="apt install -y"
elif command -v dnf &>/dev/null; then
  PKG_MANAGER="dnf"; INSTALL_CMD="dnf install -y"
elif command -v pacman &>/dev/null; then
  PKG_MANAGER="pacman"; INSTALL_CMD="pacman -S --noconfirm"
elif command -v zypper &>/dev/null; then
  PKG_MANAGER="zypper"; INSTALL_CMD="zypper install -y"
elif command -v apk &>/dev/null; then
  PKG_MANAGER="apk"; INSTALL_CMD="apk add"
fi
ok "Running as root; package manager: ${PKG_MANAGER:-none detected}"

# ─── Step 2: system dependencies ───────────────────────────────────────────────
step "Installing system dependencies"
# Build tools are only needed when compiling; the precompiled path just
# needs the fetchers (curl, git, rsync) and certificates.
if $COMPILE_FROM_SOURCE; then
  case "$PKG_MANAGER" in
    apt)    PKG_LIST="build-essential curl git rsync ca-certificates" ;;
    dnf)    PKG_LIST="gcc make curl git rsync ca-certificates" ;;
    pacman) PKG_LIST="base-devel curl git rsync ca-certificates" ;;
    zypper) PKG_LIST="gcc make curl git rsync ca-certificates" ;;
    apk)    PKG_LIST="build-base curl git rsync ca-certificates" ;;
    *)      PKG_LIST="" ;;
  esac
else
  PKG_LIST="curl git rsync ca-certificates"
fi

if [[ -n "$PKG_MANAGER" && -n "$PKG_LIST" ]]; then
  if [[ "$PKG_MANAGER" == "apt" ]]; then
    run_cmd "Updating package lists" apt update -qq
  fi
  if run_cmd "Installing base packages" bash -c "$INSTALL_CMD $PKG_LIST"; then
    ok "System dependencies ready."
  else
    err "Failed to install system dependencies."
    exit 1
  fi
else
  warn "No supported package manager found; assuming build tools are already present."
fi

# ─── Step 3: Rust toolchain ────────────────────────────────────────────────────
if $COMPILE_FROM_SOURCE; then
  step "Checking Rust toolchain"
  if ! command -v cargo &>/dev/null; then
    info "cargo not found - installing rustup (minimal profile)"
    if ! run_cmd "Installing Rust" \
        bash -c 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable'; then
      err "Rust installation failed. Install it manually: https://rustup.rs"
      exit 1
    fi
  fi
  # rustup installs into ~/.cargo; root's shell has no cargo env by default.
  if ! command -v cargo &>/dev/null && [[ -f "$HOME/.cargo/env" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
  fi
  if ! command -v cargo &>/dev/null; then
    err "cargo still not on PATH after installing rustup."
    exit 1
  fi
  ok "$(cargo --version)"
else
  info "Precompiled mode - no Rust toolchain needed."
fi

# ─── Step 4: service user ──────────────────────────────────────────────────────
step "Creating service user"
if id "$SERVICE_USER" &>/dev/null; then
  info "User $SERVICE_USER already exists."
else
  useradd --system --no-create-home --shell /usr/sbin/nologin "$SERVICE_USER"
  ok "Created system user: $SERVICE_USER"
fi

# ─── Step 5: directories ───────────────────────────────────────────────────────
step "Preparing directories"
install -d -o "$SERVICE_USER" -g "$SERVICE_USER" "$APP_DIR" "$DATA_DIR" "$DATA_DIR/covers"
install -d -o root -g root "$CONFIG_DIR"
ok "Directories ready."

MUSIC_DIR_INPUT="${CLI_MUSIC_DIR:-${DATA_DIR}/music}"
if [[ ! -d "$MUSIC_DIR_INPUT" ]]; then
  install -d -o "$SERVICE_USER" -g "$SERVICE_USER" "$MUSIC_DIR_INPUT"
else
  chown "$SERVICE_USER":"$SERVICE_USER" "$MUSIC_DIR_INPUT"
fi

# ─── Step 6: application sources ───────────────────────────────────────────────
step "Fetching application sources"
TMPDIR=$(mktemp -d)
VERSION=""

# Precompiled installs ship the binary and the frontend/CLI files from the
# SAME release tag - mixing main-branch statics with an older release binary
# (or the reverse) is exactly the mismatch that bites during rollouts.
# Source installs keep tracking main as before.
SOURCE_REF_TYPE="heads"
SOURCE_REF_NAME="main"
if ! $COMPILE_FROM_SOURCE; then
  SOURCE_REF_TYPE="tags"
  SOURCE_REF_NAME="$RELEASE_TAG"
fi

if [[ -f "$SCRIPT_DIR/Cargo.toml" ]]; then
  info "Using local source files from $SCRIPT_DIR"
  if command -v rsync &>/dev/null; then
    run_cmd "Copying sources (rsync)" rsync -a \
      --exclude='target' --exclude='.git' --exclude='venv' --exclude='music' \
      --exclude='data' --exclude='covers' --exclude='*.log' \
      "$SCRIPT_DIR/" "$TMPDIR/"
  else
    run_cmd "Copying sources (cp)" bash -c "cp -r '$SCRIPT_DIR'/. '$TMPDIR'/ && rm -rf '$TMPDIR/target' '$TMPDIR/.git'"
  fi
else
  if ! _check_connectivity; then
    err "Cannot reach GitHub - check your internet connection and try again."
    exit 1
  fi
  info "Source: ${BOLD}${REPO_URL}${NC}  (${BOLD}${SOURCE_REF_TYPE}/${SOURCE_REF_NAME}${NC})"

  FETCHED=false

  # Preferred: shallow git clone (shows progress)
  if command -v git &>/dev/null; then
    printf "     ${GREY}..${NC} Cloning repository (shallow)...\n"
    if git clone --depth 1 --branch "$SOURCE_REF_NAME" --progress "$GIT_REPO_URL" "$TMPDIR/repo" 2>&1 | cat; then
      if [[ -f "$TMPDIR/repo/Cargo.toml" ]]; then
        rm -rf "$TMPDIR/repo/.git"
        cp -r "$TMPDIR/repo"/* "$TMPDIR/" 2>/dev/null || true
        rm -rf "$TMPDIR/repo"
        FETCHED=true
        ok "Repository cloned"
      fi
    else
      warn "Git clone failed - falling back to release archive."
    fi
  fi

  # Fallback: download release tarball
  if [[ "$FETCHED" != "true" ]]; then
    printf "     ${GREY}..${NC} Downloading source archive...\n"
    ARCHIVE="$TMPDIR/moidify.tar.gz"
    if curl -fL# -o "$ARCHIVE" "${REPO_URL}/archive/refs/${SOURCE_REF_TYPE}/${SOURCE_REF_NAME}.tar.gz" 2>&1; then
      if tar -xzf "$ARCHIVE" -C "$TMPDIR" --strip-components=1 2>/dev/null; then
        rm -f "$ARCHIVE"
        FETCHED=true
      fi
    elif command -v wget &>/dev/null; then
      wget -q --show-progress -O "$ARCHIVE" "${REPO_URL}/archive/refs/${SOURCE_REF_TYPE}/${SOURCE_REF_NAME}.tar.gz" 2>&1
      if tar -xzf "$ARCHIVE" -C "$TMPDIR" --strip-components=1 2>/dev/null; then
        rm -f "$ARCHIVE"
        FETCHED=true
      fi
    fi
  fi

  if [[ "$FETCHED" != "true" || ! -f "$TMPDIR/Cargo.toml" ]]; then
    err "Failed to download Moidify source."
    exit 1
  fi
fi

if [[ ! -f "$TMPDIR/Cargo.toml" ]]; then
  err "No Cargo.toml in the fetched sources - aborting, nothing changed."
  exit 1
fi
VERSION=$(cat "$TMPDIR/version.txt" 2>/dev/null || echo "unknown")
ok "Sources ready (v$VERSION)"

# ─── Step 7: server binary ─────────────────────────────────────────────────────
SERVER_BIN=""
if $COMPILE_FROM_SOURCE; then
  step "Building the Rust server (release)"
  if run_cmd "Compiling moidify-server" \
      bash -c "cd '$TMPDIR' && cargo build --release --locked"; then
    ok "Build finished."
  else
    err "Build failed. Re-run with --verbose to see the compiler output."
    err "A full log was written to ${LOGFILE}."
    exit 1
  fi
  SERVER_BIN="$TMPDIR/target/release/moidify-server"
else
  step "Downloading the precompiled server binary"
  _detect_release_asset
  if [[ -z "$RELEASE_ASSET" ]]; then
    err "No precompiled binary for architecture '$(uname -m)'."
    err "Compile from source instead: re-run with --from-source (or answer 'y')."
    exit 1
  fi
  if ! _fetch_release_binary "$TMPDIR/moidify-server"; then
    exit 1
  fi
  ok "Server binary ready (${RELEASE_TAG})."
fi

# ─── Step 8: install files ─────────────────────────────────────────────────────
step "Installing application files"
run_cmd "Installing binary" \
  install -m 755 "$SERVER_BIN" "$APP_DIR/moidify-server"
run_cmd "Installing frontend" bash -c "rm -rf '$APP_DIR/static' && cp -r '$TMPDIR/static' '$APP_DIR/static'"
[[ -f "$TMPDIR/version.txt" ]] && cp "$TMPDIR/version.txt" "$APP_DIR/version.txt"
# CLI + its per-command scripts (the wrapper looks in /opt/moidify/moidify-commands)
run_cmd "Installing CLI" install -m 755 "$TMPDIR/moidify" /usr/local/bin/moidify
run_cmd "Installing CLI commands" bash -c "rm -rf '$APP_DIR/moidify-commands' && cp -r '$TMPDIR/moidify-commands' '$APP_DIR/moidify-commands'"
# `moidify update` / `moidify uninstall` exec these from /opt/moidify
run_cmd "Installing update script" install -m 755 "$TMPDIR/update.sh" "$APP_DIR/update.sh"
run_cmd "Installing uninstall script" install -m 755 "$TMPDIR/uninstall.sh" "$APP_DIR/uninstall.sh"
chown -R "$SERVICE_USER":"$SERVICE_USER" "$APP_DIR" 2>/dev/null || true
ok "Application installed to $APP_DIR (v$VERSION)"

# ─── Step 9: ffmpeg ────────────────────────────────────────────────────────────
step "Installing ffmpeg (transcoding)"
if ! command -v ffmpeg &>/dev/null && [[ -n "$PKG_MANAGER" ]]; then
  case "$PKG_MANAGER" in
    apt)    run_cmd "Installing ffmpeg" bash -c "DEBIAN_FRONTEND=noninteractive apt install -y ffmpeg" || warn "ffmpeg install skipped (install manually: sudo apt install ffmpeg)" ;;
    dnf)    run_cmd "Installing ffmpeg" bash -c "dnf install -y ffmpeg" || warn "ffmpeg install skipped" ;;
    pacman) run_cmd "Installing ffmpeg" bash -c "pacman -S --noconfirm ffmpeg" || warn "ffmpeg install skipped" ;;
    zypper) run_cmd "Installing ffmpeg" bash -c "zypper install -y ffmpeg" || warn "ffmpeg install skipped" ;;
    apk)    run_cmd "Installing ffmpeg" bash -c "apk add ffmpeg" || warn "ffmpeg install skipped" ;;
  esac
else
  info "ffmpeg already present or no package manager - skipping."
fi
if command -v ffmpeg &>/dev/null; then
  ok "ffmpeg: $(ffmpeg -version 2>/dev/null | head -n 1 | awk '{print $3}')"
else
  warn "ffmpeg missing - transcoded stream qualities will serve the original file."
fi

# ─── Step 10: yt-dlp ───────────────────────────────────────────────────────────
step "Installing yt-dlp (URL imports)"
if command -v yt-dlp &>/dev/null; then
  info "yt-dlp already present ($(yt-dlp --version 2>/dev/null | head -n 1)) - skipping."
else
  # Prefer the distro package, fall back to the official standalone binary.
  INSTALLED=false
  if [[ -n "$PKG_MANAGER" ]]; then
    case "$PKG_MANAGER" in
      apt)    run_cmd "Installing yt-dlp (apt)" bash -c "DEBIAN_FRONTEND=noninteractive apt install -y yt-dlp" && INSTALLED=true ;;
      dnf)    run_cmd "Installing yt-dlp (dnf)" bash -c "dnf install -y yt-dlp" && INSTALLED=true ;;
      pacman) run_cmd "Installing yt-dlp (pacman)" bash -c "pacman -S --noconfirm yt-dlp" && INSTALLED=true ;;
      zypper) run_cmd "Installing yt-dlp (zypper)" bash -c "zypper install -y yt-dlp" && INSTALLED=true ;;
      apk)    run_cmd "Installing yt-dlp (apk)" bash -c "apk add yt-dlp" && INSTALLED=true ;;
    esac
  fi
  if ! $INSTALLED; then
    run_cmd "Installing yt-dlp (standalone binary)" \
      bash -c "curl -fL --retry 3 -o /usr/local/bin/yt-dlp '$YT_DLP_URL' && chmod 755 /usr/local/bin/yt-dlp" \
      || warn "yt-dlp install failed - URL imports will be unavailable."
  fi
fi

# ─── Step 11: configuration ────────────────────────────────────────────────────
step "Writing configuration"

# On reinstall, ask whether to keep the existing config (port / music folder)
if $REINSTALL && [[ -f "$CONFIG_DIR/config.json" ]]; then
  if _ask_choice "Keep existing config (port/music folder) or overwrite with defaults? [K]eep / [O]verwrite" "ko"; then
    case "$CHOICE" in
      k) KEEP_CONFIG=true ;;
      o) KEEP_CONFIG=false ;;
    esac
  else
    KEEP_CONFIG=true   # non-interactive reinstall: keep by default
  fi
fi

if $KEEP_CONFIG && [[ -f "$CONFIG_DIR/config.json" ]]; then
  info "Keeping existing config at $CONFIG_DIR/config.json"
  PORT=$(_json_file_get port "$CONFIG_DIR/config.json" 8000)
  CFG_MUSIC=$(_json_file_get music_dir "$CONFIG_DIR/config.json" "")
  if [[ -n "$CFG_MUSIC" ]]; then
    MUSIC_DIR_INPUT="$CFG_MUSIC"
    install -d -o "$SERVICE_USER" -g "$SERVICE_USER" "$MUSIC_DIR_INPUT" 2>/dev/null || true
  fi
else
  MAX_UPLOAD_SIZE_BYTES=$(awk -v g="$MAX_UPLOAD_SIZE_GB" 'BEGIN { printf "%d", g * 1024 * 1024 * 1024 }')
  cat > "$CONFIG_DIR/config.json" <<CONF
{
  "music_dir": "$MUSIC_DIR_INPUT",
  "covers_dir": "$DATA_DIR/covers",
  "db_path": "$DATA_DIR/music.db",
  "port": $PORT,
  "max_upload_size": $MAX_UPLOAD_SIZE_BYTES
}
CONF
  ok "Configuration written to $CONFIG_DIR/config.json"
fi
chown -R root:"$SERVICE_USER" "$CONFIG_DIR" 2>/dev/null || true
chmod 750 "$CONFIG_DIR/config.json" 2>/dev/null || true

# ─── Step 12: systemd ──────────────────────────────────────────────────────────
step "Installing systemd service"
# The unit points at the binary and sets MOIDIFY_BASE_DIR; the port comes from
# config.json, so a custom port needs no unit rewrite.
install -m 644 "$TMPDIR/moidify.service" "$SERVICE_FILE"
systemctl daemon-reload
ok "Systemd service installed (port $PORT)."

# ─── Step 13: firewall ─────────────────────────────────────────────────────────
step "Configuring firewall"
FW_TOOL=""
if command -v ufw &>/dev/null; then FW_TOOL="ufw";
elif command -v firewall-cmd &>/dev/null; then FW_TOOL="firewalld"; fi

if [[ -z "$FW_TOOL" ]]; then
  info "No supported firewall tool (ufw/firewalld) found - skipping."
  info "If this host is behind another firewall, open port $PORT manually."
elif _confirm "Open port $PORT in the firewall ($FW_TOOL)? [Y/n]"; then
  if [[ "$FW_TOOL" == "ufw" ]]; then
    if ! run_cmd "Opening port $PORT (ufw)" ufw allow "$PORT"/tcp; then
      warn "Could not open firewall port - open $PORT manually if needed."
    fi
  else
    if ! run_cmd "Opening port $PORT (firewalld)" bash -c "firewall-cmd --add-port=$PORT/tcp --permanent && firewall-cmd --reload"; then
      warn "Could not open firewall port - open $PORT manually if needed."
    fi
  fi
else
  info "Skipping firewall changes - open port $PORT manually if needed."
fi

# ─── Step 14: start ────────────────────────────────────────────────────────────
step "Starting Moidify"
systemctl enable moidify.service
systemctl restart moidify.service
sleep 2

if systemctl is-active --quiet moidify.service; then
  ok "${APP_NAME} is running!"
else
  warn "${APP_NAME} failed to start. Check: journalctl -u moidify.service -n 30 --no-pager"
fi

# ─── Summary ───────────────────────────────────────────────────────────────────
IP=$(ip route get 1 2>/dev/null | awk '{print $7}' || hostname -I 2>/dev/null | awk '{print $1}' || echo "localhost")
echo ""
echo -e "${GREEN}  ============================================${NC}"
echo -e "${GREEN}  ${NC}        ${BOLD}Installation complete${NC}          ${GREEN}${NC}"
echo -e "${GREEN}  ============================================${NC}"
echo ""
echo -e "     ${BOLD}Moidify v${VERSION}${NC} is running at:"
echo -e "        ${CYAN}http://${IP}:${PORT}${NC}"
echo ""
echo -e "     ${DIM}Music folder:${NC}   $MUSIC_DIR_INPUT"
echo -e "     ${DIM}Config:${NC}         $CONFIG_DIR/config.json"
echo -e "     ${DIM}Data:${NC}           $DATA_DIR"
echo -e "     ${DIM}Install log:${NC}    $LOGFILE"
echo -e "     ${DIM}Logs:${NC}           journalctl -u moidify.service -f"
echo ""
echo -e "     ${BOLD}Next:${NC} open the setup wizard to create your admin account:"
echo -e "        ${CYAN}http://${IP}:${PORT}/setup${NC}"
echo ""
echo -e "     ${DIM}Commands:${NC} run ${CYAN}moidify help${NC} to list all available commands"
echo ""
