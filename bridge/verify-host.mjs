#!/usr/bin/env node
// Chrome/Edge CDP same-origin host for ByteDance 2046 human verification (ucWebSecondVerify).
// Uses Node 24 built-in WebSocket + fetch (zero npm dependencies).
// Launches a temporary isolated Edge/Chrome window, intercepts https://api.qishui.com/__soda_verify__
// via CDP Fetch.enable so location.origin is genuinely https://api.qishui.com,
// lets the user complete official verification manually, harvests cookies via CDP Network.getCookies,
// closes the temp browser, prints {"ok":true,"cookie":"..."} to stdout, and exits.

import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const ORIGIN = 'https://api.qishui.com'
const VIRTUAL_URL = `${ORIGIN}/__soda_verify__`
const REACT_URL = `${ORIGIN}/__soda_react__.js`
const REACT_DOM_URL = `${ORIGIN}/__soda_react_dom__.js`
const PASSPORT_UA = 'LunaPC/3.0.0(290101097)'

async function readStdin() {
  const chunks = []
  for await (const c of process.stdin) chunks.push(c)
  return Buffer.concat(chunks).toString('utf8').replace(/^\uFEFF/, '')
}

function findBrowser() {
  const candidates = [
    process.env.SODA_BROWSER_PATH,
    'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
    'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
    'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
    'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Google\\Chrome\\Application\\chrome.exe'),
  ].filter(Boolean)
  return candidates.find((p) => fs.existsSync(p)) || ''
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer()
    srv.unref()
    srv.on('error', reject)
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address()
      srv.close(() => resolve(port))
    })
  })
}

async function waitForPageTarget(port, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/json/list`)
      if (res.ok) {
        const list = await res.json()
        const page = list.find((t) => t.type === 'page' && t.webSocketDebuggerUrl)
        if (page) return page.webSocketDebuggerUrl
      }
    } catch {}
    await new Promise((r) => setTimeout(r, 150))
  }
  throw new Error('等待浏览器 CDP 调试端口超时')
}

function parseCookiePairs(cookieHeader) {
  const out = []
  for (const part of String(cookieHeader || '').split(';')) {
    const idx = part.indexOf('=')
    if (idx > 0) {
      const name = part.slice(0, idx).trim()
      const value = part.slice(idx + 1).trim()
      if (name) out.push({ name, value })
    }
  }
  return out
}

function buildHtml(cfg) {
  const safePayload = JSON.stringify({
    decision: cfg.decision || {},
    device_id: cfg.device_id || '',
    install_id: cfg.install_id || '',
    portrait_id: cfg.portrait_id || '',
  }).replace(/</g, '\\u003c')

  return `<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>汽水音乐安全验证 · SodaTUI</title>
  <style>
    body { margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", sans-serif; background: #12141a; color: #eef2f6; display: flex; align-items: center; justify-content: center; min-height: 100vh; }
    .card { text-align: center; padding: 24px 32px; border-radius: 14px; background: #1c1f29; box-shadow: 0 12px 36px rgba(0,0,0,.45); max-width: 420px; }
    h2 { margin: 0 0 10px; font-size: 18px; color: #5ce1e6; }
    #status { font-size: 14px; color: #cbd5e1; line-height: 1.6; }
  </style>
</head>
<body>
  <div class="card">
    <h2>SodaTUI · 汽水音乐安全验证</h2>
    <div id="status">正在加载字节官方验证组件...</div>
  </div>
  <div id="uc-second-verify"></div>
  <script src="${REACT_URL}"></script>
  <script src="${REACT_DOM_URL}"></script>
  <script>
    (async () => {
      const cfg = ${safePayload};
      const statusEl = document.getElementById('status');
      const setStatus = (t) => { statusEl.textContent = t; };
      let reported = false;
      function finish(ok, reason) {
        if (reported) return;
        reported = true;
        setStatus(ok ? '验证通过！正在回传给 SodaTUI...' : ('验证未完成：' + (reason || '已取消')));
        if (typeof window.__sodaVerifyDone === 'function') {
          window.__sodaVerifyDone(JSON.stringify({ ok: !!ok, reason: reason || '' }));
        }
      }

      if (!window.React || !window.ReactDOM) {
        return finish(false, 'react_load_failed');
      }

      window.ucSecondVerifyReact = window.React;
      window.ucSecondVerifyReactDom = window.ReactDOM;
      window.$$account_verify_portrait_id = cfg.portrait_id;

      const decision = cfg.decision || {};
      const scriptUrl = decision.verify_url || decision.url || decision.desc_url || '';
      if (!scriptUrl) return finish(false, 'missing_verify_url');

      let finalUrl = scriptUrl;
      try {
        const u = new URL(scriptUrl);
        u.searchParams.set('aid', '386088');
        if (decision.event_params && decision.event_params.verify_reason) {
          u.searchParams.set('verify_reason', decision.event_params.verify_reason);
        }
        if (decision.event_params && decision.event_params.verify_scene) {
          u.searchParams.set('verify_scene', decision.event_params.verify_scene);
        }
        finalUrl = u.href;
      } catch {}

      try {
        await new Promise((resolve, reject) => {
          const s = document.createElement('script');
          s.charset = 'utf-8';
          s.crossOrigin = 'anonymous';
          s.src = finalUrl;
          s.onload = resolve;
          s.onerror = () => reject(new Error('script_load_failed'));
          document.head.appendChild(s);
        });
      } catch (e) {
        return finish(false, String(e.message || e));
      }

      if (typeof window.ucWebSecondVerify !== 'function') {
        return finish(false, 'missing_ucWebSecondVerify');
      }

      setStatus('请在弹出的官方验证框中手动完成验证...');
      try {
        window.ucWebSecondVerify({
          ...decision,
          aid: 386088,
          did: cfg.device_id,
          iid: cfg.install_id,
          generalParams: {
            device_id: cfg.device_id,
            install_id: cfg.install_id,
            did: cfg.device_id,
            iid: cfg.install_id,
            device_platform: 'PC',
            version_code: '3.5.2',
          },
          newSecondVerifyWebOptions: {
            host: '${ORIGIN}',
            verifyAppName: '汽水音乐',
          },
          verify_portrait_id: cfg.portrait_id,
          monitorTime: {
            startTime: Date.now(),
            scriptLoadStartTime: 0,
            scriptLoadEndTime: Date.now(),
            renderStartTime: Date.now(),
          },
          fun: 'verify',
          uc_account_verify_version: '1.0.29',
          verifyFinishCallback: (result) => {
            const ok = !!(result && result.status === true);
            finish(ok, ok ? 'ok' : (result && result.message) || 'cancelled');
          },
        });
      } catch (e) {
        finish(false, 'render_error:' + String(e && e.message ? e.message : e));
      }
    })();
  </script>
</body>
</html>`
}

async function main() {
  const rawInput = await readStdin()
  const cfg = JSON.parse(rawInput || '{}')

  const browserPath = findBrowser()
  if (!browserPath) {
    throw new Error('未找到 Edge 或 Chrome 浏览器，请设置 SODA_BROWSER_PATH')
  }

  const port = await getFreePort()
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'soda-tui-cdp-'))

  const browser = spawn(
    browserPath,
    [
      `--remote-debugging-port=${port}`,
      `--user-data-dir=${userDataDir}`,
      '--app=about:blank',
      '--window-size=480,620',
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
    ],
    { stdio: 'ignore' }
  )

  let finished = false
  let ws = null

  function cleanupAndExit(result) {
    if (finished) return
    finished = true
    try { if (ws) ws.close() } catch {}
    try { browser.kill() } catch {}
    setTimeout(() => {
      try { fs.rmSync(userDataDir, { recursive: true, force: true }) } catch {}
      process.stdout.write(JSON.stringify(result))
      process.exit(0)
    }, 300)
  }

  browser.on('exit', () => {
    cleanupAndExit({ ok: false, cookie: cfg.cookie_header || '', reason: 'window_closed' })
  })

  const timeout = setTimeout(() => {
    cleanupAndExit({ ok: false, cookie: cfg.cookie_header || '', reason: 'timeout' })
  }, 180_000)

  const wsUrl = await waitForPageTarget(port)
  ws = new WebSocket(wsUrl)

  let nextId = 1
  const pending = new Map()

  function sendCdp(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = nextId++
      pending.set(id, { resolve, reject })
      ws.send(JSON.stringify({ id, method, params }))
    })
  }

  const htmlBase64 = Buffer.from(buildHtml(cfg), 'utf8').toString('base64')
  const reactBase64 = fs.readFileSync(path.join(__dirname, 'vendor', 'react.production.min.js')).toString('base64')
  const reactDomBase64 = fs.readFileSync(path.join(__dirname, 'vendor', 'react-dom.production.min.js')).toString('base64')

  ws.addEventListener('message', async (ev) => {
    const msg = JSON.parse(String(ev.data))
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id)
      pending.delete(msg.id)
      if (msg.error) reject(new Error(msg.error.message || 'CDP error'))
      else resolve(msg.result)
      return
    }

    if (msg.method === 'Fetch.requestPaused') {
      const { requestId, request } = msg.params
      if (request.url === VIRTUAL_URL || request.url.startsWith(`${VIRTUAL_URL}?`)) {
        await sendCdp('Fetch.fulfillRequest', {
          requestId,
          responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'text/html; charset=utf-8' }],
          body: htmlBase64,
        }).catch(() => {})
      } else if (request.url === REACT_URL) {
        await sendCdp('Fetch.fulfillRequest', {
          requestId,
          responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'application/javascript; charset=utf-8' }],
          body: reactBase64,
        }).catch(() => {})
      } else if (request.url === REACT_DOM_URL) {
        await sendCdp('Fetch.fulfillRequest', {
          requestId,
          responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'application/javascript; charset=utf-8' }],
          body: reactDomBase64,
        }).catch(() => {})
      } else {
        await sendCdp('Fetch.continueRequest', { requestId }).catch(() => {})
      }
      return
    }

    if (msg.method === 'Runtime.bindingCalled' && msg.params.name === '__sodaVerifyDone') {
      clearTimeout(timeout)
      let payload = { ok: false, reason: '' }
      try { payload = JSON.parse(msg.params.payload || '{}') } catch {}
      let cookieStr = cfg.cookie_header || ''
      try {
        const res = await sendCdp('Network.getCookies', { urls: [ORIGIN] })
        if (res && Array.isArray(res.cookies) && res.cookies.length > 0) {
          cookieStr = res.cookies.map((c) => `${c.name}=${c.value}`).join('; ')
        }
      } catch {}
      cleanupAndExit({ ok: !!payload.ok, cookie: cookieStr, reason: payload.reason || '' })
    }
  })

  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true })
    ws.addEventListener('error', () => reject(new Error('CDP WebSocket 连接失败')), { once: true })
  })

  await sendCdp('Page.enable')
  await sendCdp('Network.enable')
  await sendCdp('Runtime.enable')
  await sendCdp('Network.setUserAgentOverride', { userAgent: PASSPORT_UA })
  await sendCdp('Runtime.addBinding', { name: '__sodaVerifyDone' })

  for (const { name, value } of parseCookiePairs(cfg.cookie_header)) {
    await sendCdp('Network.setCookie', { name, value, url: ORIGIN }).catch(() => {})
  }

  await sendCdp('Fetch.enable', {
    patterns: [
      { urlPattern: `${VIRTUAL_URL}*`, requestStage: 'Request' },
      { urlPattern: REACT_URL, requestStage: 'Request' },
      { urlPattern: REACT_DOM_URL, requestStage: 'Request' },
    ],
  })

  await sendCdp('Page.navigate', { url: VIRTUAL_URL })
}

main().catch((err) => {
  process.stderr.write(String(err && err.message ? err.message : err))
  process.exit(1)
})
