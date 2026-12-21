'use strict';

const CHUNK = 24;
const SLIDESHOW_MS = 4000;
const OVERSCAN_ROWS = 2;
const MAX_TILES = 160;

const $ = (selector) => document.querySelector(selector);

const els = {
  workspace: $('#workspace'),
  sort: $('#sort'),
  filter: $('#filter'),
  hints: $('#tag-hints'),
  status: $('#status'),
  selectToggle: $('#select-toggle'),
  bulk: $('#bulk'),
  bulkCount: $('#bulk-count'),
  bulkTagForm: $('#bulk-tag-form'),
  bulkTagInput: $('#bulk-tag-input'),
  bulkTagHints: $('#bulk-tag-hints'),
  preview: $('#preview'),
  previewImage: $('#preview-image'),
  previewName: $('#preview-name'),
  previewPath: $('#preview-path'),
  bulkClear: $('#bulk-clear'),
  bulkDone: $('#bulk-done'),
  viewport: $('#viewport'),
  grid: $('#grid'),
  detail: $('#detail'),
  detailImage: $('#detail-image'),
  detailName: $('#detail-name'),
  detailPath: $('#detail-path'),
  detailLike: $('#detail-like'),
  detailLikes: $('#detail-likes'),
  detailUnlike: $('#detail-unlike'),
  prev: $('#prev'),
  next: $('#next'),
  close: $('#close'),
  fullscreenButton: $('#fullscreen-button'),
  tags: $('#tags'),
  tagForm: $('#tag-form'),
  tagInput: $('#tag-input'),
  fullscreen: $('#fullscreen'),
  fsImage: $('#fullscreen-image'),
};

const state = {
  images: [],
  total: 0,
  offset: 0,
  sort: 'new',
  query: '',
  generation: 0,
  pending: null,
  errored: false,
  retries: 0,
  retryTimer: null,
  detail: -1,
  fsIndex: -1,
  fsActive: false,
  playing: false,
  timer: null,
  frame: 0,
  focusIndex: 0,
  statusKey: '',
  selectMode: false,
  selected: new Set(),
  anchor: -1,
  allTags: new Set(),
  hintSuggestions: [],
  hintIndex: -1,
  bulkHintSuggestions: [],
  bulkHintIndex: -1,
  press: null,
  suppressClick: false,
  layout: { columns: 1, gap: 10, pad: 12, tileWidth: 180, rowStride: 190 },
  view: { start: 0, end: 0 },
};

// --------------------------------------------------------------------- api

async function api(url, options) {
  const response = await fetch(url, options);
  const type = response.headers.get('content-type') || '';
  const body = type.includes('application/json') ? await response.json() : await response.text();
  if (!response.ok) {
    throw new Error((body && body.error) || response.statusText);
  }
  return body;
}

// ------------------------------------------------------------------- paths

function encodePath(id) {
  return id.split('/').map(encodeURIComponent).join('/');
}

function imageUrl(id) {
  return '/img/' + encodePath(id);
}

function thumbUrl(id, width) {
  return '/thumb/' + encodePath(id) + '?w=' + width;
}

// ------------------------------------------------------------------ chunks

function loadChunk() {
  if (state.pending) return state.pending;
  if (state.errored) return Promise.resolve();
  if (state.total && (state.images.length >= state.total || state.offset >= state.total)) {
    return Promise.resolve();
  }
  const generation = state.generation;
  const promise = fetchChunk().finally(() => {
    if (state.pending === promise) state.pending = null;
    if (generation === state.generation) {
      renderWindow();
      updateStatus();
    }
  });
  state.pending = promise;
  updateStatus();
  return promise;
}

async function fetchChunk() {
  const generation = state.generation;
  try {
    const data = await api(
      `/api/overview?offset=${state.offset}&limit=${CHUNK}&sort=${state.sort}&q=${encodeURIComponent(state.query)}`
    );
    if (generation !== state.generation) return;
    if (state.images.length > 0 && data.total !== state.total) {
      // Files appeared or disappeared while browsing: restart so chunk
      // boundaries cannot duplicate or skip images.
      state.images = [];
      state.offset = 0;
      state.total = data.total;
      state.selected.clear();
      clearWindow();
      syncSelection();
      return;
    }
    state.total = data.total;
    state.retries = 0;
    state.offset += data.images.length;
    const known = new Set(state.images.map((image) => image.id));
    for (const image of data.images) {
      if (known.has(image.id)) continue;
      known.add(image.id);
      state.images.push(image);
    }
    els.workspace.textContent = data.workspace;
    els.workspace.title = data.workspace;
    for (const tag of data.tags || []) state.allTags.add(tag);
    renderHints();
  } catch (error) {
    console.error(error);
    state.errored = true;
    // Keep retrying with a capped backoff; a scroll or click retries
    // immediately. This also covers a first load, where nothing is
    // scrollable yet.
    if (generation === state.generation && !state.retryTimer) {
      const delay = Math.min(500 * 2 ** state.retries, 8000);
      state.retries = Math.min(state.retries + 1, 5);
      state.retryTimer = setTimeout(() => {
        state.retryTimer = null;
        if (!state.errored || generation !== state.generation) return;
        state.errored = false;
        loadChunk();
      }, delay);
    }
  }
}

async function ensureLoaded(index) {
  while (index >= state.images.length && state.images.length < state.total) {
    const before = state.images.length;
    await loadChunk();
    if (state.images.length === before) break;
  }
  return state.images[index];
}

function updateStatus() {
  const key = [state.errored, state.pending !== null, state.total, state.query].join('|');
  if (key === state.statusKey) return;
  state.statusKey = key;

  const nodes = [];
  if (state.errored) {
    nodes.push(document.createTextNode('could not load images'));
  } else if (state.pending && state.images.length === 0) {
    nodes.push(document.createTextNode('loading…'));
  } else if (state.total === 0) {
    nodes.push(document.createTextNode(state.query ? 'no matches' : 'no images'));
  } else {
    nodes.push(
      document.createTextNode(`${state.total} image${state.total === 1 ? '' : 's'}`)
    );
  }

  if (state.query) {
    const clear = document.createElement('button');
    clear.type = 'button';
    clear.className = 'clear';
    clear.setAttribute('aria-label', 'clear filter');
    clear.textContent = '×';
    clear.addEventListener('click', () => {
      els.filter.value = '';
      state.query = '';
      resetGrid();
      els.filter.focus();
    });
    nodes.push(clear);
  }

  els.status.replaceChildren(...nodes);
}

// ------------------------------------------------------------- virtual grid
//
// Only a fixed pool of tile elements (and therefore <img> elements) exists.
// Tiles are assigned to the indices in the visible window and released - with
// their image sources removed - as soon as they scroll out of view.

const pool = [];
const active = new Map();

function createTile() {
  const tile = {
    index: -1,
    imageId: null,
    figure: document.createElement('figure'),
    open: document.createElement('button'),
    img: document.createElement('img'),
    name: document.createElement('span'),
    dir: document.createElement('span'),
    like: document.createElement('button'),
    count: document.createElement('span'),
  };

  tile.figure.className = 'tile';
  tile.figure.hidden = true;

  tile.open.type = 'button';
  tile.open.className = 'open';
  tile.open.tabIndex = -1;

  tile.img.alt = '';
  tile.img.loading = 'lazy';
  tile.img.decoding = 'async';
  tile.img.draggable = false;
  tile.img.sizes = '(max-width: 520px) 45vw, 240px';
  tile.img.addEventListener('load', () => tile.img.classList.add('loaded'));
  tile.img.addEventListener('error', () => {
    if (tile.img.srcset) {
      tile.img.srcset = '';
      tile.img.src = tile.img.dataset.full || '';
    }
  });
  tile.open.append(tile.img);
  tile.open.addEventListener('click', (event) => {
    if (tile.index < 0) return;
    if (state.suppressClick) {
      state.suppressClick = false;
      return;
    }
    if (state.selectMode) selectTile(tile.index, event.shiftKey);
    else openDetail(tile.index);
  });
  tile.open.addEventListener('pointerdown', (event) => startPress(event, tile));
  tile.open.addEventListener('pointerup', cancelPress);
  tile.open.addEventListener('pointercancel', cancelPress);
  tile.open.addEventListener('pointerleave', cancelPress);
  tile.open.addEventListener('pointermove', (event) => {
    if (!state.press) return;
    if (Math.hypot(event.clientX - state.press.x, event.clientY - state.press.y) > 10) {
      cancelPress();
    }
  });
  tile.open.addEventListener('contextmenu', (event) => {
    if (state.selectMode) event.preventDefault();
  });
  tile.open.addEventListener('focus', () => {
    if (tile.index >= 0) state.focusIndex = tile.index;
  });

  const caption = document.createElement('figcaption');
  tile.name.className = 'name';
  tile.dir.className = 'dir';
  caption.append(tile.name, tile.dir);

  tile.like.type = 'button';
  tile.like.className = 'like';
  tile.like.innerHTML = '<span class="heart" aria-hidden="true">♥</span>';
  tile.count.className = 'count';
  tile.like.append(tile.count);
  tile.like.addEventListener('click', (event) => {
    event.stopPropagation();
    like(state.images[tile.index]);
  });

  tile.figure.append(tile.open, caption, tile.like);
  els.grid.append(tile.figure);
  return tile;
}

function acquireTile() {
  for (const tile of pool) {
    if (tile.index === -1) return tile;
  }
  if (pool.length >= MAX_TILES) return null;
  const tile = createTile();
  pool.push(tile);
  return tile;
}

function releaseTile(tile) {
  tile.index = -1;
  tile.imageId = null;
  tile.figure.hidden = true;
  tile.figure.style.order = '';
  tile.figure.removeAttribute('data-index');
  tile.figure.classList.remove('skeleton');
  tile.figure.classList.remove('selected');
  tile.open.tabIndex = -1;
  tile.open.removeAttribute('aria-label');
  tile.img.removeAttribute('src');
  tile.img.removeAttribute('srcset');
  tile.img.removeAttribute('data-id');
  tile.img.removeAttribute('data-full');
  tile.img.classList.remove('loaded');
  tile.like.removeAttribute('data-id');
  tile.like.removeAttribute('aria-label');
  tile.like.removeAttribute('aria-pressed');
}

function updateTile(tile, index) {
  const image = state.images[index];
  const imageId = image ? image.id : null;
  tile.figure.style.order = String(index - state.view.start);
  tile.figure.classList.toggle('selected', state.selected.has(index));
  if (tile.index === index && tile.imageId === imageId) return;
  tile.index = index;
  tile.imageId = imageId;
  tile.figure.hidden = false;
  tile.figure.dataset.index = String(index);

  if (!image) {
    // Metadata for this row has not arrived yet: show a placeholder.
    tile.figure.classList.add('skeleton');
    tile.open.setAttribute('aria-label', 'loading');
    tile.open.removeAttribute('aria-pressed');
    tile.img.alt = '';
    tile.img.removeAttribute('src');
    tile.img.removeAttribute('srcset');
    tile.img.removeAttribute('data-id');
    tile.img.classList.remove('loaded');
    tile.name.textContent = '';
    tile.dir.textContent = '';
    tile.like.hidden = true;
    return;
  }

  tile.figure.classList.remove('skeleton');
  if (state.selectMode) {
    const selected = state.selected.has(index);
    tile.open.setAttribute('aria-label', (selected ? 'deselect ' : 'select ') + image.name);
    tile.open.setAttribute('aria-pressed', selected ? 'true' : 'false');
  } else {
    tile.open.setAttribute('aria-label', 'open ' + image.name);
    tile.open.removeAttribute('aria-pressed');
  }
  tile.name.textContent = image.name;
  tile.dir.textContent = image.dir ? image.dir + '/' : '';
  tile.img.alt = image.name;
  tile.img.dataset.full = imageUrl(image.id);

  if (tile.img.dataset.id !== image.id) {
    tile.img.dataset.id = image.id;
    tile.img.classList.remove('loaded');
    tile.img.srcset = `${thumbUrl(image.id, 320)} 320w, ${thumbUrl(image.id, 640)} 640w`;
    tile.img.src = thumbUrl(image.id, 640);
  }

  tile.like.hidden = false;
  tile.like.dataset.id = image.id;
  tile.like.classList.toggle('has', image.likes > 0);
  tile.like.setAttribute('aria-label', `like ${image.name}, ${image.likes} likes`);
  tile.like.setAttribute('aria-pressed', image.likes > 0 ? 'true' : 'false');
  tile.count.textContent = image.likes;
}

function measureLayout() {
  const style = getComputedStyle(document.documentElement);
  const min = parseFloat(style.getPropertyValue('--tile-min')) || 180;
  const gap = parseFloat(style.getPropertyValue('--gap')) || 10;
  const pad = parseFloat(style.getPropertyValue('--pad')) || 12;
  const width = Math.max(0, els.viewport.clientWidth - pad * 2);
  const columns = Math.max(1, Math.floor((width + gap) / (min + gap)));
  const tileWidth = (width - (columns - 1) * gap) / columns;
  state.layout = { columns, gap, pad, tileWidth, rowStride: tileWidth + gap };
}

function renderWindow() {
  const { columns, gap, pad, rowStride } = state.layout;
  const totalRows = Math.ceil(state.total / columns);
  const contentHeight = totalRows > 0 ? totalRows * rowStride - gap : 0;
  els.viewport.style.height = `${pad * 2 + contentHeight}px`;

  const scrolled = Math.max(0, -els.viewport.getBoundingClientRect().top);
  const firstVisibleRow = Math.floor(scrolled / rowStride);
  const firstRow = Math.max(0, firstVisibleRow - OVERSCAN_ROWS);
  const rowCount = Math.ceil(window.innerHeight / rowStride) + OVERSCAN_ROWS * 2 + 1;
  const start = Math.min(state.total, firstRow * columns);
  const end = Math.min(state.total, start + rowCount * columns);
  state.view = { start, end };
  els.grid.style.top = `${pad + firstRow * rowStride}px`;
  els.viewport.dataset.loaded = String(state.images.length);
  els.viewport.dataset.total = String(state.total);
  els.viewport.dataset.end = String(end);

  for (const [index, tile] of active) {
    if (index < start || index >= end) {
      releaseTile(tile);
      active.delete(index);
    } else {
      tile.figure.style.order = String(index - start);
    }
  }

  for (let index = start; index < end; index++) {
    const existing = active.get(index);
    if (existing) {
      updateTile(existing, index);
      continue;
    }
    const tile = acquireTile();
    if (!tile) break;
    updateTile(tile, index);
    active.set(index, tile);
  }

  // One tab stop for the whole grid; arrow keys move it (roving tabindex).
  const focusIndex = active.has(state.focusIndex) ? state.focusIndex : start;
  if (active.size > 0) state.focusIndex = focusIndex;
  for (const [index, tile] of active) {
    tile.open.tabIndex = index === focusIndex ? 0 : -1;
  }

  if (end > state.images.length && state.images.length < state.total) {
    loadChunk();
  }
}

function onScroll() {
  // A failed chunk is retried on the next scroll instead of stalling the page.
  if (state.errored) {
    state.errored = false;
    state.retries = 0;
    if (state.retryTimer) clearTimeout(state.retryTimer);
    state.retryTimer = null;
    loadChunk();
  }
  if (state.frame) return;
  state.frame = requestAnimationFrame(() => {
    state.frame = 0;
    renderWindow();
  });
}

function onGridKeydown(event) {
  const figure = event.target instanceof Element ? event.target.closest('.tile') : null;
  if (!figure) return;
  const index = Number(figure.dataset.index);
  if (Number.isNaN(index)) return;
  const { columns } = state.layout;
  let next = null;
  switch (event.key) {
    case 'ArrowRight':
      next = index + 1;
      break;
    case 'ArrowLeft':
      next = index - 1;
      break;
    case 'ArrowDown':
      next = index + columns;
      break;
    case 'ArrowUp':
      next = index - columns;
      break;
    case 'Home':
      next = 0;
      break;
    case 'End':
      next = state.total - 1;
      break;
    default:
      return;
  }
  event.preventDefault();
  if (next < 0 || next >= state.total) return;
  focusIndex(next);
}

async function focusIndex(index) {
  state.focusIndex = index;
  const { columns, pad, rowStride } = state.layout;
  const row = Math.floor(index / columns);
  const top = els.viewport.offsetTop + pad + row * rowStride;
  if (top < window.scrollY || top + rowStride > window.scrollY + window.innerHeight) {
    window.scrollTo(0, Math.max(0, top - rowStride));
  }
  await ensureLoaded(index);
  renderWindow();
  const tile = active.get(index);
  if (tile) tile.open.focus();
}

function clearWindow() {
  for (const tile of active.values()) releaseTile(tile);
  active.clear();
  els.grid.replaceChildren();
  pool.length = 0;
}

// -------------------------------------------------------------------- likes

function syncLike(image) {
  document.querySelectorAll('.like[data-id]').forEach((button) => {
    if (button.dataset.id !== image.id) return;
    button.classList.toggle('has', image.likes > 0);
    button.setAttribute('aria-label', `like ${image.name}, ${image.likes} likes`);
    button.setAttribute('aria-pressed', image.likes > 0 ? 'true' : 'false');
    const count = button.querySelector('.count');
    if (count) count.textContent = image.likes;
  });
  const current = state.images[state.detail];
  if (current && current.id === image.id) {
    els.detailLike.setAttribute('aria-label', `like ${image.name}, ${image.likes} likes`);
    els.detailLike.setAttribute('aria-pressed', image.likes > 0 ? 'true' : 'false');
    els.detailUnlike.setAttribute('aria-label', `remove like from ${image.name}`);
  }
}

const likeRequests = new Map();

async function like(image) {
  if (!image) return;
  const sequence = (likeRequests.get(image.id) || 0) + 1;
  likeRequests.set(image.id, sequence);
  try {
    const data = await api('/api/like?id=' + encodeURIComponent(image.id), { method: 'POST' });
    if (likeRequests.get(image.id) !== sequence) return;
    image.likes = data.likes;
    syncLike(image);
  } catch (error) {
    console.error(error);
  }
}

async function unlike(image) {
  if (!image) return;
  const sequence = (likeRequests.get(image.id) || 0) + 1;
  likeRequests.set(image.id, sequence);
  try {
    const data = await api('/api/unlike?id=' + encodeURIComponent(image.id), { method: 'POST' });
    if (likeRequests.get(image.id) !== sequence) return;
    image.likes = data.likes;
    syncLike(image);
  } catch (error) {
    console.error(error);
  }
}

// ------------------------------------------------------------ select mode

function setSelectMode(on) {
  state.selectMode = on;
  if (!on) {
    state.selected.clear();
    state.anchor = -1;
  }
  document.body.classList.toggle('selecting', on);
  els.selectToggle.classList.toggle('active', on);
  els.selectToggle.setAttribute('aria-pressed', on ? 'true' : 'false');
  els.bulk.hidden = !on;
  if (!on) hideBulkHints();
  syncSelection();
}

function toggleSelection(index) {
  if (state.selected.has(index)) state.selected.delete(index);
  else state.selected.add(index);
  syncSelection();
}

/// Plain click toggles one tile and becomes the anchor; shift-click selects
/// the whole range between the anchor and the clicked tile.
function selectTile(index, extend) {
  if (extend && state.anchor >= 0) {
    const start = Math.min(state.anchor, index);
    const end = Math.max(state.anchor, index);
    for (let i = start; i <= end; i++) state.selected.add(i);
  } else {
    if (state.selected.has(index)) state.selected.delete(index);
    else state.selected.add(index);
    state.anchor = index;
  }
  syncSelection();
}

function syncSelection() {
  for (const [index, tile] of active) {
    const selected = state.selected.has(index);
    const image = state.images[index];
    tile.figure.classList.toggle('selected', selected);
    if (state.selectMode && image) {
      tile.open.setAttribute('aria-label', (selected ? 'deselect ' : 'select ') + image.name);
      tile.open.setAttribute('aria-pressed', selected ? 'true' : 'false');
    } else if (image) {
      tile.open.setAttribute('aria-label', 'open ' + image.name);
      tile.open.removeAttribute('aria-pressed');
    }
  }
  els.bulkCount.textContent = state.selected.size;
}

const LONG_PRESS_MS = 450;

function startPress(event, tile) {
  if (!state.selectMode || event.button !== 0 || tile.index < 0) return;
  cancelPress();
  state.press = {
    x: event.clientX,
    y: event.clientY,
    index: tile.index,
    timer: setTimeout(() => {
      if (!state.press || state.press.index !== tile.index) return;
      state.press.timer = null;
      state.suppressClick = true;
      setTimeout(() => {
        state.suppressClick = false;
      }, 800);
      showPreview(tile.index);
    }, LONG_PRESS_MS),
  };
}

function cancelPress() {
  if (!state.press) return;
  if (state.press.timer) clearTimeout(state.press.timer);
  state.press = null;
  hidePreview();
}

function showPreview(index) {
  const image = state.images[index];
  if (!image) return;
  els.previewImage.src = imageUrl(image.id);
  els.previewImage.alt = image.name;
  els.previewName.textContent = image.name;
  els.previewPath.textContent = image.path;
  els.preview.hidden = false;
}

function hidePreview() {
  if (els.preview.hidden) return;
  els.preview.hidden = true;
  els.previewImage.removeAttribute('src');
  els.previewImage.alt = '';
}

async function addBulkTag(event) {
  event.preventDefault();
  const tag = els.bulkTagInput.value.trim();
  if (!tag || state.selected.size === 0) return;
  const indexes = [...state.selected];
  const ids = indexes
    .map((index) => state.images[index] && state.images[index].id)
    .filter(Boolean);
  if (ids.length === 0) return;
  try {
    await api('/api/tags/bulk', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ ids, tag }),
    });
    for (const index of indexes) {
      const image = state.images[index];
      if (!image) continue;
      if (!image.tags.some((existing) => existing === tag)) {
        image.tags.push(tag);
        image.tags.sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
      }
    }
    state.allTags.add(tag);
    els.bulkTagInput.value = '';
    hideBulkHints();
    els.bulkTagInput.focus();
    if (state.detail >= 0 && indexes.includes(state.detail)) renderDetail();
  } catch (error) {
    console.error(error);
  }
}

// ------------------------------------------------------------------ detail

async function openDetail(index) {
  const generation = state.generation;
  const image = await ensureLoaded(index);
  if (!image || generation !== state.generation) return;
  state.detail = index;
  renderDetail();
  if (!els.detail.open) {
    els.detail.showModal();
    els.close.focus();
  }
}

function renderDetail() {
  const image = state.images[state.detail];
  if (!image) return;
  els.tagInput.value = '';
  els.detailImage.src = imageUrl(image.id);
  els.detailImage.alt = image.name;
  els.detailName.textContent = image.name;
  els.detailName.title = image.name;
  els.detailPath.textContent = image.path;
  els.detailPath.title = image.path;
  els.detailLike.dataset.id = image.id;
  els.detailLike.classList.toggle('has', image.likes > 0);
  els.detailLike.setAttribute('aria-label', `like ${image.name}, ${image.likes} likes`);
  els.detailLike.setAttribute('aria-pressed', image.likes > 0 ? 'true' : 'false');
  els.detailLikes.textContent = image.likes;  els.detailUnlike.setAttribute('aria-label', `remove like from ${image.name}`);
  renderTags(image);
  preload(state.detail - 1);
  preload(state.detail + 1);
}

async function step(delta) {
  const next = state.detail + delta;
  if (next < 0 || next >= state.total) return;
  const image = await ensureLoaded(next);
  if (!image) return;
  state.detail = next;
  renderDetail();
}

function preload(index) {
  const image = state.images[index];
  if (!image) return;
  const preloaded = new Image();
  preloaded.src = imageUrl(image.id);
}

// -------------------------------------------------------------------- tags

function renderTags(image) {
  els.tags.replaceChildren();
  for (const tag of image.tags) {
    const chip = document.createElement('span');
    chip.className = 'tag';
    const label = document.createElement('span');
    label.textContent = tag;
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.setAttribute('aria-label', 'remove tag ' + tag);
    remove.textContent = '×';
    remove.addEventListener('click', () => removeTag(image, tag));
    chip.append(label, remove);
    els.tags.append(chip);
  }
}

async function addTag(event) {
  event.preventDefault();
  const image = state.images[state.detail];
  const tag = els.tagInput.value.trim();
  if (!image || !tag) return;
  try {
    const data = await api('/api/tags?id=' + encodeURIComponent(image.id), {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ tag }),
    });
    image.tags = data.tags;
    state.allTags.add(tag);
    els.tagInput.value = '';
    renderTags(image);
  } catch (error) {
    console.error(error);
  }
}

async function removeTag(image, tag) {
  try {
    const data = await api(
      '/api/tags?id=' + encodeURIComponent(image.id) + '&tag=' + encodeURIComponent(tag),
      { method: 'DELETE' }
    );
    image.tags = data.tags;
    renderTags(image);
  } catch (error) {
    console.error(error);
  }
}

// -------------------------------------------------------------- fullscreen

function showFullscreenImage(index) {
  const image = state.images[index];
  if (!image) return;
  state.fsIndex = index;
  els.fsImage.src = imageUrl(image.id);
  els.fsImage.alt = image.name;
  preload(index + 1);
}

async function enterFullscreen() {
  if (state.detail < 0) return;
  showFullscreenImage(state.detail);
  if (!els.fullscreen.open) els.fullscreen.showModal();
  state.fsActive = true;
  els.fullscreen.focus();
  try {
    await els.fsImage.requestFullscreen();
  } catch (error) {
    // Without the fullscreen API the modal dialog still fills the screen.
    console.debug('fullscreen unavailable', error);
  }
  startSlideshow();
}

function finishFullscreen() {
  stopSlideshow();
  state.fsActive = false;
  if (state.fsIndex >= 0 && els.detail.open) {
    state.detail = state.fsIndex;
    renderDetail();
  }
  if (els.fullscreen.open) els.fullscreen.close();
}

function exitFullscreen() {
  finishFullscreen();
  if (document.fullscreenElement) {
    document.exitFullscreen().catch(() => {});
  }
  els.fullscreenButton.focus();
}

function startSlideshow() {
  stopSlideshow();
  state.playing = true;
  state.timer = setInterval(advanceSlideshow, SLIDESHOW_MS);
}

function stopSlideshow() {
  state.playing = false;
  if (state.timer) clearInterval(state.timer);
  state.timer = null;
}

async function advanceSlideshow() {
  if (!state.fsActive) return;
  const next = state.fsIndex + 1 >= state.total ? 0 : state.fsIndex + 1;
  const image = await ensureLoaded(next);
  if (image) showFullscreenImage(next);
}

async function fsStep(delta) {
  const next = state.fsIndex + delta;
  if (next < 0 || next >= state.total) return;
  const image = await ensureLoaded(next);
  if (!image) return;
  showFullscreenImage(next);
  if (state.playing) startSlideshow();
}

function toggleSlideshow() {
  if (state.playing) stopSlideshow();
  else startSlideshow();
}

// ------------------------------------------------------------------- setup

const SORT_MODES = ['new', 'likes', 'name'];

els.sort.addEventListener('click', () => {
  const current = SORT_MODES.indexOf(state.sort);
  state.sort = SORT_MODES[(current + 1) % SORT_MODES.length];
  const next = SORT_MODES[(SORT_MODES.indexOf(state.sort) + 1) % SORT_MODES.length];
  els.sort.classList.toggle('active', state.sort === 'likes');
  els.sort.title = `sort: ${state.sort} (click for ${next})`;
  els.sort.setAttribute('aria-label', `sort by ${state.sort}`);
  resetGrid();
});

let filterTimer = null;
function queueFilter() {
  clearTimeout(filterTimer);
  filterTimer = setTimeout(() => {
    state.query = els.filter.value.trim();
    resetGrid();
  }, 180);
}

/// The token being typed at the end of the filter, if it is tag-ish.
function filterToken(value) {
  const match = value.match(/(?:^|\s)(\S*)$/);
  if (!match || !match[1]) return null;
  const token = match[1];
  const negative = token.startsWith('-');
  const body = negative ? token.slice(1) : token;
  if (!body || body.startsWith('/') || body.startsWith('@')) return null;
  const hashed = body.startsWith('#');
  return {
    start: value.length - token.length,
    negative,
    needle: hashed ? body.slice(1) : body,
  };
}

function renderHints() {
  if (document.activeElement !== els.filter) {
    hideHints();
    return;
  }
  const token = filterToken(els.filter.value);
  let suggestions = [];
  if (token && state.allTags.size > 0) {
    const needle = token.needle.toLowerCase();
    suggestions = [...state.allTags]
      .filter((tag) => tag.toLowerCase().includes(needle))
      .sort((a, b) => {
        const al = a.toLowerCase();
        const bl = b.toLowerCase();
        return (
          Number(!al.startsWith(needle)) - Number(!bl.startsWith(needle)) ||
          al.localeCompare(bl)
        );
      })
      .slice(0, 8);
  }

  state.hintSuggestions = suggestions;
  state.hintIndex = suggestions.length
    ? Math.min(Math.max(state.hintIndex, 0), suggestions.length - 1)
    : -1;

  els.hints.replaceChildren();
  suggestions.forEach((tag, index) => {
    const item = document.createElement('li');
    item.id = 'hint-' + index;
    item.setAttribute('role', 'option');
    item.setAttribute('aria-selected', index === state.hintIndex ? 'true' : 'false');
    item.textContent = (token.negative ? '-#' : '#') + tag;
    item.classList.toggle('active', index === state.hintIndex);
    item.addEventListener('mousedown', (event) => {
      event.preventDefault();
      acceptHint(index);
    });
    els.hints.append(item);
  });

  els.hints.hidden = suggestions.length === 0;
  els.filter.setAttribute('aria-expanded', suggestions.length ? 'true' : 'false');
  if (state.hintIndex >= 0) {
    els.filter.setAttribute('aria-activedescendant', 'hint-' + state.hintIndex);
  } else {
    els.filter.removeAttribute('aria-activedescendant');
  }
}

function acceptHint(index) {
  const token = filterToken(els.filter.value);
  const tag = state.hintSuggestions[index];
  if (!token || !tag) return;
  const prefix = token.negative ? '-#' : '#';
  els.filter.value = els.filter.value.slice(0, token.start) + prefix + tag + ' ';
  hideHints();
  els.filter.focus();
  queueFilter();
}

function hideHints() {
  state.hintSuggestions = [];
  state.hintIndex = -1;
  els.hints.hidden = true;
  els.filter.setAttribute('aria-expanded', 'false');
  els.filter.removeAttribute('aria-activedescendant');
}

els.filter.addEventListener('input', () => {
  state.hintIndex = 0;
  renderHints();
  queueFilter();
});
els.filter.addEventListener('search', () => {
  hideHints();
  queueFilter();
});
els.filter.addEventListener('blur', () => {
  setTimeout(hideHints, 120);
});
els.filter.addEventListener('keydown', (event) => {
  if (els.hints.hidden || state.hintSuggestions.length === 0) return;
  const count = state.hintSuggestions.length;
  switch (event.key) {
    case 'ArrowDown':
      event.preventDefault();
      state.hintIndex = (state.hintIndex + 1) % count;
      renderHints();
      break;
    case 'ArrowUp':
      event.preventDefault();
      state.hintIndex = (state.hintIndex - 1 + count) % count;
      renderHints();
      break;
    case 'Enter':
    case 'Tab':
      event.preventDefault();
      acceptHint(state.hintIndex);
      break;
    case 'Escape':
      event.preventDefault();
      hideHints();
      break;
  }
});

// ------------------------------------------------------- bulk tag hints

function renderBulkHints() {
  if (document.activeElement !== els.bulkTagInput) {
    hideBulkHints();
    return;
  }
  const needle = els.bulkTagInput.value.trim().toLowerCase();
  const suggestions = [...state.allTags]
    .filter((tag) => tag.toLowerCase().includes(needle))
    .sort((a, b) => {
      const al = a.toLowerCase();
      const bl = b.toLowerCase();
      return (
        Number(!al.startsWith(needle)) - Number(!bl.startsWith(needle)) ||
        al.localeCompare(bl)
      );
    })
    .slice(0, 8);

  state.bulkHintSuggestions = suggestions;
  state.bulkHintIndex = suggestions.length
    ? Math.min(Math.max(state.bulkHintIndex, 0), suggestions.length - 1)
    : -1;

  els.bulkTagHints.replaceChildren();
  suggestions.forEach((tag, index) => {
    const item = document.createElement('li');
    item.id = 'bulk-hint-' + index;
    item.setAttribute('role', 'option');
    item.setAttribute('aria-selected', index === state.bulkHintIndex ? 'true' : 'false');
    // The bulk bar shows plain tag names, without the filter's # prefix.
    item.textContent = tag;
    item.classList.toggle('active', index === state.bulkHintIndex);
    item.addEventListener('mousedown', (event) => {
      event.preventDefault();
      acceptBulkHint(index);
    });
    els.bulkTagHints.append(item);
  });

  els.bulkTagHints.hidden = suggestions.length === 0;
  els.bulkTagInput.setAttribute('aria-expanded', suggestions.length ? 'true' : 'false');
  if (state.bulkHintIndex >= 0) {
    els.bulkTagInput.setAttribute(
      'aria-activedescendant',
      'bulk-hint-' + state.bulkHintIndex
    );
  } else {
    els.bulkTagInput.removeAttribute('aria-activedescendant');
  }
}

function acceptBulkHint(index) {
  const tag = state.bulkHintSuggestions[index];
  if (!tag) return;
  els.bulkTagInput.value = tag;
  hideBulkHints();
  els.bulkTagInput.focus();
}

function hideBulkHints() {
  state.bulkHintSuggestions = [];
  state.bulkHintIndex = -1;
  els.bulkTagHints.hidden = true;
  els.bulkTagInput.setAttribute('aria-expanded', 'false');
  els.bulkTagInput.removeAttribute('aria-activedescendant');
}

els.bulkTagInput.addEventListener('focus', () => {
  state.bulkHintIndex = 0;
  renderBulkHints();
});
els.bulkTagInput.addEventListener('input', () => {
  state.bulkHintIndex = 0;
  renderBulkHints();
});
els.bulkTagInput.addEventListener('blur', () => {
  setTimeout(hideBulkHints, 120);
});
els.bulkTagInput.addEventListener('keydown', (event) => {
  if (els.bulkTagHints.hidden || state.bulkHintSuggestions.length === 0) return;
  const count = state.bulkHintSuggestions.length;
  switch (event.key) {
    case 'ArrowDown':
      event.preventDefault();
      state.bulkHintIndex = (state.bulkHintIndex + 1) % count;
      renderBulkHints();
      break;
    case 'ArrowUp':
      event.preventDefault();
      state.bulkHintIndex = (state.bulkHintIndex - 1 + count) % count;
      renderBulkHints();
      break;
    case 'Enter':
    case 'Tab':
      event.preventDefault();
      acceptBulkHint(state.bulkHintIndex);
      break;
    case 'Escape':
      event.preventDefault();
      event.stopPropagation();
      hideBulkHints();
      break;
  }
});

function focusFilter(seed) {
  els.filter.focus();
  els.filter.value = seed;
  els.filter.setSelectionRange(seed.length, seed.length);
  queueFilter();
}

function resetGrid() {
  if (els.fullscreen.open) exitFullscreen();
  if (els.detail.open) els.detail.close();
  state.generation += 1;
  state.pending = null;
  state.errored = false;
  state.retries = 0;
  if (state.retryTimer) clearTimeout(state.retryTimer);
  state.retryTimer = null;
  state.images = [];
  state.total = 0;
  state.offset = 0;
  state.detail = -1;
  state.selected.clear();
  state.anchor = -1;
  clearWindow();
  syncSelection();
  window.scrollTo(0, 0);
  renderWindow();
  loadChunk();
}

els.close.addEventListener('click', () => els.detail.close());
els.detail.addEventListener('click', (event) => {
  if (event.target === els.detail) els.detail.close();
});
els.detail.addEventListener('close', () => {
  state.detail = -1;
});
els.prev.addEventListener('click', () => step(-1));
els.next.addEventListener('click', () => step(1));
els.fullscreenButton.addEventListener('click', enterFullscreen);
els.detailImage.addEventListener('click', enterFullscreen);
els.detailLike.addEventListener('click', () => like(state.images[state.detail]));
els.detailUnlike.addEventListener('click', () => unlike(state.images[state.detail]));
els.tagForm.addEventListener('submit', addTag);
els.fullscreen.addEventListener('click', exitFullscreen);
els.selectToggle.addEventListener('click', () => setSelectMode(!state.selectMode));
els.bulkClear.addEventListener('click', () => {
  state.selected.clear();
  state.anchor = -1;
  syncSelection();
});
els.bulkDone.addEventListener('click', () => setSelectMode(false));
els.bulkTagForm.addEventListener('submit', addBulkTag);

document.addEventListener('fullscreenchange', () => {
  if (!document.fullscreenElement && state.fsActive) finishFullscreen();
});

els.fullscreen.addEventListener('close', () => {
  stopSlideshow();
  state.fsActive = false;
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
});

let lastKey = { key: '', at: 0 };
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && state.selectMode && event.target === els.bulkTagInput) {
    event.preventDefault();
    els.bulkTagInput.blur();
    setSelectMode(false);
    return;
  }
  if (event.target instanceof Element && event.target.matches('input, textarea')) return;

  if (state.selectMode && event.key === 'Escape') {
    event.preventDefault();
    setSelectMode(false);
    return;
  }

  // Typing a filter identifier anywhere jumps into the filter box. A "-"
  // typed right before "#" is kept, so -#tag works too.
  if (
    !state.fsActive &&
    !els.detail.open &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    (event.key === '#' || event.key === '/' || event.key === '@')
  ) {
    event.preventDefault();
    const negative = lastKey.key === '-' && Date.now() - lastKey.at < 700;
    focusFilter((negative ? '-' : '') + event.key);
    lastKey = { key: event.key, at: Date.now() };
    return;
  }
  lastKey = { key: event.key, at: Date.now() };

  if (state.fsActive) {
    switch (event.key) {
      case 'ArrowRight':
        event.preventDefault();
        fsStep(1);
        break;
      case 'ArrowLeft':
        event.preventDefault();
        fsStep(-1);
        break;
      case ' ':
        event.preventDefault();
        toggleSlideshow();
        break;
      case 'l':
        like(state.images[state.fsIndex]);
        break;
      case 'Escape':
        event.preventDefault();
        exitFullscreen();
        break;
    }
    return;
  }

  if (!els.detail.open) return;
  switch (event.key) {
    case 'ArrowRight':
      event.preventDefault();
      step(1);
      break;
    case 'ArrowLeft':
      event.preventDefault();
      step(-1);
      break;
    case 'f':
      event.preventDefault();
      enterFullscreen();
      break;
    case 'l':
      event.preventDefault();
      like(state.images[state.detail]);
      break;
  }
});

window.addEventListener('scroll', onScroll, { passive: true });
els.grid.addEventListener('keydown', onGridKeydown);
window.addEventListener('resize', () => {
  measureLayout();
  renderWindow();
});

measureLayout();
renderWindow();
loadChunk();
