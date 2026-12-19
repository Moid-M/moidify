#!/usr/bin/env bash
# Command: restart
cmd_register "restart" "Service" "Restart moidify service"
cmd_restart() {
  info "Restarting moidify..."
  if systemctl restart "$SERVICE" 2>/dev/null; then
    sleep 1
    if systemctl is-active --quiet "$SERVICE" 2>/dev/null; then
      ok "Moidify restarted → $(url)"
    else
      warn "Check logs: moidify logs"
    fi
  else
    pkill -f "moidify-server" 2>/dev/null || true
    if [[ -x "$APP_DIR/moidify-server" ]]; then
      cd "$APP_DIR"
      nohup "$APP_DIR/moidify-server" > /tmp/moidify.log 2>&1 &
      disown
      sleep 1
      ok "Moidify restarted → $(url)"
    fi
  fi
}
