/* Sample the cover art and publish it as the page's ambient tint.

   This used to write to a `#backdrop` element that does not exist anywhere in
   the markup, so `bd.style` threw on every single track change and the
   surrounding `catch` swallowed it — the feature was silently dead. It now
   drives the `--ambient-rgb` / `--ambient-a` custom properties that
   refresh.css reads for the page wash and the home hero glow.

   Three deliberate choices:
   - averaged over a 16x16 grid — the old 1x1 draw let one dark corner decide
     the whole colour;
   - near-black and near-white pixels are skipped, so the tint tracks the
     artwork's actual colour instead of its background;
   - saturation is cut to 22%, which keeps the UI monochrome-clean and lets a
     cover add warmth without ever introducing a visible brand colour. */
var _ambientCache = {};

function setAmbient(rgb, alpha) {
  var root = document.documentElement;
  root.style.setProperty('--ambient-rgb', rgb);
  root.style.setProperty('--ambient-a', String(alpha));
}

function updateBackdrop(trackId) {
  if (!trackId) { setAmbient('255, 255, 255', 0); return; }
  var url = '/api/cover/' + trackId;
  if (_ambientCache[url] !== undefined) { setAmbient(_ambientCache[url], 0.72); return; }

  var img = new Image();
  img.crossOrigin = 'anonymous';
  img.onload = function() {
    try {
      var N = 16;
      var canvas = document.createElement('canvas');
      canvas.width = N;
      canvas.height = N;
      var ctx = canvas.getContext('2d');
      ctx.drawImage(img, 0, 0, N, N);
      var d = ctx.getImageData(0, 0, N, N).data;
      var r = 0, g = 0, b = 0, n = 0;
      for (var i = 0; i < d.length; i += 4) {
        var lum = 0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2];
        if (lum < 26 || lum > 244) continue;
        r += d[i]; g += d[i + 1]; b += d[i + 2]; n++;
      }
      if (!n) { r = g = b = 128; n = 1; }
      r /= n; g /= n; b /= n;
      var L = 0.299 * r + 0.587 * g + 0.114 * b;
      var S = 0.22;
      var rgb = Math.round(L + (r - L) * S) + ', ' +
                Math.round(L + (g - L) * S) + ', ' +
                Math.round(L + (b - L) * S);
      _ambientCache[url] = rgb;
      setAmbient(rgb, 0.72);
    } catch (e) { /* tainted canvas or decode failure: keep the default tint */ }
  };
  img.src = url;
}

function applyAnimations() {
  var cover = document.getElementById('queue-cover');
  var wrap = document.getElementById('queue-cover-wrap');
  var showVinyl = state.animations.vinylSpin !== false && state.currentIndex >= 0;
  cover.classList.toggle('vinyl-spin', showVinyl);
  if (wrap) wrap.classList.toggle('cd-hole', state.animations.cdHole !== false && showVinyl);

  var playBtn = document.getElementById('play-btn');
  var isPlaying = !audio.paused && audio.src;
  var glowEnabled = state.animations.glowPulse !== false && state.animSpeed !== 'off';
  playBtn.classList.toggle('playing', glowEnabled && isPlaying);

  var eqAnim = document.querySelector('.player-eq');
  if (eqAnim) {
    eqAnim.style.display = state.animations.eqAnim !== false && isPlaying ? 'flex' : 'none';
  }

  applyVinylSpeed();
}

function applyVinylSpeed() {
  var speed = state.vinylSpinSpeed || 4;
  document.documentElement.style.setProperty('--vinyl-speed', speed + 's');
}

function clearAnimations() {
  document.getElementById('queue-cover').classList.remove('vinyl-spin');
  var w = document.getElementById('queue-cover-wrap');
  if (w) w.classList.remove('cd-hole');
  document.getElementById('play-btn').classList.remove('playing');
}

function applyAnimationSettings() {
  var app = document.getElementById('app');
  var speed = state.animSpeed === 'off' || (!state.animations.cards && !state.animations.rows) ? 'anim-disabled' : '';
  app.classList.toggle('anim-disabled', !!speed);

  var durs = {slow:'0.3s', normal:'', fast:'0.08s', off:'0s'};
  var dur = durs[state.animSpeed] !== undefined ? durs[state.animSpeed] : '';
  if (dur !== undefined) {
    document.documentElement.style.setProperty('--anim-dur', dur || '');
    document.documentElement.style.setProperty('--transition-dur', dur || '');
  }

  app.classList.toggle('anim-cover-zoom', state.animations.coverZoom !== false);
  app.classList.toggle('anim-seek-shimmer', state.animations.seekShimmer !== false);

  applyVinylSpeed();
}

function applyTrackCovers() {
  var show = state.showTrackCovers;
  qsa('.track-row .track-cover').forEach(function(img) {
    img.style.display = show ? '' : 'none';
  });
  if (show) {
    qsa('.track-row').forEach(function(row) {
      var img = row.querySelector('.track-cover');
      if (!img) {
        var num = row.querySelector('.track-num');
        if (num && row.dataset.trackId) {
          img = document.createElement('img');
          img.className = 'track-cover';
          img.src = '/api/cover/' + row.dataset.trackId;
          img.alt = '';
          img.loading = 'lazy';
          img.onerror = function() { this.style.display = 'none'; };
          num.after(img);
        }
      }
    });
  }
}

function updateVolumeFill() {
  var vol = parseFloat(document.getElementById('volume').value) || 1;
  document.documentElement.style.setProperty('--vol-pct', (vol * 100) + '%');
  updateVolumeLabel();
}

function updateVolumeLabel() {
  var el = document.getElementById('vol-label');
  if (!el) return;
  var vol = parseFloat(document.getElementById('volume').value) || 1;
  el.textContent = Math.round(vol * 100) + '%';
}

function updateSeekFill() {
  if (audio.duration) {
    var pct = (audio.currentTime / audio.duration) * 100;
    var pctStr = pct + '%';
    document.documentElement.style.setProperty('--seek-pct', pctStr);
  }
}
