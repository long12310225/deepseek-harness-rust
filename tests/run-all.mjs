#!/usr/bin/env node
// One-click release test gate.
//
// Runs the Rust workspace suite, the CLI UAT, the web host Playwright suite
// (including the install -> Session UAT), the real Tauri desktop webview suites,
// the sidecar tests, and the packaging checks. Every phase prints its command
// and result; the runner continues after a failure and exits 1 if anything
// failed.
//
//   npm test                    # full gate (skips only unavailable prerequisites)
//   node tests/run-all.mjs --quick
//   node tests/run-all.mjs --only rust,cli
//   node tests/run-all.mjs --strict  # a missing prerequisite fails the gate
//
// Environment:
//   DSH_DESKTOP_BRIDGE_HOME  Harness home with profiles/web installed. Defaults
//                            to $HOME/.dsh when that profile exists.
//   DSH_DESKTOP_NODE         Node >= 24 used by the desktop sidecar. Detected
//                            automatically from pnpm/home when possible.
//   DSH_FULL_NETWORK=1       include the npm-network desktop suite (official.mjs)
//   DSH_FULL_FRONTEND_BUILD=1 rebuild vendor/dsh-frontend before Playwright

import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, rmSync, readFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const argv = process.argv.slice(2)
const quick = argv.includes('--quick')
const strict = argv.includes('--strict')
const onlyIndex = argv.indexOf('--only')
const only = onlyIndex === -1
  ? undefined
  : new Set((argv[onlyIndex + 1] ?? '').split(',').map((group) => group.trim()).filter(Boolean))

const BASE_TMP = join(tmpdir(), `dsh-full-${String(process.pid)}`)
mkdirSync(BASE_TMP, { recursive: true })

const has = (command) => spawnSync('sh', ['-c', `command -v ${JSON.stringify(command)}`], { encoding: 'utf8' }).status === 0
const nodeVersion = (node) => {
  const result = spawnSync(node, ['--version'], { encoding: 'utf8' })
  if (result.status !== 0) return 0
  const match = /^v(\d+)/.exec(result.stdout.trim())
  return match === null ? 0 : Number(match[1])
}
const node24 = () => {
  if (process.env.DSH_DESKTOP_NODE !== undefined && nodeVersion(process.env.DSH_DESKTOP_NODE) >= 24) {
    return process.env.DSH_DESKTOP_NODE
  }
  for (const candidate of [
    process.execPath,
    join(homedir(), '.local/share/pnpm/bin/node'),
    '/usr/local/bin/node',
  ]) {
    if (nodeVersion(candidate) >= 24) return candidate
  }
  return undefined
}
const bridgeHome = () => {
  if (process.env.DSH_DESKTOP_BRIDGE_HOME !== undefined) return process.env.DSH_DESKTOP_BRIDGE_HOME
  const home = join(homedir(), '.dsh')
  return existsSync(join(home, 'profiles/web/package.json')) ? home : undefined
}
const bridge = bridgeHome()
const desktopNode = node24()
const desktopEnv = {
  ...(bridge === undefined ? {} : { DSH_DESKTOP_BRIDGE_HOME: bridge }),
  ...(desktopNode === undefined ? {} : { DSH_DESKTOP_NODE: desktopNode }),
}

/** The phases in dependency order. */
const phases = [
  { group: 'rust', name: 'rust-fmt', command: 'cargo', args: ['fmt', '--all', '--', '--check'], requires: [['cargo', 'cargo']] },
  { group: 'rust', name: 'rust-check', command: 'cargo', args: ['check', '--workspace'], requires: [['cargo', 'cargo']] },
  { group: 'rust', name: 'rust-clippy', command: 'cargo', args: ['clippy', '--workspace', '--all-targets', '--all-features', '--', '-D', 'warnings'], requires: [['cargo', 'cargo']], quick: false },
  {
    group: 'rust',
    name: 'rust-tests',
    command: has('cargo-nextest') ? 'cargo' : 'cargo',
    args: has('cargo-nextest')
      ? ['nextest', 'run', '--workspace', '--no-fail-fast']
      : ['test', '--workspace', '--no-fail-fast'],
    env: { RUST_TEST_THREADS: process.env.RUST_TEST_THREADS ?? '4' },
    requires: [['cargo', 'cargo']],
  },
  { group: 'rust', name: 'rust-deny', command: 'sh', args: ['-c', 'cargo deny check || cargo deny --offline check'], requires: [['cargo-deny', 'cargo-deny']], quick: false },
  { group: 'rust', name: 'rust-audit', command: 'sh', args: ['-c', 'cargo audit || cargo audit --no-fetch'], requires: [['cargo-audit', 'cargo-audit']], quick: false },

  { group: 'sidecar', name: 'sidecar-build', command: 'pnpm', args: ['-C', 'sidecar/plugin-host', 'build'], requires: [['pnpm', 'pnpm']] },
  { group: 'sidecar', name: 'sidecar-tests', command: 'pnpm', args: ['-C', 'sidecar/plugin-host', 'test'], requires: [['pnpm', 'pnpm']] },

  { group: 'cli', name: 'cli-build', command: 'cargo', args: ['build', '-p', 'dsh-cli', '--bin', 'dsh'], requires: [['cargo', 'cargo']] },
  { group: 'cli', name: 'cli-uat', command: process.execPath, args: ['tests/cli/uat.mjs'], requires: [['node', 'node']] },
  { group: 'cli', name: 'cli-plugins', command: process.execPath, args: ['tests/cli/plugins.mjs'], requires: [['node', 'node']] },
  { group: 'cli', name: 'cli-web', command: process.execPath, args: ['tests/cli/web.mjs'], requires: [['node', 'node']] },
  { group: 'cli', name: 'cli-acp', command: process.execPath, args: ['tests/cli/acp.mjs'], requires: [['node', 'node']] },
  { group: 'cli', name: 'cli-dsh-web-ui', command: process.execPath, args: ['tests/cli/dsh-web-ui.mjs'], requires: [['node', 'node']] },
  { group: 'cli', name: 'cli-cua-helper', command: 'xvfb-run', args: ['-a', 'node', 'tests/cua-linux.mjs'], requires: [['xvfb', 'xvfb-run'], ['node', 'node']] },

  { group: 'web', name: 'web-build-host', command: 'cargo', args: ['build', '-p', 'dsh-e2e-host'], requires: [['cargo', 'cargo']] },
  ...(process.env.DSH_FULL_FRONTEND_BUILD === '1'
    ? [{ group: 'web', name: 'web-build-frontend', command: 'pnpm', args: ['-C', 'vendor/dsh-frontend', 'build'], requires: [['pnpm', 'pnpm']] }]
    : []),
  {
    group: 'web',
    name: 'web-e2e',
    command: join(REPO_ROOT, 'tools/playwright/node_modules/.bin/playwright'),
    args: ['test', '--config', 'tests/e2e/playwright.config.ts'],
    requires: [['playwright', 'tools/playwright/node_modules/.bin/playwright']],
  },

  { group: 'desktop', name: 'desktop-build', command: 'cargo', args: ['build', '-p', 'dsh-desktop-app'], requires: [['cargo', 'cargo']] },
  { group: 'desktop', name: 'desktop-smoke', command: 'xvfb-run', args: ['-a', 'node', 'tests/desktop/smoke.mjs'], requires: [['xvfb', 'xvfb-run'], ['driver', 'tauri-driver'], ['webkit', 'WebKitWebDriver']] },
  { group: 'desktop', name: 'desktop-recovery', command: 'xvfb-run', args: ['-a', 'node', 'tests/desktop/recovery.mjs'], requires: [['xvfb', 'xvfb-run'], ['driver', 'tauri-driver'], ['webkit', 'WebKitWebDriver']] },
  ...['session', 'persistence', 'workspace', 'bridge', 'history', 'files', 'upload', 'settings', 'updates', 'permission', 'plugins', 'cua', 'terminal', 'market'].map((name) => ({
    group: 'desktop',
    name: `desktop-${name}`,
    command: 'xvfb-run',
    args: ['-a', 'node', `tests/desktop/${name}.mjs`],
    env: desktopEnv,
    requires: [
      ['xvfb', 'xvfb-run'],
      ['driver', 'tauri-driver'],
      ['webkit', 'WebKitWebDriver'],
      ['profile', bridge],
      ...(name === 'market' ? [['pnpm', 'pnpm'], ['e2e-host', join(REPO_ROOT, 'target/debug/dsh-e2e-host')]] : []),
    ],
  })),
  ...(process.env.DSH_FULL_NETWORK === '1'
    ? [{
        group: 'desktop',
        name: 'desktop-official',
        command: 'xvfb-run',
        args: ['-a', 'node', 'tests/desktop/official.mjs'],
        env: desktopEnv,
        requires: [['xvfb', 'xvfb-run'], ['driver', 'tauri-driver'], ['webkit', 'WebKitWebDriver'], ['profile', bridge]],
      }]
    : []),

  { group: 'packaging', name: 'packaging-configs', command: 'node', args: ['tests/packaging/validate.mjs'], requires: [['node', 'node']] },
  { group: 'packaging', name: 'packaging-scripts', command: 'bash', args: ['scripts/verify-release.sh'], requires: [['bash', 'bash']] },
  { group: 'packaging', name: 'packaging-npm', command: 'node', args: ['tests/npm/validate.mjs'], requires: [['node', 'node']] },
].filter((phase) => only === undefined || only.has(phase.group))

if (argv.includes('--list')) {
  for (const phase of phases) {
    process.stdout.write(`${phase.group}\t${phase.name}\t${phase.command} ${phase.args.join(' ')}\n`)
  }
  rmSync(BASE_TMP, { recursive: true, force: true })
  process.exit(0)
}

const results = []
const cleanup = () => rmSync(BASE_TMP, { recursive: true, force: true })

/** Return the missing prerequisite, or undefined when every one is present. */
function missing(phase) {
  for (const [label, value] of phase.requires ?? []) {
    if (value === undefined || value === null) return label
    if ((label === 'cargo' || label === 'pnpm' || label === 'node' || label === 'bash' || label === 'xvfb' || label === 'driver' || label === 'webkit')
      && value.startsWith('/') === false) {
      if (!has(value)) return label
      continue
    }
    if ((label === 'playwright' || label === 'e2e-host') && !existsSync(value)) return label
    if (label === 'profile' && value === undefined) return label
  }
  return undefined
}

function spawnPhase(phase) {
  return new Promise((resolvePhase) => {
    const dir = join(BASE_TMP, phase.name)
    mkdirSync(dir, { recursive: true })
    const env = {
      ...process.env,
      ...phase.env,
      DSH_SIDECAR_NODE: process.env.DSH_SIDECAR_NODE ?? desktopNode ?? process.env.DSH_SIDECAR_NODE,
      ...(phase.group === 'desktop' ? { TMPDIR: dir } : {}),
    }
    const started = Date.now()
    process.stdout.write(`\n== ${phase.name} ==\n$ ${phase.command} ${phase.args.join(' ')}\n`)
    const child = spawn(phase.command, phase.args, {
      cwd: REPO_ROOT,
      env,
      stdio: 'inherit',
    })
    child.on('error', (error) => {
      resolvePhase({ status: 1, seconds: 0, error: String(error) })
    })
    child.on('exit', (code, signal) => {
      resolvePhase({
        status: code ?? 1,
        seconds: Math.round((Date.now() - started) / 1000),
        signal: signal ?? undefined,
      })
    })
  })
}

for (const phase of phases) {
  if (quick && phase.quick === false) {
    results.push({ name: phase.name, status: 'skipped', reason: '--quick' })
    process.stdout.write(`\n-- ${phase.name}: skipped (--quick)\n`)
    continue
  }
  const absent = missing(phase)
  if (absent !== undefined) {
    results.push({ name: phase.name, status: strict ? 'failed' : 'skipped', reason: `missing ${absent}` })
    process.stdout.write(`\n-- ${phase.name}: ${strict ? 'FAILED' : 'skipped'} (missing ${absent})\n`)
    continue
  }
  const result = await spawnPhase(phase)
  results.push({ name: phase.name, ...result, status: result.status === 0 ? 'passed' : 'failed' })
  if (result.status !== 0 && argv.includes('--fail-fast')) break
}

cleanup()

const passed = results.filter((result) => result.status === 'passed').length
const failed = results.filter((result) => result.status === 'failed').length
const skipped = results.filter((result) => result.status === 'skipped').length
const summary = { suite: 'full', passed, failed, skipped, results }
process.stdout.write(`\n${JSON.stringify(summary, null, 2)}\n`)
process.exit(failed === 0 ? 0 : 1)
