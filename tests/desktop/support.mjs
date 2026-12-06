// Minimal W3C WebDriver client for the Tauri desktop smoke suite.
//
// tauri-driver proxies the WebDriver protocol to the platform native driver
// (WebKitWebDriver on Linux) and launches the Tauri binary named in the
// `tauri:options.application` capability. This module starts both, exposes
// element-free `execute` helpers (the client is a canvas-free React DOM, so JS
// assertions are sufficient), and always tears the session down.

import { spawn } from 'node:child_process'
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

/** Repository root, resolved from this file's location. */
export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')

/** Kill this run's app and sidecar, which can leave the driver's process group. */
function killHomeProcesses(home) {
  if (process.platform !== 'linux') return
  for (const pid of readdirSync('/proc')) {
    if (!/^\d+$/.test(pid)) continue
    try {
      const environment = readFileSync(`/proc/${pid}/environ`, 'utf8')
      if (environment.split('\0').includes(`DSH_HOME=${home}`)) {
        process.kill(Number(pid), 'SIGKILL')
      }
    } catch {}
  }
}

/** The newest debug Tauri binary: cargo's crate binary or the Tauri product. */
function defaultAppBin() {
  const candidates = [
    join(REPO_ROOT, 'target/debug/dsh-desktop-app'),
    join(REPO_ROOT, 'target/debug/deepseek-harness'),
  ].filter((candidate) => existsSync(candidate))
  if (candidates.length === 0) return join(REPO_ROOT, 'target/debug/deepseek-harness')
  return candidates.sort(
    (left, right) => statSync(right).mtimeMs - statSync(left).mtimeMs,
  )[0]
}

/** The debug Tauri binary, overridable for an out-of-tree build. */
export const APP_BIN = process.env.DSH_DESKTOP_BIN ?? defaultAppBin()

const DRIVER_BIN = process.env.DSH_TAURI_DRIVER ?? 'tauri-driver'
const NATIVE_DRIVER = process.env.DSH_WEBKIT_DRIVER ?? '/usr/bin/WebKitWebDriver'

const STATUS_TIMEOUT_MS = 2_000
const SESSION_TIMEOUT_MS = 10_000
const CALL_TIMEOUT_MS = 45_000

/**
 * Fetch with a hard deadline. A driver that accepts a connection but stops
 * answering must fail the test instead of hanging the runner forever.
 * @param {string} url - request URL.
 * @param {object} options - fetch options.
 * @param {number} timeoutMs - abort after this many milliseconds.
 * @returns {Promise<Response>} the fetch response.
 */
async function fetchTimed(url, options = {}, timeoutMs = CALL_TIMEOUT_MS) {
  return fetch(url, { ...options, signal: AbortSignal.timeout(timeoutMs) })
}

async function waitForStatus(url, deadlineMs) {
  const deadline = Date.now() + deadlineMs
  let last
  while (Date.now() < deadline) {
    try {
      const response = await fetchTimed(`${url}/status`, undefined, STATUS_TIMEOUT_MS)
      if (response.ok) return
      last = `status ${response.status}`
    } catch (error) {
      last = String(error)
    }
    await new Promise((done) => setTimeout(done, 250))
  }
  throw new Error(`tauri-driver did not answer at ${url}: ${last}`)
}

/**
 * Start tauri-driver and open one WebDriver session for the app.
 * @param {object} options - environment and capability overrides.
 * @returns {Promise<DesktopSession>} the live session.
 */
export async function startSession(options = {}) {
  const port = options.port ?? 4444
  const nativePort = options.nativePort ?? 4445
  const root = mkdtempSync(join(tmpdir(), 'dsh-desktop-e2e-'))
  const home = join(root, 'home')
  const config = join(root, 'config')
  const workspace = join(root, 'workspace')
  const downloads = join(root, 'downloads')
  const fakeBin = join(root, 'bin')
  mkdirSync(home, { recursive: true })
  if (options.seedHome !== undefined) {
    // Seed only the state a restart must reload; the profile stays a symlink to
    // the prepared copy and the large caches are left alone.
    for (const name of [
      'sessions',
      'workspaces.json',
      'storages',
      'memory',
      '.dsh-memory',
      'attachments',
      '.credentials.yaml',
      'profiles/playwright',
    ]) {
      const source = join(options.seedHome, name)
      if (existsSync(source)) cpSync(source, join(home, name), { recursive: true })
    }
  }
  if (options.profileFrom !== undefined) {
    mkdirSync(join(home, 'profiles'), { recursive: true })
    symlinkSync(options.profileFrom, join(home, 'profiles/web'))
  }
  if (options.marketIndex !== undefined) {
    const settingsProfile = join(home, 'profiles/playwright')
    mkdirSync(settingsProfile, { recursive: true })
    writeFileSync(
      join(settingsProfile, 'settings.patch.json'),
      JSON.stringify({
        version: 1,
        namespaces: { 'plugin-market': { config: { indexes: [options.marketIndex] } } },
      }),
    )
  }
  mkdirSync(config, { recursive: true })
  mkdirSync(workspace, { recursive: true })
  mkdirSync(downloads, { recursive: true })
  mkdirSync(fakeBin, { recursive: true })
  // A PATH shim so the native chooser returns a deterministic directory
  // instead of opening a real dialog under Xvfb.
  writeFileSync(
    join(fakeBin, 'zenity'),
    `#!/bin/sh\nprintf '%s\\n' "${process.env.DSH_DESKTOP_WORKSPACE ?? workspace}"\n`,
    { mode: 0o755 },
  )

  const env = {
    ...process.env,
    DSH_HOME: home,
    XDG_CONFIG_HOME: config,
    XDG_DATA_HOME: options.dataHome ?? join(root, 'data'),
    DSH_DOWNLOAD_DIR: downloads,
    DSH_DESKTOP_INSTANCE_SALT: root,
    PATH: `${fakeBin}:${process.env.PATH ?? ''}`,
    WEBKIT_DISABLE_DMABUF_RENDERER: '1',
    LIBGL_ALWAYS_SOFTWARE: '1',
    GDK_BACKEND: 'x11',
    ...options.env,
  }
  if (options.defaultWorkspace !== null) {
    // The host creates this first-use Workspace at startup, so the suite does
    // not depend on the native dialog opening under Xvfb.
    env.DSH_DEFAULT_WORKSPACE = options.defaultWorkspace ?? workspace
  } else {
    env.DSH_DISABLE_DEFAULT_WORKSPACE = '1'
  }

  const driver = spawn(
    DRIVER_BIN,
    ['--port', String(port), '--native-port', String(nativePort), '--native-driver', NATIVE_DRIVER],
    {
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      detached: process.platform !== 'win32',
    },
  )
  const driverLog = []
  driver.stdout.on('data', (chunk) => driverLog.push(chunk.toString()))
  driver.stderr.on('data', (chunk) => driverLog.push(chunk.toString()))

  // tauri-driver owns the native driver as a child; kill the whole process
  // group so a failed session cannot leave WebKitWebDriver holding a port.
  const stopDriver = () => {
    if (driver.pid !== undefined && process.platform !== 'win32') {
      try {
        process.kill(-driver.pid, 'SIGKILL')
      } catch {}
    }
    try {
      driver.kill('SIGKILL')
    } catch {}
    killHomeProcesses(home)
  }

  const base = `http://127.0.0.1:${String(port)}`
  let sessionId
  const createBody = JSON.stringify({
    capabilities: {
      alwaysMatch: {
        'tauri:options': { application: options.application ?? APP_BIN },
      },
    },
  })
  try {
    await waitForStatus(base, 20_000)
    const deadline = Date.now() + 45_000
    let lastError
    while (Date.now() < deadline) {
      let response
      try {
        response = await fetchTimed(
          `${base}/session`,
          {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: createBody,
          },
          SESSION_TIMEOUT_MS,
        )
      } catch (error) {
        lastError = String(error)
        await new Promise((done) => setTimeout(done, 500))
        continue
      }
      const document = await response.json().catch(() => ({}))
      if (response.ok && document.value?.sessionId) {
        sessionId = document.value.sessionId
        break
      }
      lastError = JSON.stringify(document)
      await new Promise((done) => setTimeout(done, 500))
    }
    if (sessionId === undefined) {
      throw new Error(`no WebDriver session: ${lastError ?? 'timeout'}`)
    }
  } catch (error) {
    stopDriver()
    throw new Error(`${error.message}\n${driverLog.join('')}`)
  }

  const call = async (method, path, body) => {
    const response = await fetchTimed(`${base}/session/${sessionId}${path}`, {
      method,
      headers: body === undefined ? undefined : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    const document = await response.json().catch(() => ({}))
    if (!response.ok || document.value?.error !== undefined) {
      throw new Error(`${method} ${path}: ${JSON.stringify(document.value ?? document)}`)
    }
    return document.value
  }

  const session = {
    base,
    id: sessionId,
    root,
    home,
    workspace,
    downloads,
    async raw(method, path, body) {
      return call(method, path, body)
    },
    async execute(script, args = []) {
      const value = await call('POST', '/execute/sync', { script, args })
      return value
    },
    async element(selector) {
      const key = 'element-6066-11e4-a52e-4f735466cecf'
      const value = await call('POST', '/element', {
        using: 'css selector',
        value: selector,
      })
      return value[key]
    },
    async click(selector) {
      const id = await this.element(selector)
      if (id === undefined) throw new Error(`element not found: ${selector}`)
      await call('POST', `/element/${id}/click`, {})
    },
    async type(selector, text) {
      const id = await this.element(selector)
      if (id === undefined) throw new Error(`element not found: ${selector}`)
      await call('POST', `/element/${id}/value`, { text })
    },
    async elementXpath(xpath) {
      const key = 'element-6066-11e4-a52e-4f735466cecf'
      const value = await call('POST', '/element', { using: 'xpath', value: xpath })
      return value[key]
    },
    async clickXpath(xpath) {
      const id = await this.elementXpath(xpath)
      if (id === undefined) throw new Error(`element not found: ${xpath}`)
      await call('POST', `/element/${id}/click`, {})
    },
    /**
     * Click the first element matching one CSS selector through the DOM.
     *
     * WebDriver's element click is refused when another layer overlaps the
     * element (an onboarding dialog or a transient toast), while a DOM click
     * reaches the same React handler. Returns whether the element existed.
     * @param {string} selector - CSS selector.
     * @returns {Promise<boolean>} whether the element existed and was clicked.
     */
    async clickJs(selector) {
      return this.execute(
        `return (() => { const target = document.querySelector(${JSON.stringify(selector)}); if (target === null) return false; target.click(); return true })()`,
      )
    },
    async screenshot(name) {
      const value = await call('GET', '/screenshot')
      if (typeof value !== 'string') return
      const directory = join(REPO_ROOT, 'target/e2e/desktop')
      mkdirSync(directory, { recursive: true })
      writeFileSync(join(directory, name), Buffer.from(value, 'base64'))
    },
    async quit() {
      await call('DELETE', '').catch(() => {})
      stopDriver()
    },
    log: () => driverLog.join(''),
  }
  return session
}

/**
 * Poll a JS predicate until it returns true or the deadline expires.
 * @param {object} session - a {@link startSession} result.
 * @param {string} script - an expression evaluated in the page.
 * @param {number} timeoutMs - how long to wait.
 * @returns {Promise<unknown>} the last predicate value.
 */
/**
 * Make sure the first-use Workspace is open in the shell.
 *
 * The host creates it at `DSH_DEFAULT_WORKSPACE` during startup. If a profile
 * still asks for a pick, acknowledge the dialog and use the browser's literal
 * path field. Returns once the title is visible.
 * @param {object} session - a {@link startSession} result.
 * @param {string} [title] - workspace basename; defaults to the temp workspace.
 * @param {number} [timeoutMs] - how long to wait.
 */
export async function ensureWorkspace(session, title, timeoutMs = 30_000) {
  const name = title ?? session.workspace.split('/').filter(Boolean).at(-1) ?? session.workspace
  const visible = `document.body.innerText.includes(${JSON.stringify(name)})`
  if ((await waitUntil(session, `return ${visible}`, 2_000)) === true) return
  const label = await session.execute(
    'return Array.from(document.querySelectorAll("button")).map((element) => (element.getAttribute("aria-label") || "").trim()).find((candidate) => /选择工作区|Choose workspace/i.test(candidate)) || null;',
  )
  if (label !== null) await session.clickJs(`button[aria-label=${JSON.stringify(label)}]`)
  const selector = 'input[placeholder*="本机目录"], input[placeholder*="local directory"]'
  if ((await waitUntil(session, `return ${visible}`, 3_000)) === true) {
    const dialog = await session.execute(`return document.querySelector(${JSON.stringify(selector)}) !== null`)
    if (dialog !== true) return
  }
  const focused = await session.execute(
    `return (() => { const input = document.querySelector(${JSON.stringify(selector)}); if (input === null) return false; input.focus(); return true })();`,
  )
  if (focused === true) {
    await session.type(selector, session.workspace)
    await session.execute(
      'return (() => { const button = Array.from(document.querySelectorAll("button")).find((element) => /选用此本地路径|Use this local path/i.test(element.textContent || "")); if (button === undefined) return false; button.click(); return true })()',
    )
  }
  if (focused !== true) throw new Error(`no workspace affordance for ${JSON.stringify(name)}`)
  if ((await waitUntil(session, `return ${visible}`, 15_000)) !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 1500);')
    throw new Error(`workspace ${JSON.stringify(name)} did not appear: ${JSON.stringify(text)}`)
  }
}

/**
 * Make sure one Session is open and its composer is mounted.
 * @param {object} session - a {@link startSession} result.
 * @param {number} [timeoutMs] - how long to wait.
 */
export async function ensureSessionOpen(session, timeoutMs = 20_000) {
  const selected = async () =>
    (await session.execute(
      'return Boolean(localStorage.getItem("dsh.sessions.current")) && !(document.body.innerText || "").includes("选择一个会话以使用侧边栏")',
    )) === true
  if (await selected()) return
  await session.execute(`return (() => {
    const visible = (element) => {
      const box = element.getBoundingClientRect();
      const style = getComputedStyle(element);
      return box.width > 0 && box.height > 0 && style.visibility !== "hidden" && style.display !== "none";
    };
    const candidates = Array.from(document.querySelectorAll("button"))
      .filter((element) => visible(element))
      .filter((element) => /new session|新建会话|新会话/i.test((element.getAttribute("aria-label") || "") + " " + (element.textContent || "")));
    const target = candidates.find((element) => /在.*中新建会话/.test(element.getAttribute("aria-label") || "")) ?? candidates[0];
    if (target === undefined) return false;
    target.click();
    return true;
  })()`)
  // The workspace row mounts a session row only when expanded. Select the
  // current Session row so the sidebar's session surfaces bind to it.
  await session.execute(`return (() => {
    const raw = localStorage.getItem("dsh.sessions.current");
    if (!raw) return false;
    let id;
    try { id = JSON.parse(raw).sessionId; } catch { return false; }
    let row = document.querySelector('[data-row-key="session:' + id + '"]');
    if (row === null) {
      const workspace = document.querySelector('[role="treeitem"][data-row-key^="workspace:"]');
      if (workspace !== null) workspace.click();
      row = document.querySelector('[data-row-key="session:' + id + '"]');
    }
    if (row === null) return false;
    row.click();
    return true;
  })()`)
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (await selected()) return
    await new Promise((done) => setTimeout(done, 300))
  }
  const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
  throw new Error(`no Session opened: ${JSON.stringify(text)}`)
}

export async function waitUntil(session, script, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs
  let value
  while (Date.now() < deadline) {
    value = await session.execute(script)
    if (value === true) return true
    await new Promise((done) => setTimeout(done, 300))
  }
  return value
}

let nextRpcId = 0

let nextFetchId = 0

/**
 * Fetch one sidecar-owned plugin route from inside the page.
 *
 * Plugin prefixes (`/dsh-memory/...`, `/dsh-windows-mcp/...`) are proxied by
 * the Rust host to the sidecar's loopback route table. They are not Remote
 * endpoints, so they cannot use {@link callRpc}.
 * @param {object} session - a {@link startSession} result.
 * @param {string} path - absolute same-origin path and query.
 * @param {object} [init] - fetch options (method, headers, body).
 * @param {number} [timeoutMs] - how long to wait for the response.
 * @returns {Promise<{status: number, body: unknown, text: string}>} the reply.
 */
export async function fetchJson(session, path, init = {}, timeoutMs = 30_000) {
  nextFetchId += 1
  const key = `__dsh_desktop_fetch_${String(nextFetchId)}`
  await session.execute(
    `globalThis[${JSON.stringify(key)}] = undefined; fetch(${JSON.stringify(path)}, ${JSON.stringify(init)}).then(async (response) => { const text = await response.text(); let body; try { body = JSON.parse(text) } catch (error) { body = { parseError: String(error) } } globalThis[${JSON.stringify(key)}] = { status: response.status, body, text }; }, (error) => { globalThis[${JSON.stringify(key)}] = { error: String(error) } }); undefined`,
  )
  const arrived = await waitUntil(
    session,
    `return typeof globalThis[${JSON.stringify(key)}] !== 'undefined'`,
    timeoutMs,
  )
  if (arrived !== true) throw new Error(`${path} did not answer within ${String(timeoutMs)} ms`)
  const value = await session.execute(`return globalThis[${JSON.stringify(key)}]`)
  if (value?.error !== undefined) throw new Error(`${path} transport failed: ${value.error}`)
  return value
}

/**
 * Call one `client-request` Remote endpoint from inside the page.
 *
 * The page owns the launch-token cookie, so this uses the same `/api/<ns>/<m>`
 * transport and envelope the client bundle does. The call runs asynchronously:
 * a synchronous XHR blocks WebKit's script thread past the WebDriver deadline.
 * @param {object} session - a {@link startSession} result.
 * @param {string} endpoint - `<namespace>/<method>`.
 * @param {unknown} args - the method's `args` object.
 * @param {number} timeoutMs - how long to wait for the response.
 * @returns {Promise<{status: number, body: unknown}>} the HTTP status and body.
 */
export async function callRpc(session, endpoint, args, timeoutMs = 30_000) {
  nextRpcId += 1
  const key = `__dsh_desktop_rpc_${String(nextRpcId)}`
  const request = {
    type: 'client-request',
    rpcId: key,
    method: endpoint,
    payload: { args },
  }
  await session.execute(
    `globalThis[${JSON.stringify(key)}] = undefined; fetch(${JSON.stringify(`/api/${endpoint}`)}, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(${JSON.stringify(request)}) }).then(async (response) => { const text = await response.text(); let body; try { body = JSON.parse(text) } catch (error) { body = { parseError: String(error), text: text.slice(0, 1000) } } globalThis[${JSON.stringify(key)}] = { status: response.status, body }; }, (error) => { globalThis[${JSON.stringify(key)}] = { error: String(error) } }); undefined`,
  )
  const arrived = await waitUntil(
    session,
    `return typeof globalThis[${JSON.stringify(key)}] !== 'undefined'`,
    timeoutMs,
  )
  if (arrived !== true) throw new Error(`${endpoint} did not answer within ${String(timeoutMs)} ms`)
  const value = await session.execute(`return globalThis[${JSON.stringify(key)}]`)
  if (value?.error !== undefined) throw new Error(`${endpoint} transport failed: ${value.error}`)
  return value
}

/**
 * Call one endpoint and require success.
 * @param {object} session - a {@link startSession} result.
 * @param {string} endpoint - `<namespace>/<method>`.
 * @param {unknown} args - the method's `args` object.
 * @param {number} [timeoutMs] - how long to wait for the response.
 * @returns {Promise<unknown>} the business value.
 */
export async function rpcValue(session, endpoint, args, timeoutMs) {
  const { status, body } = await callRpc(session, endpoint, args, timeoutMs)
  const result = body?.result
  if (status !== 200 || result?.ok !== true) {
    throw new Error(`${endpoint} failed: HTTP ${String(status)} ${JSON.stringify(result ?? body)}`)
  }
  return result.value
}

/**
 * Call one endpoint and require a coded failure.
 * @param {object} session - a {@link startSession} result.
 * @param {string} endpoint - `<namespace>/<method>`.
 * @param {unknown} args - the method's `args` object.
 * @param {number} [timeoutMs] - how long to wait for the response.
 * @returns {Promise<{code: string, message: string}>} the carrier failure.
 */
export async function rpcFailure(session, endpoint, args, timeoutMs) {
  const { status, body } = await callRpc(session, endpoint, args, timeoutMs)
  const result = body?.result
  if (status !== 200 || result?.ok !== false || result.error === undefined) {
    throw new Error(`${endpoint} unexpectedly succeeded: HTTP ${String(status)} ${JSON.stringify(result ?? body)}`)
  }
  return result.error
}
