#!/usr/bin/env node
// Desktop bridge smoke: the real webview boots the sidecar's web profile.
//
// Opt-in: requires DSH_DESKTOP_BRIDGE_HOME pointing at a Harness home whose
// profiles/web already has its packages installed (see tests/desktop/README.md).
// DSH_DESKTOP_NODE names the Node 24 executable the sidecar needs.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/bridge.mjs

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
  const bootEntries = await session.execute(
    'return Array.isArray(globalThis.__DSH_BOOT__ && globalThis.__DSH_BOOT__.entries) ? globalThis.__DSH_BOOT__.entries.length : -1;',
  )
  const text = await session.execute('return (document.body.innerText || "").slice(0, 4000);')
  if (bootEntries <= 30) {
    throw new Error(`bridge rows were not served: ${String(bootEntries)} (expected > 30)`)
  }
  if (text.includes('Failed to load plugins')) {
    throw new Error(`the shell reported a plugin failure: ${text.slice(0, 800)}`)
  }
  process.stdout.write(`${JSON.stringify({ bootEntries }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('bridge-failure.png').catch(() => {})
  process.stderr.write(`desktop bridge smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
