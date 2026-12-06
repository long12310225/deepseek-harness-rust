#!/usr/bin/env node
// Packaging configuration gate: the same static checks CI runs before a
// release, collected in one script the full test runner can invoke.
import { readFileSync } from 'node:fs'
import { join, resolve, dirname } from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const failures = []
const check = (name, condition, detail) => {
  if (!condition) failures.push({ name, detail })
}

const jsonFiles = [
  'desktop/src-tauri/tauri.conf.json',
  'desktop/src-tauri/tauri.macos.conf.json',
  'desktop/src-tauri/tauri.linux.conf.json',
  'desktop/src-tauri/tauri.windows.conf.json',
  'desktop/src-tauri/tauri.updater.conf.json',
]
for (const file of jsonFiles) {
  try {
    JSON.parse(readFileSync(join(REPO_ROOT, file), 'utf8'))
    check(`json ${file}`, true)
  } catch (error) {
    check(`json ${file}`, false, String(error))
  }
}

const nodeCheck = spawnSync(process.execPath, ['--check', join(REPO_ROOT, 'scripts/make-update-feed.mjs')], {
  encoding: 'utf8',
})
check('update feed script parses', nodeCheck.status === 0, nodeCheck.stderr)

const plist = readFileSync(join(REPO_ROOT, 'desktop/src-tauri/Info.plist'), 'utf8')
check('Info.plist declares CFBundleURLTypes', plist.includes('CFBundleURLTypes') && plist.includes('dsh'))
const desktopFile = readFileSync(join(REPO_ROOT, 'desktop/src-tauri/linux/deepseek-harness.desktop.hbs'), 'utf8')
for (const token of ['{{categories}}', '{{exec}}', '{{icon}}', '{{name}}', 'MimeType=x-scheme-handler/dsh;', 'Exec={{exec}} %U']) {
  check(`linux desktop entry ${token}`, desktopFile.includes(token))
}
const hooks = readFileSync(join(REPO_ROOT, 'desktop/src-tauri/windows/installer-hooks.nsh'), 'utf8')
for (const token of ['Software\\Classes\\dsh', 'URL Protocol', '!macro NSIS_HOOK_POSTINSTALL', '!macro NSIS_HOOK_PREUNINSTALL', 'DeleteRegKey']) {
  check(`windows installer hook ${token}`, hooks.includes(token))
}
const shellLint = spawnSync('bash', ['-n', join(REPO_ROOT, 'scripts/verify-release.sh')], { encoding: 'utf8' })
check('verify-release.sh parses', shellLint.status === 0, shellLint.stderr)

if (failures.length > 0) {
  for (const failure of failures) process.stderr.write(`packaging FAIL ${failure.name}: ${failure.detail ?? ''}\n`)
  process.exit(1)
}
process.stdout.write(`${JSON.stringify({ suite: 'packaging', checks: jsonFiles.length + 3 + 9 + 5 + 1 }, null, 2)}\n`)
