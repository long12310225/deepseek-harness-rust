#!/usr/bin/env node
// Desktop click-through: install a fixture bundle from the market's Discover UI.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/market.mjs

import { spawn, spawnSync } from 'node:child_process'
import { appendFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

import { REPO_ROOT, startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const node = process.env.DSH_DESKTOP_NODE
let profile = join(home, 'profiles/web')

const registry = spawn(join(REPO_ROOT, 'target/debug/dsh-e2e-host'), ['--registry-only'], {
  stdio: ['ignore', 'pipe', 'inherit'],
})
const registryInfo = await new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('fixture registry did not start')), 15_000)
  let buffer = ''
  registry.stdout.on('data', (chunk) => {
    buffer += chunk.toString()
    const line = buffer.split('\n').find(Boolean)
    if (line !== undefined) {
      clearTimeout(timer)
      resolve(JSON.parse(line))
    }
  })
})
const indexUrl = registryInfo.marketIndex
const root = mkdtempSync(join(tmpdir(), 'dsh-desktop-market-install-'))
profile = join(root, 'profile')
const copied = spawnSync('cp', ['-a', '--reflink=auto', join(home, 'profiles/web'), profile])
if (copied.status !== 0) throw new Error(`cannot copy the prepared profile: ${copied.stderr}`)
// The unrelated npm package `market` shadows the plugin-market surface
// (tests/desktop/README.md). A prepared profile may carry it, so remove it from
// this disposable copy before the sidecar boots.
const manifestPath = join(profile, 'package.json')
const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'))
if (manifest.dependencies !== undefined && manifest.dependencies.market !== undefined) {
  delete manifest.dependencies.market
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`)
  rmSync(join(profile, 'node_modules', 'market'), { recursive: true, force: true })
}
// The copied profile keeps its node_modules on another filesystem, and pnpm
// defaults to a store beside the project. Pin the store the prepared profile
// recorded so the install can hard-link its existing packages instead of
// refusing with ERR_PNPM_UNEXPECTED_STORE.
let storeDir
try {
  const modules = JSON.parse(readFileSync(join(profile, 'node_modules/.modules.yaml'), 'utf8'))
  storeDir = typeof modules.storeDir === 'string' ? modules.storeDir : undefined
} catch {
  storeDir = undefined
}
appendFileSync(
  join(profile, '.npmrc'),
  `\n@dsh-fixture:registry=${registryInfo.registry}\n`,
)
if (storeDir !== undefined) {
  appendFileSync(join(profile, 'pnpm-workspace.yaml'), `\nstoreDir: ${storeDir}\n`)
}
const session = await startSession({
  profileFrom: profile,
  marketIndex: indexUrl,
  env: {
    DSH_BOOTSTRAP_INSTALL: '0',
    XDG_DATA_HOME: process.env.XDG_DATA_HOME ?? join(process.env.HOME ?? '', '.local/share'),
    ...(node === undefined ? {} : { DSH_SIDECAR_NODE: node }),
  },
})
let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  await waitUntil(
    session,
    'return Array.from(document.querySelectorAll("button,[role=button],a")).some((element) => /插件|plugin/i.test((element.getAttribute("aria-label") || "").trim()))',
    15_000,
  )
  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("button,[role=button],a")).map((element) => (element.getAttribute("aria-label") || "").trim()).filter(Boolean);',
  )
  const plugins = labels.find((label) => /插件|plugin/i.test(label))
  if (plugins === undefined) throw new Error(`no plugin affordance: ${JSON.stringify(labels)}`)
  if ((await session.clickJs(`[aria-label=${JSON.stringify(plugins)}]`)) !== true) {
    throw new Error('the plugins page did not open')
  }
  await waitUntil(session, 'return /已安装|Installed|发现|Discover/.test(document.body.innerText)', 30_000)

  const discover = await session.elementXpath(
    '//*[@role="tab" and (contains(normalize-space(.), "发现") or contains(normalize-space(.), "Discover"))]',
  )
  if (discover === undefined) throw new Error('Discover tab not found')
  await session.clickXpath(
    '//*[@role="tab" and (contains(normalize-space(.), "发现") or contains(normalize-space(.), "Discover"))]',
  )
  let entry = await waitUntil(
    session,
    'return (() => { const text = document.body.innerText || ""; return /Fixture bundle|Fixture registry/.test(text) ? true : false })();',
    5_000,
  )
  if (entry !== true) {
    await waitUntil(
      session,
      'return /添加索引源|Add (an )?index/i.test(document.body.innerText || "");',
      15_000,
    )
    try {
      await session.clickXpath(
        '//*[self::button or @role="button" or self::a][contains(normalize-space(.), "添加索引源") or contains(normalize-space(.), "Add index")]',
      )
    } catch (addError) {
      const controls = await session.execute('return Array.from(document.querySelectorAll("button,[role=button],a")).map((element) => (element.textContent || element.getAttribute("aria-label") || "").trim()).filter(Boolean);')
      throw new Error(`Add-index affordance missing: ${JSON.stringify(controls)} (${addError})`)
    }    await waitUntil(
      session,
      'return document.querySelectorAll("input").length > 0;',
      10_000,
    )
    const typed = await session.execute(
      `(() => { const input = Array.from(document.querySelectorAll('input')).find((element) => element.type !== 'hidden') || document.querySelector('input'); if (!input) return false; const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set; set.call(input, ${JSON.stringify(indexUrl)}); input.dispatchEvent(new Event('input', { bubbles: true })); input.dispatchEvent(new Event('change', { bubbles: true })); return true })()`,
    )
    if (typed !== true) throw new Error('index input missing')
    const submitted = await session.execute(
      '(() => { const buttons = Array.from(document.querySelectorAll("button,[role=button]")).filter((element) => element.offsetParent !== null); const button = buttons.find((element) => /^(添加|Add|保存|Save)$/i.test((element.textContent || "").trim())); if (!button) return false; button.click(); return true })()',
    )
    if (submitted !== true) throw new Error('index submit button missing')
    entry = await waitUntil(
      session,
      'return (() => { const text = document.body.innerText || ""; return /Fixture bundle|Fixture registry/.test(text) ? true : false })();',
      30_000,
    )
  }
  if (entry !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 2000);')
    throw new Error(`fixture market entry missing: ${JSON.stringify(text)}`)
  }

  try {
    await session.clickXpath(
      '(//*[self::button or @role="button"][normalize-space(.)="安装" or normalize-space(.)="Install"])[1]',
    )
  } catch (installError) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 2000);')
    throw new Error(`Install button missing: ${JSON.stringify(text)} (${installError})`)
  }
  await waitUntil(
    session,
    'return /安装「|Install "|取消|Cancel/.test(document.body.innerText || "");',
    15_000,
  )
  const dialog = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
  if (!/@dsh-fixture\/bundle@1\.1\.0/.test(dialog)) {
    throw new Error(`install confirmation does not name the target: ${JSON.stringify(dialog)}`)
  }
  {
    try {
      await session.clickXpath(
        '//*[@role="dialog"]//*[self::button or @role="button"][normalize-space(.)="安装" or normalize-space(.)="Install"]',
      )
    } catch {
      await session.clickXpath(
        '(//*[self::button or @role="button"][normalize-space(.)="安装" or normalize-space(.)="Install"])[last()]',
      )
    }
    const deadline = Date.now() + 180_000
    let dependency
    while (Date.now() < deadline) {
      try {
        const manifest = JSON.parse(readFileSync(join(profile, 'package.json'), 'utf8'))
        dependency = manifest.dependencies?.['@dsh-fixture/bundle']
        if (typeof dependency === 'string') break
      } catch {
        // The sidecar replaces the manifest during install.
      }
      await new Promise((done) => setTimeout(done, 500))
    }
    const after = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
    if (typeof dependency !== 'string' || /插件安装失败|install failed/.test(after)) {
      throw new Error(`install failed: ${JSON.stringify(after)}`)
    }
    process.stdout.write(`${JSON.stringify({ indexUrl, dependency, after: after.slice(0, 800) }, null, 2)}\n`)
  }
} catch (error) {
  failure = error
  await session.screenshot('market-failure.png').catch(() => {})
  process.stderr.write(`desktop market smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
  try { process.stderr.write(`settings: ${readFileSync(join(session.home, 'profiles/playwright/settings.patch.json'), 'utf8')}\n`) } catch (settingsError) { process.stderr.write(`settings read: ${settingsError}\n`) }
} finally {
  await session.quit()
  registry.kill('SIGKILL')
}
if (failure !== undefined) process.exit(1)
