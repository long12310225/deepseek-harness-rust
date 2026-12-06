#!/usr/bin/env node
// Desktop persistence/UAT: a Session created in one app process is visible and
// readable after a full restart.
//
// The first process opens a native workspace, creates a Session, writes one
// prompt, and quits. The second process starts with a fresh temp home seeded
// only from the first process's `sessions`, `workspaces.json`, and settings, so
// it must rebuild the list from disk and restore the conversation. This is the
// regression guard for the `session/list` wire shape (`_request` and
// `sessionListMetadata.lastPromptAt`) that the client decodes strictly.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/persistence.mjs

import { rmSync } from 'node:fs'
import { basename, join } from 'node:path'

import { rpcValue, ensureWorkspace, startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const node = process.env.DSH_DESKTOP_NODE
const env = {
  DSH_BOOTSTRAP_INSTALL: '0',
  ...(node === undefined ? {} : { DSH_SIDECAR_NODE: node }),
}
const promptText = `desktop-persistence-${String(Date.now())}`

/** Poll one async predicate until it returns a truthy value. */
async function until(predicate, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs
  let value
  while (Date.now() < deadline) {
    value = await predicate()
    if (value) return value
    await new Promise((done) => setTimeout(done, 400))
  }
  throw new Error(`${label} timed out: ${JSON.stringify(value)}`)
}
const persistedRoots = []
let first
let second
let failure
try {
  first = await startSession({ profileFrom: join(home, 'profiles/web'), env })
  const mounted = await waitUntil(
    first,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the first shell did not mount')

  await ensureWorkspace(first)
  const title = basename(first.workspace)
  if ((await waitUntil(first, `return document.body.innerText.includes(${JSON.stringify(title)})`, 30_000)) !== true) {
    throw new Error(`workspace ${JSON.stringify(title)} did not appear`)
  }

  const workspace = (await rpcValue(first, 'workspace/create', {
    request: { path: first.workspace },
  })).workspace
  const initial = await until(
    async () => {
      const list = await rpcValue(first, 'session/list', { _request: {} })
      return list.items.find((item) => item.cwd === first.workspace) ?? false
    },
    30_000,
    'the initial Session',
  )
  await rpcValue(first, 'session/prompt', {
    request: {
      requestId: 'desktop-persistence',
      sessionId: initial.sessionId,
      mode: 'queue',
      content: [{ type: 'text', text: promptText }],
    },
  })
  await until(
    async () => {
      const list = await rpcValue(first, 'session/list', { _request: {} })
      const row = list.items.find((item) => item.sessionId === initial.sessionId)
      return row !== undefined && row.blank === false ? row : false
    },
    30_000,
    'the prompted Session becoming non-blank',
  )
  const workspaceTitle = title
  const firstRoot = first.root
  const firstHomePath = first.home
  await first.quit()
  first = undefined

  second = await startSession({
    profileFrom: join(home, 'profiles/web'),
    seedHome: firstHomePath,
    env,
  })
  persistedRoots.push(firstRoot)

  const remounted = await waitUntil(
    second,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (remounted !== true) throw new Error('the restarted shell did not mount')
  const restored = await waitUntil(
    second,
    `return document.body.innerText.includes(${JSON.stringify(promptText)})`,
    30_000,
  )
  if (restored !== true) {
    const text = await second.execute('return (document.body.innerText || "").slice(0, 3000);')
    throw new Error(`the restarted app did not restore the conversation: ${JSON.stringify(text)}`)
  }
  const listed = await rpcValue(second, 'session/list', { _request: {} })
  const row = listed.items.find((item) => item.sessionId === initial.sessionId)
  if (row === undefined) throw new Error('the Session is missing after restart')
  const metadata = row.projections?.values?.sessionListMetadata
  if (metadata === undefined || !('lastPromptAt' in metadata)) {
    throw new Error(`the list row does not match the client codec: ${JSON.stringify(metadata)}`)
  }

  process.stdout.write(
    `${JSON.stringify({ workspace: workspaceTitle, sessionId: initial.sessionId, prompt: promptText, restored: true }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await first?.screenshot('persistence-first-failure.png').catch(() => {})
  await second?.screenshot('persistence-restart-failure.png').catch(() => {})
  process.stderr.write(
    `desktop persistence smoke failed: ${error.message}\nfirst log:\n${first?.log() ?? ''}\nsecond log:\n${second?.log() ?? ''}\n`,
  )
} finally {
  await first?.quit()
  await second?.quit()
  for (const root of [...persistedRoots, first?.root, second?.root]) {
    if (root !== undefined) rmSync(root, { recursive: true, force: true })
  }
}
if (failure !== undefined) process.exit(1)
