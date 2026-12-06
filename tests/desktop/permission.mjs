#!/usr/bin/env node
// Desktop click-through: the composer permission picker switches the Session
// from workspace-write to danger-full-access and the control stream updates
// the trigger.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/permission.mjs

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

  const initial = await session.execute(
    'return Array.from(document.querySelectorAll("button")).map((element) => element.getAttribute("aria-label") || "").find((candidate) => candidate.startsWith("访问模式")) || null;',
  )
  if (initial === null) throw new Error('no permission trigger')
  if (!initial.includes('工作区内修改')) throw new Error(`unexpected initial permission: ${initial}`)
  await session.click(`button[aria-label=${JSON.stringify(initial)}]`)

  const picked = await waitUntil(
    session,
    'return (() => { const target = Array.from(document.querySelectorAll("button,[role=menuitem]")).find((element) => (element.textContent || "").trim() === "完全权限"); if (!target) return false; target.click(); return true })();',
    10_000,
  )
  if (picked !== true) throw new Error('no 完全权限 option')

  const acknowledged = await waitUntil(
    session,
    'return (() => { const box = document.querySelector("input[type=checkbox]"); if (!box) return false; if (!box.checked) box.click(); return box.checked })();',
    10_000,
  )
  if (acknowledged !== true) throw new Error('no risk acknowledgement')
  const enabled = await session.execute(
    'return (() => { const target = Array.from(document.querySelectorAll("button")).find((element) => (element.textContent || "").trim() === "启用完全权限"); if (!target) return false; target.click(); return true })();',
  )
  if (enabled !== true) throw new Error('no 启用完全权限 confirmation')

  const updated = await waitUntil(
    session,
    'return Array.from(document.querySelectorAll("button")).map((element) => element.getAttribute("aria-label") || "").some((candidate) => candidate.startsWith("访问模式") && candidate.includes("完全权限"))',
    20_000,
  )
  if (updated !== true) throw new Error('the permission trigger did not update to 完全权限')
  process.stdout.write(
    `${JSON.stringify({ workspace: title, permission: 'danger-full-access', trigger: '完全权限' }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('permission-failure.png').catch(() => {})
  process.stderr.write(`desktop permission smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
