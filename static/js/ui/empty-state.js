// Shared empty / error state block for views and panels. Returns an HTML
// string; call sites supply their own wording (already escaped) and may
// pass a custom icon, a hint line, or the compact text-only variant for
// narrow panels such as the queue.
function emptyState(opts) {
  opts = opts || {};
  var cls = 'empty-state' + (opts.error ? ' is-error' : '') + (opts.compact ? ' is-compact' : '');
  var html = '<div class="' + cls + '">';
  if (!opts.compact) {
    html += '<div class="empty-state-icon">' + (opts.icon || (opts.error ? errorStateIcon() : emptyStateIcon())) + '</div>';
  }
  html += '<p class="empty-state-title">' + opts.title + '</p>';
  if (opts.hint) html += '<p class="empty-state-hint">' + opts.hint + '</p>';
  return html + '</div>';
}

function emptyStateIcon() {
  return '<svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>';
}

function errorStateIcon() {
  return '<svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/></svg>';
}
