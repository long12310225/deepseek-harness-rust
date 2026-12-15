// Verify every pin of the oracle target version across the repository.
//
// Usage:
//   node compat/parity/check-pin.mjs
//   node compat/parity/check-pin.mjs --json
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const ORACLE = '/home/long/work/github/deepseek-harness'
const args = new Set(process.argv.slice(2))

const versionFile = readFileSync(join(ROOT, 'VERSION.md'), 'utf8')
const readPin = (key) => versionFile.match(new RegExp(`^${key} = (.+)$`, 'm'))?.[1]?.trim()
const version = readPin('upstream_version')
const commit = readPin('upstream_commit')
if (!version || !commit) {
  process.stderr.write('VERSION.md is missing upstream_version/upstream_commit\n')
  process.exit(2)
}

const errors = []
function check(label, actual, expected) {
  if (actual !== expected) errors.push(`${label}: expected ${expected}, got ${actual ?? '(missing)'}`)
}

function readJson(path, label) {
  try {
    return JSON.parse(readFileSync(path, 'utf8'))
  } catch (error) {
    errors.push(`${label}: cannot read ${path}: ${error.message}`)
    return null
  }
}

const frontend = readJson(join(ROOT, 'vendor/dsh-frontend/package.json'), 'frontend package.json')
if (frontend) check('vendor/dsh-frontend version', frontend.version, version)

const frontendDist = join(ROOT, 'vendor/dsh-frontend/dist')
if (!existsSync(join(frontendDist, 'index.html'))) errors.push('vendor/dsh-frontend/dist/index.html is missing')
const modulesPath = join(frontendDist, 'client-modules.json')
if (!existsSync(modulesPath)) {
  errors.push('vendor/dsh-frontend/dist/client-modules.json is missing')
} else {
  const modules = readJson(modulesPath, 'client-modules.json')
  if (!Array.isArray(modules?.rows) || modules.rows.length === 0) {
    errors.push('vendor/dsh-frontend/dist/client-modules.json has no client module rows')
  }
}

const oracleTool = readJson(join(ROOT, 'tools/oracle/package.json'), 'tools/oracle package.json')
if (oracleTool) check('tools/oracle @deepseek-ai/dsh', oracleTool.dependencies?.['@deepseek-ai/dsh'], version)
const mockLlm = readJson(join(ROOT, 'tools/mock-llm/package.json'), 'tools/mock-llm package.json')
if (mockLlm) check('tools/mock-llm dsh-llm-mock-server', mockLlm.dependencies?.['@deepseek-ai/dsh-llm-mock-server'], version)

const official = readJson(join(ROOT, 'parity/official-packages.json'), 'official-packages.json')
if (official) {
  check('parity/official-packages oracle.version', official.oracle?.version, version)
  check('parity/official-packages oracle.commit', official.oracle?.commit, commit)
}

const sidecar = readJson(join(ROOT, 'sidecar/plugin-host/package.json'), 'sidecar package.json')
if (sidecar && existsSync(ORACLE)) {
  for (const [pkg, vendor] of [
    ['@deepseek-ai/cordis', 'vendor/cordis/package.json'],
    ['@deepseek-ai/cordis-plugin-loader', 'vendor/loader/package.json'],
    ['@deepseek-ai/cordis-plugin-include', 'vendor/include/package.json'],
    ['@deepseek-ai/cordis-plugin-group', 'vendor/group/package.json'],
  ]) {
    const oraclePkg = readJson(join(ORACLE, vendor), `oracle ${vendor}`)
    if (oraclePkg && sidecar.dependencies?.[pkg]) {
      const expected = oraclePkg.version
      const actual = sidecar.dependencies[pkg]
      if (actual !== expected && actual !== `^${expected}` && actual !== `~${expected}`) {
        errors.push(`sidecar ${pkg}: expected ${expected}, got ${actual}`)
      }
    }
  }
}

function walk(dir, output = []) {
  if (!existsSync(dir)) return output
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'target' || entry.name === 'dist' || entry.name === '.git') continue
    const path = join(dir, entry.name)
    if (entry.isDirectory()) walk(path, output)
    else if (entry.isFile() && entry.name.endsWith('.rs')) output.push(path)
  }
  return output
}

const constantPattern = /const\s+(?:PRODUCT_VERSION|HARNESS_VERSION)\s*:\s*&str\s*=\s*"([^"]+)"/g
for (const root of ['crates', 'desktop/src-tauri/src']) {
  for (const file of walk(join(ROOT, root))) {
    const source = readFileSync(file, 'utf8')
    for (const match of source.matchAll(constantPattern)) {
      const relative = file.slice(ROOT.length + 1)
      if (match[1] !== version) errors.push(`${relative}: version constant is ${match[1]}, expected ${version}`)
    }
  }
}

const report = {
  oracle: { version, commit },
  ok: errors.length === 0,
  errors,
}
if (args.has('--json')) process.stdout.write(`${JSON.stringify(report, null, 2)}\n`)
else if (errors.length === 0) process.stdout.write(`pin check: ${version} @ ${commit} — ok\n`)
else {
  process.stdout.write(`pin check: ${version} @ ${commit} — ${errors.length} mismatch(es)\n`)
  for (const error of errors) process.stdout.write(`  - ${error}\n`)
}
process.exit(errors.length === 0 ? 0 : 1)
