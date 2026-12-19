#!/usr/bin/env bash
# Command: reset-password
cmd_register "reset-password" "Maintenance" "Reset admin password"
cmd_reset_password() {
  if [[ $EUID -ne 0 ]]; then
    err "This command must be run as root (sudo)."
    exit 1
  fi
  # Hashing, salt and the Subsonic Fernet copy all live in the server binary
  # now - no python3, no direct DB writes from the shell (Phase 7).
  SERVER_BIN="$APP_DIR/moidify-server"
  if [[ ! -x "$SERVER_BIN" ]]; then
    err "Server binary not found at $SERVER_BIN"
    exit 1
  fi
  echo ""
  info "Reset admin password for Moidify"
  echo ""
  while true; do
    read -r -s -p "  New admin password: " ADMIN_PASS </dev/tty
    echo ""
    if [[ -z "$ADMIN_PASS" ]]; then
      err "Password cannot be empty"; continue
    fi
    if [[ ${#ADMIN_PASS} -lt 8 ]]; then
      err "Password must be at least 8 characters"; continue
    fi
    if ! [[ "$ADMIN_PASS" =~ [a-z] ]]; then
      err "Password must contain a lowercase letter"; continue
    fi
    if ! [[ "$ADMIN_PASS" =~ [A-Z] ]]; then
      err "Password must contain an uppercase letter"; continue
    fi
    if ! [[ "$ADMIN_PASS" =~ [0-9] ]]; then
      err "Password must contain a digit"; continue
    fi
    read -r -s -p "  Confirm password: " ADMIN_PASS2 </dev/tty
    echo ""
    if [[ "$ADMIN_PASS" == "$ADMIN_PASS2" ]]; then
      break
    fi
    err "Passwords do not match, try again."
  done
  if printf '%s' "$ADMIN_PASS" | "$SERVER_BIN" reset-password; then
    ok "Admin password reset successfully."
  else
    err "Password reset failed - is the database initialized? Check: moidify logs"
    exit 1
  fi
}
