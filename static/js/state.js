function safeJSON(key, fallback) {
  try { return JSON.parse(localStorage.getItem(key) || JSON.stringify(fallback)); }
  catch(e) { return fallback; }
}

var _mq = localStorage.getItem('moidify_stream_quality') || 'high';
var state = {
  token: localStorage.getItem('moidify_token'),
  user: null,
  currentView: 'albums',
  currentData: null,
  queue: [],
  currentIndex: -1,
  playlists: [],
  // White is the default so it matches the `--accent` token in variables.css.
  // The old `#a0a0a0` came from the Python-era palette and left the play
  // button, active nav and primary CTAs a flat mid-grey at runtime even
  // though the stylesheet already said white.
  accentColor: localStorage.getItem('moidify_accent') || '#ffffff',
  eq: safeJSON('moidify_eq', null),
  eqPreset: localStorage.getItem('moidify_eq_preset') || 'Normal',
  crossfade: parseFloat(localStorage.getItem('moidify_crossfade') || '0'),
  animations: safeJSON('moidify_animations', {"cards":true,"rows":true,"transitions":true,"queueSlide":true,"vinylSpin":false,"glowPulse":true,"coverZoom":true,"eqAnim":true,"seekShimmer":true,"cdHole":true,"lyricsFade":true}),
  animSpeed: localStorage.getItem('moidify_anim_speed') || 'normal',
  vinylSpinSpeed: parseInt(localStorage.getItem('moidify_vinyl_speed') || '4'),
  repeatMode: localStorage.getItem('moidify_repeat') || 'off',
  shuffle: localStorage.getItem('moidify_shuffle') === 'true',
  lightMode: localStorage.getItem('moidify_light') === 'true',
  autoTheme: localStorage.getItem('moidify_auto_theme') !== 'false',
  liquidGlass: localStorage.getItem('moidify_liquid_glass') === 'true',
  sleepTimer: null,
  pinnedPlaylists: safeJSON('moidify_pinned', []),
  viewMode: localStorage.getItem('moidify_view') || 'grid',
  selectedTrackIds: [],
  shuffleOrder: [],
  shuffleIndex: 0,
  playHistory: [],
  smoothSeek: localStorage.getItem('moidify_smooth_seek') !== 'false',
  showTrackCovers: localStorage.getItem('moidify_show_track_covers') !== 'false',
  sortBy: null,
  sortDir: 'asc',
  currentTracks: [],
  currentQueue: [],
  _favedFlag: false,
  favedTracks: {},
  streamQuality: _mq || 'high',
  playbackSpeed: parseFloat(localStorage.getItem('moidify_speed') || '1'),
  gapless: localStorage.getItem('moidify_gapless') !== 'false',
  autoplay: localStorage.getItem('moidify_autoplay') === 'true',
  volumeNorm: localStorage.getItem('moidify_volume_norm') === 'true',
  pinnedAlbums: safeJSON('moidify_pinned_albums', []),
  pinnedArtists: safeJSON('moidify_pinned_artists', []),
  albumGrouping: localStorage.getItem('moidify_album_grouping') === '1',
  expandedAlbumGroups: safeJSON('moidify_expanded_groups', []),
  vizBars: parseInt(localStorage.getItem('moidify_viz_bars') || '32'),
  vizMirror: localStorage.getItem('moidify_viz_mirror') === 'true',
  vizStyle: localStorage.getItem('moidify_viz_style') || 'bars',
};

var audio = document.getElementById('audio');
var audioCtx = null;
var gainNode = null;
var eqNodes = [];
var isCrossfading = false;
var analyserNode = null;

var SLEEP_OPTIONS = [
  {label:'Off', value:0},
  {label:'End of Track', value:-1},
  {label:'End of Queue', value:-2},
  {label:'5 min', value:300},
  {label:'10 min', value:600},
  {label:'15 min', value:900},
  {label:'30 min', value:1800},
  {label:'45 min', value:2700},
  {label:'60 min', value:3600},
];

var EQ_PRESETS = {
  'Normal':        [0,0,0,0,0,0,0,0,0,0],
  'Bass Boost':    [6,5,4,2,0,-1,-2,-3,-4,-5],
  'Treble Boost':  [-4,-3,-2,-1,0,1,2,4,6,8],
  'Classical':     [4,3,2,1,0,0,1,2,3,4],
  'Dance':         [6,4,2,1,0,-1,-1,-2,-3,-4],
  'Jazz':          [4,3,1,0,0,1,2,3,4,5],
  'Pop':           [-2,-1,0,2,4,4,2,0,-1,-2],
  'Rock':          [5,4,2,0,-1,-2,0,2,4,5],
  'Vocal':         [-2,-2,-1,0,2,4,5,4,2,0],
};

// Hover colour for a given accent. Only neutral steps are listed; any other colour
// (e.g. one picked with the custom colour input) falls through to lighten/darkenColor.
var PALETTE = {
  '#ffffff': '#d6d6d6', '#d0d0d0': '#eaeaea', '#9a9a9a': '#bcbcbc', '#4a4a4a': '#6e6e6e',
  '#a0a0a0': '#c8c8c8', '#808080': '#a0a0a0', '#606060': '#808080',
};

function formatTime(sec) {
  if (!sec || isNaN(sec)) return '0:00';
  var m = Math.floor(sec / 60);
  var s = Math.floor(sec % 60);
  return m + ':' + (s < 10 ? '0' : '') + s;
}

function formatTimeLong(sec) {
  if (!sec || isNaN(sec)) return '0:00';
  var h = Math.floor(sec / 3600);
  var m = Math.floor((sec % 3600) / 60);
  var s = Math.floor(sec % 60);
  if (h > 0) return h + 'h ' + m + 'm ' + s + 's';
  return m + 'm ' + s + 's';
}

function qs(sel, parent) { return (parent || document).querySelector(sel); }
function qsa(sel, parent) { return Array.from((parent || document).querySelectorAll(sel)); }

function skeletonGrid(count) {
  var html = '<div class="skeleton-grid">';
  for (var i = 0; i < (count || 12); i++) {
    html += '<div class="skeleton-card"><div class="skeleton-img"></div><div class="skeleton-line"></div><div class="skeleton-line"></div></div>';
  }
  return html + '</div>';
}

function skeletonTrackRows(count) {
  var html = '';
  for (var i = 0; i < (count || 10); i++) {
    html += '<div class="skeleton-track"><div class="skeleton-num"></div><div class="skeleton-img-small"></div><div class="skeleton-line"></div><div class="skeleton-line"></div><div class="skeleton-line"></div></div>';
  }
  return html;
}

function esc(s) {
  if (s == null) return '';
  var d = document.createElement('div');
  d.textContent = s;
  return d.innerHTML;
}

function escAttr(s) {
  if (s == null) return '';
  return String(s).replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/'/g, '&#39;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

function applyAccent(color) {
  var chosen = color || '#ffffff';
  var canvas = canvasColor();
  // A picked colour that would blend into the canvas (white on white, grey on grey)
  // is flipped to its opposite so the accent always reads as an accent.
  var accent = chosen;
  if (contrastRatio(accent, canvas) < 2.5) accent = invertColor(accent);
  // Text drawn *on* the accent fill: whichever of black/white has more contrast.
  var onAccent = contrastRatio(accent, '#000000') >= contrastRatio(accent, '#ffffff')
    ? '#000000' : '#ffffff';
  var lum = colorLuminance(accent);
  var hover = PALETTE[accent] || ((lum !== null && lum > 0.4)
    ? darkenColor(accent, 16)
    : lightenColor(accent, 24));

  state.accentColor = chosen;
  state.accentResolved = accent;
  var root = document.documentElement;
  root.style.setProperty('--accent', accent);
  root.style.setProperty('--accent-text', onAccent);
  root.style.setProperty('--accent-hover', hover);
  root.style.setProperty('--accent-dim', hexToRgba(accent, 0.12));
  root.style.setProperty('--accent-glow', hexToRgba(accent, 0.25));
  localStorage.setItem('moidify_accent', chosen);
}

function applyTheme() {
  var light = state.lightMode;
  if (state.autoTheme && window.matchMedia) {
    light = window.matchMedia('(prefers-color-scheme: light)').matches;
  }
  document.body.classList.toggle('light-mode', light);
  localStorage.setItem('moidify_light', state.lightMode);
  localStorage.setItem('moidify_auto_theme', state.autoTheme);
  applyCustomThemeColors();
  // The canvas may just have changed, so the accent has to be re-derived from it.
  applyAccent(state.accentColor);
}

function applyLiquidGlass() {
  document.body.classList.toggle('theme-liquid-glass', state.liquidGlass);
  localStorage.setItem('moidify_liquid_glass', state.liquidGlass);
}

function applyCustomThemeColors() {
  var vars = ['bg','bg-card','text-primary','text-muted','border'];
  vars.forEach(function(name) {
    var stored = localStorage.getItem('moidify_theme_' + name);
    if (stored) {
      document.documentElement.style.setProperty('--' + name, stored);
    }
  });
}

function lightenColor(hex, percent) {
  var num = parseInt(hex.replace('#', ''), 16);
  var amt = Math.round(2.55 * percent);
  var R = Math.min(255, (num >> 16) + amt);
  var G = Math.min(255, ((num >> 8) & 0x00FF) + amt);
  var B = Math.min(255, (num & 0x0000FF) + amt);
  return '#' + (0x1000000 + R * 0x10000 + G * 0x100 + B).toString(16).slice(1);
}

function darkenColor(hex, percent) {
  var num = parseInt(hex.replace('#', ''), 16);
  var amt = Math.round(2.55 * percent);
  var R = Math.max(0, (num >> 16) - amt);
  var G = Math.max(0, ((num >> 8) & 0x00FF) - amt);
  var B = Math.max(0, (num & 0x0000FF) - amt);
  return '#' + (0x1000000 + R * 0x10000 + G * 0x100 + B).toString(16).slice(1);
}

function parseHex(hex) {
  var h = String(hex == null ? '' : hex).trim().replace(/^#/, '');
  if (h.length === 3) h = h[0] + h[0] + h[1] + h[1] + h[2] + h[2];
  if (!/^[0-9a-fA-F]{6}$/.test(h)) return null;
  return parseInt(h, 16);
}

// WCAG relative luminance (0..1).
function colorLuminance(hex) {
  var n = parseHex(hex);
  if (n === null) return null;
  function ch(v) {
    v /= 255;
    return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  }
  return 0.2126 * ch((n >> 16) & 255) + 0.7152 * ch((n >> 8) & 255) + 0.0722 * ch(n & 255);
}

function contrastRatio(a, b) {
  var la = colorLuminance(a);
  var lb = colorLuminance(b);
  if (la === null || lb === null) return 1;
  var hi = Math.max(la, lb);
  var lo = Math.min(la, lb);
  return (hi + 0.05) / (lo + 0.05);
}

function invertColor(hex) {
  var n = parseHex(hex);
  if (n === null) return hex;
  return '#' + (0x1000000 + (0xFFFFFF ^ n)).toString(16).slice(1);
}

// Canvas the accent has to sit on, read back from the cascade so that custom theme
// colours (applyCustomThemeColors) are taken into account.
function canvasColor() {
  var v = '';
  try { v = getComputedStyle(document.documentElement).getPropertyValue('--bg').trim(); } catch (e) {}
  if (parseHex(v) !== null) return v;
  return (document.body && document.body.classList.contains('light-mode')) ? '#f2f2f5' : '#121212';
}

function hexToRgba(hex, alpha) {
  var num = parseInt(hex.replace('#', ''), 16);
  return 'rgba(' + (num >> 16) + ', ' + ((num >> 8) & 0xFF) + ', ' + (num & 0xFF) + ', ' + alpha + ')';
}
