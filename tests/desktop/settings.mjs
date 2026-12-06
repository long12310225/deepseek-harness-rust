#!/usr/bin/env node
// Desktop click-through: open the account menu and the settings page.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/settings.mjs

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

  await waitUntil(
    session,
    'return Array.from(document.querySelectorAll("[aria-label]")).some((element) => /账号菜单|account menu/i.test((element.getAttribute("aria-label") || "").trim()))',
    15_000,
  )
  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("[aria-label]")).map((element) => (element.getAttribute("aria-label") || "").trim());',
  )
  const account = labels.find((label) => /账号菜单|account menu/i.test(label))
  if (account === undefined) throw new Error(`no account menu: ${JSON.stringify(labels)}`)
  if ((await session.clickJs(`[aria-label=${JSON.stringify(account)}]`)) !== true) {
    throw new Error('the account menu did not open')
  }
  const settingsItem =
    'return (() => { const item = Array.from(document.querySelectorAll("[role=menuitem]")).find((element) => /设置|Settings/.test(element.textContent || "")); if (item === undefined) return false; item.click(); return true })()'
  const menuReady = await waitUntil(
    session,
    'return Array.from(document.querySelectorAll("[role=menuitem]")).some((element) => /设置|Settings/.test(element.textContent || ""))',
    10_000,
  )
  if (menuReady !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 800);')
    throw new Error(`settings menu item not found: ${JSON.stringify(text)}`)
  }
  if ((await session.execute(settingsItem)) !== true) throw new Error('the settings item did not open')

  const opened = await waitUntil(
    session,
    'return /通用|General|外观|Appearance|模型|Models|插件|Plugins/.test(document.body.innerText)',
    15_000,
  )
  if (opened !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
    throw new Error(`settings page did not render: ${JSON.stringify(text)}`)
  }
  const text = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
  if (!/设置|Settings/.test(text)) {
    throw new Error(`settings heading missing: ${JSON.stringify(text.slice(0, 600))}`)
  }
  process.stdout.write(`${JSON.stringify({ settings: /设置|Settings/.test(text) ? 'open' : 'missing' }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('settings-failure.png').catch(() => {})
  process.stderr.write(`desktop settings smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
