#!/usr/bin/env bash
# Command: rescan
cmd_register "rescan" "Maintenance" "Rescan music folder" "rescan [--clean]"
cmd_rescan() {
  CLEAN=false
  for arg in "$@"; do
    if [[ "$arg" == "--clean" ]]; then CLEAN=true; break; fi
  done
  TOKEN_FILE="$DATA_DIR/.cli_token"
  TOKEN=""
  if [[ -f "$TOKEN_FILE" ]]; then
    TOKEN=$(cat "$TOKEN_FILE")
  else
    info "No CLI token found. Logging in as admin..."
    read -r -p "  Admin username: " ADMIN_USER </dev/tty
    read -r -s -p "  Admin password: " ADMIN_PASS </dev/tty
    echo ""
    LOGIN=$(curl -s http://localhost:${SERVER_PORT}/api/auth/login -X POST -H 'Content-Type: application/json' -d "{\"username\":\"$ADMIN_USER\",\"password\":\"$ADMIN_PASS\"}" 2>/dev/null)
    TOKEN=$(printf '%s' "$LOGIN" | json_get token)
    if [[ -z "$TOKEN" ]]; then
      err "Login failed."
      exit 1
    fi
    echo "$TOKEN" > "$TOKEN_FILE"
    chmod 600 "$TOKEN_FILE"
  fi
  if $CLEAN; then
    info "Starting clean rescan (will remove dead tracks + refresh metadata)..."
  else
    info "Starting rescan..."
  fi
  RESULT=$(curl -s http://localhost:${SERVER_PORT}/api/admin/rescan -X POST -H 'Content-Type: application/json' -H "token: $TOKEN" -d "{\"clean\":$CLEAN}" 2>/dev/null)
  RUNNING=$(printf '%s' "$RESULT" | json_get running false)
  if [[ "$RUNNING" == "true" ]]; then STATE="running"; else STATE="idle"; fi
  echo -e "  Status: ${STATE}"
  echo -e "  Files found: $(printf '%s' "$RESULT" | json_get files_found '?')"
  echo -e "  Imported: $(printf '%s' "$RESULT" | json_get files_imported '?')"
  ERRORS=$(printf '%s' "$RESULT" | json_array_strings errors | grep -c . || true)
  if [[ "$ERRORS" != "0" ]]; then
    echo -e "  ${YELLOW}Errors: $ERRORS${NC}"
    printf '%s' "$RESULT" | json_array_strings errors | sed 's/^/    - /'
  fi
  ok "Rescan completed."
}
