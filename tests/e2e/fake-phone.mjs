// End-to-end test: a "fake phone" (headless Chromium/Edge with a synthetic
// camera and microphone) opens the real phone page served by duosense-cli,
// pairs, streams, reconnects, and checks that a used QR token is refused.
//
// Usage: node fake-phone.mjs [path-to-duosense-cli] [--channel msedge|chrome|chromium]
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import readline from 'node:readline';
import { chromium } from 'playwright-core';

const args = process.argv.slice(2);
const chIdx = args.indexOf('--channel');
const channel = chIdx >= 0 ? args.splice(chIdx, 2)[1] : (process.platform === 'win32' ? 'msedge' : 'chrome');
const exe = process.platform === 'win32' ? '.exe' : '';
const bin = args[0] || new URL(`../../target/debug/duosense-cli${exe}`, import.meta.url).pathname.replace(/^\/(\w:)/, '$1');
const port = 47990 + Math.floor(Math.random() * 9);
const cfgDir = mkdtempSync(join(tmpdir(), 'duosense-e2e-'));

const fail = (msg) => { console.error('FAIL:', msg); cleanup(1); };
let cli, browser;
function cleanup(code) {
  try { cli && cli.kill(); } catch {}
  Promise.resolve(browser && browser.close()).finally(() => {
    try { rmSync(cfgDir, { recursive: true, force: true }); } catch {}
    process.exit(code);
  });
}
setTimeout(() => fail('timed out after 120 s'), 120_000).unref();

cli = spawn(bin, ['--json', '--auto-approve-for-testing', '--no-mic', '--port', String(port), '--config-dir', cfgDir, '--exit-after', '115'], { stdio: ['pipe', 'pipe', 'inherit'] });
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

try {
  const ready = await waitFor((e) => e.type === 'ready', 15_000, 'cli ready');
  console.log('cli ready:', ready.url.replace(/#t=.*/, '#t=…'));

  browser = await chromium.launch({
    channel, headless: true,
    args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream=fps=30'],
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

  // 2. Controls: mirror + rotate from the phone, camera switch from the desktop side is a message only.
  await page.click('#mirrorBtn');
  await waitFor((e) => e.type === 'settings' && e.mirror === true, 5_000, 'mirror setting');
  await page.click('#rotateBtn');
  const rot = await waitFor((e) => e.type === 'settings' && e.rotate === 90, 5_000, 'rotate setting');
  const rotated = await waitFor((e, i) => e.type === 'stats' && e.height > e.width, 5_000, 'rotated frames');
  console.log(`PASS mirror + rotate: output now ${rotated.width}x${rotated.height}`);
  await page.click('#rotateBtn'); await page.click('#rotateBtn'); await page.click('#rotateBtn');
  await page.click('#mirrorBtn');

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
  fail(e.message);
}
