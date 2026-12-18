function playFromQueue(queue, index) {
  if (state.currentIndex >= 0 && state.currentIndex !== index && state.currentIndex < state.queue.length) {
    state.playHistory.push(state.currentIndex);
  }
  state.queue = queue; state.currentIndex = index;
  if (typeof _lyricsAttempted !== 'undefined') _lyricsAttempted = false;

  if (state.shuffle && (!state.shuffleOrder.length || state.shuffleOrder.length !== queue.length)) {
    state.shuffleOrder = generateShuffleOrder(queue.length);
    state.shuffleIndex = 0;
    for (var si = 0; si < state.shuffleOrder.length; si++) {
      if (state.shuffleOrder[si] === index) { state.shuffleIndex = si; break; }
    }
  }

  var track = queue[index];
  if (!track) return;

  audio.src = '/api/stream/' + track.id + '?quality=' + (state.streamQuality || 'high');
  // Reset progress UI so a previous track's position never leaks into the new one.
  document.getElementById('seek').value = 0;
  document.getElementById('queue-seek').value = 0;
  document.getElementById('current-time').textContent = '0:00';
  document.getElementById('queue-current-time').textContent = '0:00';
  document.documentElement.style.setProperty('--seek-pct', '0%');
  audio.play().catch(function() {});
  fetch('/api/play/' + track.id, {method:'POST', headers: state.token ? {'token': state.token} : {}});

  updatePlayerUI(track);
  saveSession();
  lastfmNowPlaying(track);
}

function loadAndPlay(track, queue, index, startTime) {
  if (state.currentIndex >= 0 && state.currentIndex !== index && state.currentIndex < state.queue.length) {
    state.playHistory.push(state.currentIndex);
  }
  state.queue = queue; state.currentIndex = index;

  if (state.shuffle && (!state.shuffleOrder.length || state.shuffleOrder.length !== queue.length)) {
    state.shuffleOrder = generateShuffleOrder(queue.length);
    state.shuffleIndex = 0;
    for (var si = 0; si < state.shuffleOrder.length; si++) {
      if (state.shuffleOrder[si] === index) { state.shuffleIndex = si; break; }
    }
  }

  if (!track) return;

  updatePlayerUI(track);
  audio.addEventListener('loadedmetadata', function onMeta() {
    audio.removeEventListener('loadedmetadata', onMeta);
    audio.currentTime = startTime || 0;
    audio.play().catch(function() {});
  });
  audio.src = '/api/stream/' + track.id + '?quality=' + (state.streamQuality || 'high');
  fetch('/api/play/' + track.id, {method:'POST', headers: state.token ? {'token': state.token} : {}});
  lastfmNowPlaying(track);
}

function applyVolumeNorm(track) {
  if (!state.volumeNorm || !track) return;
  fetch('/api/tracks/' + track.id + '/gain').then(function(r) { return r.json(); }).then(function(data) {
    if (data.gain != null) {
      var gainDb = data.gain;
      var gainVal = Math.pow(10, gainDb / 20);
      gainVal = Math.max(0.5, Math.min(1.5, gainVal));
      try {
        var ctx = getAudioCtx();
        if (gainNode) gainNode.gain.value = gainVal;
      } catch(e) {}
    }
  }).catch(function() {});
}

function updatePlayerUI(track) {
  document.getElementById('player-title').textContent = track.title||'';
  document.getElementById('player-artist').textContent = (track.artist||'Unknown')+(track.album?'  '+track.album:'');
  document.getElementById('player-cover').src = '/api/cover/'+track.id;
  qs('#play-btn').innerHTML = iconPause();

  // Highlight by track id, not by queue index — queue order and DOM order
  // frequently diverge (shuffle, sorting, appended similar tracks).
  qsa('.track-row').forEach(function(el) {
    if (el.dataset.trackId === String(track.id)) el.classList.add('playing');
    else el.classList.remove('playing');
  });

  checkFavoriteStatus(track.id);
  renderQueuePanel();
  updateBackdrop(track.id);
  updateMediaSession(track);
  applyEQ();
  autoShowQueue();
  applyAnimations();
  // Reset lyric state so the new track's lyrics are fetched instead of
  // showing the previous track's lyrics (Cinema View + lyrics panel).
  window.currentLyrics = null;
  window.currentLyricsText = null;
  if (typeof _lyricsAttempted !== 'undefined') _lyricsAttempted = false;
  refreshLyricsForCurrentTrack();
  var npOverlay = document.getElementById('nowplaying-overlay');
  if (npOverlay && npOverlay.classList.contains('visible')) updateNowPlaying();

  if (state.gapless) preloadNextTrack();
  applyVolumeNorm(track);
}

function togglePlay() {
  if (audio.paused && audio.src) { audio.play().catch(function() {}); qs('#play-btn').innerHTML = iconPause(); }
  else if (!audio.paused) { audio.pause(); qs('#play-btn').innerHTML = iconPlay(); }
}

function fetchSimilarAndAppend(lastTrackId) {
  fetch('/api/tracks/' + lastTrackId + '/similar?limit=10').then(function(r) { return r.json(); }).then(function(tracks) {
    if (tracks && tracks.length) {
      var prevLen = state.queue.length;
      tracks.forEach(function(t) { addTrackToQueueEnd(t); });
      renderQueuePanel();
      if (state.queue.length > prevLen) {
        playFromQueue(state.queue, prevLen);
      }
    }
  }).catch(function() {});
}

function nextTrack() {
  if (state.queue.length===0) return;
  if (isCrossfading) return;
  clearCrossfadeTimer();
  if (state.repeatMode === 'one' && state.currentIndex >= 0) {
    audio.currentTime = 0; audio.play().catch(function() {});
    state.repeatMode = 'off';
    localStorage.setItem('moidify_repeat', 'off');
    renderRepeatShuffleButtons();
    return;
  }

  if (state.currentIndex >= 0) state.playHistory.push(state.currentIndex);

  var lastTrackId = state.queue[state.currentIndex] ? state.queue[state.currentIndex].id : null;
  var isLastTrack = state.currentIndex >= state.queue.length - 1;

  var next;
  if (state.shuffle && state.queue.length > 1 && state.shuffleOrder.length) {
    state.shuffleIndex++;
    if (state.shuffleIndex >= state.shuffleOrder.length) {
      if (state.autoplay && lastTrackId != null) {
        fetchSimilarAndAppend(lastTrackId);
        qs('#play-btn').innerHTML = iconPlay();
        document.getElementById('np-play').innerHTML = iconPlay();
        saveSession();
        renderQueuePanel(); checkSleepTimer('ended'); clearAnimations(); return;
      } else {
        state.shuffleIndex = 0;
        if (state.repeatMode === 'off') {
          state.currentIndex = -1; audio.src = ''; qs('#play-btn').innerHTML = iconPlay();
          renderQueuePanel(); checkSleepTimer('ended'); clearAnimations(); return;
        }
      }
    }
    if (next == null) next = state.shuffleOrder.length > 0 ? state.shuffleOrder[state.shuffleIndex] : null;
  } else {
    next = state.currentIndex + 1;
    if (next >= state.queue.length) {
      if (state.repeatMode === 'all') { next = 0; }
      else if (state.autoplay && lastTrackId != null) {
        fetchSimilarAndAppend(lastTrackId);
        qs('#play-btn').innerHTML = iconPlay();
        document.getElementById('np-play').innerHTML = iconPlay();
        saveSession();
        renderQueuePanel(); checkSleepTimer('ended'); clearAnimations(); return;
      } else {
        state.currentIndex = -1; audio.src = ''; qs('#play-btn').innerHTML = iconPlay();
        renderQueuePanel(); checkSleepTimer('ended'); clearAnimations(); return;
      }
    }
  }

  if (next == null || next >= state.queue.length) {
    state.currentIndex = -1; audio.src = ''; qs('#play-btn').innerHTML = iconPlay();
    renderQueuePanel(); checkSleepTimer('ended'); clearAnimations(); return;
  }
  if (state.gapless) {
    gaplessCrossfadeToNext();
  } else if (state.crossfade > 0 && audio.src) {
    crossfadeTo(state.queue, next);
  } else {
    playFromQueue(state.queue, next);
  }
}

function prevTrack() {
  if (state.queue.length===0) return;
  clearCrossfadeTimer();
  if (state.shuffle && state.playHistory.length) {
    var prev = state.playHistory.pop();
    playFromQueue(state.queue, prev);
    return;
  }
  var prev = state.currentIndex - 1;
  if (prev < 0) {
    if (state.repeatMode === 'all') { prev = state.queue.length - 1; }
    else {
      if (audio.currentTime > 3) { audio.currentTime = 0; return; }
      return;
    }
  }
  if (state.crossfade > 0 && audio.src) {
    crossfadeTo(state.queue, prev);
  } else {
    playFromQueue(state.queue, prev);
  }
}

function seekRelative(seconds) {
  if (!audio.duration) return;
  audio.currentTime = Math.max(0, Math.min(audio.duration, audio.currentTime + seconds));
}

function startCrossfade(queue, index) {
  if (isCrossfading) return;
  isCrossfading = true;
  var duration = state.crossfade;
  var fadeInterval = 50;
  var targetVol = audio.muted ? 0 : (parseFloat(document.getElementById('volume').value) || 1);

  var steps = Math.floor((duration * 1000) / fadeInterval);
  var step = 0;
  var timer = setInterval(function() {
    step++;
    var progress = step / steps;
    audio.volume = targetVol * Math.max(0, 1 - progress);
    if (progress >= 1) {
      clearInterval(timer);
      audio.volume = 0;
      playFromQueue(queue, index);
      var fadeSteps = Math.max(8, Math.floor(duration * 1000 / fadeInterval / 3));
      var fadeStep = 0;
      var fadeIn = setInterval(function() {
        fadeStep++;
        var p = fadeStep / fadeSteps;
        audio.volume = Math.min(targetVol, p * targetVol);
        if (audio.volume + 0.01 >= targetVol) { clearInterval(fadeIn); isCrossfading = false; }
      }, fadeInterval);
    }
  }, fadeInterval);
}

function crossfadeTo(queue, index) {
  if (isCrossfading) return;
  isCrossfading = true;
  var duration = state.crossfade;
  var fadeInterval = 50;
  var targetVol = audio.muted ? 0 : (parseFloat(document.getElementById('volume').value) || 1);

  audio.volume = 0;
  playFromQueue(queue, index);
  var fadeSteps = Math.max(8, Math.floor(duration * 1000 / fadeInterval / 3));
  var fadeStep = 0;
  var fadeIn = setInterval(function() {
    fadeStep++;
    var p = fadeStep / fadeSteps;
    audio.volume = Math.min(targetVol, p * targetVol);
    if (audio.volume + 0.01 >= targetVol) { clearInterval(fadeIn); isCrossfading = false; }
  }, fadeInterval);
}

function updateMediaSession(track) {
  if (!('mediaSession' in navigator)) return;
  navigator.mediaSession.metadata = new MediaMetadata({
    title: track.title || '',
    artist: track.artist || 'Unknown',
    album: track.album || '',
    artwork: [{ src: '/api/cover/'+track.id, sizes: '300x300', type: 'image/jpeg' }],
  });
  navigator.mediaSession.setActionHandler('play', function(){togglePlay();});
  navigator.mediaSession.setActionHandler('pause', function(){togglePlay();});
  navigator.mediaSession.setActionHandler('previoustrack', function(){prevTrack();});
  navigator.mediaSession.setActionHandler('nexttrack', function(){nextTrack();});
  navigator.mediaSession.setActionHandler('seekto', function(e){if(e.seekTime)audio.currentTime=e.seekTime;});
}

function getAudioCtx() {
  if (!audioCtx) {
    try {
      audioCtx = new (window.AudioContext || window.webkitAudioContext)();
      var source = audioCtx.createMediaElementSource(audio);
      gainNode = audioCtx.createGain();
      gainNode.gain.value = 1;
      source.connect(gainNode);
      buildEQChain();
    } catch(e) {
      showToast('Audio processing (EQ, visualizer) unavailable in this browser', 'error');
      return null;
    }
  }
  if (audioCtx.state === 'suspended') audioCtx.resume();
  return audioCtx;
}

function buildEQChain() {
  if (!gainNode) return;
  eqNodes.forEach(function(n){n.disconnect();});
  eqNodes = [];

  var freqs = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
  var prevNode = gainNode;

  freqs.forEach(function(freq) {
    var filter = audioCtx.createBiquadFilter();
    filter.type = 'peaking';
    filter.frequency.value = freq;
    filter.Q.value = 1;
    filter.gain.value = 0;
    prevNode.connect(filter);
    eqNodes.push(filter);
    prevNode = filter;
  });

  // Create analyser for visualizer
  analyserNode = audioCtx.createAnalyser();
  analyserNode.fftSize = 512;
  prevNode.connect(analyserNode);
  analyserNode.connect(audioCtx.destination);
}

function applyEQ() {
  var values;
  if (state.eqPreset && EQ_PRESETS[state.eqPreset]) {
    values = EQ_PRESETS[state.eqPreset];
    if (state.eq) values = state.eq;
  } else if (state.eq) {
    values = state.eq;
  } else {
    values = EQ_PRESETS['Normal'];
  }
  try {
    var ctx = getAudioCtx();
    if (!ctx) return;
    eqNodes.forEach(function(node, i) {
      if (values[i] !== undefined) node.gain.value = values[i];
    });
  } catch(e) {}
}

function setEQPreset(name) {
  state.eqPreset = name;
  state.eq = null;
  localStorage.setItem('moidify_eq_preset', name);
  localStorage.removeItem('moidify_eq');
  applyEQ();
}

function setEQBand(index, value) {
  state.eqPreset = 'Custom';
  if (!state.eq) state.eq = EQ_PRESETS['Normal'].slice();
  state.eq[index] = value;
  localStorage.setItem('moidify_eq', JSON.stringify(state.eq));
  localStorage.setItem('moidify_eq_preset', 'Custom');
  applyEQ();
}

function setupHoldRepeat(btnId, fn) {
  var btn = document.getElementById(btnId);
  var interval = null;
  btn.addEventListener('mousedown', function(){fn();interval=setInterval(fn,200);});
  btn.addEventListener('mouseup', function(){clearInterval(interval);});
  btn.addEventListener('mouseleave', function(){clearInterval(interval);});
}

/* ---- Now Playing view ---- */
function toggleNowPlaying() {
  var overlay = document.getElementById('nowplaying-overlay');
  if (overlay.classList.contains('visible')) {
    overlay.classList.remove('visible');
    overlay.style.display = 'none';
    return;
  }
  if (!state.queue[state.currentIndex]) return;
  overlay.style.display = 'flex';
  // Force reflow then add visible class for transition
  overlay.offsetHeight;
  overlay.classList.add('visible');
  updateNowPlaying();
}

function updateNowPlaying() {
  var track = state.queue[state.currentIndex];
  if (!track) return;
  var coverUrl = '/api/cover/' + (track.id || track.track_id);
  var cover = document.getElementById('np-cover');
  if (cover) cover.src = coverUrl;
  var backdrop = document.getElementById('np-backdrop');
  if (backdrop) backdrop.style.backgroundImage = 'url(' + coverUrl + ')';
  document.getElementById('np-title').textContent = track.title || '';
  document.getElementById('np-artist').textContent = (track.artist || 'Unknown') + (track.album ? ' \u2022 ' + track.album : '');
  document.getElementById('np-total-time').textContent = formatTime(audio.duration || track.duration || 0);
  // Store nav data for click handlers
  document.getElementById('np-title').dataset.navigateAlbum = track.album || '';
  document.getElementById('np-title').dataset.navigateArtist = track.artist || '';
  document.getElementById('np-artist').dataset.navigateArtist = track.artist || '';
  updateNowPlayingProgress();
  renderNowPlayingLyrics();
}

function updateNowPlayingProgress() {
  if (!audio.duration) return;
  var pct = (audio.currentTime / audio.duration) * 100;
  document.getElementById('np-seek').value = pct;
  document.getElementById('np-current-time').textContent = formatTime(audio.currentTime);
  document.getElementById('np-seek').style.setProperty('--seek-pct', pct + '%');
}

function renderNowPlayingLyrics() {
  var container = document.getElementById('np-lyrics-content');
  var track = state.queue[state.currentIndex];
  if (!track) { container.innerHTML = ''; return; }
  if (window.currentLyrics && window.currentLyrics.length) {
    container.innerHTML = window.currentLyrics.map(function(l) {
      var cls = 'lyrics-line' + (l.active ? ' active' : '') + (l.overlap ? ' overlap' : '');
      if (l.words && l.words.length) {
        var wordsHtml = l.words.map(function(w) {
          return '<span class="lyrics-word" data-time="' + w.time + '">' + esc(w.text) + '</span>';
        }).join('');
        return '<div class="' + cls + '" data-time="' + (l.time || 0) + '">' + wordsHtml + '</div>';
      }
      return '<div class="' + cls + '" data-time="' + (l.time || 0) + '">' + esc(l.text || l) + '</div>';
    }).join('');
  } else if (window.currentLyricsText) {
    container.innerHTML = '<div class="lyrics-line">' + esc(window.currentLyricsText).replace(/\n/g, '<br>') + '</div>';
  } else if (_lyricsAttempted) {
    container.innerHTML = '<div class="lyrics-line" style="color:var(--text-muted);">No lyrics available</div>';
  } else {
    container.innerHTML = '<div class="lyrics-line" style="color:var(--text-muted);">Loading lyrics...</div>';
    fetchLyrics(track);
  }
}

function updateNowPlayingLyricsSync() {
  var container = document.getElementById('np-lyrics-content');
  if (!container || !window.currentLyrics) return;
  var lines = container.querySelectorAll('.lyrics-line');
  for (var i = 0; i < window.currentLyrics.length; i++) {
    if (lines[i]) {
      var isActive = window.currentLyrics[i].active;
      lines[i].className = 'lyrics-line' + (isActive ? ' active' : '');
      if (isActive && window.currentLyrics[i].words) {
        var wSpans = lines[i].querySelectorAll('.lyrics-word');
        var activeWord = -1;
        var ct = audio.currentTime || 0;
        for (var w = 0; w < window.currentLyrics[i].words.length; w++) {
          if (window.currentLyrics[i].words[w].time <= ct) activeWord = w;
        }
        wSpans.forEach(function(span, w) {
          span.classList.toggle('active', w === activeWord);
          span.classList.toggle('sung', w < activeWord);
        });
      }
      if (isActive) {
        lines[i].scrollIntoView({ block: 'center', behavior: 'smooth' });
      }
    }
  }
}

/* ---- Full-screen album art ---- */
function openFullScreenArt(trackId) {
  var fsArt = document.getElementById('fs-art');
  var img = document.getElementById('fs-art-img');
  img.src = '/api/cover/' + trackId;
  fsArt.style.display = 'flex';
}

function closeFullScreenArt() {
  document.getElementById('fs-art').style.display = 'none';
}

/* ---- Gapless Playback ---- */
function preloadNextTrack() {
  var next = getNextTrackIndex();
  if (next == null || !state.queue[next]) return;
  var nextTrackData = state.queue[next];
  var existing = document.getElementById('next-audio');
  if (existing) existing.remove();

  var nextAudio = document.createElement('audio');
  nextAudio.id = 'next-audio';
  nextAudio.preload = 'auto';
  nextAudio.src = '/api/stream/' + nextTrackData.id + '?quality=' + (state.streamQuality || 'high');
  nextAudio.style.display = 'none';
  document.body.appendChild(nextAudio);
}

function getNextTrackIndex() {
  if (state.queue.length === 0) return null;
  if (state.repeatMode === 'one') return state.currentIndex;
  if (state.shuffle && state.queue.length > 1 && state.shuffleOrder.length) {
    var si = state.shuffleIndex + 1;
    if (si >= state.shuffleOrder.length) {
      if (state.repeatMode === 'off') return null;
      si = 0;
    }
    return state.shuffleOrder[si];
  }
  var next = state.currentIndex + 1;
  if (next >= state.queue.length) {
    if (state.repeatMode === 'all') next = 0;
    else return null;
  }
  return next;
}

var _crossfadeTimer = null;

function clearCrossfadeTimer() {
  if (_crossfadeTimer) {
    clearInterval(_crossfadeTimer);
    _crossfadeTimer = null;
  }
}

function gaplessCrossfadeToNext() {
  if (isCrossfading) return;
  var nextAudio = document.getElementById('next-audio');
  if (!nextAudio || !nextAudio.readyState || nextAudio.readyState < 2) {
    nextTrackFallback();
    return;
  }

  var nextIdx = getNextTrackIndex();
  if (nextIdx == null) { nextTrackFallback(); return; }

  isCrossfading = true;
  clearCrossfadeTimer();
  var fadeDuration = 2000;
  var fadeInterval = 50;
  var steps = fadeDuration / fadeInterval;
  var step = 0;
  var mainVol = parseFloat(document.getElementById('volume').value) || 1;
  var targetVol = mainVol;

  // Start playing next audio at volume 0
  nextAudio.volume = 0;
  nextAudio.play();

  _crossfadeTimer = setInterval(function() {
    step++;
    var progress = step / steps;
    var currentVol = Math.max(0, mainVol * (1 - progress));
    var nextVol = Math.min(targetVol, mainVol * progress);
    try { audio.volume = currentVol; } catch(e) {}
    try { nextAudio.volume = nextVol; } catch(e) {}

    if (progress >= 1) {
      clearCrossfadeTimer();
      audio.pause();
      audio.src = '';
      // Swap: set main audio to next track's properties
      var nextTrack = state.queue[nextIdx];
      state.currentIndex = nextIdx;
      audio.src = nextAudio.src;
      audio.currentTime = nextAudio.currentTime;
      audio.volume = targetVol;
      audio.play().catch(function() {});
      nextAudio.remove();
      updatePlayerUI(nextTrack);
      isCrossfading = false;
    }
  }, fadeInterval);
}

function nextTrackFallback() {
  var next = getNextTrackIndex();
  if (next != null) {
    playFromQueue(state.queue, next);
  } else {
    audio.src = '';
    qs('#play-btn').innerHTML = iconPlay();
    renderQueuePanel();
    checkSleepTimer('ended');
    clearAnimations();
  }
}

// Last.fm scrobbling
var scrobbledTrackIds = {};

function lastfmNowPlaying(track) {
  if (!track || !state.token) return;
  fetch('/api/lastfm/status', {headers:{'token':state.token}}).then(function(r){return r.json();}).then(function(s){
    if (!s.connected) return;
    fetch('/api/lastfm/now-playing', {
      method:'POST',
      headers:{'Content-Type':'application/json', 'token':state.token},
      body:JSON.stringify({
        artist: track.artist || 'Unknown',
        track: track.title || 'Unknown',
        album: track.album || '',
        duration: Math.round(track.duration || 0),
      }),
    }).catch(function(){});
  }).catch(function(){});
}

function lastfmScrobble(track) {
  if (!track || !track.id || scrobbledTrackIds[track.id] || !state.token) return;
  scrobbledTrackIds[track.id] = true;
  fetch('/api/lastfm/scrobble', {
    method:'POST',
    headers:{'Content-Type':'application/json', 'token':state.token},
    body:JSON.stringify({
      artist: track.artist || 'Unknown',
      track: track.title || 'Unknown',
      album: track.album || '',
      duration: Math.round(track.duration || 0),
      timestamp: Math.floor(Date.now() / 1000),
    }),
  }).catch(function(){});
}

var scrobbleCheckInterval = null;

function startScrobbleChecker() {
  stopScrobbleChecker();
  scrobbleCheckInterval = setInterval(function() {
    if (!audio.duration || audio.paused || state.currentIndex < 0) return;
    var track = state.queue[state.currentIndex];
    if (!track || !track.duration) return;
    var threshold = Math.min(track.duration * 0.5, 240);
    if (audio.currentTime >= threshold) {
      lastfmScrobble(track);
    }
  }, 5000);
}

function stopScrobbleChecker() {
  if (scrobbleCheckInterval) {
    clearInterval(scrobbleCheckInterval);
    scrobbleCheckInterval = null;
  }
}

// Start scrobble checker on first play instead of at module load
var _firstPlayHandled = false;
document.getElementById('audio').addEventListener('play', function() {
  if (!_firstPlayHandled) {
    _firstPlayHandled = true;
    startScrobbleChecker();
  }
});
