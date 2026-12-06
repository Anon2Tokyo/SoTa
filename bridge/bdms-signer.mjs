#!/usr/bin/env node
// On-demand bdms.node signer bridge for SoTa.
// Reads SignRequest JSON from stdin, outputs {"headers":{"X-Helios":"...","X-Medusa":"..."}} to stdout, and exits.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { execFileSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'

const require = createRequire(import.meta.url)
const __dirname = path.dirname(fileURLToPath(import.meta.url))

function findLatestVersionDir(root) {
  if (!root || !fs.existsSync(root)) return ''
  try {
    const entries = fs.readdirSync(root).filter((name) => /^\d+\.\d+\.\d+/.test(name))
    if (entries.length > 0) {
      entries.sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))
      return path.join(root, entries[entries.length - 1])
    }
  } catch {
    // ignore unreadable dir
  }
  return root
}

function findBdmsInRoot(root) {
  if (!root || !fs.existsSync(root)) return ''
  const dir = findLatestVersionDir(root)
  const candidates = [
    path.join(root, 'bdms.node'),
    path.join(dir, 'resources', 'app.asar.unpacked', 'bdms.node'),
    path.join(dir, 'resources', 'app.asar.unpacked', 'mssdk', 'bdms.node'),
  ]
  return candidates.find((c) => fs.existsSync(c)) || ''
}

function findFromWindowsRegistry() {
  if (process.platform !== 'win32') return ''
  const psScript = [
    "$paths = @('HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*')",
    "foreach ($p in $paths) {",
    "  Get-ItemProperty $p -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -match 'Soda Music|汽水音乐' } | ForEach-Object {",
    "    if ($_.InstallLocation) { Write-Output $_.InstallLocation }",
    "    if ($_.DisplayIcon) { Write-Output (Split-Path ($_.DisplayIcon -replace ',.*$','' -replace '\"','') -Parent) }",
    "  }",
    "}",
  ].join('; ')
  try {
    const out = execFileSync('powershell', ['-NoProfile', '-Command', psScript], {
      encoding: 'utf8',
      timeout: 3000,
      windowsHide: true,
    })
    for (const line of out.split(/\r?\n/)) {
      const cleaned = line.trim().replace(/^"|"$/g, '')
      if (!cleaned) continue
      const found = findBdmsInRoot(cleaned) || findBdmsInRoot(path.dirname(cleaned))
      if (found) return found
    }
  } catch {
    // ignore registry lookup errors
  }
  return ''
}

function resolveBdmsPath(explicitPath) {
  const envPath = (explicitPath || process.env.QISHUI_BDMS_PATH || '').trim()
  if (envPath && fs.existsSync(envPath)) return envPath

  const explicitDir = (process.env.QISHUI_CLIENT_DIR || '').trim()
  if (explicitDir) {
    const found = findBdmsInRoot(explicitDir)
    if (found) return found
  }

  // 1. Extracted minimal runtime/ folder (next to cwd or project root)
  const runtimeCandidates = [
    path.resolve(process.cwd(), 'runtime', 'bdms.node'),
    path.resolve(__dirname, '..', 'runtime', 'bdms.node'),
  ]
  for (const c of runtimeCandidates) {
    if (fs.existsSync(c)) return c
  }

  // 2. Common installation paths across drives
  const commonRoots = [
    'C:\\Program Files\\Soda Music',
    'D:\\Soda Music',
    'E:\\Soda Music',
    'F:\\Soda Music',
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Programs', 'Soda Music'),
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Programs', '汽水音乐'),
    path.join(os.homedir(), 'Applications'),
  ].filter(Boolean)

  for (const root of commonRoots) {
    const found = findBdmsInRoot(root)
    if (found) return found
  }

  // 3. Fallback: Windows Registry Uninstall entries
  return findFromWindowsRegistry()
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
    throw new Error(
      'Cannot locate bdms.node. Run scripts/setup-signer.cmd or set bdms_path in sota.json (or QISHUI_BDMS_PATH).'
    )
  }

  // Ensure sibling DLLs (metasecml.dll) are discoverable on Windows
  const bdmsDir = path.dirname(bdmsPath)
  const clientDir = path.resolve(bdmsDir, '..', '..')
  const extraPaths = [bdmsDir, clientDir].filter((p) => fs.existsSync(p))
  if (extraPaths.length > 0) {
    process.env.PATH = `${extraPaths.join(path.delimiter)}${path.delimiter}${process.env.PATH || ''}`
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
