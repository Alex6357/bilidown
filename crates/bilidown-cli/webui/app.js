const $ = (selector) => document.querySelector(selector);
const PAGES = ['streamers', 'sessions', 'logs', 'login', 'settings'];

function esc(value) {
  return String(value ?? '').replace(/[&<>"']/g, (ch) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  }[ch]));
}

async function api(path, options = {}) {
  const headers = { ...(options.body ? { 'Content-Type': 'application/json' } : {}), ...(options.headers || {}) };
  const response = await fetch(path, { ...options, headers });
  if (!response.ok) {
    let message = response.statusText;
    try { message = (await response.json()).message || message; } catch (_) {}
    throw new Error(message || `HTTP ${response.status}`);
  }
  if (response.status === 204) return null;
  const contentType = response.headers.get('content-type') || '';
  return contentType.includes('json') ? response.json() : response.text();
}

function toast(message, isError = false) {
  const el = $('#toast');
  el.textContent = message;
  el.style.borderColor = isError ? 'var(--err)' : 'var(--border)';
  el.classList.remove('hidden');
  clearTimeout(el._timer);
  el._timer = setTimeout(() => el.classList.add('hidden'), isError ? 5000 : 2600);
}

function formatBytes(value) {
  const num = Number(value);
  if (!Number.isFinite(num) || num <= 0) return '-';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0, n = num;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i += 1; }
  return `${n.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

function formatTime(ms) {
  if (!ms) return '-';
  const d = new Date(Number(ms));
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function formatDuration(startMs, endMs) {
  if (!startMs) return '-';
  const end = endMs || Date.now();
  const seconds = Math.max(0, Math.floor((end - startMs) / 1000));
  const h = Math.floor(seconds / 3600), m = Math.floor((seconds % 3600) / 60), s = seconds % 60;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function route() {
  const page = (location.hash || '#streamers').slice(1);
  const active = PAGES.includes(page) ? page : 'streamers';
  PAGES.forEach((name) => $('#page-' + name).classList.toggle('hidden', name !== active));
  document.querySelectorAll('#nav a').forEach((link) => link.classList.toggle('active', link.dataset.page === active));
  if (active === 'streamers') loadStreamers().catch(showError);
  if (active === 'sessions') { $('#session-detail').classList.add('hidden'); loadSessions().catch(showError); }
  if (active === 'logs') { connectLogs(); startStats(); }
  else { disconnectLogs(); stopStats(); }
  if (active === 'login') loadLoginStatus().catch(showError);
  else stopQrPolling();
  if (active === 'settings') loadSettings().catch(showError);
}

function showError(error) {
  toast(error.message || String(error), true);
}

// ---------------- Streamers ----------------
let editingPaused = false;

async function loadStreamers() {
  const [rooms, overview] = await Promise.all([api('/v1/streamers'), api('/v1/overview')]);
  renderOverview(overview);
  renderStreamers(rooms);
}

function renderOverview(overview) {
  $('#overview').textContent = `共 ${overview.total} 个直播间 · 录制中 ${overview.recording} · 待检测 ${overview.pending} · v${overview.version}`;
}

function renderStreamers(rooms) {
  const root = $('#streamers-list');
  if (!rooms.length) {
    root.innerHTML = '<p class="small">还没有直播间，点击右上角新增。</p>';
    return;
  }
  const rows = rooms.map((room) => {
    const rate = room.live_bytes_per_sec ? `${(room.live_bytes_per_sec / 1024).toFixed(1)} KB/s` : '-';
    const title = room.live_title ? `<div class="small">${esc(room.live_title)}</div>` : '';
    const session = room.session_id ? `<div class="small">场次 #${room.session_id}</div>` : '';
    return `<tr>
      <td><strong>${esc(room.remark)}</strong><div class="small mono">${esc(room.url)}</div></td>
      <td><span class="status ${esc(room.status)}">${esc(room.status)}</span> <span class="small">${rate}</span>${title}${session}</td>
      <td><div class="small">${esc(room.filename_prefix || '（全局默认）')}</div><div class="small">${esc(room.format || '（默认容器）')}</div></td>
      <td><div class="row-actions">
        <button class="secondary" data-action="edit" data-id="${room.id}">编辑</button>
        <button class="secondary" data-action="pause" data-id="${room.id}">${room.recording_paused ? '恢复' : '暂停'}</button>
        <button class="danger" data-action="delete" data-id="${room.id}">删除</button>
      </div></td>
    </tr>`;
  }).join('');
  root.innerHTML = `<table>
    <thead><tr><th>主播 / 地址</th><th>状态</th><th>文件设置</th><th>操作</th></tr></thead>
    <tbody>${rows}</tbody></table>`;
  root.querySelectorAll('button[data-action]').forEach((button) => {
    button.addEventListener('click', async () => {
      const id = Number(button.dataset.id);
      const room = rooms.find((item) => item.id === id);
      try {
        if (button.dataset.action === 'edit') openStreamerDialog(room);
        if (button.dataset.action === 'pause') {
          await api(`/v1/streamers/${id}/pause`, { method: 'PUT' });
          await loadStreamers();
        }
        if (button.dataset.action === 'delete') {
          if (!confirm(`删除直播间「${room.remark}」？`)) return;
          await api(`/v1/streamers/${id}`, { method: 'DELETE' });
          await loadStreamers();
        }
      } catch (error) { showError(error); }
    });
  });
}

function parseJsonField(text, label, expectArray) {
  const trimmed = text.trim();
  if (!trimmed) return null;
  let parsed;
  try { parsed = JSON.parse(trimmed); } catch (error) { throw new Error(`${label} JSON 无效: ${error.message}`); }
  if (expectArray && !Array.isArray(parsed)) throw new Error(`${label} 必须是 JSON 数组`);
  return parsed;
}

function openStreamerDialog(room) {
  $('#streamer-dialog-title').textContent = room ? `编辑直播间 #${room.id}` : '新增直播间';
  $('#sf-id').value = room ? room.id : '';
  editingPaused = room ? Boolean(room.recording_paused) : false;
  $('#sf-url').value = room ? room.url : '';
  $('#sf-remark').value = room ? room.remark : '';
  $('#sf-prefix').value = room?.filename_prefix || '';
  $('#sf-format').value = room?.format || '';
  $('#sf-opt-args').value = room?.opt_args ? JSON.stringify(room.opt_args, null, 2) : '';
  $('#sf-override').value = room?.override ? JSON.stringify(room.override, null, 2) : '';
  $('#sf-pre').value = room?.preprocessor ? JSON.stringify(room.preprocessor, null, 2) : '';
  $('#sf-seg').value = room?.segment_processor ? JSON.stringify(room.segment_processor, null, 2) : '';
  $('#sf-downloaded').value = room?.downloaded_processor ? JSON.stringify(room.downloaded_processor, null, 2) : '';
  $('#sf-post').value = room?.postprocessor ? JSON.stringify(room.postprocessor, null, 2) : '';
  $('#streamer-dialog').showModal();
}

async function submitStreamerForm(event) {
  event.preventDefault();
  try {
    const id = $('#sf-id').value ? Number($('#sf-id').value) : null;
    const payload = {
      id,
      url: $('#sf-url').value.trim(),
      remark: $('#sf-remark').value.trim(),
      filename_prefix: $('#sf-prefix').value.trim() || null,
      format: $('#sf-format').value.trim() || null,
      opt_args: parseJsonField($('#sf-opt-args').value, 'ffmpeg 参数', false),
      override: parseJsonField($('#sf-override').value, 'override', false),
      preprocessor: parseJsonField($('#sf-pre').value, 'preprocessor', true),
      segment_processor: parseJsonField($('#sf-seg').value, 'segment_processor', true),
      downloaded_processor: parseJsonField($('#sf-downloaded').value, 'downloaded_processor', true),
      postprocessor: parseJsonField($('#sf-post').value, 'postprocessor', true),
      recording_paused: editingPaused,
    };
    if (id) {
      await api('/v1/streamers', { method: 'PUT', body: JSON.stringify(payload) });
    } else {
      await api('/v1/streamers', { method: 'POST', body: JSON.stringify(payload) });
    }
    $('#streamer-dialog').close();
    toast(id ? '已保存直播间设置' : '已新增直播间');
    await loadStreamers();
  } catch (error) { showError(error); }
}

// ---------------- Sessions ----------------
let sessionsCache = [];

async function loadSessions() {
  const data = await api('/v1/sessions?page=1&page_size=100');
  sessionsCache = data.items;
  const root = $('#sessions-list');
  if (!data.items.length) {
    root.innerHTML = '<p class="small">还没有录制场次。</p>';
    return;
  }
  const rows = data.items.map((session) => {
    const recording = session.ended_at == null;
    return `<tr>
      <td>#${session.id}</td>
      <td>${esc(session.streamer_name)}<div class="small mono">${esc(session.url)}</div></td>
      <td>${esc(session.title)}</td>
      <td>${formatTime(session.started_at || new Date(session.date).getTime())}<div class="small">时长 ${formatDuration(session.started_at, session.ended_at)}</div></td>
      <td>${session.segment_count} 个 / ${formatBytes(session.bytes)}${recording ? ' <span class="status Working">录制中</span>' : ''}</td>
      <td><div class="row-actions">
        <button class="secondary" data-action="view" data-id="${session.id}">查看</button>
        <button class="danger" data-action="delete" data-id="${session.id}" ${recording ? 'disabled' : ''}>删除</button>
      </div></td>
    </tr>`;
  }).join('');
  root.innerHTML = `<table>
    <thead><tr><th>场次</th><th>主播</th><th>标题</th><th>时间</th><th>文件</th><th>操作</th></tr></thead>
    <tbody>${rows}</tbody></table>`;
  root.querySelectorAll('button[data-action]').forEach((button) => {
    button.addEventListener('click', async () => {
      const id = Number(button.dataset.id);
      try {
        if (button.dataset.action === 'view') await openSession(id);
        if (button.dataset.action === 'delete') {
          if (!confirm(`删除场次 #${id} 的数据库记录和录像文件？`)) return;
          await api(`/v1/sessions/${id}`, { method: 'DELETE' });
          $('#session-detail').classList.add('hidden');
          toast(`已删除场次 #${id}`);
          await loadSessions();
        }
      } catch (error) { showError(error); }
    });
  });
}

async function openSession(id) {
  const detail = await api(`/v1/sessions/${id}`);
  const root = $('#session-detail');
  const rows = detail.segments.map((segment) => {
    const links = [];
    if (segment.video_size != null) links.push(`<a href="/v1/segments/${segment.id}/files/video">视频 (${formatBytes(segment.video_size)})</a>`);
    if (segment.has_xml) links.push(`<a href="/v1/segments/${segment.id}/files/xml">XML (${formatBytes(segment.xml_size)})</a>`);
    if (segment.has_ass) links.push(`<a href="/v1/segments/${segment.id}/files/ass">ASS (${formatBytes(segment.ass_size)})</a>`);
    const actions = [];
    if (segment.has_xml) actions.push(`<button class="secondary" data-action="ass" data-id="${segment.id}">重新生成 ASS</button>`);
    if (segment.state !== 'recording') actions.push(`<button class="danger" data-action="delete-seg" data-id="${segment.id}">删除分段</button>`);
    return `<tr>
      <td>#${segment.id}</td>
      <td class="mono">${esc(segment.file_name)}<div class="small">${formatDuration(segment.start_ms + (detail.started_at || 0), (segment.end_ms ?? segment.start_ms) + (detail.started_at || 0))} · ${esc(segment.container)} · ${esc(segment.state)}</div></td>
      <td>${formatBytes(segment.bytes)}</td>
      <td><div class="file-links">${links.join('') || '-'}</div></td>
      <td><div class="row-actions">${actions.join('') || '-'}</div></td>
    </tr>`;
  }).join('');
  root.innerHTML = `
    <div class="detail-head">
      <h3>场次 #${detail.id} · ${esc(detail.streamer_name || detail.name)}</h3>
      <button class="secondary" id="session-back">返回列表</button>
      <button class="danger" id="session-delete" ${detail.recording ? 'disabled' : ''}>删除场次</button>
    </div>
    <div class="small">${esc(detail.title)} · 开播 ${formatTime(detail.started_at)} · 时长 ${formatDuration(detail.started_at, detail.ended_at)}${detail.recording ? ' · 录制中' : ''}</div>
    <table style="margin-top:10px">
      <thead><tr><th>分段</th><th>文件</th><th>大小</th><th>下载</th><th>操作</th></tr></thead>
      <tbody>${rows || '<tr><td colspan="5" class="small">暂无分段</td></tr>'}</tbody>
    </table>`;
  root.classList.remove('hidden');
  $('#session-back').addEventListener('click', () => { root.classList.add('hidden'); $('#sessions-list').scrollIntoView({ behavior: 'smooth' }); });
  $('#session-delete').addEventListener('click', async () => {
    if (!confirm(`删除场次 #${detail.id} 及其文件？`)) return;
    try {
      await api(`/v1/sessions/${detail.id}`, { method: 'DELETE' });
      root.classList.add('hidden');
      toast(`已删除场次 #${detail.id}`);
      await loadSessions();
    } catch (error) { showError(error); }
  });
  root.querySelectorAll('button[data-action]').forEach((button) => {
    button.addEventListener('click', async () => {
      const segmentId = Number(button.dataset.id);
      try {
        if (button.dataset.action === 'ass') {
          const result = await api(`/v1/segments/${segmentId}/ass`, { method: 'POST' });
          toast(`ASS 已生成（${result.danmaku_count} 条弹幕）`);
          await openSession(id);
        }
        if (button.dataset.action === 'delete-seg') {
          if (!confirm(`删除分段 #${segmentId} 及其视频/弹幕/字幕文件？`)) return;
          await api(`/v1/segments/${segmentId}`, { method: 'DELETE' });
          toast(`已删除分段 #${segmentId}`);
          await openSession(id);
        }
      } catch (error) { showError(error); }
    });
  });
}

// ---------------- Logs + stats ----------------
let logSocket = null;
let logPaused = false;
let statsTimer = null;
let lastStatsTs = null;

function connectLogs() {
  if (logSocket && logSocket.readyState <= 1) return;
  const protocol = location.protocol === 'https:' ? 'wss' : 'ws';
  const socket = new WebSocket(`${protocol}://${location.host}/v1/ws/logs?file=ds_update.log`);
  logSocket = socket;
  socket.onmessage = (event) => {
    if (logPaused) return;
    const viewer = $('#log-viewer');
    viewer.textContent += event.data;
    if (viewer.textContent.length > 500000) viewer.textContent = viewer.textContent.slice(-250000);
    viewer.scrollTop = viewer.scrollHeight;
  };
  socket.onclose = () => {
    if (logSocket === socket) logSocket = null;
    if (!$('#page-logs').classList.contains('hidden')) setTimeout(connectLogs, 1500);
  };
  socket.onerror = () => { try { socket.close(); } catch (_) {} };
}

function disconnectLogs() {
  if (logSocket) {
    const socket = logSocket;
    logSocket = null;
    socket.onclose = null;
    try { socket.close(); } catch (_) {}
  }
}

function startStats() {
  if (!statsTimer) {
    pollStats().catch(showError);
    statsTimer = setInterval(() => pollStats().catch(() => {}), 2500);
  }
}

function stopStats() {
  if (statsTimer) { clearInterval(statsTimer); statsTimer = null; }
  lastStatsTs = null;
}

async function pollStats() {
  const query = lastStatsTs ? `?since=${lastStatsTs}` : '';
  const data = await api('/v1/system-stats' + query);
  lastStatsTs = data.ts;
  const latest = data.samples && data.samples.length ? data.samples[data.samples.length - 1] : null;
  const memory = data.memory;
  const disk = data.disk;
  const cards = [
    ['CPU', latest ? `${latest.cpu.toFixed(1)}% (${data.cpu?.logical ?? '?'} 核)` : '-'],
    ['内存', memory ? `${formatBytes(memory.used)} / ${formatBytes(memory.total)}` : '-'],
    ['磁盘可用', disk ? `${formatBytes(disk.available)} / ${formatBytes(disk.total)}` : '-'],
    ['磁盘目录', disk ? disk.path : '-'],
    ['网络下行', latest ? `${(latest.rx / 1024).toFixed(1)} KB/s` : '-'],
    ['网络上行', latest ? `${(latest.tx / 1024).toFixed(1)} KB/s` : '-'],
  ];
  $('#stats-panel').innerHTML = cards.map(([label, value]) =>
    `<div class="card"><div class="label">${esc(label)}</div><div class="value">${esc(value)}</div></div>`).join('');
}

// ---------------- Settings ----------------
const SETTINGS_SCHEMA = [
  { section: '录制' },
  { path: 'downloader', label: '下载器（留空自动）', type: 'select', options: ['', 'mesio', 'ffmpeg'], optional: true },
  { path: 'proxy', label: 'HTTP 代理', type: 'string', optional: true },
  { path: 'mesio_media_proxy', label: 'mesio 媒体代理', type: 'string', optional: true },
  { path: 'recording_dir', label: '录像目录（默认为当前目录）', type: 'string', optional: true },
  { path: 'ffmpeg_path', label: 'ffmpeg 路径（留空走 PATH）', type: 'string', optional: true },
  { path: 'file_size', label: '单文件大小上限（字节）', type: 'number', optional: true },
  { path: 'segment_time', label: '单文件时长上限（HH:MM:SS）', type: 'string', optional: true },
  { path: 'filtering_threshold', label: '碎片过滤阈值（MB，0 关闭）', type: 'number' },
  { path: 'filename_prefix', label: '默认文件名模板', type: 'string', optional: true },
  { path: 'delay', label: '断流重连窗口（秒）', type: 'number' },
  { path: 'event_loop_interval', label: '检测循环间隔（秒）', type: 'number' },
  { path: 'checker_sleep', label: '单房间检测间隔（秒）', type: 'number' },
  { path: 'pool1_size', label: '最大并发录制数', type: 'number' },
  { path: 'live_merge_minutes', label: '下播后合并场次（分钟）', type: 'number' },
  { path: 'segment_processor_parallel', label: '分段钩子并行执行', type: 'bool', optional: true },
  { section: 'B 站' },
  { path: 'bili_qn', label: '默认画质 qn', type: 'number', optional: true },
  { path: 'bili_protocol', label: '流协议（stream / hls_ts / hls_fmp4）', type: 'string', optional: true },
  { path: 'bili_cdn', label: '优选 CDN（逗号分隔）', type: 'list', optional: true },
  { path: 'bili_cdn_fallback', label: 'CDN 自动 fallback', type: 'bool', optional: true },
  { path: 'bili_force_source', label: '强制真原画', type: 'bool', optional: true },
  { path: 'bili_replace_cn01', label: '替换 cn-gotcha01（逗号分隔）', type: 'list', optional: true },
  { path: 'bili_hls_transcode_timeout', label: 'fmp4 转码等待（秒）', type: 'number', optional: true },
  { path: 'bili_anonymous_origin', label: '匿名 origin', type: 'bool', optional: true },
  { path: 'bili_liveapi', label: '自定义直播 API', type: 'string', optional: true },
  { path: 'bili_fallback_api', label: '备用直播 API', type: 'string', optional: true },
  { path: 'bilibili_danmaku', label: '录制 B 站弹幕 XML', type: 'bool', optional: true },
  { path: 'bilibili_danmaku_raw', label: '保存原始弹幕 raw', type: 'bool', optional: true },
  { path: 'bilibili_danmaku_detail', label: '保存详细弹幕 detail', type: 'bool', optional: true },
  { path: 'user.bili_cookie_file', label: 'cookies.json 路径（留空尝试 ./cookies.json）', type: 'string', optional: true },
  { path: 'user.bili_cookie', label: 'B 站 Cookie 字符串', type: 'string', optional: true },
  { section: '弹幕 ASS 字幕（同名字幕）' },
  { path: 'danmaku_ass.enabled', label: '自动为每个录像生成 .ass', type: 'bool' },
  { path: 'danmaku_ass.width', label: '画布宽度', type: 'number' },
  { path: 'danmaku_ass.height', label: '画布高度', type: 'number' },
  { path: 'danmaku_ass.font_name', label: '字体', type: 'string' },
  { path: 'danmaku_ass.font_size', label: '字号', type: 'number' },
  { path: 'danmaku_ass.opacity', label: '不透明度（1-255）', type: 'number' },
  { path: 'danmaku_ass.scroll_time', label: '滚动弹幕时长（秒）', type: 'number', step: 'any' },
  { path: 'danmaku_ass.fix_time', label: '顶/底弹幕时长（秒）', type: 'number', step: 'any' },
  { path: 'danmaku_ass.density', label: '密度（0 不限，-1 防碰撞）', type: 'number' },
  { path: 'danmaku_ass.display_area', label: '显示区域（0-1）', type: 'number', step: 'any' },
  { path: 'danmaku_ass.scroll_area', label: '滚动区域（0-1）', type: 'number', step: 'any' },
  { path: 'danmaku_ass.line_spacing', label: '行间距', type: 'number' },
  { path: 'danmaku_ass.top_margin', label: '顶部边距', type: 'number' },
  { path: 'danmaku_ass.bottom_margin', label: '底部边距', type: 'number' },
  { path: 'danmaku_ass.outline', label: '描边宽度', type: 'number', step: 'any' },
  { path: 'danmaku_ass.outline_blur', label: '描边模糊', type: 'number', step: 'any' },
  { path: 'danmaku_ass.outline_opacity', label: '描边不透明度（0-255）', type: 'number' },
  { path: 'danmaku_ass.shadow', label: '阴影', type: 'number', step: 'any' },
  { path: 'danmaku_ass.bold', label: '粗体', type: 'bool' },
  { path: 'danmaku_ass.save_blocked', label: '保留被屏蔽的弹幕', type: 'bool' },
  { path: 'danmaku_ass.block_mode', label: '屏蔽模式（位掩码）', type: 'number' },
  { section: '日志' },
  { path: 'loggers_level', label: '日志级别过滤（如 info / debug）', type: 'string', optional: true },
];

let currentConfig = null;

function getPath(object, path) {
  return path.split('.').reduce((value, key) => (value == null ? undefined : value[key]), object);
}

function setPath(object, path, value) {
  const keys = path.split('.');
  let cursor = object;
  keys.slice(0, -1).forEach((key) => {
    if (cursor[key] == null || typeof cursor[key] !== 'object') cursor[key] = {};
    cursor = cursor[key];
  });
  cursor[keys[keys.length - 1]] = value;
}

async function loadSettings() {
  currentConfig = await api('/v1/configuration');
  const form = $('#settings-form');
  form.innerHTML = SETTINGS_SCHEMA.map((field) => {
    if (field.section) return `<div class="section-title">${esc(field.section)}</div>`;
    const value = getPath(currentConfig, field.path);
    const id = 'set-' + field.path.replace(/\./g, '-');
    if (field.type === 'bool') {
      const checked = value === true ? 'checked' : '';
      return `<label class="checkbox"><input type="checkbox" id="${id}" data-path="${field.path}" data-type="bool" ${checked}> ${esc(field.label)}</label>`;
    }
    if (field.type === 'select') {
      const options = field.options.map((option) => `<option value="${esc(option)}" ${option === (value ?? '') ? 'selected' : ''}>${esc(option || '自动')}</option>`).join('');
      return `<label>${esc(field.label)}<select id="${id}" data-path="${field.path}" data-type="select" data-optional="${field.optional ? '1' : '0'}">${options}</select></label>`;
    }
    let display = '';
    if (Array.isArray(value)) display = value.join(', ');
    else if (value != null) display = String(value);
    const step = field.step ? ` step="${field.step}"` : '';
    if (field.type === 'number') {
      return `<label>${esc(field.label)}<input type="number"${step} id="${id}" data-path="${field.path}" data-type="number" data-optional="${field.optional ? '1' : '0'}" value="${esc(display)}"></label>`;
    }
    return `<label>${esc(field.label)}<input type="text" id="${id}" data-path="${field.path}" data-type="${field.type}" data-optional="${field.optional ? '1' : '0'}" value="${esc(display)}"></label>`;
  }).join('');
  $('#settings-status').textContent = '';
}

async function saveSettings() {
  try {
    if (!currentConfig) return;
    const next = JSON.parse(JSON.stringify(currentConfig));
    document.querySelectorAll('#settings-form [data-path]').forEach((element) => {
      const path = element.dataset.path;
      const type = element.dataset.type;
      const optional = element.dataset.optional === '1';
      let value;
      if (type === 'bool') value = element.checked;
      else if (element.value.trim() === '') value = optional ? null : (type === 'string' ? '' : 0);
      else if (type === 'number') value = Number(element.value);
      else if (type === 'list') value = element.value.split(',').map((item) => item.trim()).filter(Boolean);
      else value = element.value.trim();
      setPath(next, path, value);
    });
    if (!next.user || (!next.user.bili_cookie && !next.user.bili_cookie_file)) next.user = null;
    const saved = await api('/v1/configuration', { method: 'PUT', body: JSON.stringify(next) });
    currentConfig = saved;
    $('#settings-status').textContent = '设置已保存并生效。';
    toast('设置已保存');
  } catch (error) { showError(error); }
}

// ---------------- Bilibili login ----------------
let qrPollTimer = null;
let smsSessionId = null;

function stopQrPolling() {
  if (qrPollTimer) {
    clearInterval(qrPollTimer);
    qrPollTimer = null;
  }
}

async function loadLoginStatus() {
  const data = await api('/v1/bilibili/login/status');
  $('#login-status').textContent = data.configured
    ? `已登录，凭据文件：${data.cookie_file}`
    : `未登录或凭据无效（${data.cookie_file}）`;
}

function switchLoginTab(tab) {
  document.querySelectorAll('#login-tabs [data-login-tab]').forEach((button) => {
    button.classList.toggle('active', button.dataset.loginTab === tab);
  });
  ['qr', 'browser', 'password', 'sms', 'web', 'webqr'].forEach((name) => {
    const panel = $('#login-panel-' + name);
    if (panel) panel.classList.toggle('hidden', name !== tab);
  });
}

async function startQrLogin(kind) {
  stopQrPolling();
  const isBrowser = kind === 'browser';
  const result = isBrowser ? $('#browser-result') : $('#qr-result');
  const svgEl = isBrowser ? null : $('#qr-svg');
  const linkEl = isBrowser ? $('#browser-link') : $('#qr-link');
  const statusEl = isBrowser ? $('#browser-status') : $('#qr-status');
  try {
    const data = await api('/v1/bilibili/login/qrcode', { method: 'POST' });
    result.classList.remove('hidden');
    if (svgEl) svgEl.innerHTML = data.qr_svg;
    linkEl.href = data.url;
    linkEl.textContent = data.url;
    statusEl.textContent = '等待扫码并确认…';
    const sessionId = data.session_id;
    qrPollTimer = setInterval(async () => {
      try {
        const stateInfo = await api('/v1/bilibili/login/qrcode/' + encodeURIComponent(sessionId));
        if (stateInfo.status === 'pending') {
          statusEl.textContent = stateInfo.message || '等待扫码并确认…';
          return;
        }
        stopQrPolling();
        if (stateInfo.status === 'success') {
          statusEl.textContent = `登录成功，凭据已保存：${stateInfo.credential_file}`;
          toast('B 站登录成功');
          await loadLoginStatus();
        } else {
          statusEl.textContent = `登录失败：${stateInfo.message || '未知错误'}`;
        }
      } catch (error) {
        stopQrPolling();
        statusEl.textContent = `查询登录状态失败：${error.message}`;
      }
    }, 1500);
  } catch (error) {
    result.classList.remove('hidden');
    statusEl.textContent = `生成登录信息失败：${error.message}`;
  }
}

async function submitPasswordLogin() {
  const username = $('#login-username').value.trim();
  const password = $('#login-password').value;
  const statusEl = $('#password-status');
  if (!username || !password) {
    statusEl.textContent = '请输入账号和密码';
    return;
  }
  statusEl.textContent = '登录中…';
  try {
    const data = await api('/v1/bilibili/login/password', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
    });
    statusEl.textContent = `登录成功，凭据已保存：${data.credential_file}`;
    $('#login-password').value = '';
    toast('B 站登录成功');
    await loadLoginStatus();
  } catch (error) {
    statusEl.textContent = `登录失败：${error.message}`;
  }
}

function applySmsStep(data) {
  $('#sms-status').textContent = data.message || data.status;
  if (data.status === 'need_recaptcha') {
    $('#sms-captcha').classList.remove('hidden');
    $('#sms-code-wrap').classList.add('hidden');
    if (data.recaptcha_url) {
      $('#sms-recaptcha-link').href = data.recaptcha_url;
      $('#sms-recaptcha-link').textContent = data.recaptcha_url;
    }
  } else if (data.status === 'sms_sent') {
    $('#sms-captcha').classList.add('hidden');
    $('#sms-code-wrap').classList.remove('hidden');
  }
}

async function smsSend() {
  const phone = Number($('#sms-phone').value);
  const country_code = Number($('#sms-country').value || 86);
  if (!phone) {
    toast('请输入手机号', true);
    return;
  }
  $('#sms-status').textContent = '发送中…';
  try {
    const data = await api('/v1/bilibili/login/sms/start', {
      method: 'POST',
      body: JSON.stringify({ phone, country_code }),
    });
    smsSessionId = data.session_id;
    applySmsStep(data);
  } catch (error) {
    $('#sms-status').textContent = `发送验证码失败：${error.message}`;
  }
}

async function smsSubmitCaptcha() {
  if (!smsSessionId) return;
  const challenge = $('#sms-challenge').value.trim();
  const validate = $('#sms-validate').value.trim();
  if (!challenge || !validate) {
    toast('请输入 challenge 和 validate', true);
    return;
  }
  $('#sms-status').textContent = '提交验证中…';
  try {
    const data = await api(`/v1/bilibili/login/sms/${encodeURIComponent(smsSessionId)}/recaptcha`, {
      method: 'POST',
      body: JSON.stringify({ challenge, validate }),
    });
    applySmsStep(data);
  } catch (error) {
    $('#sms-status').textContent = `提交滑块验证失败：${error.message}`;
  }
}

async function smsSubmitLogin() {
  if (!smsSessionId) return;
  const code = Number($('#sms-code').value);
  if (!code) {
    toast('请输入短信验证码', true);
    return;
  }
  $('#sms-status').textContent = '登录中…';
  try {
    const data = await api(`/v1/bilibili/login/sms/${encodeURIComponent(smsSessionId)}/login`, {
      method: 'POST',
      body: JSON.stringify({ code }),
    });
    $('#sms-status').textContent = `登录成功，凭据已保存：${data.credential_file}`;
    $('#sms-code-wrap').classList.add('hidden');
    $('#sms-captcha').classList.add('hidden');
    smsSessionId = null;
    toast('B 站登录成功');
    await loadLoginStatus();
  } catch (error) {
    $('#sms-status').textContent = `短信登录失败：${error.message}`;
  }
}

async function submitWebCookies(kind) {
  const isWeb = kind === 'web';
  const sessdata = (isWeb ? $('#web-sessdata').value : $('#webqr-sessdata').value).trim();
  const token = (isWeb ? $('#web-bili-jct').value : $('#webqr-dede-user-id').value).trim();
  const statusEl = isWeb ? $('#web-status') : $('#webqr-status');
  if (!sessdata || !token) {
    statusEl.textContent = isWeb ? '请输入 SESSDATA 和 bili_jct' : '请输入 SESSDATA 和 DedeUserID';
    return;
  }
  statusEl.textContent = '登录中…';
  try {
    const body = isWeb
      ? { sessdata, bili_jct: token }
      : { sessdata, dede_user_id: token };
    const data = await api('/v1/bilibili/login/web-cookies', {
      method: 'POST',
      body: JSON.stringify(body),
    });
    statusEl.textContent = `登录成功，凭据已保存：${data.credential_file}`;
    toast('B 站登录成功');
    await loadLoginStatus();
  } catch (error) {
    statusEl.textContent = `登录失败：${error.message}`;
  }
}

// ---------------- init ----------------
$('#add-streamer').addEventListener('click', () => openStreamerDialog(null));
$('#cancel-streamer').addEventListener('click', () => $('#streamer-dialog').close());
$('#streamer-form').addEventListener('submit', submitStreamerForm);
$('#refresh-sessions').addEventListener('click', () => loadSessions().catch(showError));
$('#toggle-logs').addEventListener('click', () => {
  logPaused = !logPaused;
  $('#toggle-logs').textContent = logPaused ? '继续日志' : '暂停日志';
});
$('#save-settings').addEventListener('click', saveSettings);
$('#refresh-login-status').addEventListener('click', () => loadLoginStatus().catch(showError));
document.querySelectorAll('#login-tabs [data-login-tab]').forEach((button) => {
  button.addEventListener('click', () => switchLoginTab(button.dataset.loginTab));
});
$('#qr-start').addEventListener('click', () => startQrLogin('qr'));
$('#browser-start').addEventListener('click', () => startQrLogin('browser'));
$('#password-submit').addEventListener('click', submitPasswordLogin);
$('#sms-send').addEventListener('click', smsSend);
$('#sms-captcha-submit').addEventListener('click', smsSubmitCaptcha);
$('#sms-login').addEventListener('click', smsSubmitLogin);
$('#web-submit').addEventListener('click', () => submitWebCookies('web'));
$('#webqr-submit').addEventListener('click', () => submitWebCookies('webqr'));
window.addEventListener('hashchange', route);
if (!location.hash) location.hash = '#streamers';
route();
