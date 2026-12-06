#!/usr/bin/env node
// Desktop click-through: install an official optional bundle from the catalog UI.
//
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   DSH_DESKTOP_NODE=/path/node \
//   xvfb-run -a node tests/desktop/official.mjs

import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

import { startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const node = process.env.DSH_DESKTOP_NODE
const root = mkdtempSync(join(tmpdir(), 'dsh-desktop-official-'))
const profile = join(root, 'profile')
const copied = spawnSync('cp', ['-a', '--reflink=auto', join(home, 'profiles/web'), profile])
if (copied.status !== 0) throw new Error(`cannot copy the prepared profile: ${copied.stderr}`)

const session = await startSession({
  profileFrom: profile,
  env: {
    DSH_BOOTSTRAP_INSTALL: '0',
    XDG_DATA_HOME: process.env.XDG_DATA_HOME ?? join(process.env.HOME ?? '', '.local/share'),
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

  const labels = await session.execute(
    'return Array.from(document.querySelectorAll("button,[role=button],a")).map((element) => (element.getAttribute("aria-label") || "").trim()).filter(Boolean);',
  )
  const plugins = labels.find((label) => /插件|plugin/i.test(label))
  if (plugins === undefined) throw new Error(`no plugin affordance: ${JSON.stringify(labels)}`)
  await session.click(`[aria-label=${JSON.stringify(plugins)}]`)

  await session.execute(
    '(() => { const button = Array.from(document.querySelectorAll("button,[role=button],a")).find((element) => /添加插件|Add plugin/i.test((element.textContent || "").trim())); if (button) button.click(); return true })()',
  )
  await new Promise((done) => setTimeout(done, 500))
  await session.execute(
    'document.body.scrollTop = document.body.scrollHeight; window.scrollTo(0, document.body.scrollHeight); Array.from(document.querySelectorAll("button,[role=button],a")).filter((element) => /^(更多|More)$/i.test((element.textContent || "").trim())).forEach((element) => element.click()); undefined',
  )
  try {
    await session.clickXpath(
      '//*[@role="dialog"]//*[self::button or @role="button"][normalize-space(.)="关闭" or normalize-space(.)="取消" or @aria-label="关闭"]',
    )
  } catch {
    // The dialog may have closed itself; the catalog check below decides.
  }
  const catalog = await waitUntil(
    session,
    'return /Claude Code/.test(document.body.innerText) ? true : false',
    30_000,
  )
  if (catalog !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
    throw new Error(`official catalog row missing: ${JSON.stringify(text)}`)
  }
  let clicked = await session.execute(
    '(() => { const button = Array.from(document.querySelectorAll("button,[role=button],a")).find((element) => { const label = (element.getAttribute("aria-label") || "").trim(); return /Claude/i.test(label) && /安装|Install|启用|Enable|添加|Add/i.test(label); }); if (!button) return false; button.click(); return true })()',
  )
  const started = await waitUntil(
    session,
    'return /正在准备安装|正在应用|正在安装|取消安装|View install details/.test(document.body.innerText) ? true : false',
    20_000,
  )
  if (started !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
    throw new Error(`official install affordance missing: ${JSON.stringify(text)}`)
  }
  const deadline = Date.now() + 180_000
  let dependency
  while (Date.now() < deadline) {
    try {
      const manifest = JSON.parse(readFileSync(join(profile, 'package.json'), 'utf8'))
      dependency = manifest.dependencies?.['@deepseek-ai/dsh-subagent-claude-code']
      if (typeof dependency === 'string') break
    } catch {
      // The sidecar replaces the manifest during install.
    }
    await new Promise((done) => setTimeout(done, 500))
  }
  const after = await session.execute('return (document.body.innerText || "").slice(0, 3000);')
  if (typeof dependency !== 'string' || /安装失败|install failed/.test(after)) {
    throw new Error(`official install failed: ${JSON.stringify(after)}`)
  }
  process.stdout.write(`${JSON.stringify({ dependency, after: after.slice(0, 800) }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('official-failure.png').catch(() => {})
  process.stderr.write(`desktop official smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
