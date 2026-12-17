'use strict';
// DuoSense phone page: captures camera + mic and streams them to the desktop
// over WebRTC. Signaling runs over WSS on the same origin. Nothing leaves the LAN.

const $ = (id) => document.getElementById(id);
const CREDS_KEY = 'duosense.creds';
const PREFS_KEY = 'duosense.prefs';
const RES = { '720p': [1280, 720], '1080p': [1920, 1080] };
const isIOS = /iPhone|iPad|iPod/.test(navigator.userAgent) ||
  (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

const load = (k) => { try { return JSON.parse(localStorage.getItem(k)); } catch { return null; } };
const save = (k, v) => { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* private mode */ } };

// The one-time pairing token travels in the URL fragment (never sent to the server
// in HTTP requests). Remove it from the address bar right away.
let token = new URLSearchParams(location.hash.slice(1)).get('t');
if (location.hash) history.replaceState(null, '', location.pathname);

let creds = load(CREDS_KEY);
const prefs = Object.assign({ facing: 'user', res: '720p', fps: 30 }, load(PREFS_KEY));

let stream = null, ws = null, pc = null, wakeLock = null;
let videoSender = null, audioSender = null;
let muted = false, camOff = false, mirror = false, rotate = 0;
let running = false, halted = false;
let retry = 0, retryTimer = null, everConnected = false;
let pendingError = null;

// ---------- UI helpers ----------
function chip(state, text) {
  $('chip').dataset.state = state;
  $('chipText').textContent = text;
}
function showNotice(title, text, button, action) {
  $('noticeTitle').textContent = title;
  $('noticeText').textContent = text;
  const b = $('noticeBtn');
  b.textContent = button || 'OK';
  b.onclick = () => { hideNotice(); if (action) action(); };
  $('notice').classList.remove('hidden');
}
function hideNotice() { $('notice').classList.add('hidden'); }
function showStreamingUI(on) {
  $('intro').classList.toggle('hidden', on);
  $('controls').classList.toggle('hidden', !on);
  $('stats').classList.toggle('hidden', !on);
}
function press(id, on) { $(id).setAttribute('aria-pressed', String(on)); }
function updateLabels() {
  press('muteBtn', muted);
  press('camBtn', camOff);
  press('mirrorBtn', mirror);
  $('rotLabel').textContent = rotate + '°';
  $('resLabel').textContent = prefs.res;
  $('fpsLabel').textContent = prefs.fps + 'fps';
  $('preview').classList.toggle('mirror', prefs.facing === 'user');
}

function deviceName() {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/iPad/.test(ua) || isIOS) return 'iPad';
  const m = ua.match(/Android[^;)]*;\s*([^;)]+?)(?:\sBuild|\))/);
  if (m && m[1].trim() !== 'K') return m[1].trim();
  if (/Android/.test(ua)) return 'Android phone';
  return 'Browser';
}

// ---------- signaling ----------
function send(msg) {
  if (ws && ws.readyState === WebSocket.OPEN) { ws.send(JSON.stringify(msg)); return true; }
  return false;
}
function report(code, message) {
  if (!send({ type: 'error', code, message: String(message || '') })) pendingError = { code, message };
}
function sendState() {
  const t = stream && stream.getVideoTracks()[0];
  const s = t && t.getSettings ? t.getSettings() : {};
  send({
    type: 'state', hidden: document.hidden, muted, cam_off: camOff,
    facing: prefs.facing, res: prefs.res, fps: Math.round(s.frameRate || prefs.fps),
    width: s.width || 0, height: s.height || 0,
  });
}

function connect() {
  clearTimeout(retryTimer);
  if (halted) return;
  chip('wait', 'Connecting…');
  const sock = new WebSocket(`wss://${location.host}/ws`);
  ws = sock;
  sock.onopen = () => {
    retry = 0;
    send({
      type: 'hello', token: token || null, name: deviceName(),
      device_id: creds ? creds.device_id : null, secret: creds ? creds.secret : null,
    });
    chip('wait', creds ? 'Connecting…' : 'Approve this phone on your computer');
  };
  sock.onmessage = (ev) => {
    let m; try { m = JSON.parse(ev.data); } catch { return; }
    onMessage(m).catch((e) => console.error(e));
  };
  sock.onclose = () => {
    if (sock !== ws) return;
    closePc();
    if (running && !halted) scheduleReconnect();
  };
}

function scheduleReconnect() {
  const delay = Math.min(10000, 1000 * 2 ** retry++);
  chip('err', retry > 2
    ? 'Can’t reach the computer. Is DuoSense running, on the same Wi-Fi?'
    : 'Reconnecting…');
  retryTimer = setTimeout(connect, delay);
}

async function onMessage(m) {
  switch (m.type) {
    case 'paired':
      creds = { device_id: m.device_id, secret: m.secret };
      save(CREDS_KEY, creds);
      token = null;
      $('desktopName').textContent = `Paired with ${m.desktop}`;
      await afterAuth();
      break;
    case 'welcome':
      token = null;
      $('desktopName').textContent = `Connected to ${m.desktop}`;
      await afterAuth();
      break;
    case 'denied':
      halted = true;
      if (m.code === 'pairing_expired' || m.code === 'pairing_denied') {
        creds = null;
        localStorage.removeItem(CREDS_KEY);
      }
      stopMedia();
      chip('err', 'Not paired');
      showNotice(
        m.code === 'pairing_denied' ? 'Pairing declined' : 'Scan the QR code again',
        m.message + '\n\nOpen DuoSense on your computer and scan the QR code it shows.',
        'OK');
      break;
    case 'answer':
      if (pc) await pc.setRemoteDescription({ type: 'answer', sdp: m.sdp });
      break;
    case 'ice':
      if (pc && m.candidate && m.candidate.candidate) {
        const c = Object.assign({}, m.candidate);
        if (!c.sdpMid) { delete c.sdpMid; c.sdpMLineIndex = c.sdpMLineIndex || 0; }
        try { await pc.addIceCandidate(c); } catch (e) { console.warn('ice', e); }
      }
      break;
    case 'control':
      if (m.facing) await switchCamera(m.facing);
      if (m.res) await setResolution(m.res);
      break;
    case 'settings':
      mirror = !!m.mirror; rotate = m.rotate || 0;
      if (m.fps && m.fps !== prefs.fps) await setFps(m.fps);
      updateLabels();
      break;
    case 'ping':
      send({ type: 'pong', t: m.t });
      break;
    case 'stats':
      $('sRes').textContent = m.width ? `${m.width}×${m.height}` : '–';
      $('sFps').textContent = `${Math.round(m.video_fps)} fps`;
      $('sLat').textContent = m.est_latency_ms != null ? `~${Math.round(m.est_latency_ms)} ms` : '– ms';
      break;
    case 'replaced':
      halted = true;
      closePc();
      chip('err', 'Another phone took over');
      showNotice('Another phone is streaming', 'A different phone connected to this computer.', 'Take over again', () => {
        halted = false; retry = 0; connect();
      });
      break;
    case 'error':
      if (m.code === 'firewall_blocked' || m.code === 'media_failed') {
        chip('err', 'Video blocked');
        showNotice('Video can’t get through', m.message, 'Retry', () => offer());
      }
      break;
  }
}

async function afterAuth() {
  everConnected = true;
  if (pendingError) { report(pendingError.code, pendingError.message); pendingError = null; }
  sendState();
  await offer();
}

// ---------- WebRTC ----------
function closePc() {
  if (pc) { try { pc.close(); } catch { /* ignore */ } }
  pc = null; videoSender = null; audioSender = null;
}

function preferH264(transceiver) {
  if (!transceiver.setCodecPreferences || !RTCRtpSender.getCapabilities) return;
  const codecs = RTCRtpSender.getCapabilities('video').codecs;
  const isH264 = (c) => c.mimeType.toLowerCase() === 'video/h264';
  const score = (c) => (/packetization-mode=1/.test(c.sdpFmtpLine || '') ? 0 : 2) +
    (/profile-level-id=42e0/.test(c.sdpFmtpLine || '') ? 0 : 1);
  const h264 = codecs.filter(isH264).sort((a, b) => score(a) - score(b));
  if (!h264.length) return;
  try { transceiver.setCodecPreferences([...h264, ...codecs.filter((c) => !isH264(c))]); } catch { /* ignore */ }
}

async function tuneSender() {
  if (!videoSender) return;
  try {
    const p = videoSender.getParameters();
    if (!p.encodings || !p.encodings.length) p.encodings = [{}];
    const base = prefs.res === '1080p' ? 6_000_000 : 3_000_000;
    p.encodings[0].maxBitrate = prefs.fps === 60 ? Math.round(base * 1.6) : base;
    p.encodings[0].maxFramerate = prefs.fps;
    p.degradationPreference = 'maintain-framerate';
    await videoSender.setParameters(p);
  } catch (e) { console.warn('setParameters', e); }
}

async function offer() {
  if (!stream) return;
  closePc();
  const conn = new RTCPeerConnection({ iceServers: [] });
  pc = conn;
  const vt = stream.getVideoTracks()[0];
  const at = stream.getAudioTracks()[0];
  if (vt) {
    const tr = conn.addTransceiver(vt, { direction: 'sendonly', streams: [stream] });
    videoSender = tr.sender;
    preferH264(tr);
  }
  if (at) audioSender = conn.addTransceiver(at, { direction: 'sendonly', streams: [stream] }).sender;

  conn.onicecandidate = (e) => { if (e.candidate) send({ type: 'ice', candidate: e.candidate.toJSON() }); };
  conn.onconnectionstatechange = () => {
    if (conn !== pc) return;
    const s = conn.connectionState;
    if (s === 'connected') { chip('ok', 'Streaming'); tuneSender(); }
    else if (s === 'disconnected') chip('wait', 'Weak connection…');
    else if (s === 'failed') {
      chip('err', 'Video blocked');
      report('media_failed', 'ICE failed');
      showNotice('Video can’t get through',
        'The phone reached your computer, but video could not connect. Make sure both are on the same Wi-Fi and allow DuoSense through the computer’s firewall (private networks).',
        'Retry', () => offer());
    }
  };
  const o = await conn.createOffer();
  await conn.setLocalDescription(o);
  send({ type: 'offer', sdp: conn.localDescription.sdp });
}

// ---------- media ----------
function explainMediaError(e) {
  switch (e && e.name) {
    case 'NotAllowedError':
    case 'SecurityError':
      return ['Camera or microphone blocked', isIOS
        ? 'Tap “aA” in the address bar › Website Settings › allow Camera and Microphone. If that is not there: Settings › Apps › Safari › Camera / Microphone › Allow. Then reload this page.'
        : 'Tap the icon left of the address bar › Permissions › allow Camera and Microphone. Then reload this page.',
        'permission_denied'];
    case 'NotReadableError':
    case 'AbortError':
      return ['Camera is busy', 'Another app is using the camera or microphone. Close it (or end the call) and try again.', 'camera_busy'];
    case 'NotFoundError':
    case 'OverconstrainedError':
      return ['No camera found', 'This browser could not find a camera or microphone.', 'media_failed'];
    default:
      return ['Could not start the camera', String((e && e.message) || e), 'media_failed'];
  }
}

function videoConstraints(exact) {
  const [w, h] = RES[prefs.res];
  return {
    facingMode: exact ? { exact: prefs.facing } : { ideal: prefs.facing },
    width: { ideal: w }, height: { ideal: h }, frameRate: { ideal: prefs.fps, max: prefs.fps },
  };
}
const audioConstraints = { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 };

async function getMedia() {
  try {
    return await navigator.mediaDevices.getUserMedia({ video: videoConstraints(false), audio: audioConstraints });
  } catch (e) {
    if (e.name !== 'OverconstrainedError') throw e;
    return navigator.mediaDevices.getUserMedia({ video: { facingMode: prefs.facing }, audio: true });
  }
}

function watchTracks() {
  for (const t of stream.getTracks()) {
    t.onended = () => { if (running && !document.hidden) restartMedia(); };
  }
}

function attachPreview() {
  $('preview').srcObject = stream;
  updateLabels();
}

function applyTrackState() {
  stream.getAudioTracks().forEach((t) => { t.enabled = !muted; });
  stream.getVideoTracks().forEach((t) => { t.enabled = !camOff; });
}

async function restartMedia() {
  try {
    stream && stream.getTracks().forEach((t) => t.stop());
    stream = await getMedia();
    applyTrackState();
    watchTracks();
    attachPreview();
    if (videoSender) await videoSender.replaceTrack(stream.getVideoTracks()[0] || null);
    if (audioSender) await audioSender.replaceTrack(stream.getAudioTracks()[0] || null);
    sendState();
  } catch (e) {
    const [t, msg, code] = explainMediaError(e);
    report(code, e.message);
    showNotice(t, msg, 'Try again', restartMedia);
  }
}

async function switchCamera(facing) {
  if (!stream) return;
  prefs.facing = facing === 'user' || facing === 'environment'
    ? facing : (prefs.facing === 'user' ? 'environment' : 'user');
  save(PREFS_KEY, prefs);
  const old = stream.getVideoTracks()[0];
  if (old) { old.stop(); stream.removeTrack(old); } // iOS cannot open two cameras at once
  let track;
  try {
    track = (await navigator.mediaDevices.getUserMedia({ video: videoConstraints(true) })).getVideoTracks()[0];
  } catch {
    try {
      track = (await navigator.mediaDevices.getUserMedia({ video: videoConstraints(false) })).getVideoTracks()[0];
    } catch (e) {
      const [t, msg, code] = explainMediaError(e);
      report(code, e.message);
      showNotice(t, msg, 'OK');
      return;
    }
  }
  track.enabled = !camOff;
  stream.addTrack(track);
  watchTracks();
  if (videoSender) await videoSender.replaceTrack(track);
  attachPreview();
  sendState();
}

async function setResolution(res) {
  if (!RES[res] || !stream) return;
  prefs.res = res;
  save(PREFS_KEY, prefs);
  const t = stream.getVideoTracks()[0];
  const [w, h] = RES[res];
  try {
    await t.applyConstraints({ width: { ideal: w }, height: { ideal: h }, frameRate: { ideal: prefs.fps, max: prefs.fps } });
  } catch {
    await switchCamera(prefs.facing);
  }
  tuneSender();
  updateLabels();
  sendState();
}

async function setFps(fps) {
  prefs.fps = fps === 60 ? 60 : 30;
  save(PREFS_KEY, prefs);
  const t = stream && stream.getVideoTracks()[0];
  if (t) {
    try {
      await t.applyConstraints({ frameRate: { ideal: prefs.fps, max: prefs.fps } });
    } catch {
      await switchCamera(prefs.facing);
    }
    const got = Math.round((t.getSettings && t.getSettings().frameRate) || prefs.fps);
    if (prefs.fps === 60 && got < 50) chip('wait', `This camera gives ${got} fps here`);
  }
  tuneSender();
  updateLabels();
  sendState();
}

// ---------- trust the local certificate ----------
async function showTrust() {
  const steps = isIOS ? [
    'Tap “Allow”, then open Settings › “Profile Downloaded” › Install (enter your passcode).',
    'Settings › General › About › Certificate Trust Settings › turn on the DuoSense certificate.',
    'Come back here and reload. The warning is gone.',
  ] : [
    'Open Settings and search for “Install a certificate” (often under Security › Encryption & credentials).',
    'Choose “CA certificate” › Install anyway › pick DuoSense-CA.crt from Downloads.',
    'Close and reopen Chrome, then open this page again. The warning is gone.',
  ];
  $('trustSteps').replaceChildren(...steps.map((t, i) => {
    const li = document.createElement('li');
    li.textContent = t;
    li.value = i + 2;
    return li;
  }));
  try {
    const info = await (await fetch('ca-info')).json();
    $('caFp').textContent = info.fingerprint;
  } catch { $('caFp').textContent = '–'; }
  $('trust').classList.remove('hidden');
}

// ---------- keep the screen on ----------
async function keepAwake() {
  if ('wakeLock' in navigator) {
    try {
      wakeLock = await navigator.wakeLock.request('screen');
      return;
    } catch { /* fall through */ }
  }
  // Older Safari: a looping, muted inline video keeps the display awake.
  try { await $('keepawake').play(); } catch { /* ignore */ }
}

document.addEventListener('visibilitychange', async () => {
  sendState();
  if (document.hidden || !running) return;
  await keepAwake();
  // iOS ends camera tracks when the screen locks; get them back.
  const ended = stream && stream.getTracks().some((t) => t.readyState === 'ended');
  if (ended) await restartMedia();
  if (!halted && (!ws || ws.readyState > WebSocket.OPEN)) { retry = 0; connect(); }
});

// ---------- start / stop ----------
async function start() {
  hideNotice();
  if (!window.isSecureContext || !navigator.mediaDevices) {
    showNotice('Security certificate not accepted',
      'Open the link from the QR code again and accept the warning: Chrome › Advanced › Proceed. Safari › Show Details › visit this website.',
      'OK');
    report('cert_not_trusted', 'insecure context');
    return;
  }
  chip('wait', 'Starting camera…');
  try {
    stream = await getMedia();
  } catch (e) {
    const [t, msg, code] = explainMediaError(e);
    chip('err', t);
    showNotice(t, msg, 'Try again', start);
    report(code, e.message);
    return;
  }
  running = true; halted = false; retry = 0;
  applyTrackState();
  watchTracks();
  attachPreview();
  showStreamingUI(true);
  await keepAwake();
  connect();
}

function stopMedia() {
  running = false;
  stream && stream.getTracks().forEach((t) => t.stop());
  stream = null;
  $('preview').srcObject = null;
  if (wakeLock) { wakeLock.release().catch(() => {}); wakeLock = null; }
  $('keepawake').pause();
  showStreamingUI(false);
}

function stop() {
  halted = true;
  clearTimeout(retryTimer);
  closePc();
  if (ws) { const w = ws; ws = null; w.close(); }
  stopMedia();
  chip('idle', 'Stopped');
}

// ---------- wire up ----------
$('startBtn').onclick = start;
$('stopBtn').onclick = stop;
$('flipBtn').onclick = () => switchCamera();
$('muteBtn').onclick = () => { muted = !muted; applyTrackState(); updateLabels(); sendState(); };
$('camBtn').onclick = () => { camOff = !camOff; applyTrackState(); updateLabels(); sendState(); };
$('mirrorBtn').onclick = () => send({ type: 'setting', mirror: !mirror });
$('rotateBtn').onclick = () => send({ type: 'setting', rotate: (rotate + 90) % 360 });
$('resBtn').onclick = () => setResolution(prefs.res === '720p' ? '1080p' : '720p');
$('fpsBtn').onclick = () => {
  const next = prefs.fps === 60 ? 30 : 60;
  if (!send({ type: 'setting', fps: next })) setFps(next);
};
$('trustLink').onclick = showTrust;
$('trustClose').onclick = () => $('trust').classList.add('hidden');

if (!token && !creds) {
  $('introText').textContent = 'Open DuoSense on your computer and scan its QR code with this phone to pair.';
} else if (!token && creds) {
  $('introText').textContent = 'This phone is paired. Tap Start to stream to your computer.';
}
updateLabels();
// Remembered phones that come back to the page reconnect without an extra tap
// only if the browser allows camera access without a gesture (Android does).
if (creds && navigator.permissions) {
  navigator.permissions.query({ name: 'camera' }).then((p) => {
    if (p.state === 'granted' && !running) start();
  }).catch(() => {});
}
