#!/usr/bin/env node
// Real-pnpm CLI plugin test: initialize a profile, install several local
// packages through `dsh plugin`, then boot the Cordis sidecar and assert the
// fixture profile still mounts.
//
//   cargo build -p dsh-cli
//   pnpm -C sidecar/plugin-host build
//   node tests/cli/plugins.mjs
//
// Set DSH_TEST_NODE to a Node 24+ executable and DSH_PNPM to a pnpm
// executable when they are not on PATH. Missing prerequisites skip the suite.

import { spawn, spawnSync } from 'node:child_process'
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI_BIN = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const SIDECAR = join(REPO_ROOT, 'sidecar/plugin-host/dist/index.js')
const FIXTURE = join(REPO_ROOT, 'sidecar/plugin-host/tests/fixtures/profile')

const node = process.env.DSH_TEST_NODE ?? process.env.DSH_DESKTOP_NODE ?? process.execPath
const pnpm = process.env.DSH_PNPM ?? 'pnpm'

function nodeMajor(candidate) {
  const result = spawnSync(candidate, ['--version'], { encoding: 'utf8' })
  if (result.status !== 0) return 0
  const match = /^v(\d+)/.exec((result.stdout ?? '').trim())
  return match === null ? 0 : Number(match[1])
}

function available(command) {
  return spawnSync(command, ['--version'], { stdio: 'ignore' }).status === 0
}

if (!existsSync(CLI_BIN) || !existsSync(SIDECAR) || !existsSync(FIXTURE)) {
  process.stderr.write('cli plugin UAT: build the CLI and sidecar first\n')
  process.exit(1)
}
if (nodeMajor(node) < 24 || !available(pnpm)) {
  process.stdout.write('cli plugin UAT: skipped (needs Node 24 and pnpm)\n')
  process.exit(0)
}

const root = mkdtempSync(join(tmpdir(), 'dsh-cli-plugins-'))
const home = join(root, 'home')
const profile = join(home, 'profiles/fixture')
const failures = []
const check = (name, condition, detail) => {
  if (!condition) {
    failures.push(name)
    process.stderr.write(`FAIL ${name}: ${JSON.stringify(detail)}\n`)
  }
}

function localPackage(index) {
  const dir = join(root, `pkg-${String(index)}`)
  mkdirSync(dir, { recursive: true })
  writeFileSync(join(dir, 'package.json'), `${JSON.stringify({
    name: `dsh-cli-fixture-${String(index)}`,
    version: '1.0.0',
    private: true,
    type: 'module',
    main: 'index.js',
  }, null, 2)}\n`)
  writeFileSync(join(dir, 'index.js'), 'export function apply() {}\n')
  return dir
}

async function bootSidecar() {
  const child = spawn(node, [SIDECAR, '--home', home], {
    env: { ...process.env, DSH_HOME: home, DSH_NODE: node },
    stdio: ['pipe', 'pipe', 'pipe'],
  })
  const stderr = []
  child.stderr.on('data', (chunk) => stderr.push(chunk.toString()))
  let buffer = ''
  let nextId = 1
  const pending = new Map()
  child.stdout.on('data', (chunk) => {
    buffer += chunk.toString()
    let newline = buffer.indexOf('\n')
    while (newline !== -1) {
      const line = buffer.slice(0, newline).trim()
      buffer = buffer.slice(newline + 1)
      if (line !== '') {
        const message = JSON.parse(line)
        const waiter = pending.get(message.id)
        if (waiter !== undefined) {
          pending.delete(message.id)
          waiter(message)
        }
      }
      newline = buffer.indexOf('\n')
    }
  })
  const request = (method, params) => new Promise((resolvePromise, reject) => {
    const id = nextId++
    pending.set(id, (message) => {
      if (message.error !== undefined) reject(new Error(message.error.message))
      else resolvePromise(message.result)
    })
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`)
  })
  try {
    const initialized = await request('initialize', { protocolVersion: 2, profile: { name: 'fixture' } })
    await request('shutdown', null)
    const exited = await new Promise((resolvePromise) => {
      const timer = setTimeout(() => resolvePromise(false), 15_000)
      child.once('exit', () => {
        clearTimeout(timer)
        resolvePromise(true)
      })
    })
    return { initialized, exited, stderr: stderr.join('') }
  } finally {
    if (child.exitCode === null) child.kill('SIGKILL')
  }
}

try {
  cpSync(FIXTURE, profile, { recursive: true })
  writeFileSync(join(profile, 'pnpm-workspace.yaml'), 'packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: true\n')
  const specs = Array.from({ length: 6 }, (_, index) => `link:${localPackage(index + 1)}`)
  const install = spawnSync(CLI_BIN, ['plugin', '--profile', 'fixture', 'add', ...specs], {
    cwd: REPO_ROOT,
    env: { ...process.env, DSH_HOME: home, DSH_PNPM: pnpm },
    encoding: 'utf8',
    timeout: 120_000,
  })
  check('dsh plugin exits 0', install.status === 0, install)
  const manifest = JSON.parse(readFileSync(join(profile, 'package.json'), 'utf8'))
  for (let index = 1; index <= 6; index += 1) {
    check(
      `local plugin ${String(index)} is recorded`,
      typeof manifest.dependencies?.[`dsh-cli-fixture-${String(index)}`] === 'string',
      manifest,
    )
  }
  check('existing profile bundles are preserved', manifest.dsh?.profile?.bundles?.[0] === 'fixture-bundle', manifest)

  const booted = await bootSidecar()
  check('sidecar boots the installed profile', Array.isArray(booted.initialized?.tools) && booted.initialized.tools.length > 0, booted)
  check('sidecar exits after shutdown', booted.exited === true, booted.stderr)
} finally {
  rmSync(root, { recursive: true, force: true })
}

if (failures.length > 0) {
  process.stderr.write(`cli plugin UAT: ${String(failures.length)} failure(s)\n`)
  process.exit(1)
}
process.stdout.write(`${JSON.stringify({ suite: 'cli-plugins', installed: 6, failures: 0 })}\n`)
