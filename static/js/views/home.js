var _homeData = null;

function homeNavAlbum(e) {
  var card = e.target.closest('.home-card');
  if (!card) return;
  var idx = parseInt(card.dataset.idx);
  if (!_homeData || !_homeData.recommended_albums || !_homeData.recommended_albums[idx]) return;
  var a = _homeData.recommended_albums[idx];
  navigate('album', {album: a.album, artist: a.album_artist || a.artist});
}

function homeNavRecent(e) {
  var card = e.target.closest('.home-card');
  if (!card) return;
  var idx = parseInt(card.dataset.idx);
  if (!_homeData || !_homeData.recently_played || !_homeData.recently_played[idx]) return;
  var t = _homeData.recently_played[idx];
  navigate('album', {album: t.album, artist: t.artist});
}

function homePlayTrack(i) {
  if (!_homeData || !_homeData.recommended_tracks) return;
  playFromQueue(_homeData.recommended_tracks, i);
}

/* ---- Home hero ---------------------------------------------------------- */
function homeGreeting() {
  var h = new Date().getHours();
  if (h < 5) return 'Good night';
  if (h < 12) return 'Good morning';
  if (h < 18) return 'Good afternoon';
  return 'Good evening';
}

var HOME_TILES = [
  { view: 'tracks',    label: 'All Tracks',  svg: '<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>' },
  { view: 'favorites', label: 'Liked Songs', svg: '<path d="M20.8 4.6a5.5 5.5 0 0 0-7.8 0L12 5.7l-1-1.1a5.5 5.5 0 0 0-7.8 7.8l1 1.1L12 21.2l7.8-7.7 1-1.1a5.5 5.5 0 0 0 0-7.8z"/>' },
  { view: 'albums',    label: 'Albums',      svg: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/>' },
  { view: 'artists',   label: 'Artists',     svg: '<circle cx="12" cy="8" r="4"/><path d="M4.5 20a7.5 7.5 0 0 1 15 0"/>' },
  { view: 'genres',    label: 'Genres',      svg: '<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>' }
];

function homeHeroHtml() {
  var tiles = HOME_TILES.map(function(t) {
    return '<button class="quick-tile" type="button" data-nav="' + t.view + '">' +
      '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" ' +
      'stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">' + t.svg + '</svg>' +
      t.label + '</button>';
  }).join('');
  return '<header class="home-hero">' +
    '<div class="home-hero-inner">' +
      '<div class="home-hero-eyebrow">' + homeGreeting() + '</div>' +
      '<h1 class="home-hero-title">Welcome to Moidify</h1>' +
      '<div class="home-hero-empty">' +
        '<p class="home-hero-sub">Drop audio files into your music folder and they will show up here, ready to play.</p>' +
        '<div class="home-hero-actions">' +
          '<button class="hero-btn hero-btn-primary" type="button" data-hero="settings">Settings</button>' +
        '</div>' +
      '</div>' +
      '<nav class="home-quick" aria-label="Quick links">' + tiles + '</nav>' +
    '</div>' +
  '</header>';
}

function wireHomeHero(root) {
  var hero = root.querySelector('.home-hero');
  if (!hero) return;
  Array.prototype.forEach.call(hero.querySelectorAll('.quick-tile'), function(btn) {
    btn.addEventListener('click', function() { navigate(btn.dataset.nav); });
  });
  var s = hero.querySelector('[data-hero="settings"]');
  if (s) s.addEventListener('click', function() { showSettings(); });
}

async function renderHome(navId) {
  var content = document.getElementById('content');
  content.innerHTML = homeHeroHtml() + '<div id="home-feed">' + skeletonGrid() + '</div>';
  wireHomeHero(content);

  apiJson('/api/home').then(function(data) {
    if (state._navId !== navId) return;
    _homeData = data;
    var feed = document.getElementById('home-feed');
    feed.innerHTML = '';

    if (data.recently_played && data.recently_played.length) {
      var section = document.createElement('div');
      section.className = 'home-section';
      section.innerHTML = '<div class="home-section-title">Recently played</div><div class="home-grid" id="home-recent-grid"></div>';
      feed.appendChild(section);
      var grid = document.getElementById('home-recent-grid');
      data.recently_played.slice(0, 6).forEach(function(t, i) {
        var card = document.createElement('div');
        card.className = 'home-card';
        card.dataset.idx = i;
        card.innerHTML = '<div class="home-card-media">' +
          '<img class="home-card-img" src="/api/cover/'+t.id+'" loading="lazy" onerror="this.src=\'/static/logo.png\'">' +
          '<span class="home-card-play" role="button" tabindex="0" aria-label="Play track">' +
          '<svg viewBox="0 0 24 24" width="17" height="17" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>' +
          '</span></div>' +
          '<div class="home-card-title">'+esc(t.title||'')+'</div><div class="home-card-sub">'+esc(t.artist||'')+'</div>';
        card.addEventListener('click', homeNavRecent);
        var playBtn = card.querySelector('.home-card-play');
        if (playBtn) {
          var playIt = function(ev) { ev.stopPropagation(); playFromQueue([t], 0); };
          playBtn.addEventListener('click', playIt);
          playBtn.addEventListener('keydown', function(ev) {
            if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); playIt(ev); }
          });
        }
        grid.appendChild(card);
      });
    }

    if (data.recommended_albums && data.recommended_albums.length) {
      var section = document.createElement('div');
      section.className = 'home-section';
      section.innerHTML = '<div class="home-section-title">Recommended albums</div><div class="home-grid" id="home-album-grid"></div>';
      feed.appendChild(section);
      var grid = document.getElementById('home-album-grid');
      data.recommended_albums.forEach(function(a, i) {
        var artistName = a.album_artist || a.artist || 'Unknown';
        var card = document.createElement('div');
        card.className = 'home-card';
        card.dataset.idx = i;
        card.innerHTML = '<div class="home-card-media"><img class="home-card-img home-card-img-album" src="/api/cover/'+a.cover_track_id+'" loading="lazy" onerror="this.src=\'/static/logo.png\'"></div><div class="home-card-title">'+esc(a.album||'')+'</div><div class="home-card-sub">'+esc(artistName)+'</div>';
        card.addEventListener('click', homeNavAlbum);
        grid.appendChild(card);
      });
    }

    if (data.recommended_tracks && data.recommended_tracks.length) {
      var section = document.createElement('div');
      section.className = 'home-section';
      section.innerHTML = '<div class="home-section-title">Recommended tracks</div><div class="home-track-list" id="home-track-list"></div>';
      feed.appendChild(section);
      var list = document.getElementById('home-track-list');
      data.recommended_tracks.slice(0, 10).forEach(function(t, i) {
        var dur = formatTime(t.duration);
        var row = document.createElement('div');
        row.className = 'home-track-row';
        row.innerHTML = '<span class="home-track-idx">'+(i+1)+'</span><img class="home-track-cover" src="/api/cover/'+t.id+'" loading="lazy" onerror="this.src=\'/static/logo.png\'"><span class="home-track-title">'+esc(t.title||'')+'</span><span class="home-track-artist">'+esc(t.artist||'')+'</span><span class="home-track-dur">'+dur+'</span>';
        row.addEventListener('click', function() { homePlayTrack(i); });
        list.appendChild(row);
      });
    }

    if (data.recommended_artists && data.recommended_artists.length) {
      var section = document.createElement('div');
      section.className = 'home-section';
      section.innerHTML = '<div class="home-section-title">Recommended artists</div><div class="home-grid" id="home-artist-grid"></div>';
      feed.appendChild(section);
      var grid = document.getElementById('home-artist-grid');
      data.recommended_artists.forEach(function(a) {
        var card = document.createElement('div');
        card.className = 'home-card';
        card.innerHTML = '<div class="home-card-media home-card-media-round"><img class="home-card-img home-card-artist" src="/api/cover/'+a.cover_track_id+'" loading="lazy" onerror="this.src=\'/static/logo.png\'"></div><div class="home-card-title">'+esc(a.artist||'')+'</div><div class="home-card-sub">'+a.track_count+' tracks</div>';
        card.addEventListener('click', function() { navigate('artist-tracks', a.artist); });
        grid.appendChild(card);
      });
    }

    if (data.playlists && data.playlists.length) {
      var section = document.createElement('div');
      section.className = 'home-section';
      section.innerHTML = '<div class="home-section-title">Your playlists</div><div class="home-grid" id="home-playlist-grid"></div>';
      feed.appendChild(section);
      var grid = document.getElementById('home-playlist-grid');
      data.playlists.forEach(function(p) {
        var card = document.createElement('div');
        card.className = 'home-card';
        card.innerHTML = '<div class="home-card-media"><div class="home-card-img home-card-playlist"><svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5" opacity="0.3"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg></div></div><div class="home-card-title">'+esc(p.name||'')+'</div><div class="home-card-sub">'+p.track_count+' tracks</div>';
        card.addEventListener('click', function() { navigate('playlist', p.id); });
        grid.appendChild(card);
      });
    }

    var hero = content.querySelector('.home-hero');
    // The hero owns the empty state now — greeting plus a real next step,
    // instead of a grey block repeated in the middle of the page.
    if (hero) hero.classList.toggle('is-empty', !feed.children.length);

    // Warm the hero with real artwork before anything plays, so the landing
    // screen is never flat grey. A recent play wins; otherwise fall back to the
    // first album, then the first recommended track.
    var seedId = null;
    if (data.recently_played && data.recently_played.length) seedId = data.recently_played[0].id;
    else if (data.recommended_albums && data.recommended_albums.length) seedId = data.recommended_albums[0].cover_track_id;
    else if (data.recommended_tracks && data.recommended_tracks.length) seedId = data.recommended_tracks[0].id;
    if (seedId) updateBackdrop(seedId);
  }).catch(function() {
    document.getElementById('home-feed').innerHTML = '<div style="text-align:center;padding: var(--sp-10) var(--sp-5);color:var(--text-muted);">Failed to load home feed</div>';
  });
}
