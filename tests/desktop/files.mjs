#!/usr/bin/env node
// Desktop functional: the workspace file service lists, searches, reads and
// previews files for the Session's cwd through the real webview origin.
//
// The third-party right sidebar owns its own session-binding UI; this suite
// targets the host contract it consumes (`workspaceFiles/*` scoped by the
// Session id) so the result is not dependent on that plugin's client state.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/files.mjs

import { writeFileSync } from 'node:fs'
import { join } from 'node:path'

import { ensureSessionOpen, ensureWorkspace, rpcValue, startSession, waitUntil } from './support.mjs'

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
writeFileSync(join(session.workspace, 'hello.txt'), 'hello file tree\n')
writeFileSync(join(session.workspace, 'notes.md'), '# Notes\n')

let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  await ensureWorkspace(session)
  await ensureSessionOpen(session)
  const current = JSON.parse(await session.execute('return localStorage.getItem("dsh.sessions.current")')).sessionId

  const listing = await rpcValue(session, 'workspaceFiles/list', {
    workspaceFileScopeId: current,
    path: '.',
  })
  const names = (listing.entries ?? listing.items ?? []).map((entry) => entry.name ?? entry.path)
  if (!names.includes('hello.txt') || !names.includes('notes.md')) {
    throw new Error(`the workspace listing is missing files: ${JSON.stringify(listing)}`)
  }

  const search = await rpcValue(session, 'workspaceFiles/search', {
    workspaceFileScopeId: current,
    request: { query: 'hello', limit: 10 },
  })
  if (!JSON.stringify(search).includes('hello.txt')) {
    throw new Error(`the workspace search found no hello.txt: ${JSON.stringify(search)}`)
  }

  const read = await rpcValue(session, 'workspaceFiles/read', {
    workspaceFileScopeId: current,
    path: 'hello.txt',
  })
  const text = typeof read === 'string' ? read : read.text ?? JSON.stringify(read)
  if (!text.includes('hello file tree')) throw new Error('the file preview did not return the file contents')

  const errors = await session.execute('return (document.body.innerText || "").includes("Failed to load plugins")')
  if (errors === true) throw new Error('the shell reported a plugin failure')

  process.stdout.write(
    `${JSON.stringify({ files: ['hello.txt', 'notes.md'], search: true, preview: true, sessionId: current }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('files-failure.png').catch(() => {})
  process.stderr.write(`desktop files smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
