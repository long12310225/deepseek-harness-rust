#!/usr/bin/env node
// Desktop click-through: the workspace file tree lists the session workspace
// and opens a document preview in the real Tauri webview.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/files.mjs

import { writeFileSync } from 'node:fs'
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

  await session.click('button[aria-label="打开右侧边栏"]')
  const opened = await session.execute(
    'return (() => { const target = Array.from(document.querySelectorAll("button,[role=button]")).find((element) => (element.textContent || "").includes("工作区文件")); if (!target) return false; target.click(); return true })();',
  )
  if (opened !== true) throw new Error('no workspace-files launcher')

  const listed = await waitUntil(
    session,
    'return document.body.innerText.includes("hello.txt") && document.body.innerText.includes("notes.md")',
    20_000,
  )
  if (listed !== true) throw new Error('the file tree did not list the workspace files')

  const before = await session.execute('return (document.body.innerText || "");')
  if (before.includes('hello file tree')) throw new Error('file content was visible before opening it')

  const clicked = await session.execute(
    'return (() => { const leaf = Array.from(document.querySelectorAll("button,span,div")).find((element) => element.children.length === 0 && (element.textContent || "").trim() === "hello.txt"); if (!leaf) return false; (leaf.closest("button,[role=button],[role=treeitem]") || leaf).click(); return true })();',
  )
  if (clicked !== true) throw new Error('no clickable hello.txt row')

  const previewed = await waitUntil(
    session,
    'return (document.body.innerText || "").includes("hello file tree")',
    20_000,
  )
  if (previewed !== true) throw new Error('the document preview did not render the file')

  const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
  if (text.includes('Failed to load plugins')) {
    throw new Error(`the shell reported a plugin failure: ${text.slice(0, 600)}`)
  }
  process.stdout.write(`${JSON.stringify({ workspace: title, files: ['hello.txt', 'notes.md'], preview: true }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('files-failure.png').catch(() => {})
  process.stderr.write(`desktop files smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
