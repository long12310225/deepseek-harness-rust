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
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI_BIN = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const PACKAGE_VERSION = JSON.parse(readFileSync(join(REPO_ROOT, 'package.json'), 'utf8')).version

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
check('--version prints the package version', version.stdout === `${PACKAGE_VERSION}\n`, version.stdout)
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

const bare = run([])
check('no arguments is a usage error', bare.status === 1, bare)
check('no arguments names --profile', bare.stderr.includes("option '--profile <name>'") || bare.stderr.includes('--profile <name> is required'), bare.stderr)

const missing = run(['--profile', 'no-such-profile-xyz'])
check('unknown profile exits 1', missing.status === 1, missing)
check('unknown profile explains how to create it', missing.stderr.includes('does not exist') && missing.stderr.includes('dsh plugin --profile'), missing.stderr)

const desktop = run(['--profile', 'desktop'])
check('desktop profile is reserved', desktop.status === 1 && desktop.stderr.includes('managed exclusively'), desktop)

const sdkExcess = run(['--profile', 'sdk', 'extra'])
check('sdk rejects excess arguments', sdkExcess.status === 1 && /too many arguments/i.test(sdkExcess.stderr), sdkExcess)

const pluginHelp = run(['plugin', '--help'])
check('plugin help exits 0', pluginHelp.status === 0 && /pnpm/.test(pluginHelp.stdout), pluginHelp)
const pluginMissing = run(['plugin'])
check('plugin without a profile is a usage error', pluginMissing.status === 1 && /--profile/.test(pluginMissing.stderr), pluginMissing)
const pluginForward = run(['plugin', '--profile', 'web', 'add', 'left-pad'])
check('plugin forwarding is reported when the Node host is absent', pluginForward.status === 1 && /Node plugin host/.test(pluginForward.stderr), pluginForward)

const unsupportedWeb = run(['web', '--help'])
check('web profile reports the Cordis-host boundary', unsupportedWeb.status === 1 && /Cordis profile host/.test(unsupportedWeb.stderr), unsupportedWeb)
const dumpConfig = run(['--profile', 'web', '--dump-config'])
check('dump-config reports the Cordis-host boundary', dumpConfig.status === 1 && /Cordis profile host/.test(dumpConfig.stderr), dumpConfig)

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
