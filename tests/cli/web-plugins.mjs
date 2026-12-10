#!/usr/bin/env node
// End-to-end check that `dsh web` serves the installed web profile and that
// client-side plugin panels render. Uses Chrome's DOM dump; skips when Chrome
// or an installed web profile is absent.

import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const CLI = process.env.DSH_CLI_BIN ?? join(REPO_ROOT, 'target/debug/dsh')
const CHROME = process.env.CHROME_BIN ?? 'google-chrome'
const HOME = process.env.DSH_WEB_UI_HOME ?? process.env.DSH_HOME ?? join(homedir(), '.dsh')
const PROFILE = join(HOME, 'profiles/web')
const PANELS = ['插件市场', '记忆库', '自动化任务']

if (process.env.DSH_WEB_UI_TEST !== '1') {
  process.stdout.write('cli web plugin UAT: skipped (set DSH_WEB_UI_TEST=1 to run the Chrome DOM check)\n')
  process.exit(0)
}

if (!existsSync(CLI) || !existsSync(join(PROFILE, 'package.json'))) {
  process.stdout.write('cli web plugin UAT: skipped (build dsh and install the web profile)\n')
  process.exit(0)
}
if (spawnSync(CHROME, ['--version'], { stdio: 'ignore' }).status !== 0) {
  process.stdout.write('cli web plugin UAT: skipped (Chrome not available)\n')
  process.exit(0)
}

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
const userData = mkdtempSync(join(tmpdir(), 'dsh-web-chrome-'))
try {
  const dump = spawnSync(CHROME, [
    '--headless=new',
    '--no-sandbox',
    '--disable-gpu',
    `--user-data-dir=${userData}`,
    '--virtual-time-budget=12000',
    '--dump-dom',
    url,
  ], { encoding: 'utf8', timeout: 60_000 })
  const dom = dump.stdout ?? ''
  const missing = PANELS.filter((panel) => !dom.includes(panel))
  if (missing.length > 0) {
    process.stderr.write(`FAIL web plugin panels missing: ${missing.join(', ')}\n`)
    process.stderr.write(`${stderr.slice(0, 1000)}\n`)
    process.exitCode = 1
  } else {
    process.stdout.write(`${JSON.stringify({ suite: 'cli-web-plugins', panels: PANELS.length, failures: 0 })}\n`)
  }
} finally {
  try { process.kill(-child.pid, 'SIGTERM') } catch {}
  await new Promise((resolvePromise) => {
    const timer = setTimeout(resolvePromise, 10_000)
    child.once('exit', () => { clearTimeout(timer); resolvePromise() })
  })
  try { process.kill(-child.pid, 'SIGKILL') } catch {}
  child.stdout.destroy()
  child.stderr.destroy()
  rmSync(userData, { recursive: true, force: true })
}
