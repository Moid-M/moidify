var syncedLyrics = [];
var vizActive = false;
var lyricsVizRAF = null;
var lyricsSyncInterval = null;
var lyricsEditMode = false;
var lyricsSourceText = '';
var lyricsScrollRAF = null;
var _lyricsGen = 0;
var _lyricsAttempted = false;
var _lyricsLinesCache = null;

function toggleLyrics() {
  var overlay = document.getElementById('lyrics-overlay');
  if (overlay.style.display !== 'none') {
    overlay.style.display = 'none';
    qs('#lyrics-btn').classList.remove('active');
    clearLyricsSync();
    return;
  }
  overlay.style.display = 'flex';
  qs('#lyrics-btn').classList.add('active');
  startLyricsSync();
  if (state.queue[state.currentIndex]) {
    fetchLyrics(state.queue[state.currentIndex]);
  } else {
    document.getElementById('lyrics-content').innerHTML = '<div class="lyrics-placeholder"><p>No track playing</p></div>';
    document.getElementById('lyrics-source').textContent = '';
  }
}

function startLyricsSync() {
  clearLyricsSync();
  lyricsSyncInterval = setInterval(function() {
    updateSyncedLyrics();
  }, 80);
}

function clearLyricsSync() {
  if (lyricsSyncInterval) { clearInterval(lyricsSyncInterval); lyricsSyncInterval = null; }
}

function parseLyricWords(text) {
  var re = /<(\d{2}):(\d{2})[\.:](\d{2,3})>\s*([^<]*)/g;
  var out = [];
  var m;
  while ((m = re.exec(text)) !== null) {
    var mins = parseInt(m[1]), secs = parseInt(m[2]), ms = parseInt(m[3]);
    if (m[3].length === 2) ms *= 10;
    var word = m[4];
    if (word === '' && out.length === 0) continue;
    out.push({ time: mins * 60 + secs + ms / 1000, text: word });
  }
  return out.length ? out : null;
}

async function fetchLyrics(track) {
  var gen = ++_lyricsGen;
  _lyricsAttempted = true;
  var content = document.getElementById('lyrics-content');
  document.getElementById('lyrics-title').textContent = track.title || '';
  document.getElementById('lyrics-artist').textContent = (track.artist || '') + (track.album ? '  ' + track.album : '');
  content.innerHTML = '<div class="lyrics-placeholder"><p>Searching for lyrics...</p></div>';
  document.getElementById('lyrics-source').textContent = '';
  syncedLyrics = [];
  lyricsEditMode = false;
  lyricsSourceText = '';
  var editBtn = document.getElementById('lyrics-edit-btn');
  var saveBtn = document.getElementById('lyrics-save-btn');
  if (editBtn) editBtn.classList.remove('active');
  if (saveBtn) saveBtn.style.display = 'none';

  var trackId = track.id || track.track_id;
  var lyricsText = null;
  var source = null;

  if (trackId) {
    try {
      var res = await fetch('/api/tracks/' + trackId + '/lyrics');
      if (res.ok) {
        var data = await res.json();
        if (data.lyrics && data.lyrics.trim()) {
          lyricsText = data.lyrics;
        }
      }
    } catch(e) {}
  }

  if (gen !== _lyricsGen) return; // stale response — user switched tracks

  if (!lyricsText) {
    content.innerHTML = '<div class="lyrics-placeholder"><svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5" opacity="0.3"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg><p>No lyrics found</p><p style="font-size: var(--fs-md);color:var(--text-muted);margin-top: var(--sp-1);">Click retry to search again</p><button onclick="fetchLyrics(state.queue[state.currentIndex])" class="btn-secondary" style="margin-top: var(--sp-3);">Retry</button></div>';
    window.currentLyrics = [];
    window.currentLyricsText = '';
    if (typeof renderNowPlayingLyrics === 'function') renderNowPlayingLyrics();
    return;
  }

  if (gen !== _lyricsGen) return;
  document.getElementById('lyrics-source').textContent = source || '';
  lyricsSourceText = lyricsText;
  if (typeof renderNowPlayingLyrics === 'function') renderNowPlayingLyrics();

  var syncedPattern = /\[(\d{2}):(\d{2})[\.:](\d{2,3})\]\s*(.*)/;
  var hasSynced = lyricsText.split('\n').some(function(line) { return syncedPattern.test(line); });

  if (hasSynced) {
    content.innerHTML = '';
    var _prevTime = null;
    syncedLyrics = lyricsText.split('\n').map(function(line) {
      var match = line.match(syncedPattern);
      if (match) {
        var mins = parseInt(match[1]), secs = parseInt(match[2]), ms = parseInt(match[3]);
        if (match[3].length === 2) ms *= 10;
        var t = mins * 60 + secs + ms / 1000;
        var overlap = (_prevTime !== null && Math.abs(_prevTime - t) < 0.001);
        _prevTime = t;
        var text = match[4].trim();
        var words = parseLyricWords(match[4]);
        return { time: t, text: text, words: words, overlap: overlap };
      }
      return { time: -1, text: line.trim(), words: null, overlap: false };
    }).filter(function(l) { return l.text; });

    syncedLyrics.forEach(function(l) {
      var div = document.createElement('div');
      div.className = 'lyrics-line' + (l.overlap ? ' overlap' : '');
      div.dataset.time = l.time;
      var body;
      if (l.words && l.words.length) {
        body = l.words.map(function(w) {
          return '<span class="lyrics-word" data-time="' + w.time + '">' + esc(w.text) + '</span>';
        }).join('');
      } else {
        body = '<span class="lyrics-text">' + esc(l.text) + '</span>';
      }
      div.innerHTML = body + '<span class="lyrics-progress-bar"></span>';
      content.appendChild(div);
    });
    _lyricsLinesCache = content.querySelectorAll('.lyrics-line');
    window.currentLyrics = syncedLyrics;
    window.currentLyricsText = null;
    if (syncedLyrics.length === 0) {
      content.innerHTML = '<div class="lyrics-placeholder"><p>No lyrics available</p></div>';
    }
  } else {
    content.innerHTML = '<div class="lyrics-plain">' + esc(lyricsText).split('\n').map(function(p) {
      return '<p>' + esc(p) + '</p>';
    }).join('') + '</div>';
    _lyricsLinesCache = null;
    window.currentLyrics = [];
    window.currentLyricsText = lyricsText;
  }
}

function refreshLyricsForCurrentTrack() {
  var overlay = document.getElementById('lyrics-overlay');
  if (overlay && overlay.style.display !== 'none' && state.queue[state.currentIndex]) {
    fetchLyrics(state.queue[state.currentIndex]);
  }
}

function toggleLyricsEdit() {
  // Admin-only (matches the backend's 403); the button is hidden for
  // non-admins in renderAuth(), this guard covers stale renders.
  if (!state.user || !state.user.is_admin) {
    showToast('Only admins can edit lyrics', 'error');
    return;
  }
  lyricsEditMode = !lyricsEditMode;
  var editBtn = document.getElementById('lyrics-edit-btn');
  var saveBtn = document.getElementById('lyrics-save-btn');
  var content = document.getElementById('lyrics-content');
  if (!editBtn || !saveBtn) return;

  if (lyricsEditMode) {
    editBtn.classList.add('active');
    saveBtn.style.display = '';
    content.innerHTML = '<textarea id="lyrics-editor">' + esc(lyricsSourceText) + '</textarea>';
    var ta = document.getElementById('lyrics-editor');
    ta.addEventListener('keydown', function(e) {
      if ((e.ctrlKey || e.metaKey) && e.key === 's') {
        e.preventDefault();
        saveLyricsEdit();
      }
    });
    setTimeout(function() { ta.focus(); }, 100);
  } else {
    editBtn.classList.remove('active');
    saveBtn.style.display = 'none';
    if (lyricsSourceText) {
      fetchLyrics(state.queue[state.currentIndex]);
    } else {
      content.innerHTML = '<div class="lyrics-placeholder"><p>No lyrics to display</p></div>';
    }
  }
}

async function saveLyricsEdit() {
  var textarea = document.getElementById('lyrics-editor');
  if (!textarea) return;
  var track = state.queue[state.currentIndex];
  var trackId = track && (track.id || track.track_id);
  if (!trackId) return;
  var newText = textarea.value;
  try {
    var res = await fetch('/api/tracks/' + trackId + '/lyrics', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json', 'token': state.token },
      body: JSON.stringify({ lyrics: newText }),
    });
    if (res.ok) {
      showToast('Lyrics saved', 'success');
      lyricsSourceText = newText;
      lyricsEditMode = false;
      qs('#lyrics-edit-btn').classList.remove('active');
      document.getElementById('lyrics-save-btn').style.display = 'none';
      document.getElementById('lyrics-source').textContent = 'Edited';
      fetchLyrics(track);
    } else {
      showToast('Failed to save lyrics', 'error');
    }
  } catch(e) {
    showToast('Failed to save lyrics', 'error');
  }
}

function updateSyncedLyrics() {
  if (syncedLyrics.length === 0 || !audio.duration) return;
  var currentTime = audio.currentTime;
  var activeIndex = -1;
  for (var i = 0; i < syncedLyrics.length; i++) {
    if (syncedLyrics[i].time >= 0 && syncedLyrics[i].time <= currentTime) {
      activeIndex = i;
    }
  }

  var lines = _lyricsLinesCache || qsa('.lyrics-line');
  var useFade = state.animations.lyricsFade !== false;
  var scrollTarget = null;
  lines.forEach(function(line, i) {
    if (i === activeIndex) {
      line.classList.add('active');
      line.style.opacity = '1';
      line.style.transform = 'scale(1)';
      if (syncedLyrics[i] && syncedLyrics[i].words) {
        var wSpans = line.querySelectorAll('.lyrics-word');
        var activeWord = -1;
        for (var w = 0; w < syncedLyrics[i].words.length; w++) {
          if (syncedLyrics[i].words[w].time <= currentTime) activeWord = w;
        }
        wSpans.forEach(function(span, w) {
          span.classList.toggle('active', w === activeWord);
          span.classList.toggle('sung', w < activeWord);
        });
      }
      if (!line.dataset.scrolled) {
        line.dataset.scrolled = '1';
        scrollTarget = line;
      }
    } else {
      line.classList.remove('active');
      line.dataset.scrolled = '';
      if (useFade) {
        var dist = Math.abs(i - activeIndex);
        if (dist === 1) {
          line.style.opacity = '0.5';
          line.style.transform = 'scale(0.95)';
        } else if (dist === 2) {
          line.style.opacity = '0.25';
          line.style.transform = 'scale(0.9)';
        } else {
          line.style.opacity = '0.08';
          line.style.transform = 'scale(0.85)';
        }
      } else {
        line.style.opacity = '1';
        line.style.transform = 'scale(1)';
      }
    }
  });

  if (activeIndex >= 0 && lines[activeIndex]) {
    var progressBar = lines[activeIndex].querySelector('.lyrics-progress-bar');
    if (progressBar) {
      var lineStart = syncedLyrics[activeIndex].time;
      var lineEnd = activeIndex < syncedLyrics.length - 1
        ? syncedLyrics[activeIndex + 1].time
        : lineStart + 5;
      var progress = Math.min(Math.max((currentTime - lineStart) / (lineEnd - lineStart), 0), 1);
      progressBar.style.width = (progress * 100) + '%';
    }
  }

  if (scrollTarget) {
    scrollTarget.scrollIntoView({ block: 'center', behavior: 'smooth' });
  }

  syncedLyrics.forEach(function(l, i) { l.active = (i === activeIndex); });
  window.currentLyrics = syncedLyrics;

  var npOverlay = document.getElementById('nowplaying-overlay');
  if (npOverlay && npOverlay.style.display !== 'none') {
    updateNowPlayingLyricsSync();
  }
}

function closeLyricsPanel() {
  var overlay = document.getElementById('lyrics-overlay');
  if (overlay) { overlay.style.display = 'none'; }
  var btn = document.getElementById('lyrics-btn');
  if (btn) btn.classList.remove('active');
  var editBtn = document.getElementById('lyrics-edit-btn');
  var saveBtn = document.getElementById('lyrics-save-btn');
  if (editBtn) editBtn.classList.remove('active');
  if (saveBtn) saveBtn.style.display = 'none';
  lyricsEditMode = false;
  stopLyricsVisualizer();
  var body = document.getElementById('lyrics-body');
  if (body) body.classList.remove('viz-open');
  var vizBtn = document.getElementById('viz-toggle-btn');
  if (vizBtn) vizBtn.classList.remove('active');
}

function toggleLyricsVisualizer() {
  var canvas = document.getElementById('lyrics-visualizer');
  var btn = document.getElementById('viz-toggle-btn');
  var body = document.getElementById('lyrics-body');
  if (!canvas) return;
  vizActive = !vizActive;
  if (vizActive) {
    body.classList.add('viz-open');
    btn.classList.add('active');
    startLyricsVisualizer();
  } else {
    body.classList.remove('viz-open');
    btn.classList.remove('active');
    stopLyricsVisualizer();
  }
}

function startLyricsVisualizer() {
  stopLyricsVisualizer();
  var canvas = document.getElementById('lyrics-visualizer');
  if (!canvas || !analyserNode) return;
  var body = document.getElementById('lyrics-body');
  canvas.width = 200;
  canvas.height = (body.offsetHeight || 400);
  var ctx = canvas.getContext('2d');
  var bufferLength = analyserNode.frequencyBinCount;
  var dataArray = new Uint8Array(bufferLength);
  var accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();

  function draw() {
    lyricsVizRAF = requestAnimationFrame(draw);
    analyserNode.getByteFrequencyData(dataArray);
    ctx.clearRect(0, 0, canvas.width, canvas.height);

    var barCount = Math.min(state.vizBars || 32, bufferLength);
    var mirror = state.vizMirror;
    var style = state.vizStyle || 'bars';
    var w = canvas.width / (mirror ? Math.ceil(barCount / 2) : barCount);
    var gap = 2;
    var centerX = canvas.width / 2;

    if (style === 'wave') {
      ctx.beginPath();
      var step = Math.max(1, Math.floor(bufferLength / 80));
      for (var i = 0; i < bufferLength; i += step) {
        var x = (i / bufferLength) * canvas.width;
        var y = canvas.height - (dataArray[i] / 255) * canvas.height * 0.8;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = accent + 'aa';
      ctx.lineWidth = 2;
      ctx.stroke();

      if (mirror) {
        ctx.beginPath();
        for (var i = 0; i < bufferLength; i += step) {
          var x = (i / bufferLength) * canvas.width;
          var y = (dataArray[i] / 255) * canvas.height * 0.8;
          if (i === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.stroke();
      }
      return;
    }

    if (style === 'blend') {
      var barWidth = canvas.width / barCount;
      for (var i = 0; i < barCount; i++) {
        var barHeight = (dataArray[i] / 255) * canvas.height;
        var hue = 260 + (dataArray[i] / 255) * 60;
        ctx.fillStyle = 'hsla(' + hue + ', 70%, 60%, 0.7)';
        ctx.fillRect(i * barWidth, canvas.height - barHeight, barWidth - gap, barHeight);
      }
      return;
    }

    // bars style
    if (mirror) {
      var halfCount = Math.ceil(barCount / 2);
      for (var i = 0; i < halfCount; i++) {
        var idx = Math.min(i * 2, bufferLength - 1);
        var barHeight = (dataArray[idx] / 255) * canvas.height * 0.9;
        var gradient = ctx.createLinearGradient(0, canvas.height, 0, 0);
        gradient.addColorStop(0, accent + '22');
        gradient.addColorStop(0.5, accent + '88');
        gradient.addColorStop(1, accent);
        ctx.fillStyle = gradient;

        var barW = w - gap;
        var xL = centerX - (i + 1) * w;
        var xR = centerX + i * w + (w - barW) / 2;
        ctx.beginPath();
        ctx.roundRect(xL, canvas.height - barHeight, barW, barHeight, 2);
        ctx.fill();
        ctx.beginPath();
        ctx.roundRect(xR, canvas.height - barHeight, barW, barHeight, 2);
        ctx.fill();
      }
    } else {
      for (var i = 0; i < barCount; i++) {
        var barHeight = (dataArray[i] / 255) * canvas.height * 0.9;
        var gradient = ctx.createLinearGradient(0, canvas.height, 0, 0);
        gradient.addColorStop(0, accent + '22');
        gradient.addColorStop(0.5, accent + '88');
        gradient.addColorStop(1, accent);
        ctx.fillStyle = gradient;

        var barW = w - gap;
        ctx.beginPath();
        ctx.roundRect(i * w + gap / 2, canvas.height - barHeight, barW, barHeight, 2);
        ctx.fill();
      }
    }
  }
  draw();
}

function stopLyricsVisualizer() {
  if (lyricsVizRAF) { cancelAnimationFrame(lyricsVizRAF); lyricsVizRAF = null; }
  var canvas = document.getElementById('lyrics-visualizer');
  if (canvas) {
    var ctx = canvas.getContext('2d');
    ctx.clearRect(0, 0, canvas.width, canvas.height);
  }
}
