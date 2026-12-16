#!/usr/bin/env node
// ACP route test: initialize a temp acp profile, link the oracle installation
// for its packages, boot `dsh acp`, and complete the initialize handshake.

import { spawn, spawnSync } from 'node:child_process'
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const ORACLE = process.env.DSH_ORACLE_MODULES ?? join(REPO_ROOT, 'tools/oracle/node_modules')
if (!existsSync(CLI) || !existsSync(join(ORACLE, '@deepseek-ai/dsh/lib/bin.js'))) {
  process.stdout.write('cli acp UAT: skipped (build dsh and provide the oracle modules)\n')
  process.exit(0)
}

const root = mkdtempSync(join(tmpdir(), 'dsh-cli-acp-'))
const home = join(root, 'home')
mkdirSync(home, { recursive: true })
const pnpm = join(root, 'fake-pnpm')
writeFileSync(pnpm, '#!/bin/sh\nexit 0\n')
chmodSync(pnpm, 0o755)
const init = spawnSync(CLI, ['plugin', '--profile', 'acp', 'add', 'x'], {
  env: { ...process.env, DSH_HOME: home, DSH_PNPM: pnpm },
  encoding: 'utf8',
})
if (init.status !== 0) {
  process.stderr.write(`acp profile init failed: ${init.stderr}\n`)
  rmSync(root, { recursive: true, force: true })
  process.exit(1)
}
symlinkSync(ORACLE, join(home, 'profiles/acp/node_modules'))

const child = spawn(CLI, ['acp'], {
  env: { ...process.env, DSH_HOME: home },
  stdio: ['pipe', 'pipe', 'pipe'],
})
let stderr = ''
let stdoutBuffer = ''
child.stderr.on('data', (chunk) => { stderr += chunk.toString() })
child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: 1, clientCapabilities: {} } })}\n`)
const response = await new Promise((resolvePromise, reject) => {
  const timer = setTimeout(() => reject(new Error(`ACP initialize timed out: ${stderr}`)), 30_000)
  child.stdout.on('data', (chunk) => {
    stdoutBuffer += chunk.toString()
    for (;;) {
      const newline = stdoutBuffer.indexOf('\n')
      if (newline < 0) break
      const line = stdoutBuffer.slice(0, newline).trim()
      stdoutBuffer = stdoutBuffer.slice(newline + 1)
      if (line === '' || !line.includes('"id":1')) continue
      clearTimeout(timer)
      resolvePromise(JSON.parse(line))
      return
    }
  })
}).catch((error) => {
  process.stderr.write(`FAIL acp initialize: ${error.message}\n`)
  return null
})
try {
  if (response === null || response.result?.agentInfo?.name !== 'deepseek-harness-acp') {
    process.stderr.write(`FAIL acp agent info: ${JSON.stringify(response)}\n`)
    process.exitCode = 1
  } else {
    process.stdout.write(`${JSON.stringify({ suite: 'cli-acp', protocolVersion: response.result.protocolVersion, failures: 0 })}\n`)
  }
} finally {
  child.kill('SIGTERM')
  await new Promise((resolvePromise) => {
    const timer = setTimeout(resolvePromise, 5_000)
    child.once('exit', () => { clearTimeout(timer); resolvePromise() })
  })
  if (child.exitCode === null) child.kill('SIGKILL')
  rmSync(root, { recursive: true, force: true })
}
