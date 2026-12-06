#!/usr/bin/env node
// Desktop click-through: Settings → General renders the version-and-updates
// section on Linux, where the native update bridge is deliberately absent.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/updates.mjs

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
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  let opened = false
  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("[aria-label]")).map((element) => (element.getAttribute("aria-label") || "").trim());',
  )
  const account = labels.find((label) => /账号菜单|account menu/i.test(label))
  if (account !== undefined) {
    await session.clickJs(`[aria-label=${JSON.stringify(account)}]`)
    const settingsItem =
      '//*[@role="menuitem" and (contains(normalize-space(.), "设置") or contains(normalize-space(.), "Settings"))]'
    if ((await session.elementXpath(settingsItem)) !== undefined) {
      await session.clickXpath(settingsItem)
      opened = (await waitUntil(
        session,
        'return (document.body.innerText || "").includes("版本与更新")',
        15_000,
      )) === true
    }
  }
  for (let attempt = 0; attempt < 5 && !opened; attempt += 1) {
    await session.execute(
      `return (() => { const options = { key: ',', code: 'Comma', ctrlKey: true, bubbles: true }; document.dispatchEvent(new KeyboardEvent('keydown', options)); document.dispatchEvent(new KeyboardEvent('keyup', options)); return true })()`,
    )
    opened = (await waitUntil(
      session,
      'return (document.body.innerText || "").includes("版本与更新")',
      2_000,
    )) === true
  }
  if (!opened) throw new Error('the settings updates section did not open')

  const state = await session.execute(
    'return { updates: typeof globalThis.dshDesktop?.updates, protocolVersion: globalThis.dshDesktop?.protocolVersion, text: (document.body.innerText || "").slice(-2000) };',
  )
  if (state.protocolVersion !== 1) throw new Error(`desktop protocol missing: ${JSON.stringify(state.protocolVersion)}`)
  if (state.updates !== 'undefined') {
    throw new Error(`Linux should compose no native update bridge, saw ${state.updates}`)
  }
  if (!/当前版本：\d+\.\d+\.\d+/.test(state.text)) {
    throw new Error(`the current version row did not render: ${JSON.stringify(state.text.slice(-400))}`)
  }
  const version = state.text.match(/当前版本：(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)/)?.[1]
  process.stdout.write(`${JSON.stringify({ version, nativeUpdates: state.updates, section: '版本与更新' }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('updates-failure.png').catch(() => {})
  process.stderr.write(`desktop updates smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
