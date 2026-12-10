#!/usr/bin/env node
// Web-host smoke test: start the product host against the vendored client and
// fetch the shell. The sidecar/profile is optional here so the test can run in
// a clean CI home; plugin coverage lives in the Playwright suite.

import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const BIN = process.env.DSH_WEB_HOST_BIN ?? join(REPO_ROOT, 'target/debug/dsh-web-host')
const DIST = join(REPO_ROOT, 'vendor/dsh-frontend/dist')
const failures = []
const check = (name, condition, detail) => {
  if (!condition) {
    failures.push(name)
    process.stderr.write(`FAIL ${name}: ${JSON.stringify(detail)}\n`)
  }
}

if (!existsSync(BIN) || !existsSync(join(DIST, 'index.html'))) {
  process.stdout.write('cli web UAT: skipped (build dsh-web-host and vendor/dsh-frontend first)\n')
  process.exit(0)
}

const root = mkdtempSync(join(tmpdir(), 'dsh-cli-web-'))
const child = spawn(BIN, [
  '--home', root,
  '--sessions-dir', join(root, 'sessions'),
  '--static-dir', DIST,
  '--port', '0',
  '--anonymous',
], { stdio: ['ignore', 'pipe', 'pipe'] })
let buffer = ''
let stderr = ''
child.stderr.on('data', (chunk) => { stderr += chunk.toString() })
const frame = await new Promise((resolvePromise, reject) => {
  const timer = setTimeout(() => reject(new Error(`web host did not report a URL: ${stderr}`)), 30_000)
  child.stdout.on('data', (chunk) => {
    buffer += chunk.toString()
    const newline = buffer.indexOf('\n')
    if (newline === -1) return
    clearTimeout(timer)
    try {
      resolvePromise(JSON.parse(buffer.slice(0, newline)))
    } catch (error) {
      reject(error)
    }
  })
})
try {
  check('web host prints a URL', typeof frame.url === 'string' && frame.url.startsWith('http://'), frame)
  check('web host prints an entry URL', typeof frame.entryUrl === 'string', frame)
  const response = await fetch(frame.entryUrl, { redirect: 'follow' })
  check('web host serves the shell', response.status === 200, response.status)
  const text = await response.text()
  check('shell contains the product title', /DeepSeek|Harness/i.test(text), text.slice(0, 200))
} finally {
  child.kill('SIGTERM')
  await new Promise((resolvePromise) => {
    const timer = setTimeout(resolvePromise, 5_000)
    child.once('exit', () => { clearTimeout(timer); resolvePromise() })
  })
  if (child.exitCode === null) child.kill('SIGKILL')
  rmSync(root, { recursive: true, force: true })
}

if (failures.length > 0) process.exit(1)
process.stdout.write(`${JSON.stringify({ suite: 'cli-web', failures: 0 })}\n`)
