// One web-host fixture: spawn the launcher, read its entry URLs, stop it.
//
// Every test file owns its own host so Session logs, the settings document, and
// the credential store never leak between assertions.
import { spawn, type ChildProcess } from 'node:child_process'
import { cpSync, existsSync, mkdtempSync, readdirSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

/** Repository root, resolved from this file's location. */
export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../../..')

/** The built client the host serves. */
export const DIST_DIR = join(REPO_ROOT, 'vendor/dsh-frontend/dist')

/** The launcher binary, overridable for an out-of-tree build. */
export const HOST_BIN =
  process.env.DSH_E2E_BIN ??
  join(REPO_ROOT, 'target/debug', process.platform === 'win32' ? 'dsh-e2e-host.exe' : 'dsh-e2e-host')

/** Messages endpoint the mock LLM server publishes. */
export const MOCK_LLM_PORT = Number(process.env.DSH_MOCK_LLM_PORT ?? 8000)

/** Messages endpoint the turn-bound hosts post to. */
export const MOCK_LLM_BASE_URL =
  process.env.DSH_MOCK_LLM_BASE_URL ?? `http://127.0.0.1:${String(MOCK_LLM_PORT)}/v1`

/** What the suite needs to know about a running host. */
export interface Host {
  /** Origin only, for unauthenticated requests. */
  readonly url: string
  /** The URL a browser must open: origin plus the launch token. */
  readonly entryUrl: string
  /** Scratch account home holding the settings document and credentials. */
  readonly home: string
  /** Scratch Session directory. */
  readonly sessionsDir: string
  /** Loopback fixture market index, when the host serves one. */
  readonly marketIndex?: string
  /** Stop the process and wait for it to exit. */
  close(): Promise<void>
}

/** Options one fixture passes to the launcher. */
export interface HostOptions {
  /** Run a real agent turn for every accepted prompt against the mock LLM. */
  turns?: boolean
  /** Create this Session before the first request. */
  seedSession?: string
  /** Serve without a launch token. */
  anonymous?: boolean
  /** Publish the sidecar's client-module rows; `false` pins the bare shell. */
  clientModules?: boolean
  /** Serve the deterministic market fixture index instead of HTTP. */
  marketFixture?: boolean
  /** Serve a loopback npm registry and market index for install tests. */
  fixtureRegistry?: boolean
}

const HOST_START_TIMEOUT_MS = 30_000

/** The Harness-installed pnpm script, when this machine has one. */
function harnessPnpm(): string | undefined {
  const home = process.env.DSH_HOME ?? join(homedir(), '.dsh')
  const runtimes = join(home, 'dsh-runtimes')
  try {
    for (const name of readdirSync(runtimes)) {
      const candidate = join(runtimes, name, 'dependencies/pnpm/bin/pnpm.cjs')
      if (existsSync(candidate)) return candidate
    }
  } catch {
    // No portable runtime; a CI image provides pnpm on PATH.
  }
  return undefined
}

/**
 * Start one host and wait until it prints its URLs.
 * @param options - fixture knobs; see {@link HostOptions}.
 * @returns the running host.
 */
export async function startHost(options: HostOptions = {}): Promise<Host> {
  const root = mkdtempSync(join(tmpdir(), 'dsh-e2e-'))
  const home = join(root, 'home')
  const sessionsDir = join(root, 'sessions')
  const args = [
    '--static-dir', DIST_DIR,
    '--home', home,
    '--sessions-dir', sessionsDir,
    '--port', '0',
  ]
  if (options.anonymous === true) args.push('--anonymous')
  if (options.clientModules === false) args.push('--no-client-modules')
  if (options.turns === true) args.push('--llm-base-url', MOCK_LLM_BASE_URL)
  if (options.seedSession !== undefined) args.push('--seed-session', options.seedSession)
  if (options.marketFixture === true) args.push('--market-fixture')
  const env = { ...process.env }
  if (options.fixtureRegistry === true) {
    args.push('--fixture-registry')
    const profile = join(root, 'profile')
    cpSync(join(REPO_ROOT, 'sidecar/plugin-host/tests/fixtures/profile'), profile, { recursive: true })
    env.DSH_SIDECAR_ENTRY = join(REPO_ROOT, 'sidecar/plugin-host/dist/index.js')
    env.DSH_PROFILE_DIR = profile
    env.DSH_SIDECAR_NODE = process.execPath
    env.DSH_HOME = home
    const pnpm = process.env.DSH_PNPM ?? harnessPnpm()
    if (pnpm !== undefined) env.DSH_PNPM = pnpm
  }

  const child = spawn(HOST_BIN, args, { stdio: ['ignore', 'pipe', 'pipe'], env })
  const stderr: string[] = []
  child.stderr.on('data', (chunk: Buffer) => { stderr.push(chunk.toString()) })

  let exited: number | null = null
  child.on('exit', (code) => { exited = code ?? -1 })

  const info = await new Promise<{ url: string; entryUrl: string; home: string; sessionsDir: string; marketIndex?: string }>(
    (resolveLine, rejectLine) => {
      let buffer = ''
      const timer = setTimeout(() => {
        cleanup()
        rejectLine(new Error(`host did not print its entry URL within ${String(HOST_START_TIMEOUT_MS)} ms\n${stderr.join('')}`))
      }, HOST_START_TIMEOUT_MS)
      const onData = (chunk: Buffer): void => {
        buffer += chunk.toString()
        const newline = buffer.indexOf('\n')
        if (newline === -1) return
        const line = buffer.slice(0, newline).trim()
        try {
          const parsed = JSON.parse(line) as { url: string; entryUrl: string; home: string; sessionsDir: string; marketIndex?: string | null }
          cleanup()
          resolveLine(parsed)
        } catch (error) {
          cleanup()
          rejectLine(new Error(`host printed a non-JSON line ${JSON.stringify(line)}: ${String(error)}`))
        }
      }
      const onExit = (code: number | null): void => {
        cleanup()
        rejectLine(new Error(`host exited during startup with ${String(code)}\n${stderr.join('')}`))
      }
      const cleanup = (): void => {
        clearTimeout(timer)
        child.stdout.off('data', onData)
        child.off('exit', onExit)
      }
      child.stdout.on('data', onData)
      child.on('exit', onExit)
    },
  )

  return {
    ...info,
    marketIndex: info.marketIndex ?? undefined,
    async close(): Promise<void> {
      if (exited !== null) return
      await stop(child)
    },
  }
}

/** Terminate one child and wait for the exit event. */
async function stop(child: ChildProcess): Promise<void> {
  await new Promise<void>((done) => {
    const timer = setTimeout(() => { done() }, 10_000)
    child.once('exit', () => {
      clearTimeout(timer)
      done()
    })
    child.kill()
  })
}
