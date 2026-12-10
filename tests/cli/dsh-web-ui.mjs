#!/usr/bin/env node
// Browser check for `dsh web`: installed web-profile client plugins must render
// as sidebar panels. Skips when the local Playwright install or a web profile
// is unavailable.

import { spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const HOME = process.env.DSH_WEB_UI_HOME ?? process.env.DSH_HOME ?? join(homedir(), '.dsh')
const PROFILE = join(HOME, 'profiles/web')
const PLAYWRIGHT = join(REPO_ROOT, 'tools/playwright/node_modules/playwright/index.mjs')
const PANELS = ['插件市场', '记忆库', '自动化任务']

if (!existsSync(CLI) || !existsSync(join(PROFILE, 'package.json')) || !existsSync(PLAYWRIGHT)) {
  process.stdout.write('cli dsh web UI UAT: skipped (needs dsh, web profile, Playwright)\n')
  process.exit(0)
}

const { chromium } = await import(pathToFileURL(PLAYWRIGHT).href)
const executablePath = ['/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser']
  .find((path) => existsSync(path))

const child = spawn(CLI, ['web', '--no-open', '--port', '0'], {
  env: { ...process.env, DSH_HOME: HOME },
  detached: true,
  stdio: ['ignore', 'pipe', 'pipe'],
})
let buffer = ''
let stderr = ''
child.stderr.on('data', (chunk) => { stderr += chunk.toString() })
const url = await new Promise((resolvePromise, reject) => {
  const timer = setTimeout(() => reject(new Error(`dsh web did not print a URL: ${stderr}`)), 45_000)
  child.stdout.on('data', (chunk) => {
    buffer += chunk.toString()
    const match = /DeepSeek Harness web: (\S+)/.exec(buffer)
    if (match !== null) {
      clearTimeout(timer)
      resolvePromise(match[1])
    }
  })
})
let browser
try {
  browser = await chromium.launch({ headless: true, ...(executablePath === undefined ? {} : { executablePath }) })
  const page = await browser.newPage({ viewport: { width: 1400, height: 900 } })
  await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 30_000 })
  await page.waitForTimeout(6_000)
  const cont = page.getByText('继续', { exact: true })
  if (await cont.count()) await cont.first().click().catch(() => {})
  await page.waitForTimeout(1_000)
  const labels = await page.evaluate(() =>
    Array.from(document.querySelectorAll('[class*="panelRow"]'))
      .map((element) => (element.textContent || '').trim())
      .filter(Boolean),
  )
  const missing = PANELS.filter((panel) => !labels.includes(panel))
  if (missing.length > 0) {
    process.stderr.write(`FAIL dsh web plugin panels missing: ${missing.join(', ')}\n`)
    process.stderr.write(`${stderr.slice(0, 1000)}\n`)
    process.exitCode = 1
  } else {
    process.stdout.write(`${JSON.stringify({ suite: 'cli-dsh-web-ui', panels: labels.length, failures: 0 })}\n`)
  }
} finally {
  if (browser !== undefined) await browser.close()
  try { process.kill(-child.pid, 'SIGTERM') } catch {}
  await new Promise((resolvePromise) => {
    const timer = setTimeout(resolvePromise, 5_000)
    child.once('exit', () => { clearTimeout(timer); resolvePromise() })
  })
  try { process.kill(-child.pid, 'SIGKILL') } catch {}
  child.stdout.destroy()
  child.stderr.destroy()
}
