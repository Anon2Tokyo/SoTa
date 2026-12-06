#!/usr/bin/env node
// Temporary local host page for ByteDance 2046 human verification (ucWebSecondVerify).
// Reads JSON config from stdin, serves the official UMD verification widget on 127.0.0.1:<port>,
// opens the user's default browser so the user can complete verification manually,
// proxies verification API calls to https://api.qishui.com, prints {"ok":true,"cookie":"..."} to stdout, and exits.

import http from 'node:http'
import https from 'node:https'
import { spawn } from 'node:child_process'

const UPSTREAM = 'https://api.qishui.com'
const PASSPORT_UA = 'LunaPC/3.0.0(290101097)'

async function readStdin() {
  const chunks = []
  for await (const c of process.stdin) chunks.push(c)
  return Buffer.concat(chunks).toString('utf8').replace(/^\uFEFF/, '')
}

function mergeCookies(a, b) {
  const map = new Map()
  for (const src of [a, b]) {
    for (const part of String(src || '').split(';')) {
      const idx = part.indexOf('=')
      if (idx > 0) {
        const k = part.slice(0, idx).trim()
        const v = part.slice(idx + 1).trim()
        if (k) map.set(k, v)
      }
    }
  }
  return [...map.entries()].map(([k, v]) => `${k}=${v}`).join('; ')
}

function extractSetCookies(headers) {
  const raw = headers['set-cookie']
  if (!raw) return ''
  const arr = Array.isArray(raw) ? raw : [raw]
  return arr.map((s) => String(s).split(';')[0].trim()).filter(Boolean).join('; ')
}

function openBrowser(url) {
  if (process.platform === 'win32') {
    spawn('cmd', ['/C', 'start', '', url], { detached: true, stdio: 'ignore' }).unref()
  } else if (process.platform === 'darwin') {
    spawn('open', [url], { detached: true, stdio: 'ignore' }).unref()
  } else {
    spawn('xdg-open', [url], { detached: true, stdio: 'ignore' }).unref()
  }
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
    .card { text-align: center; padding: 28px 36px; border-radius: 14px; background: #1c1f29; box-shadow: 0 12px 36px rgba(0,0,0,.45); max-width: 520px; }
    h2 { margin: 0 0 10px; font-size: 18px; color: #5ce1e6; }
    #status { font-size: 14px; color: #cbd5e1; line-height: 1.6; }
  </style>
</head>
<body>
  <div class="card">
    <h2>SodaTUI · 汽水音乐安全验证</h2>
    <div id="status">正在加载字节官方验证组件，请稍候...</div>
  </div>
  <div id="uc-second-verify"></div>
  <script crossorigin src="https://unpkg.com/react@18.2.0/umd/react.production.min.js"></script>
  <script crossorigin src="https://unpkg.com/react-dom@18.2.0/umd/react-dom.production.min.js"></script>
  <script>
    (async () => {
      const cfg = ${safePayload};
      const statusEl = document.getElementById('status');
      const setStatus = (t) => { statusEl.textContent = t; };

      async function reportDone(ok, reason) {
        try {
          await fetch('/__done', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ ok: !!ok, reason: reason || '' }),
          });
        } catch {}
        setStatus(ok ? '验证通过！正在回传给 SodaTUI，可以关闭此页面了。' : ('验证未完成：' + (reason || '已取消')));
      }

      if (!window.React || !window.ReactDOM) {
        setStatus('React 运行时加载失败（请检查网络连接）。');
        return reportDone(false, 'react_load_failed');
      }

      window.ucSecondVerifyReact = window.React;
      window.ucSecondVerifyReactDom = window.ReactDOM;
      window.$$account_verify_portrait_id = cfg.portrait_id;

      const decision = cfg.decision || {};
      const scriptUrl = decision.verify_url || decision.url || decision.desc_url || '';
      if (!scriptUrl) {
        setStatus('未收到官方验证脚本地址。');
        return reportDone(false, 'missing_verify_url');
      }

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
          s.onerror = () => reject(new Error('验证脚本加载失败'));
          document.head.appendChild(s);
        });
      } catch (e) {
        setStatus(String(e.message || e));
        return reportDone(false, 'script_load_failed');
      }

      if (typeof window.ucWebSecondVerify !== 'function') {
        setStatus('官方验证组件未导出 ucWebSecondVerify。');
        return reportDone(false, 'missing_ucWebSecondVerify');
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
            host: location.origin,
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
            reportDone(result && result.status === true, result && result.status === true ? 'ok' : 'cancelled');
          },
        });
      } catch (e) {
        setStatus('组件渲染异常：' + String(e && e.message ? e.message : e));
        reportDone(false, 'render_error');
      }
    })();
  </script>
</body>
</html>`
}

const rawInput = await readStdin()
const cfg = JSON.parse(rawInput || '{}')
let sessionCookie = cfg.cookie_header || ''
let finished = false

function done(result) {
  if (finished) return
  finished = true
  process.stdout.write(JSON.stringify({ ...result, cookie: sessionCookie }))
  setTimeout(() => process.exit(0), 200)
}

// Timeout after 3 minutes so process never leaks
const timeout = setTimeout(() => done({ ok: false, reason: 'timeout' }), 180_000)

const server = http.createServer((req, res) => {
  if (req.url === '/' || req.url.startsWith('/?')) {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(buildHtml(cfg))
    return
  }

  if (req.url === '/__done' && req.method === 'POST') {
    const chunks = []
    req.on('data', (c) => chunks.push(c))
    req.on('end', () => {
      let body = {}
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')) } catch {}
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end('{"received":true}')
      clearTimeout(timeout)
      server.close()
      done({ ok: !!body.ok, reason: body.reason || '' })
    })
    return
  }

  // Proxy verification API requests to https://api.qishui.com
  const targetUrl = new URL(req.url, UPSTREAM)
  const reqChunks = []
  req.on('data', (c) => reqChunks.push(c))
  req.on('end', () => {
    const bodyBuf = Buffer.concat(reqChunks)
    const outHeaders = {
      'user-agent': PASSPORT_UA,
      'accept': req.headers['accept'] || 'application/json, text/plain, */*',
      'origin': UPSTREAM,
      'referer': `${UPSTREAM}/`,
      'x-tt-passport-verify-portrait': cfg.portrait_id || '',
    }
    if (req.headers['content-type']) outHeaders['content-type'] = req.headers['content-type']
    if (bodyBuf.length > 0) outHeaders['content-length'] = String(bodyBuf.length)
    const combinedCookie = mergeCookies(sessionCookie, req.headers['cookie'] || '')
    if (combinedCookie) outHeaders['cookie'] = combinedCookie

    const upReq = https.request(
      targetUrl,
      { method: req.method, headers: outHeaders },
      (upRes) => {
        const setC = extractSetCookies(upRes.headers)
        if (setC) sessionCookie = mergeCookies(sessionCookie, setC)
        const respHeaders = { ...upRes.headers }
        delete respHeaders['content-security-policy']
        delete respHeaders['x-frame-options']
        res.writeHead(upRes.statusCode || 200, respHeaders)
        upRes.pipe(res)
      }
    )
    upReq.on('error', (err) => {
      res.writeHead(502, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ error: String(err.message || err) }))
    })
    if (bodyBuf.length > 0) upReq.write(bodyBuf)
    upReq.end()
  })
})

server.listen(0, '127.0.0.1', () => {
  const addr = server.address()
  const localUrl = `http://127.0.0.1:${addr.port}/`
  openBrowser(localUrl)
})
