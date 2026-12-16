#!/usr/bin/env node
// Black-box CLI functional/UAT suite.
//
// Exercises the shipped `dsh` binary the way a user does: launcher help and
// version, profile errors, the documented refusal for profiles this build does
// not boot, and the SDK stdio JSON-RPC handshake (including its error frames).
// Every assertion reads process stdout/stderr and the exit code; nothing in
// this suite reaches into the Rust crates.
//
//   cargo build -p dsh-cli
//   node tests/cli/uat.mjs
//
// DSH_CLI_BIN overrides the binary (default: target/debug/dsh).

import { spawn, spawnSync } from 'node:child_process'
import { chmodSync, cpSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI_BIN = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const HARNESS_VERSION = /^upstream_version = (.+)$/m.exec(readFileSync(join(REPO_ROOT, 'VERSION.md'), 'utf8'))[1]

if (!existsSync(CLI_BIN)) {
  process.stderr.write(`dsh CLI UAT: ${CLI_BIN} is missing; run \`cargo build -p dsh-cli\` first\n`)
  process.exit(1)
}

const root = mkdtempSync(join(tmpdir(), 'dsh-cli-uat-'))
const env = {
  ...process.env,
  DSH_HOME: join(root, 'home'),
  DSH_BOOTSTRAP_INSTALL: '0',
}

let failures = 0
const results = []

/**
 * Run one CLI process and capture its complete output.
 * @param {string[]} args - argv without the program name.
 * @param {object} [options] - spawn options.
 * @returns {{status: number|null, stdout: string, stderr: string}} the result.
 */
function run(args, options = {}) {
  const result = spawnSync(CLI_BIN, args, {
    cwd: REPO_ROOT,
    env,
    encoding: 'utf8',
    timeout: 30_000,
    ...options,
  })
  return {
    status: result.status,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
  }
}

/**
 * Record one assertion so the suite continues past a failure.
 * @param {string} name - assertion name.
 * @param {boolean} condition - assertion outcome.
 * @param {unknown} detail - failure detail.
 */
function check(name, condition, detail) {
  if (condition) {
    results.push({ name, ok: true })
    return
  }
  failures += 1
  results.push({ name, ok: false, detail })
  process.stderr.write(`FAIL ${name}: ${JSON.stringify(detail)}\n`)
}

const version = run(['--version'])
check('--version exits 0', version.status === 0, version)
check('--version prints the harness version', version.stdout === `${HARNESS_VERSION}\n`, version.stdout)
check('--version writes no stderr', version.stderr === '', version.stderr)

for (const help of [['--help'], ['-h'], ['--profile', 'headless', '--help'], ['headless', '--help']]) {
  const result = run(help)
  check(`${help.join(' ')} exits 0`, result.status === 0, result)
  check(`${help.join(' ')} prints usage`, /Usage: dsh/.test(result.stdout), result.stdout.slice(0, 300))
  check(`${help.join(' ')} writes no stderr`, result.stderr === '', result.stderr)
}

const sdkHelp = run(['--profile', 'sdk', '--help'])
check('sdk help exits 0', sdkHelp.status === 0, sdkHelp)
check('sdk help prints the stdio contract', /stdin|stdio|JSON-RPC/i.test(sdkHelp.stdout), sdkHelp.stdout)
const minimalHelp = run(['sdk-minimal', '--help'])
check('sdk-minimal help exits 0', minimalHelp.status === 0, minimalHelp)

const missing = run(['--profile', 'no-such-profile-xyz'])
check('unknown profile exits 1', missing.status === 1, missing)
check('unknown profile explains how to create it', missing.stderr.includes('does not exist') && missing.stderr.includes('dsh plugin --profile'), missing.stderr)

const desktop = run(['--profile', 'desktop'])
check('desktop profile is reserved', desktop.status === 1 && desktop.stderr.includes('managed exclusively'), desktop)

const sdkExcess = run(['--profile', 'sdk', 'extra'])
check('sdk rejects excess arguments', sdkExcess.status === 1 && /too many arguments/i.test(sdkExcess.stderr), sdkExcess)

for (const args of [['tui', '--help'], ['cli', '--help'], ['setup', '--help'], ['--setup', '--help'], ['--profile=headless', '--help']]) {
  const result = run(args)
  check(`${args.join(' ')} exits 0`, result.status === 0, result)
  check(`${args.join(' ')} prints usage`, /Usage: dsh/.test(result.stdout), result.stdout.slice(0, 300))
}

const missingPatch = run(['--profile', 'headless', '--patch'])
check('missing patch value is a usage error', missingPatch.status === 1 && /--patch/.test(missingPatch.stderr), missingPatch)

const doubleDash = run(['--profile', 'headless', '--', '--version'])
check('double dash passes app arguments through', doubleDash.status !== 0 || doubleDash.stdout !== '', doubleDash)

const dumpWithoutProfile = run(['--dump-config'])
check('dump-config requires a profile', dumpWithoutProfile.status === 1 && /--profile/.test(dumpWithoutProfile.stderr), dumpWithoutProfile)

const dumpConflict = run(['--profile', 'headless', '--dump-config', '--dump-config-schema'])
check('dump modes are mutually exclusive', dumpConflict.status === 1 && /mutually exclusive/.test(dumpConflict.stderr), dumpConflict)

const dumpPatch = run(['--profile', 'headless', '--dump-default-config', '--patch', 'x.yml'])
check('default dump rejects patches', dumpPatch.status === 1 && /takes no --patch/.test(dumpPatch.stderr), dumpPatch)

const pluginDesktop = run(['plugin', '--profile', 'desktop', 'add', 'x'])
check('plugin rejects the desktop profile', pluginDesktop.status === 1 && /managed exclusively/.test(pluginDesktop.stderr), pluginDesktop)

const pluginEmpty = run(['plugin', '--profile', '', 'add', 'x'])
check('plugin rejects an empty profile', pluginEmpty.status === 1 && /needs a name/.test(pluginEmpty.stderr), pluginEmpty)

const pluginHelp = run(['plugin', '--help'])
check('plugin help exits 0', pluginHelp.status === 0 && /pnpm/.test(pluginHelp.stdout), pluginHelp)
const pluginMissing = run(['plugin'])
check('plugin without a profile is a usage error', pluginMissing.status === 1 && /--profile/.test(pluginMissing.stderr), pluginMissing)
const fakePnpm = join(root, 'fake-pnpm')
writeFileSync(fakePnpm, '#!/bin/sh\nprintf \'%s\\n\' "$@" > "$DSH_PNPM_LOG"\n')
chmodSync(fakePnpm, 0o755)
const pnpmLog = join(root, 'pnpm.log')
const pluginForward = run(['plugin', '--profile', 'web', 'add', 'left-pad'], {
  env: { ...env, DSH_PNPM: fakePnpm, DSH_PNPM_LOG: pnpmLog },
})
check('plugin forwarding exits 0', pluginForward.status === 0, pluginForward)
check(
  'plugin forwarding passes pnpm arguments',
  existsSync(pnpmLog) && readFileSync(pnpmLog, 'utf8') === 'add\nleft-pad\n',
  pluginForward,
)
check(
  'plugin initializes the selected profile',
  existsSync(join(root, 'home/profiles/web/package.json')),
  pluginForward,
)

const webHelp = run(['web', '--help'])
check('web help exits 0', webHelp.status === 0, webHelp)
check('web help prints options', /Usage: dsh web/.test(webHelp.stdout) && /--no-open/.test(webHelp.stdout), webHelp.stdout)
const fixtureProfile = join(root, 'home/profiles/fixture')
cpSync(join(REPO_ROOT, 'sidecar/plugin-host/tests/fixtures/profile'), fixtureProfile, { recursive: true })
const dumpConfig = run(['--profile', 'fixture', '--dump-config'])
check('dump-config exits 0', dumpConfig.status === 0, dumpConfig)
check('dump-config prints the profile layer', /id: fixture-basic/.test(dumpConfig.stdout), dumpConfig.stdout.slice(0, 500))
const dumpDefault = run(['--profile', 'fixture', '--dump-default-config'])
check('dump-default-config exits 0', dumpDefault.status === 0, dumpDefault)
check('dump-default-config prints the bundle layer', /id: fixture-bundle-marker/.test(dumpDefault.stdout), dumpDefault.stdout.slice(0, 500))
check('dump-default-config omits the profile layer', !/id: fixture-basic/.test(dumpDefault.stdout), dumpDefault.stdout.slice(0, 500))
const overlay = join(root, 'overlay.yml')
writeFileSync(overlay, '- insert:\n    - id: overlay-marker\n      name: ./overlay.js\n')
const dumpOverlay = run(['--profile', 'fixture', '--dump-config', '--patch', overlay])
check('dump-config applies an overlay', dumpOverlay.status === 0 && /id: overlay-marker/.test(dumpOverlay.stdout), dumpOverlay)
const dumpSchema = run(['--profile', 'fixture', '--dump-config-schema'])
check(
  'dump-config-schema explains a missing app-boot package',
  dumpSchema.status === 1 && /dsh-app-boot/.test(dumpSchema.stderr),
  dumpSchema,
)

/**
 * Drive one SDK stdio session and assert its JSON-RPC frames.
 * @returns {Promise<object>} the observed frames.
 */
async function sdkHandshake() {
  const child = spawn(CLI_BIN, ['--profile', 'sdk'], {
    cwd: REPO_ROOT,
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  })
  const frames = new Map()
  const stderr = []
  let buffer = ''
  let parseErrors = 0
  child.stderr.on('data', (chunk) => stderr.push(chunk.toString()))
  child.stdout.on('data', (chunk) => {
    buffer += chunk.toString()
    let newline = buffer.indexOf('\n')
    while (newline !== -1) {
      const line = buffer.slice(0, newline).trim()
      buffer = buffer.slice(newline + 1)
      if (line !== '') {
        try {
          const frame = JSON.parse(line)
          frames.set(frame.id, frame)
        } catch {
          parseErrors += 1
        }
      }
      newline = buffer.indexOf('\n')
    }
  })
  const exited = new Promise((resolveExit) => child.on('exit', (code) => resolveExit(code)))
  const send = (frame) => child.stdin.write(`${typeof frame === 'string' ? frame : JSON.stringify(frame)}\n`)
  const waitFor = async (id, timeoutMs = 20_000) => {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
      if (frames.has(id)) return frames.get(id)
      await new Promise((done) => setTimeout(done, 25))
    }
    return undefined
  }

  send('not json')
  send({ jsonrpc: '2.0', id: 1, method: 'session/query', params: {} })
  send({ jsonrpc: '2.0', id: 2, method: 'no/such/method', params: {} })
  send({ jsonrpc: '2.0', id: 3, method: 'initialize', params: { provider: 'mock', model: 'mock' } })
  send({ jsonrpc: '2.0', id: 4, method: 'session/wait', params: {} })
  send({ jsonrpc: '2.0', id: 5, method: 'shutdown', params: {} })

  const beforeInit = await waitFor(1)
  const unknown = await waitFor(2)
  const initialized = await waitFor(3)
  const waited = await waitFor(4)
  const shutdown = await waitFor(5)
  const code = await Promise.race([
    exited,
    new Promise((done) => setTimeout(() => done('timeout'), 20_000)),
  ])
  if (code === 'timeout') child.kill('SIGKILL')
  child.stdin.end()
  return { beforeInit, unknown, initialized, waited, shutdown, code, parseErrors, stderr: stderr.join('') }
}

const sdk = await sdkHandshake()
check('SDK ignores malformed input', sdk.parseErrors === 0, sdk)
check(
  'SDK refuses a method before initialize',
  sdk.beforeInit?.error?.code === -32603 && sdk.beforeInit.error.message.includes('not initialized'),
  sdk.beforeInit,
)
check(
  'SDK reports an unknown method',
  sdk.unknown?.error?.code === -32603 && /unknown/i.test(sdk.unknown.error.message),
  sdk.unknown,
)
check(
  'SDK initialize returns the server identity',
  sdk.initialized?.result?.serverInfo?.name === 'deepseek-harness-sdk-runtime',
  sdk.initialized,
)
check('SDK session/wait succeeds', sdk.waited?.result !== undefined, sdk.waited)
check('SDK shutdown succeeds', sdk.shutdown?.result !== undefined, sdk.shutdown)
check('SDK exits 0 after shutdown', sdk.code === 0, sdk)

rmSync(root, { recursive: true, force: true })

const summary = {
  suite: 'cli-uat',
  passed: results.filter((result) => result.ok).length,
  failed: failures,
  results,
}
process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`)
process.exit(failures === 0 ? 0 : 1)
