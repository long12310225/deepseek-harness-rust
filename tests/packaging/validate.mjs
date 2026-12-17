#!/usr/bin/env node
// Packaging configuration gate: the same static checks CI runs before a
// release, collected in one script the full test runner can invoke.
import { existsSync, readFileSync } from 'node:fs'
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
  'desktop/src-tauri/tauri.linux.conf.json',
  'desktop/src-tauri/tauri.updater.conf.json',
  'desktop/src-tauri/tauri.sidecar.conf.json',
  'npm/cli/package.json',
  'npm/desktop/package.json',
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

const desktopFile = readFileSync(join(REPO_ROOT, 'desktop/src-tauri/linux/deepseek-harness.desktop.hbs'), 'utf8')
for (const token of ['{{categories}}', '{{exec}}', '{{icon}}', '{{name}}', 'Icon={{icon}}', 'StartupWMClass=dsh-desktop-app', 'MimeType=x-scheme-handler/dsh;', 'Exec={{exec}} %U']) {
  check(`linux desktop entry ${token}`, desktopFile.includes(token))
}
for (const script of ['verify-release.sh', 'package-linux.sh', 'publish-release.sh']) {
  const shellLint = spawnSync('bash', ['-n', join(REPO_ROOT, 'scripts', script)], { encoding: 'utf8' })
  check(`${script} parses`, shellLint.status === 0, shellLint.stderr)
}

const pngSize = (file) => {
  const bytes = readFileSync(join(REPO_ROOT, file))
  if (bytes.toString('ascii', 1, 4) !== 'PNG') throw new Error(`${file} is not a PNG`)
  return [bytes.readUInt32BE(16), bytes.readUInt32BE(20)]
}
for (const [file, size] of [
  ['desktop/src-tauri/icons/32x32.png', 32],
  ['desktop/src-tauri/icons/128x128.png', 128],
  ['desktop/src-tauri/icons/128x128@2x.png', 256],
  ['desktop/src-tauri/icons/icon.png', 512],
]) {
  try {
    check(`icon ${file} is ${size}x${size}`, pngSize(file).every((dimension) => dimension === size), pngSize(file))
  } catch (error) {
    check(`icon ${file}`, false, String(error))
  }
}
const shellSource = readFileSync(join(REPO_ROOT, 'desktop/src-tauri/src/shell.rs'), 'utf8')
check('the window applies the bundle icon', shellSource.includes('builder.icon(icon.clone())'))
check('Linux uses the custom titlebar', shellSource.includes('custom_titlebar_script') && shellSource.includes('.decorations(state.platform != Platform::Linux)'))

const base = JSON.parse(readFileSync(join(REPO_ROOT, 'desktop/src-tauri/tauri.conf.json'), 'utf8'))
const sidecarConfig = JSON.parse(readFileSync(join(REPO_ROOT, 'desktop/src-tauri/tauri.sidecar.conf.json'), 'utf8'))
const linux = JSON.parse(readFileSync(join(REPO_ROOT, 'desktop/src-tauri/tauri.linux.conf.json'), 'utf8'))
const rootPackage = JSON.parse(readFileSync(join(REPO_ROOT, 'package.json'), 'utf8'))
const sidecarPackage = JSON.parse(readFileSync(join(REPO_ROOT, 'sidecar/plugin-host/package.json'), 'utf8'))
const cargoToml = readFileSync(join(REPO_ROOT, 'Cargo.toml'), 'utf8')
const cargoVersion = /^\[workspace\.package\][\s\S]*?^version = "([^"]+)"/m.exec(cargoToml)?.[1]
check(
  'the release version agrees across manifests',
  rootPackage.version === base.version && base.version === sidecarPackage.version && base.version === cargoVersion,
  { root: rootPackage.version, tauri: base.version, sidecar: sidecarPackage.version, cargo: cargoVersion },
)
check('the deb recommends Node 24', (linux.bundle?.linux?.deb?.recommends ?? []).some((value) => /nodejs/.test(value)))
check('the deb bundles the plugin sidecar', String(sidecarConfig.bundle?.resources?.['../../dist/sidecar'] ?? '') === 'sidecar/plugin-host')
check('package:deb is a one-command script', rootPackage.scripts?.['package:deb'] === 'bash scripts/package-linux.sh')
check('release:github is a one-command script', rootPackage.scripts?.['release:github'] === 'bash scripts/publish-release.sh')

const frontendModules = JSON.parse(
  readFileSync(join(REPO_ROOT, 'vendor/dsh-frontend/dist/client-modules.json'), 'utf8'),
)
const moduleRows = frontendModules.rows ?? []
const reactRowIndex = moduleRows.findIndex((row) => row.id === '@deepseek-ai/dsh-client-ui-react')
const rendererRowIndex = moduleRows.findIndex((row) => row.id === '@deepseek-ai/dsh-client-ui-renderer')
check(
  'vendored frontend loads the React module before the renderer',
  reactRowIndex >= 0 && rendererRowIndex >= 0 && reactRowIndex < rendererRowIndex,
  { reactRowIndex, rendererRowIndex },
)
for (const chunk of [
  'client.js',
  'client.react.js',
  'client.react-jsx-runtime.js',
  'client.react-dom.js',
  'client.react-dom-client.js',
  'client.react-virtual.js',
  'client.rolldown-runtime.js',
]) {
  const file = join(
    REPO_ROOT,
    'vendor/dsh-frontend/dist/client-modules/deepseek-ai+dsh-client-ui-react',
    chunk,
  )
  check(`vendored React module has ${chunk}`, existsSync(file), file)
}
const apiGatewayBundle = readFileSync(
  join(REPO_ROOT, 'vendor/dsh-frontend/dist/client-modules/deepseek-ai+dsh-api-gateway/client.js'),
  'utf8',
)
check(
  'vendored api gateway accepts omitted optional trailing arguments',
  apiGatewayBundle.includes('p.acceptsUndefined===true?count:index+1'),
)
const apiRemotesBundle = readFileSync(
  join(REPO_ROOT, 'vendor/dsh-frontend/dist/client-modules/deepseek-ai+dsh-api-remotes/client.js'),
  'utf8',
)
check(
  'vendored api remotes keeps the legacy session/modelCatalog alias',
  apiRemotesBundle.includes('__legacyContributions') &&
    apiRemotesBundle.includes('session/modelCatalog'),
)
check(
  'Linux CUA provider package is shipped with the workspace',
  existsSync(join(REPO_ROOT, 'sidecar/cua-linux/package.json')) &&
    existsSync(join(REPO_ROOT, 'sidecar/cua-linux/lib/index.js')) &&
    existsSync(join(REPO_ROOT, 'sidecar/cua-linux/native/bin/linux-x64/dsh-cua-linux')),
)
check(
  'sidecar depends on the Linux CUA provider',
  String(sidecarPackage.dependencies?.['@deepseek-ai/dsh-cua-linux'] ?? '').startsWith('file:'),
)

if (failures.length > 0) {
  for (const failure of failures) process.stderr.write(`packaging FAIL ${failure.name}: ${failure.detail ?? ''}\n`)
  process.exit(1)
}
process.stdout.write(`${JSON.stringify({ suite: 'packaging', failures: failures.length }, null, 2)}\n`)
