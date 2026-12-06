#!/usr/bin/env node
// Desktop click-through: sending a message commits a user event, then the
// Session event journal loads its opening page. The page tail must equal the
// cursor the Client requested; a mismatch surfaces as 历史加载失败.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/history.mjs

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

/** Retry until the script is truthy, ignoring execute errors during navigation. */
async function settleUntil(script, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    try {
      if (await session.execute(script)) return true
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
  return false
}

let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  const label = await session.execute(
    'return Array.from(document.querySelectorAll("button")).map((element) => (element.getAttribute("aria-label") || "").trim()).find((candidate) => /选择工作区|Choose workspace/i.test(candidate)) || null;',
  )
  if (label === null) throw new Error('no workspace affordance')
  await session.click(`button[aria-label=${JSON.stringify(label)}]`)
  const title = basename(session.workspace)
  const created = await waitUntil(
    session,
    `return document.body.innerText.includes(${JSON.stringify(title)})`,
    30_000,
  )
  if (created !== true) throw new Error(`workspace ${JSON.stringify(title)} did not appear`)

  const prompt = 'hello from the desktop history test'
  await session.type('[contenteditable=true]', prompt)
  await session.raw('POST', '/actions', {
    actions: [{
      type: 'key',
      id: 'keyboard',
      actions: [
        { type: 'keyDown', value: '\uE007' },
        { type: 'keyUp', value: '\uE007' },
      ],
    }],
  })

  const committed = await settleUntil(
    `return (document.body.innerText || "").includes(${JSON.stringify(prompt)})`,
    30_000,
  )
  if (committed !== true) throw new Error('the prompt never appeared in the session panel')

  // Give the journal opening, page repair, and live frames time to run.
  await new Promise((resolve) => setTimeout(resolve, 5_000))
  const state = await session.execute(
    'return { historyError: (document.body.innerText || "").includes("历史加载失败"), text: (document.body.innerText || "").slice(-1200) };',
  )
  if (state.historyError) {
    throw new Error(`history load failed after send: ${JSON.stringify(state.text)}`)
  }
  if (state.text.includes('did not end at its requested cursor')) {
    throw new Error(`the journal page cursor drifted: ${JSON.stringify(state.text)}`)
  }
  const listed = await session.execute(`return (() => {
    const xhr = new XMLHttpRequest()
    xhr.open('POST', '/api/session/list', false)
    xhr.setRequestHeader('content-type', 'application/json')
    xhr.send(JSON.stringify({ type: 'client-request', rpcId: 'history-title', method: 'session/list', payload: { args: {} } }))
    return JSON.parse(xhr.responseText)
  })()`)
  const rows = listed.result?.value?.items ?? []
  const sessionTitle = rows[0]?.projections?.values?.title ?? null
  if (typeof sessionTitle !== 'string' || !sessionTitle.startsWith('hello from the desktop history')) {
    throw new Error(`the fallback session title did not appear: ${JSON.stringify(sessionTitle)}`)
  }
  process.stdout.write(`${JSON.stringify({ workspace: title, prompt, historyLoaded: true, sessionTitle }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('history-failure.png').catch(() => {})
  process.stderr.write(`desktop history smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
