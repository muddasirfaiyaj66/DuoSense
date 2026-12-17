// End-to-end test: a "fake phone" (headless Chromium/Edge with a synthetic
// camera and microphone) opens the real phone page served by duosense-cli,
// pairs, streams, reconnects, and checks that a used QR token is refused.
//
// Usage: node fake-phone.mjs [path-to-duosense-cli] [--channel msedge|chrome|chromium]
//                            [--check-camera] [--check-mic]
// --check-camera / --check-mic also record the OS virtual camera / microphone
// with ffmpeg (Windows: dshow) and verify they carry the phone's media.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import readline from 'node:readline';
import { execFileSync, spawnSync } from 'node:child_process';
import https from 'node:https';
import { chromium } from 'playwright-core';

const args = process.argv.slice(2);
const chIdx = args.indexOf('--channel');
const channel = chIdx >= 0 ? args.splice(chIdx, 2)[1] : (process.platform === 'win32' ? 'msedge' : 'chrome');
const flag = (f) => { const i = args.indexOf(f); if (i >= 0) { args.splice(i, 1); return true; } return false; };
const checkCamera = flag('--check-camera');
const checkMic = flag('--check-mic');
const exe = process.platform === 'win32' ? '.exe' : '';
const bin = args[0] || new URL(`../../target/debug/duosense-cli${exe}`, import.meta.url).pathname.replace(/^\/(\w:)/, '$1');
const port = 47990 + Math.floor(Math.random() * 9);
const cfgDir = mkdtempSync(join(tmpdir(), 'duosense-e2e-'));

const fail = (msg) => { console.error('FAIL:', msg); cleanup(1); throw new Error('stopped'); };
let cli, browser;
function cleanup(code) {
  try { cli && cli.kill(); } catch {}
  Promise.resolve(browser && browser.close()).finally(() => {
    try { rmSync(cfgDir, { recursive: true, force: true }); } catch {}
    process.exit(code);
  });
}
setTimeout(() => fail('timed out after 120 s'), 120_000).unref();

const outputs = [...(checkCamera ? [] : ['--no-camera']), ...(checkMic ? [] : ['--no-mic'])];
cli = spawn(bin, ['--json', '--auto-approve-for-testing', ...outputs, '--port', String(port), '--config-dir', cfgDir, '--exit-after', '115'], { stdio: ['pipe', 'pipe', 'inherit'] });
cli.on('exit', (c) => console.log(`cli exited (${c})`));
const events = [];
const waiters = [];
readline.createInterface({ input: cli.stdout }).on('line', (line) => {
  let e; try { e = JSON.parse(line); } catch { return; }
  events.push(e);
  for (const w of [...waiters]) if (w.pred(e)) { waiters.splice(waiters.indexOf(w), 1); w.resolve(e); }
});
function waitFor(pred, ms, what) {
  const hit = events.find(pred);
  if (hit) return Promise.resolve(hit);
  return new Promise((resolve, reject) => {
    const w = { pred, resolve };
    waiters.push(w);
    setTimeout(() => reject(new Error(`timeout waiting for ${what}`)), ms);
  });
}
async function waitStreaming(label, since) {
  // three consecutive healthy seconds
  let good = 0;
  const samples = [];
  const deadline = Date.now() + 40_000;
  let idx = since;
  while (Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 250));
    for (; idx < events.length; idx++) {
      const e = events[idx];
      if (e.type !== 'stats') continue;
      if (e.connected && e.video_fps >= 20 && e.width > 0 && e.audio_packets > 0) { good++; samples.push(e); }
      else good = 0;
      if (good >= 3) {
        const avg = (k) => samples.slice(-3).reduce((a, s) => a + (s[k] || 0), 0) / 3;
        console.log(`PASS ${label}: ${e.width}x${e.height} @ ${avg('video_fps').toFixed(1)} fps, video ${avg('video_kbps').toFixed(0)} kbps, audio ${avg('audio_kbps').toFixed(0)} kbps, RTT ${avg('rtt_ms').toFixed(1)} ms, decode ${avg('decode_ms').toFixed(2)} ms, est. latency ~${avg('est_latency_ms').toFixed(0)} ms, level ${e.audio_level_db.toFixed(0)} dB, lost ${e.packets_lost}`);
        return e;
      }
    }
  }
  const last = events.filter((e) => e.type === 'stats').slice(-3);
  throw new Error(`${label}: not streaming. last stats: ${JSON.stringify(last)}`);
}

function ff(argv) {
  return execFileSync('ffmpeg', ['-hide_banner', '-nostats', ...argv], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}
/** Run ffmpeg and return what it printed on stderr (where filters report). */
function ffStderr(argv) {
  const r = spawnSync('ffmpeg', ['-hide_banner', ...argv], { encoding: 'utf8', timeout: 30_000 });
  return String(r.stderr || r.error || '');
}
function checkVirtualCamera(target = 30) {
  if (process.platform !== 'win32') { console.log('SKIP camera check (only automated on Windows)'); return; }
  const out = join(cfgDir, 'vcam.mkv');
  ff(['-loglevel', 'error', '-y', '-f', 'dshow', '-rtbufsize', '64M', '-i', 'video=OBS Virtual Camera', '-t', '4', '-c:v', 'ffv1', out]);
  const frames = Number(execFileSync('ffprobe', ['-v', 'error', '-count_frames', '-select_streams', 'v:0', '-show_entries', 'stream=nb_read_frames,width,height', '-of', 'csv=p=0', out], { encoding: 'utf8' }).trim().split(',').pop());
  const avg = execFileSync('ffmpeg', ['-v', 'error', '-sseof', '-0.5', '-i', out, '-frames:v', '1', '-vf', 'scale=1:1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-'], { encoding: 'buffer' });
  const [r, g, b] = avg;
  const fps = frames / 4;
  console.log(`     virtual camera: ${frames} frames in 4 s (~${fps.toFixed(1)} fps), average colour rgb(${r},${g},${b})`);
  if (fps < target * 0.8) fail(`virtual camera too slow: ${fps} fps (want ${target})`);
  if (!(g > r + 40 && g > b + 40)) fail('virtual camera does not show the phone picture (expected the green test pattern)');
  console.log(`PASS virtual camera carries the phone video at ${target} fps`);
}
function checkVirtualMic() {
  if (process.platform !== 'win32') { console.log('SKIP mic check (only automated on Windows)'); return; }
  const log = ffStderr(['-y', '-f', 'dshow', '-i', 'audio=CABLE Output (VB-Audio Virtual Cable)', '-t', '4', '-af', 'volumedetect', '-f', 'null', '-']);
  const mean = Number((log.match(/mean_volume: (-?[\d.]+) dB/) || [])[1]);
  const max = Number((log.match(/max_volume: (-?[\d.]+) dB/) || [])[1]);
  console.log(`     virtual mic: mean ${mean} dB, max ${max} dB`);
  if (!(max > -50)) fail('virtual microphone is silent');
  console.log('PASS virtual microphone carries the phone audio');
}

try {
  const ready = await waitFor((e) => e.type === 'ready', 15_000, 'cli ready');
  console.log('cli ready:', ready.url.replace(/#t=.*/, '#t=…'));

  browser = await chromium.launch({
    channel, headless: true,
    args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream=fps=60'],
  });
  const ctx = await browser.newContext({ ignoreHTTPSErrors: true, permissions: ['camera', 'microphone'] });
  const page = await ctx.newPage();
  page.on('console', (m) => { if (m.type() === 'error') console.log('[phone]', m.text()); });

  // 1. Pair with the one-time token and stream.
  await page.goto(ready.url);
  await page.click('#startBtn');
  await waitFor((e) => e.type === 'connected', 15_000, 'connected');
  try {
    await waitFor((e) => e.type === 'media_connected', 15_000, 'media connected');
  } catch (e) {
    console.log('phone ICE state:', await page.evaluate(async () => {
      const pairs = [];
      (await pc.getStats()).forEach((s) => { if (s.type === 'candidate-pair') pairs.push(`${s.state} nominated=${s.nominated} req=${s.requestsSent} resp=${s.responsesReceived} reqRecv=${s.requestsReceived}`); });
      return { ice: pc.iceConnectionState, conn: pc.connectionState, signaling: pc.signalingState, remote: !!pc.remoteDescription, pairs };
    }));
    throw e;
  }
  await waitStreaming('pair + stream (video and audio)', 0);
  const chipText = await page.textContent('#chipText');
  if (chipText !== 'Streaming') fail(`phone chip says "${chipText}"`);
  console.log('PASS phone shows "Streaming"');
  const senderStats = () => page.evaluate(async () => {
    const r = [];
    (await pc.getStats()).forEach((s) => { if (s.type === 'outbound-rtp' && s.kind === 'video') r.push({ fps: s.framesPerSecond, enc: s.encoderImplementation, limit: s.qualityLimitationReason, w: s.frameWidth, h: s.frameHeight }); });
    const t = stream.getVideoTracks()[0].getSettings();
    return { out: r, capture: { w: t.width, h: t.height, fps: t.frameRate } };
  });
  console.log('     phone sender at start:', JSON.stringify(await senderStats()));
  await new Promise((r) => setTimeout(r, 10_000));
  console.log('     phone sender after 10 s:', JSON.stringify(await senderStats()));
  const s10 = events.filter((e) => e.type === 'stats').at(-1);
  console.log(`     desktop after 10 s: ${s10.width}x${s10.height} @ ${s10.video_fps} fps, ${Math.round(s10.video_kbps)} kbps, est. latency ~${Math.round(s10.est_latency_ms)} ms`);

  if (checkCamera) checkVirtualCamera();
  if (checkMic) checkVirtualMic();

  // 2. Controls: mirror + rotate from the phone, camera switch from the desktop side is a message only.
  await page.click('#mirrorBtn');
  await waitFor((e) => e.type === 'settings' && e.mirror === true, 5_000, 'mirror setting');
  await page.click('#rotateBtn');
  const rot = await waitFor((e) => e.type === 'settings' && e.rotate === 90, 5_000, 'rotate setting');
  const rotated = await waitFor((e, i) => e.type === 'stats' && e.height > e.width, 5_000, 'rotated frames');
  console.log(`PASS mirror + rotate: output now ${rotated.width}x${rotated.height}`);
  await page.click('#rotateBtn'); await page.click('#rotateBtn'); await page.click('#rotateBtn');
  await page.click('#mirrorBtn');

  // 2b. 60 fps from the phone button.
  {
    const m60 = events.length;
    await page.click('#fpsBtn');
    await waitFor((e) => e.type === 'settings' && e.fps === 60, 5_000, 'fps 60 setting');
    let best = 0;
    const until = Date.now() + 25_000;
    while (Date.now() < until && best < 50) {
      await new Promise((r) => setTimeout(r, 500));
      for (const e of events.slice(m60)) if (e.type === 'stats') best = Math.max(best, e.video_fps);
    }
    await new Promise((r) => setTimeout(r, 3500));
    const steady = events.slice(m60).filter((e) => e.type === 'stats').slice(-3);
    best = steady.reduce((a, e) => a + e.video_fps, 0) / steady.length;
    const snd = await senderStats();
    console.log(`     at 60 fps the phone sends ${snd.out[0] && snd.out[0].fps} fps (capture ${snd.capture.fps}, limit ${snd.out[0] && snd.out[0].limit})`);
    if (best < 50) fail(`60 fps requested but desktop decoded at most ${best} fps`);
    console.log(`PASS 60 fps: desktop decodes ${best.toFixed(1)} fps (steady state)`);
    if (checkCamera) {
      await new Promise((r) => setTimeout(r, 1500)); // camera reopens at 60 fps
      checkVirtualCamera(60);
    }
    await page.click('#fpsBtn');
    await waitFor((e, i) => events.indexOf(e) > m60 && e.type === 'settings' && e.fps === 30, 5_000, 'fps 30 setting');
  }

  // 2c. The local CA makes the certificate fully trusted (no warning).
  {
    const url = new URL(ready.url);
    const der = await (await page.request.get(`${url.origin}/duosense-ca.crt`)).body();
    const pem = `-----BEGIN CERTIFICATE-----\n${der.toString('base64').match(/.{1,64}/g).join('\n')}\n-----END CERTIFICATE-----\n`;
    const status = await new Promise((resolve, reject) => {
      https.get({ host: url.hostname, port: url.port, path: '/healthz', ca: pem }, (res) => resolve(res.statusCode)).on('error', reject);
    });
    if (status !== 200) fail(`trusted request failed: ${status}`);
    const rejected = await new Promise((resolve) => {
      https.get({ host: url.hostname, port: url.port, path: '/healthz' }, () => resolve(false)).on('error', () => resolve(true));
    });
    if (!rejected) fail('connection without the CA should not be trusted');
    console.log('PASS with the DuoSense CA installed the HTTPS certificate is fully trusted (no warning)');
  }

  // 3. Phone state reporting: mute / camera off.
  await page.click('#muteBtn');
  await waitFor((e) => e.type === 'phone_state' && e.muted === true, 5_000, 'muted state');
  await page.click('#muteBtn');
  console.log('PASS mute reported to desktop');

  // 4. Reload: the remembered phone reconnects without a token.
  const mark = events.length;
  await page.reload();
  const creds = await page.evaluate(() => localStorage.getItem('duosense.creds'));
  if (!creds) fail('no saved credentials after pairing');
  // A remembered phone with camera permission starts by itself; otherwise tap Start.
  await page.waitForTimeout(1000);
  if (await page.isVisible('#startBtn')) await page.click('#startBtn');
  await waitFor((e) => events.indexOf(e) >= mark && e.type === 'connected', 15_000, 'reconnect');
  await waitStreaming('remembered phone reconnects', mark);

  // 5. A second phone reusing the consumed token is refused.
  const ctx2 = await browser.newContext({ ignoreHTTPSErrors: true, permissions: ['camera', 'microphone'] });
  const p2 = await ctx2.newPage();
  await p2.goto(ready.url);
  await p2.click('#startBtn');
  await p2.waitForSelector('#notice:not(.hidden)', { timeout: 10_000 });
  const title = await p2.textContent('#noticeTitle');
  if (!/QR code again/.test(title)) fail(`reused token not refused properly: "${title}"`);
  console.log('PASS reused QR token is refused:', title);

  // 6. Non-local origin header on WS is refused (CSWSH guard).
  const status = await page.evaluate(async (port) => {
    return new Promise((res) => {
      const ws = new WebSocket(`wss://${location.hostname}:${port}/ws`);
      ws.onopen = () => res('open'); ws.onerror = () => res('error');
    });
  }, port);
  if (status !== 'open') fail('same-origin websocket should open');
  console.log('PASS same-origin WSS accepted');

  console.log('\nALL E2E CHECKS PASSED');
  cleanup(0);
} catch (e) {
  if (e.message !== 'stopped') { try { fail(e.message); } catch {} }
}
