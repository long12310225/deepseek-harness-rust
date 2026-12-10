#!/usr/bin/env node
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { parseArgs } from 'node:util'
import { CLI_PLATFORMS, DESKTOP_PLATFORMS } from './stage-npm.mjs'

const EXPECTED = [
  ...Object.keys(CLI_PLATFORMS).map((platform) => `dsh-cli-${platform}`),
  'dsh-cli-rust',
  ...Object.keys(DESKTOP_PLATFORMS).map((platform) => `dsh-desktop-app-rust-${platform}`),
  'dsh-desktop-app-rust',
]

function fail(message) {
  process.stderr.write(`publish-npm: ${message}\n`)
  process.exit(1)
}

function note(message) {
  process.stdout.write(`publish-npm: ${message}\n`)
}

function readPackages(destination) {
  const packages = []
  for (const entry of readdirSync(destination, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue
    const file = join(destination, entry.name, 'package.json')
    if (!existsSync(file)) continue
    const manifest = JSON.parse(readFileSync(file, 'utf8'))
    packages.push({ directory: join(destination, entry.name), manifest })
  }
  return packages
}

function published(name, version) {
  const result = spawnSync('npm', ['view', `${name}@${version}`, 'version', '--json'], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore'],
  })
  return result.status === 0 && result.stdout.trim() === `"${version}"`
}

function main() {
  let parsed
  try {
    parsed = parseArgs({
      args: process.argv.slice(2),
      allowPositionals: false,
      options: {
        dest: { type: 'string' },
        tag: { type: 'string', default: 'latest' },
        access: { type: 'string', default: 'public' },
        registry: { type: 'string' },
        otp: { type: 'string' },
        provenance: { type: 'boolean', default: false },
        'dry-run': { type: 'boolean', default: false },
        'skip-published': { type: 'boolean', default: false },
        only: { type: 'string', multiple: true },
        group: { type: 'string', default: 'all' },
        help: { type: 'boolean', default: false },
      },
    })
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error))
  }
  if (parsed.values.help) {
    process.stdout.write(`Usage: publish-npm.mjs [options]

Publishes the staged npm packages in dependency order: platform packages
first, then dsh-cli-rust and dsh-desktop-app-rust.

Options:
  --dest <dir>        Staged package root. Default: dist/npm.
  --tag <tag>         npm dist-tag. Default: latest.
  --access <access>   Access for scoped packages. Default: public.
  --registry <url>    npm registry.
  --otp <code>        One-time password.
  --provenance        Publish with provenance (requires OIDC in CI).
  --dry-run           Pack and report without publishing.
  --skip-published    Skip package versions already present in the registry.
  --only <name>       Publish only this package. May be repeated.
  -h, --help          Show this help.
`)
    return
  }

  const destination = resolve(process.cwd(), parsed.values.dest ?? 'dist/npm')
  if (!existsSync(destination)) fail(`staged package root not found: ${destination}`)
  const packages = readPackages(destination)
  const byName = new Map(packages.map((entry) => [entry.manifest.name, entry]))
  const requested = parsed.values.only !== undefined && parsed.values.only.length > 0
    ? new Set(parsed.values.only)
    : undefined

  const group = parsed.values.group
  const groupAllowed = group === 'all'
    ? EXPECTED
    : group === 'cli'
      ? [...Object.keys(CLI_PLATFORMS).map((platform) => `dsh-cli-${platform}`), 'dsh-cli-rust']
      : group === 'desktop'
        ? ['dsh-desktop-app-rust-linux-x64', 'dsh-desktop-app-rust-darwin-x64', 'dsh-desktop-app-rust-darwin-arm64', 'dsh-desktop-app-rust-win32-x64', 'dsh-desktop-app-rust']
        : null
  if (groupAllowed === null) fail(`unknown group ${JSON.stringify(group)}`)

  for (const name of EXPECTED) {
    if (!groupAllowed.includes(name)) continue
    if (requested !== undefined && !requested.has(name)) continue
    if (!byName.has(name)) fail(`missing staged package ${name}`)
  }
  for (const name of requested ?? []) {
    if (!EXPECTED.includes(name)) fail(`unknown package ${name}`)
  }
  const selected = EXPECTED
    .filter((name) => groupAllowed.includes(name))
    .filter((name) => requested === undefined || requested.has(name))
    .map((name) => byName.get(name))
  const versions = new Set(selected.map((entry) => entry.manifest.version))
  if (versions.size !== 1) fail(`staged packages disagree on the version: ${[...versions].join(', ')}`)
  const version = selected[0].manifest.version
  if (selected.some((entry) => entry.manifest.private === true)) fail('a staged package is still private')

  for (const entry of selected) {
    const { name } = entry.manifest
    if (parsed.values['dry-run'] !== true && parsed.values['skip-published'] === true && published(name, version)) {
      note(`skipping ${name}@${version}; already published`)
      continue
    }
    const args = ['publish', entry.directory, `--access=${parsed.values.access}`, `--tag=${parsed.values.tag}`]
    if (parsed.values.registry !== undefined) args.push(`--registry=${parsed.values.registry}`)
    if (parsed.values.otp !== undefined) args.push(`--otp=${parsed.values.otp}`)
    if (parsed.values.provenance === true) args.push('--provenance')
    if (parsed.values['dry-run'] === true) args.push('--dry-run')
    note(`${parsed.values['dry-run'] === true ? 'would publish' : 'publishing'} ${name}@${version}`)
    const result = spawnSync('npm', args, { stdio: 'inherit' })
    if (result.error !== undefined) fail(`cannot run npm: ${result.error.message}`)
    if (result.status !== 0) fail(`npm publish failed for ${name}@${version}`)
  }
}

main()
