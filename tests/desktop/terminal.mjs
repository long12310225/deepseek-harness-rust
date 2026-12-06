#!/usr/bin/env node
// Desktop click-through: 新建终端 mounts the lazy terminal bundle, attaches the
// PTY, renders the shell prompt, and accepts keyboard input.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/terminal.mjs

import { basename, join } from 'node:path'

import { ensureSessionOpen, ensureWorkspace, startSession, waitUntil } from './support.mjs'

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

  await ensureWorkspace(session)
  await ensureSessionOpen(session)
  const title = basename(session.workspace)
  const created = await waitUntil(
    session,
    `return document.body.innerText.includes(${JSON.stringify(title)})`,
    30_000,
  )
  if (created !== true) throw new Error(`workspace ${JSON.stringify(title)} did not appear`)

  if (await session.clickJs('button[aria-label="打开右侧边栏"]') !== true) {
    throw new Error('no right-sidebar affordance')
  }
  const opener = await session.execute(
    'return (() => { const target = Array.from(document.querySelectorAll("button,[role=button]")).find((element) => /新建终端/.test((element.getAttribute("aria-label") || "") + " " + (element.textContent || ""))); if (!target) return false; target.click(); return true })();',
  )
  if (opener !== true) throw new Error('no 新建终端 launcher')

  const xterm = await waitUntil(
    session,
    'return document.querySelector(".xterm") !== null && document.querySelector(".xterm-helper-textarea") !== null',
    20_000,
  )
  if (xterm !== true) throw new Error('the terminal body did not mount')

  const prompt = await waitUntil(
    session,
    'return /[$#%]\\s*$/.test((document.querySelector(".xterm-rows")?.textContent || "").trim())',
    20_000,
  )
  if (prompt !== true) throw new Error('the shell prompt did not render')

  const focused = await session.execute(
    'return (() => { const target = document.querySelector(".xterm-helper-textarea"); if (target === null) return false; target.focus(); return document.activeElement === target })();',
  )
  if (focused !== true) throw new Error('the terminal input did not take focus')
  await session.type('.xterm-helper-textarea', 'echo terminal-ok\r')
  const echoed = await waitUntil(
    session,
    'return (document.querySelector(".xterm-rows")?.textContent || "").includes("terminal-ok")',
    20_000,
  )
  if (echoed !== true) throw new Error('terminal input produced no output')

  const appearance = await session.execute(`
    return (() => {
      if (document.getElementById('dsh-terminal-appearance') === null) return null;
      const rows = document.querySelector('.xterm-rows');
      const cursor = document.querySelector('.xterm .xterm-rows .xterm-cursor');
      return {
        font: rows === null ? '' : getComputedStyle(rows).fontFamily,
        cursor: cursor === null ? '' : getComputedStyle(cursor).boxShadow,
      };
    })();
  `)
  if (appearance !== null && !appearance.font.startsWith('monospace')) {
    throw new Error(`terminal font is not the Linux monospace default: ${appearance.font}`)
  }
  if (appearance !== null && !appearance.cursor.includes('inset')) {
    throw new Error(`terminal cursor is not a bar: ${appearance.cursor}`)
  }

  const errors = await session.execute(
    'return Array.from(document.querySelectorAll("[data-plugin]")).length;',
  )
  process.stdout.write(
    `${JSON.stringify({ workspace: title, terminal: 'mounted', input: 'terminal-ok', pluginSlots: errors }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('terminal-failure.png').catch(() => {})
  process.stderr.write(`desktop terminal smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
