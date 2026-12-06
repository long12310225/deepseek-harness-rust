#!/usr/bin/env node
// Oracle-vs-Rust Remote endpoint audit.
//
// The vendored client's `dsh-api-remotes` bundle carries the generated
// descriptor table for every `@Remote` method the client can call:
//
//     "namespace/method":{service:`…`,description:`…`,invocation:…}
//
// That table is the client's exact contract (it is generated from the pinned
// oracle), so it is the authoritative "required" set. The Rust host exposes its
// endpoints as `endpoint: "namespace/method"` in `crates/dsh-web/src/*.rs`.
//
// Usage:
//   node compat/parity/audit.mjs                 # human summary + matrix path
//   node compat/parity/audit.mjs --json          # machine report on stdout
//   node compat/parity/audit.mjs --write         # rewrite matrix.json
//   node compat/parity/audit.mjs --check         # exit 1 on any missing endpoint
//   node compat/parity/audit.mjs --check-namespaces directoryPicker,session
//   node compat/parity/audit.mjs --oracle /path/to/deepseek-harness
//
// With `--oracle` the oracle's generated host catalog (`api-catalog.ts`) is
// also read, so the report names its service keys beside the client endpoints.

import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const BUNDLES = join(ROOT, 'vendor/dsh-frontend/dist/client-modules')
const RUST_SRC = join(ROOT, 'crates/dsh-web/src')
const MATRIX = join(ROOT, 'compat/parity/matrix.json')
const VENDOR_MANIFEST = join(ROOT, 'vendor/dsh-frontend/dist/client-modules.json')
const BOOT_SCRIPT = join(ROOT, 'crates/dsh-desktop/src/native/boot.rs')
const CLIENT_SURFACES = join(ROOT, 'crates/dsh-host/src/client_surfaces.rs')

const ENDPOINT_PATTERN = /"([A-Za-z][A-Za-z0-9_.]*\/[A-Za-z][A-Za-z0-9_]*)":\{service:/g
const RUST_ENDPOINT_PATTERN = /endpoint:\s*"([^"]+)"/g
const RUST_ENDPOINT_CONST_PATTERN = /const [A-Z_]*ENDPOINT[^=]*=\s*"([^"]+)"/g

function clientEndpoints() {
  const found = new Set()
  for (const entry of readdirSync(BUNDLES, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue
    const file = join(BUNDLES, entry.name, 'client.js')
    let source
    try {
      source = readFileSync(file, 'utf8')
    } catch {
      continue
    }
    for (const match of source.matchAll(ENDPOINT_PATTERN)) found.add(match[1])
  }
  return [...found].sort()
}

function rustEndpoints() {
  const found = new Set()
  for (const entry of readdirSync(RUST_SRC, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.rs')) continue
    const source = readFileSync(join(RUST_SRC, entry.name), 'utf8')
    for (const match of source.matchAll(RUST_ENDPOINT_PATTERN)) found.add(match[1])
    for (const match of source.matchAll(RUST_ENDPOINT_CONST_PATTERN)) found.add(match[1])
  }
  return [...found].sort()
}

function clientModules() {
  try {
    const document = JSON.parse(readFileSync(VENDOR_MANIFEST, 'utf8'))
    const rows = Array.isArray(document.rows) ? document.rows : []
    return { count: rows.length, ids: rows.map((row) => row.id) }
  } catch {
    return { count: 0, ids: [] }
  }
}

function desktopSurfaces() {
  try {
    const source = readFileSync(CLIENT_SURFACES, 'utf8')
    const constants = new Map(
      [...source.matchAll(/const ([A-Z_]+): &str = "([^"]+)"/g)].map((item) => [item[1], item[2]]),
    )
    const match = source.match(/PRODUCT_SURFACES[^=]*=\s*&\[([^\]]+)\]/s)
    if (match === null) return []
    return [...match[1].matchAll(/"([^"]+)"/g)].map((item) => item[1])
      .concat([...match[1].matchAll(/\b([A-Z_]+)\b/g)].map((item) => constants.get(item[1])).filter(Boolean))
  } catch {
    return []
  }
}

function preloadMembers() {
  try {
    const source = readFileSync(BOOT_SCRIPT, 'utf8')
    const start = source.indexOf('pub fn desktop_api_script')
    const end = start < 0 ? -1 : source.indexOf('\n}\n', start)
    const script = source.slice(start, end < 0 ? undefined : end)
    return [...new Set([...script.matchAll(/api\.([A-Za-z_][A-Za-z0-9_]*)\s*=/g)].map((item) => item[1]))].sort()
  } catch {
    return []
  }
}

function oracleServices(oracle) {
  const file = join(oracle, 'packages/extensions/cordis-host-runner/src/api-catalog.ts')
  let source
  try {
    source = readFileSync(file, 'utf8')
  } catch {
    return []
  }
  return [...new Set([...source.matchAll(/\bkey:\s*'([^']+)'/g)].map((match) => match[1]))].sort()
}

function parseArgs(argv) {
  const options = {
    json: false,
    write: false,
    check: false,
    checkNamespaces: undefined,
    oracle: undefined,
  }
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index]
    if (argument === '--json') options.json = true
    else if (argument === '--write') options.write = true
    else if (argument === '--check') options.check = true
    else if (argument === '--check-namespaces') options.checkNamespaces = (argv[++index] ?? '').split(',').filter(Boolean)
    else if (argument === '--oracle') options.oracle = argv[++index]
    else if (argument === '--help' || argument === '-h') options.help = true
    else throw new Error(`unknown argument ${JSON.stringify(argument)}`)
  }
  return options
}

function namespaceOf(endpoint) {
  return endpoint.split('/')[0]
}

function report(options) {
  const client = clientEndpoints()
  const rust = rustEndpoints()
  const rustSet = new Set(rust)
  const clientSet = new Set(client)
  const missing = client.filter((endpoint) => !rustSet.has(endpoint))
  const unexpected = rust.filter((endpoint) => !clientSet.has(endpoint))
  const servedNamespaces = [...new Set(rust.map(namespaceOf))].sort()
  const missingNamespaces = [...new Set(missing.map(namespaceOf))].sort()
  const document = {
    generatedAt: new Date().toISOString(),
    clientEndpoints: client.length,
    rustEndpoints: rust.length,
    servedNamespaces,
    missingNamespaces,
    missing,
    unexpected,
    clientModules: clientModules(),
    desktopSurfaces: desktopSurfaces(),
    preloadMembers: preloadMembers(),
    endpoints: client.map((endpoint) => ({
      endpoint,
      served: rustSet.has(endpoint),
    })),
    oracleServices: options.oracle === undefined ? undefined : oracleServices(options.oracle),
  }
  return document
}

function printSummary(document) {
  const lines = []
  lines.push(`client endpoints: ${document.clientEndpoints}`)
  lines.push(`rust endpoints:   ${document.rustEndpoints}`)
  lines.push(`missing:          ${document.missing.length}`)
  lines.push(`unexpected:       ${document.unexpected.length}`)
  lines.push(`client core modules: ${document.clientModules.count}`)
  lines.push(`desktop surfaces: ${document.desktopSurfaces.join(', ') || '(none)'}`)
  lines.push(`desktop preload members: ${document.preloadMembers.join(', ') || '(none)'}`)
  lines.push(`served namespaces: ${document.servedNamespaces.join(', ')}`)
  lines.push(`missing namespaces: ${document.missingNamespaces.join(', ') || '(none)'}`)
  if (document.missing.length > 0) {
    lines.push('')
    lines.push('missing endpoints:')
    for (const endpoint of document.missing) lines.push(`  - ${endpoint}`)
  }
  if (document.unexpected.length > 0) {
    lines.push('')
    lines.push('rust-only endpoints (not in the client descriptor table):')
    for (const endpoint of document.unexpected) lines.push(`  + ${endpoint}`)
  }
  if (document.oracleServices !== undefined) {
    lines.push('')
    lines.push(`oracle catalog services: ${document.oracleServices.length}`)
  }
  process.stdout.write(`${lines.join('\n')}\n`)
}

function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    process.stderr.write(`${error.message}\n`)
    process.exit(2)
  }
  if (options.help) {
    process.stdout.write('usage: node compat/parity/audit.mjs [--json] [--write] [--check] [--check-namespaces a,b] [--oracle <dir>]\n')
    return
  }
  const document = report(options)
  if (options.write) {
    writeFileSync(MATRIX, `${JSON.stringify(document, null, 2)}\n`)
  }
  if (options.json) {
    process.stdout.write(`${JSON.stringify(document, null, 2)}\n`)
  } else {
    printSummary(document)
  }
  if (options.check || options.checkNamespaces !== undefined) {
    const namespaces = options.checkNamespaces
    const failing = namespaces === undefined
      ? document.missing
      : document.missing.filter((endpoint) => namespaces.includes(namespaceOf(endpoint)))
    if (failing.length > 0) {
      process.stderr.write(`\n${failing.length} required endpoint(s) missing\n`)
      process.exit(1)
    }
  }
}

main()
