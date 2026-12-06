#!/usr/bin/env node
// Desktop click-through: the plugin manager mounts, its Discover tab exists,
// and the market surface is served.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/plugins.mjs

import { join } from 'node:path'

import { startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const node = process.env.DSH_DESKTOP_NODE
const session = await startSession({
  profileFrom: join(home, 'profiles/web'),
  env: {
    DSH_BOOTSTRAP_INSTALL: '0',
    ...(node === undefined ? {} : { DSH_SIDECAR_NODE: node }),
  },
})
let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    90_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  const entries = await session.execute(
    'return Array.isArray(globalThis.__DSH_BOOT__ && globalThis.__DSH_BOOT__.entries) ? globalThis.__DSH_BOOT__.entries.map((entry) => entry.id) : [];',
  )
  const market = entries.find((id) => String(id).includes('plugin-market'))
  if (market === undefined) throw new Error('plugin-market client surface was not served')

  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("button,[role=button],a")).map((element) => (element.getAttribute("aria-label") || "").trim()).filter(Boolean);',
  )
  const plugins = labels.find((label) => /插件|plugin/i.test(label))
  if (plugins === undefined) throw new Error(`no plugin affordance: ${JSON.stringify(labels)}`)
  await session.click(`[aria-label=${JSON.stringify(plugins)}]`)

  const installed = await waitUntil(
    session,
    'return /已安装|Installed|发现|Discover/.test(document.body.innerText)',
    15_000,
  )
  if (installed !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
    throw new Error(`plugin manager did not render: ${JSON.stringify(text)}`)
  }
  const text = await session.execute('return (document.body.innerText || "").slice(0, 4000);')
  if (!/发现|Discover/.test(text)) {
    throw new Error(`Discover tab missing: ${JSON.stringify(text.slice(0, 800))}`)
  }
  const discover = await session.elementXpath(
    '//*[@role="tab" and (contains(normalize-space(.), "发现") or contains(normalize-space(.), "Discover"))]',
  )
  if (discover === undefined) throw new Error('Discover tab element not found')
  await session.clickXpath(
    '//*[@role="tab" and (contains(normalize-space(.), "发现") or contains(normalize-space(.), "Discover"))]',
  )
  const discoverOpen = await waitUntil(
    session,
    'return /自定义插件索引|Custom plugin index|插件索引|plugin index|暂无|empty/i.test(document.body.innerText)',
    10_000,
  )
  if (discoverOpen !== true) {
    const after = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
    throw new Error(`Discover tab did not open: ${JSON.stringify(after)}`)
  }
  process.stdout.write(`${JSON.stringify({ bootEntries: entries.length, market }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('plugins-failure.png').catch(() => {})
  process.stderr.write(`desktop plugins smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
