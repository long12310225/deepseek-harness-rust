// Regenerate the official package, Remote declaration, Rust endpoint, and parity
// matrix snapshots from the pinned oracle and this checkout.
//
// Usage:
//   node compat/parity/refresh-official.mjs
//   node compat/parity/refresh-official.mjs --oracle /path/to/deepseek-harness
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const ORACLE = process.argv.includes('--oracle')
  ? resolve(process.argv[process.argv.indexOf('--oracle') + 1])
  : '/home/long/work/github/deepseek-harness'

const versionFile = readFileSync(join(ROOT, 'VERSION.md'), 'utf8')
const readPin = (key) => versionFile.match(new RegExp(`^${key} = (.+)$`, 'm'))?.[1]?.trim()
const version = readPin('upstream_version')
const commit = readPin('upstream_commit')
if (!version || !commit) throw new Error('VERSION.md is missing upstream_version/upstream_commit')

function readJson(file) {
  return JSON.parse(readFileSync(file, 'utf8'))
}

function expandSegments(base, segments) {
  if (segments.length === 0) return existsSync(join(base, 'package.json')) ? [base] : []
  const [head, ...tail] = segments
  if (head === '*') {
    if (!existsSync(base)) return []
    return readdirSync(base, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .flatMap((entry) => expandSegments(join(base, entry.name), tail))
  }
  return expandSegments(join(base, head), tail)
}

function expandWorkspace(pattern) {
  return expandSegments(ORACLE, pattern.split('/'))
}

function officialPackages() {
  const manifest = readJson(join(ORACLE, 'package.json'))
  const dirs = new Set()
  for (const pattern of manifest.workspaces ?? []) {
    for (const dir of expandWorkspace(pattern)) dirs.add(dir)
  }
  const rows = new Map()
  for (const dir of [...dirs].sort()) {
    const pkg = readJson(join(dir, 'package.json'))
    if (typeof pkg.name !== 'string' || !pkg.name.startsWith('@deepseek-ai/')) continue
    if (rows.has(pkg.name)) continue
    rows.set(pkg.name, {
      name: pkg.name,
      version: pkg.version ?? null,
      description: pkg.description ?? '',
      booted: pkg.dsh?.client?.platform === 'web',
      dsh: pkg.dsh ?? null,
    })
  }
  return [...rows.values()].sort((a, b) => a.name.localeCompare(b.name))
}

function walkTs(directory, output = []) {
  if (!existsSync(directory)) return output
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'lib' || entry.name === 'dist' || entry.name === 'tests') continue
    const path = join(directory, entry.name)
    if (entry.isDirectory()) walkTs(path, output)
    else if (entry.isFile() && entry.name.endsWith('.ts') && !entry.name.endsWith('.d.ts')) output.push(path)
  }
  return output
}

function officialRemotes() {
  const apiRoot = join(ORACLE, 'packages/api')
  const result = {}
  for (const entry of readdirSync(apiRoot, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue
    const dir = join(apiRoot, entry.name)
    const pkg = readJson(join(dir, 'package.json'))
    if (!pkg.name?.startsWith('@deepseek-ai/')) continue
    const methods = new Set()
    for (const file of walkTs(join(dir, 'src'))) {
      const source = readFileSync(file, 'utf8')
      for (const match of source.matchAll(/@Remote\(\s*['"]([A-Za-z][A-Za-z0-9_]*)['"]\s*\)/g)) {
        methods.add(match[1])
      }
      for (const match of source.matchAll(/@Remote(?:\s*\([^)]*\))?\s*\n\s*(?:async\s+)?(?:function\s+)?\*?\s*([A-Za-z][A-Za-z0-9_]*)\s*\(/g)) {
        methods.add(match[1])
      }
    }
    result[pkg.name.replace('@deepseek-ai/', '')] = [...methods].sort()
  }
  return Object.fromEntries(Object.entries(result).sort(([a], [b]) => a.localeCompare(b)))
}

function rustEndpoints() {
  const src = join(ROOT, 'crates/dsh-web/src')
  const endpoints = new Set()
  for (const entry of readdirSync(src, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.rs')) continue
    const source = readFileSync(join(src, entry.name), 'utf8')
    for (const match of source.matchAll(/endpoint:\s*"([^"]+)"/g)) endpoints.add(match[1])
    for (const match of source.matchAll(/const [A-Z_]*ENDPOINT[^=]*=\s*"([^"]+)"/g)) endpoints.add(match[1])
  }
  return [...endpoints].sort()
}

function write(path, value) {
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`)
}

const packages = officialPackages()
write(join(ROOT, 'parity/official-packages.json'), {
  oracle: { version, commit },
  packages,
})
write(join(ROOT, 'parity/official-remotes.json'), officialRemotes())
write(join(ROOT, 'parity/port-endpoints.json'), {
  note: 'Endpoint literals in crates/dsh-web/src; dynamic plugin namespaces are resolved at runtime.',
  endpoints: rustEndpoints(),
})
console.log(`official packages: ${packages.length}`)
console.log(`official remote packages: ${Object.keys(officialRemotes()).length}`)
console.log(`rust endpoints: ${rustEndpoints().length}`)
