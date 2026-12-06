#!/usr/bin/env node
// Desktop click-through: Choose Workspace opens the native chooser, creates the
// workspace, and starts a session in the real Tauri webview.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/workspace.mjs

import { basename, join } from 'node:path'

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
  if (!Array.isArray(entries) || entries.length <= 30) {
    throw new Error(`bridge rows were not served: ${JSON.stringify(entries)}`)
  }
  const surface = entries.find((id) => String(id).includes('directory-picker-native'))
  if (surface === undefined) {
    throw new Error('native directory-picker client surface was not served')
  }

  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("button")).map((element) => (element.getAttribute("aria-label") || "").trim()).filter(Boolean);',
  )
  const label = labels.find((candidate) => /workspace|工作区/i.test(candidate))
  if (label === undefined) throw new Error(`no workspace affordance: ${JSON.stringify(labels)}`)
  await session.click(`button[aria-label=${JSON.stringify(label)}]`)

  const title = basename(session.workspace)
  const created = await waitUntil(
    session,
    `return document.body.innerText.includes(${JSON.stringify(title)})`,
    25_000,
  )
  if (created !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
    throw new Error(`workspace ${JSON.stringify(title)} did not appear: ${JSON.stringify(text)}`)
  }
  const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
  if (text.includes('Failed to load plugins')) {
    throw new Error(`the shell reported a plugin failure: ${text.slice(0, 600)}`)
  }
  process.stdout.write(`${JSON.stringify({ bootEntries: entries.length, surface, workspace: title }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('workspace-failure.png').catch(() => {})
  process.stderr.write(`desktop workspace smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
