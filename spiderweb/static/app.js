(() => {
  'use strict';
  const SOURCES_KEY = 'spiderweb_custom_sources';
  const $ = (selector, root = document) => root.querySelector(selector);
  const els = {
    graph: $('#graph'), form: $('#search-form'), query: $('#query'), global: $('#global-sources'), search: $('#search-button'),
    sourcesToggle: $('#sources-toggle'), drawer: $('#sources-drawer'), sourceForm: $('#source-form'), sourceInput: $('#source-input'), sourceList: $('#source-list'),
    stream: $('#stream-label'), title: $('#graph-title'), counts: $('#graph-counts'), toast: $('#toast-region'),
    sqlite: $('#sqlite-status'), slm: $('#slm-status'), sqliteIndicator: $('#sqlite-indicator'), slmIndicator: $('#slm-indicator'),
    contrib: $('#contrib-value'), conflict: $('#conflict-value'), contribBar: $('#contrib-bar'), conflictBar: $('#conflict-bar'), articleCount: $('#article-count'),
    goodList: $('#good-list'), badList: $('#bad-list'), goodCount: $('#good-count'), badCount: $('#bad-count'), detail: $('#node-detail'), kind: $('#selection-kind'),
    inspector: $('.inspector'), inspectorCollapse: $('#inspector-collapse'), inspectorOpen: $('#inspector-open')
  };
  let nodes = new vis.DataSet();
  let edges = new vis.DataSet();
  let network;
  let currentGraph = { nodes: [], edges: [] };
  let articleDetails = new Map();
  let expansion = null;

  const palette = { engine: '#53a8ff', topic_korupsi: '#43d39e', topic_harga: '#ef6670', topic_bencana: '#f1c75b', topic_teknologi: '#ae86f8', article: '#9aa7b5', org: '#ee9855', case: '#ee7bb4' };
  const safeNumber = (value, fallback = 0) => Number.isFinite(Number(value)) ? Number(value) : fallback;
  const escapeHtml = (value) => String(value ?? '').replace(/[&<>'"]/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[char]));

  function nodeOptions(node) {
    const color = palette[node.id] || palette[node.kind] || '#9aa7b5';
    const shape = node.kind === 'engine' ? 'star' : node.kind === 'topic' ? 'hexagon' : node.kind === 'org' ? 'hexagon' : node.kind === 'case' ? 'diamond' : 'dot';
    const size = Math.max(6, safeNumber(node.radius, 8));
    return { ...node, shape, size, color: { background: color, border: color, highlight: { background: '#ffffff', border: color } }, font: { color: '#dce6ef', size: node.kind === 'engine' ? 14 : 11, face: 'Inter, system-ui, sans-serif', strokeWidth: 3, strokeColor: '#0b0f14' }, borderWidth: node.kind === 'engine' ? 2 : 1 };
  }

  function initNetwork() {
    if (!window.vis || !els.graph) { showToast('Vis.js tidak tersedia. Periksa asset vendor.'); return; }
    network = new vis.Network(els.graph, { nodes, edges }, { physics: { enabled: true, stabilization: { iterations: 120, fit: true } }, layout: { improvedLayout: true }, nodes: { shape: 'dot', borderWidth: 1 }, edges: { smooth: { type: 'continuous' }, color: { color: '#405465', highlight: '#83c2ff' }, width: 1, arrows: { to: { enabled: false } } }, interaction: { hover: true, navigationButtons: false, keyboard: true }, groups: {} });
    network.on('click', event => { if (event.nodes.length) showNodeDetail(event.nodes[0]); });
    network.on('doubleClick', event => { const node = currentGraph.nodes.find(item => item.id === event.nodes[0]); if (node?.url) window.open(node.url, '_blank', 'noopener,noreferrer'); });
  }

  function showToast(message) { const toast = document.createElement('div'); toast.className = 'toast'; toast.textContent = message; els.toast.append(toast); setTimeout(() => toast.remove(), 5500); }
  function setStream(text, active = false) { els.stream.textContent = text; document.querySelector('.live-dot').style.background = active ? 'var(--blue)' : 'var(--green)'; }
  function setIndicator(element, label, ok) { element.textContent = `${label}: ${ok ? 'online' : 'offline'}`; element.previousElementSibling?.classList.toggle('ok', ok); element.previousElementSibling?.classList.toggle('off', !ok); }
  function updateCounts() { els.counts.textContent = `${nodes.length} node · ${edges.length} edge`; }

  function getSources() { try { const values = JSON.parse(localStorage.getItem(SOURCES_KEY) || '[]'); return Array.isArray(values) ? values.filter(value => typeof value === 'string') : []; } catch { return []; } }
  function saveSources(values) { localStorage.setItem(SOURCES_KEY, JSON.stringify(values)); renderSources(); }
  function renderSources() { els.sourceList.replaceChildren(...getSources().map((source, index) => { const li = document.createElement('li'); li.className = 'source-item'; li.innerHTML = `<span>${escapeHtml(source)}</span><button type="button" aria-label="Hapus ${escapeHtml(source)}" data-source-index="${index}">×</button>`; return li; })); }
  function addSource(value) { const source = value.trim(); if (!source) return; const sources = getSources(); if (!sources.includes(source)) { sources.push(source); saveSources(sources); } els.sourceInput.value = ''; }

  function renderKeywordList(target, values, emptyText) { target.replaceChildren(); if (!values.length) { const empty = document.createElement('li'); empty.className = 'muted small'; empty.textContent = emptyText; target.append(empty); return; } values.sort((a, b) => safeNumber(b.score) - safeNumber(a.score) || a.term.localeCompare(b.term)).forEach(item => { const row = document.createElement('li'); row.className = 'keyword-row'; const score = item.score == null ? 'n/a' : `${safeNumber(item.score)} / 100`; row.innerHTML = `<span>${escapeHtml(item.term)}</span><span class="keyword-score">${score}</span>`; target.append(row); }); }
  function keywordEvidence(detail, node) {
    if (detail?.keyword_evidence) return detail.keyword_evidence;
    const keywords = Array.isArray(detail?.keywords) ? detail.keywords : Array.isArray(node?.keywords) ? node.keywords : [];
    const fallback = keywords.map(term => ({ term, score: null }));
    return String(detail?.stance || node?.stance || '').toUpperCase() === 'KONTRIBUSI'
      ? { kontribusi_keywords: fallback, konflik_keywords: [] }
      : String(detail?.stance || node?.stance || '').toUpperCase() === 'KONFLIK'
        ? { kontribusi_keywords: [], konflik_keywords: fallback }
        : { kontribusi_keywords: fallback, konflik_keywords: [] };
  }
  function updateInspector(graph) {
    const articles = graph.nodes.filter(node => node.kind === 'article');
    const contrib = articles.reduce((sum, node) => sum + safeNumber(node.kontribusi_pct, 50) * Math.max(1, safeNumber(node.media_count, 1)), 0);
    const conflict = articles.reduce((sum, node) => sum + safeNumber(node.konflik_pct, 50) * Math.max(1, safeNumber(node.media_count, 1)), 0);
    const total = contrib + conflict || 1;
    const contribPct = Math.round(contrib / total * 100); const conflictPct = 100 - contribPct;
    els.contrib.textContent = `${contribPct}%`; els.conflict.textContent = `${conflictPct}%`; els.contribBar.style.width = `${contribPct}%`; els.conflictBar.style.width = `${conflictPct}%`; els.articleCount.textContent = `${articles.length} artikel`;
    const good = []; const bad = [];
    articleDetails.forEach((detail, id) => { const node = graph.nodes.find(item => item.id === id); const evidence = keywordEvidence(detail, node); (evidence.kontribusi_keywords || []).forEach(item => good.push(item)); (evidence.konflik_keywords || []).forEach(item => bad.push(item)); });
    const aggregate = values => Object.values(values.reduce((map, item) => { const term = String(item.term || '').trim(); if (term) map[term] = { term, score: Math.max(map[term]?.score || 0, safeNumber(item.score)) }; return map; }, {}));
    const goodValues = aggregate(good); const badValues = aggregate(bad); els.goodCount.textContent = goodValues.length; els.badCount.textContent = badValues.length; renderKeywordList(els.goodList, goodValues, 'Belum ada bukti kontribusi.'); renderKeywordList(els.badList, badValues, 'Belum ada bukti konflik.');
  }

  function showNodeDetail(id) {
    const node = currentGraph.nodes.find(item => item.id === id); if (!node) return;
    els.kind.textContent = node.kind.toUpperCase();
    if (node.kind !== 'article') { els.detail.innerHTML = `<div class="detail-card"><div class="detail-title">${escapeHtml(node.label)}</div><div class="detail-stats"><span class="stat-chip">${escapeHtml(node.kind)}</span><span class="stat-chip">${safeNumber(node.media_count)} media</span></div></div>`; return; }
    const details = articleDetails.get(node.id) || {}; const evidence = keywordEvidence(details, node); const good = (evidence.kontribusi_keywords || []).map(item => escapeHtml(item.term)).join(', ') || '—'; const bad = (evidence.konflik_keywords || []).map(item => escapeHtml(item.term)).join(', ') || '—';
    els.detail.innerHTML = `<div class="detail-card"><div class="detail-title">${escapeHtml(node.label)}</div>${node.url ? `<a class="detail-url" href="${escapeHtml(node.url)}" target="_blank" rel="noopener noreferrer">${escapeHtml(node.url)}</a>` : ''}<div class="detail-stats"><span class="stat-chip">${escapeHtml(node.stance || 'NETRAL')}</span><span class="stat-chip">↗ ${safeNumber(node.kontribusi_pct)}%</span><span class="stat-chip">↘ ${safeNumber(node.konflik_pct)}%</span></div><div class="small muted">Baik: ${good}</div><div class="small muted">Buruk: ${bad}</div><form class="calibrate-form" data-news-id="${escapeHtml(node.id)}"><select aria-label="Koreksi stance"><option value="KONTRIBUSI">KONTRIBUSI</option><option value="KONFLIK">KONFLIK</option><option value="NETRAL">NETRAL</option></select><button type="submit">Koreksi</button></form></div>`;
  }

  function consumeEvent(event, data) {
    if (event === 'expansion') { expansion = data; setStream(data.fallback ? 'Ekspansi fallback aktif' : 'Ekspansi query selesai', true); return; }
    if (event === 'error') { showToast(data.message || 'Terjadi kesalahan saat pencarian.'); return; }
    if (event === 'node_added') { const node = { id: `article_stream_${nodes.length}`, kind: 'article', label: data.title || data.url || 'Artikel', url: data.url, radius: 7, stance: null }; nodes.add(nodeOptions(node)); articleDetails.set(node.id, data); updateCounts(); return; }
    if (event === 'graph_complete') { const graph = data.graph || data; currentGraph = graph; articleDetails = new Map(); (graph.nodes || []).filter(node => node.kind === 'article').forEach(node => articleDetails.set(node.id, data.article_details?.[node.id] || node)); nodes.clear(); edges.clear(); nodes.add((graph.nodes || []).map(nodeOptions)); edges.add((graph.edges || []).map(edge => ({ ...edge, id: `${edge.from}-${edge.to}-${edge.kind}`, width: Math.max(1, safeNumber(edge.weight, 1) * 2), title: `${edge.kind}: ${safeNumber(edge.weight).toFixed(3)}` }))); updateInspector(graph); updateCounts(); els.title.textContent = `${graph.total_articles || 0} artikel terhubung`; setStream(data.cached ? 'Grafik dimuat dari cache' : 'Grafik selesai', false); if (network) network.fit({ animation: { duration: 500, easingFunction: 'easeInOutQuad' } }); }
  }

  async function search(event) {
    event?.preventDefault(); const query = els.query.value.trim(); if (!query) { showToast('Masukkan kata kunci pencarian.'); els.query.focus(); return; }
    els.search.disabled = true; setStream('Menghubungkan ke SSE…', true); nodes.clear(); edges.clear(); currentGraph = { nodes: [], edges: [] }; articleDetails.clear(); updateCounts(); els.title.textContent = `Mencari “${query}”`;
    try {
      const response = await fetch('/api/search/stream', { method: 'POST', headers: { 'Content-Type': 'application/json', Accept: 'text/event-stream' }, body: JSON.stringify({ query, global_sources: els.global.checked, custom_sources: getSources(), force_refresh: false, edge_threshold: 0.55 }) });
      if (!response.ok) { throw new Error(`Server mengembalikan HTTP ${response.status}`); }
      const reader = response.body.getReader(); const decoder = new TextDecoder(); let buffer = ''; let eventName = 'message'; let dataLines = [];
      const dispatch = () => { if (!dataLines.length) return; try { consumeEvent(eventName, JSON.parse(dataLines.join('\n'))); } catch { showToast('Data SSE tidak valid.'); } eventName = 'message'; dataLines = []; };
      while (true) { const { value, done } = await reader.read(); buffer += decoder.decode(value || new Uint8Array(), { stream: !done }); let split; while ((split = buffer.indexOf('\n')) >= 0) { const line = buffer.slice(0, split).replace(/\r$/, ''); buffer = buffer.slice(split + 1); if (!line) { dispatch(); } else if (line.startsWith('event:')) eventName = line.slice(6).trim(); else if (line.startsWith('data:')) dataLines.push(line.slice(5).trim()); } if (done) break; }
      if (buffer.trim()) { if (buffer.startsWith('data:')) dataLines.push(buffer.slice(5).trim()); dispatch(); }
    } catch (error) { setStream('Pencarian gagal', false); showToast(error.message || 'Pencarian gagal.'); } finally { els.search.disabled = false; }
  }

  async function healthCheck() { try { const response = await fetch('/api/health'); const data = await response.json(); setIndicator(els.sqlite, 'SQLite', Boolean(data.sqlite)); setIndicator(els.slm, 'SLM', Boolean(data.llama_server ?? data.slm)); } catch { setIndicator(els.sqlite, 'SQLite', false); setIndicator(els.slm, 'SLM', false); } }

  document.addEventListener('click', async event => { const button = event.target.closest('[data-source-index]'); if (button) { const sources = getSources(); sources.splice(Number(button.dataset.sourceIndex), 1); saveSources(sources); return; } if (event.target.closest('#inspector-collapse')) { els.inspector.setAttribute('aria-hidden', 'true'); els.inspectorOpen.hidden = false; } if (event.target.closest('#inspector-open')) { els.inspector.removeAttribute('aria-hidden'); els.inspectorOpen.hidden = true; } });
  document.addEventListener('submit', async event => { if (!event.target.matches('.calibrate-form')) return; event.preventDefault(); const form = event.target; const stance = $('select', form).value; try { const response = await fetch('/api/calibrate', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ news_id: form.dataset.newsId, term: '', corrected_stance: stance, ideal_json: {} }) }); if (!response.ok) throw new Error(`Kalibrasi gagal (HTTP ${response.status})`); showToast('Koreksi berhasil disimpan.'); } catch (error) { showToast(error.message); } });
  els.form.addEventListener('submit', search); els.sourcesToggle.addEventListener('click', () => { const isOpen = !els.drawer.hidden; els.drawer.hidden = isOpen; els.sourcesToggle.setAttribute('aria-expanded', String(!isOpen)); }); els.sourceForm.addEventListener('submit', event => { event.preventDefault(); addSource(els.sourceInput.value); });
  renderSources(); initNetwork(); healthCheck();
})();
