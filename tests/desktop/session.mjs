#!/usr/bin/env node
// Desktop click-through: the real webview creates Sessions.
//
// This is the regression suite for the desktop new-session path. The desktop
// host owns Session and Workspace state; the plugin sidecar cannot serve those
// Remotes (its full web bootstrap waits for a `webStartup` the plugin host does
// not compose), so a delegated `session/create` used to answer
// `gateway/invocation-unavailable` and the client lost the selected workspace.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/session.mjs

import { realpathSync } from 'node:fs'
import { basename, join } from 'node:path'

import { rpcFailure, rpcValue, ensureWorkspace, startSession, waitUntil } from './support.mjs'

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

/** List every Session the host serves. */
async function sessionList() {
  const value = await rpcValue(session, 'session/list', { _request: {} })
  return value.items ?? []
}

/** Poll one async predicate. */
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

let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  await ensureWorkspace(session)
  const title = basename(session.workspace)
  const created = await waitUntil(
    session,
    `return document.body.innerText.includes(${JSON.stringify(title)})`,
    30_000,
  )
  if (created !== true) throw new Error(`workspace ${JSON.stringify(title)} did not appear`)

  const catalog = await rpcValue(session, 'session/modelCatalog', {})
  const models = (catalog.groups ?? []).flatMap((group) => group.models ?? [])
  if (models.length !== 2) {
    throw new Error(`the model picker must offer the two DeepSeek models: ${JSON.stringify(catalog)}`)
  }
  if (catalog.default?.model !== 'deepseek-flash') {
    throw new Error(`the default model must be flash: ${JSON.stringify(catalog.default)}`)
  }
  if ((catalog.routableProviders ?? []).includes('deepseek')) {
    throw new Error(`the unconfigured compatible route leaked into the picker: ${JSON.stringify(catalog.routableProviders)}`)
  }

  const workspacePath = realpathSync(session.workspace)
  const workspace = (await rpcValue(session, 'workspace/create', {
    request: { path: workspacePath },
  })).workspace
  if (workspace.path !== workspacePath) {
    throw new Error(`workspace path drifted: ${JSON.stringify(workspace.path)}`)
  }

  const initial = await until(
    async () => {
      const rows = await sessionList()
      const row = rows.find((item) => item.cwd === workspacePath)
      return row ?? false
    },
    30_000,
    'the initial workspace Session',
  )
  if (initial.blank !== true) {
    throw new Error(`a new workspace should open a blank Session: ${JSON.stringify(initial)}`)
  }

  const direct = await rpcValue(session, 'session/create', {
    request: { workspaceId: workspace.workspaceId },
  })
  if (typeof direct.sessionId !== 'string' || direct.sessionId === '') {
    throw new Error(`session/create returned no id: ${JSON.stringify(direct)}`)
  }

  const renamed = await rpcValue(session, 'session/rename', {
    request: { sessionId: direct.sessionId, title: '  Desktop session test  ' },
  })
  if (renamed.title !== 'Desktop session test') {
    throw new Error(`session/rename did not normalize the title: ${JSON.stringify(renamed)}`)
  }
  const projections = await rpcValue(session, 'session/projections', {
    request: { sessionId: direct.sessionId },
  })
  if (projections.values?.title !== 'Desktop session test') {
    throw new Error(`the renamed title is not projected: ${JSON.stringify(projections)}`)
  }
  if (projections.values?.workingDirectory !== workspacePath) {
    throw new Error(`the workspace cwd is not projected: ${JSON.stringify(projections)}`)
  }

  const both = await rpcFailure(session, 'session/create', {
    request: { workspaceId: workspace.workspaceId, cwd: workspacePath },
  })
  if (both.code !== 'gateway/bad-request' || !both.message.includes('not both')) {
    throw new Error(`the location conflict was not refused: ${JSON.stringify(both)}`)
  }

  await rpcValue(session, 'session/prompt', {
    request: {
      requestId: 'desktop-session-test',
      sessionId: direct.sessionId,
      mode: 'queue',
      content: [{ type: 'text', text: 'hello from the desktop session test' }],
    },
  })
  const content = await until(
    async () => {
      const rows = await sessionList()
      const row = rows.find((item) => item.sessionId === direct.sessionId)
      return row !== undefined && row.blank === false ? row : false
    },
    30_000,
    'the prompted Session becoming non-blank',
  )
  if (content.cwd !== workspacePath) {
    throw new Error(`the prompted Session moved cwd: ${JSON.stringify(content)}`)
  }
  const before = (await sessionList()).length

  const clicked = await until(
    async () => session.execute(`return (() => {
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
    })()`),
    30_000,
    'a visible new-session affordance',
  )
  if (clicked !== true) throw new Error('no visible new-session affordance')

  const opened = await until(
    async () => {
      const rows = await sessionList()
      const blank = rows.find((item) => item.cwd === workspacePath && item.blank === true)
      return rows.length > before && blank !== undefined ? blank : false
    },
    30_000,
    'the new blank Session',
  )

  const state = await session.execute(
    'return { text: (document.body.innerText || "").slice(0, 3000), composer: document.querySelector("[contenteditable=true]") !== null };',
  )
  if (/新建会话失败|New session failed|选择一个工作区开始/i.test(state.text)) {
    throw new Error(`the new-session path reported a failure: ${JSON.stringify(state.text.slice(0, 1200))}`)
  }
  if (state.composer !== true) {
    throw new Error(`the new Session did not open its composer: ${JSON.stringify(state.text.slice(0, 1200))}`)
  }

  process.stdout.write(
    `${JSON.stringify({
      workspace: title,
      workspaceId: workspace.workspaceId,
      initialSession: initial.sessionId,
      renamedSession: direct.sessionId,
      newSession: opened.sessionId,
      sessions: (await sessionList()).length,
    }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('session-failure.png').catch(() => {})
  process.stderr.write(`desktop session smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
