#!/usr/bin/env node
// On-demand bdms.node signer bridge for soda-tui.
// Reads SignRequest JSON from stdin, outputs {"headers":{"X-Helios":"...","X-Medusa":"..."}} to stdout, and exits.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)

function findLatestVersionDir(root) {
  if (!root || !fs.existsSync(root)) return ''
  const entries = fs.readdirSync(root).filter((name) => /^\d+\.\d+\.\d+/.test(name))
  if (entries.length > 0) {
    entries.sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))
    return path.join(root, entries[entries.length - 1])
  }
  return root
}

function resolveClientDir() {
  const explicit = (process.env.QISHUI_CLIENT_DIR || '').trim()
  if (explicit && fs.existsSync(explicit)) return explicit

  const roots = [
    'D:\\Soda Music',
    'C:\\Program Files\\Soda Music',
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Programs', 'Soda Music'),
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Programs', '汽水音乐'),
    path.join(os.homedir(), 'Applications'),
  ].filter(Boolean)

  for (const root of roots) {
    const dir = findLatestVersionDir(root)
    if (dir && fs.existsSync(dir)) {
      const candidate = path.join(dir, 'resources', 'app.asar.unpacked', 'bdms.node')
      if (fs.existsSync(candidate)) return dir
    }
  }
  return ''
}

function resolveBdmsPath(explicitPath) {
  const envPath = (explicitPath || process.env.QISHUI_BDMS_PATH || '').trim()
  if (envPath && fs.existsSync(envPath)) return envPath

  const clientDir = resolveClientDir()
  if (!clientDir) return ''

  const candidates = [
    path.join(clientDir, 'resources', 'app.asar.unpacked', 'bdms.node'),
    path.join(clientDir, 'resources', 'app.asar.unpacked', 'mssdk', 'bdms.node'),
  ]
  return candidates.find((c) => fs.existsSync(c)) || ''
}

async function readStdin() {
  const chunks = []
  for await (const chunk of process.stdin) chunks.push(chunk)
  return Buffer.concat(chunks).toString('utf8')
}

try {
  const rawInput = (await readStdin()).replace(/^\uFEFF/, '')
  const req = JSON.parse(rawInput || '{}')
  if (!req.url) throw new Error('url is required')

  const bdmsPath = resolveBdmsPath(req.bdms_path)
  if (!bdmsPath) {
    throw new Error('Cannot locate bdms.node. Set bdms_path in soda-tui.json or QISHUI_BDMS_PATH.')
  }

  // Ensure sibling DLLs (e.g. metasecml.dll) in client root are discoverable on Windows
  const clientDir = path.resolve(path.dirname(bdmsPath), '..', '..')
  if (fs.existsSync(clientDir)) {
    process.env.PATH = `${clientDir}${path.delimiter}${process.env.PATH || ''}`
  }

  const bdms = require(bdmsPath)
  const deviceId = String(req.device_id || '').trim()
  if (!deviceId) throw new Error('device_id is required')

  bdms.init({ deviceId })

  const headerLines = Object.entries(req.headers || {})
    .filter(([k, v]) => k && v !== undefined && v !== null)
    .flatMap(([k, v]) => [`${k}\r\n${v}`])
    .join('\r\n')

  const rawSig = bdms.generateHttpSignatureHeaders(String(req.url), headerLines) || ''
  const fields = rawSig.split('\r\n').filter((s) => s.trim())
  const headers = {}
  for (let i = 0; i + 1 < fields.length; i += 2) {
    headers[fields[i]] = fields[i + 1]
  }

  if (!headers['X-Helios'] || !headers['X-Medusa']) {
    throw new Error(`Incomplete signature headers (${Object.keys(headers).length} keys)`)
  }

  process.stdout.write(JSON.stringify({ headers }))
} catch (err) {
  process.stderr.write(String(err && err.message ? err.message : err))
  process.exit(1)
}
