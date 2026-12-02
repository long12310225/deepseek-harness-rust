#!/usr/bin/env node
/**
 * Build the Desktop update feeds from built Tauri artifacts.
 *
 * Oracle: `apps/desktop-publisher/src/desktop-auto-update-environment.mjs`
 * (`desktopUpdateMetadataFilename`: the feed file is named after the channel,
 * `stable.yml`/`nightly.yml` on Windows and `stable-mac.yml`/`nightly-mac.yml`
 * on macOS; there is no `latest.yml` because the oracle never uses
 * electron-builder's default `latest` channel),
 * `apps/desktop-publisher/src/desktop-rollout.ts` (the fields a published feed
 * carries and their validation) and `apps/desktop/scripts/desktop-upload-plan.ts`
 * (which artifacts a target publishes and the absolute `url` the feed ends up
 * with). `apps/desktop/tests/fixtures/update-server.mjs` pins the same wire
 * fields in the fixture feed.
 *
 * The oracle's feed is electron-builder YAML consumed by electron-updater,
 * whose `files[]` entry carries `url`, `size` and `sha512` (base64), plus the
 * legacy top-level `path`/`sha512` aliases and `releaseDate`. A
 * `stagingPercentage` gates a rollout; publication may raise it but never
 * lower it. The Tauri updater consumes a different document (a static
 * `latest.json`, or a dynamic endpoint answering JSON per request), so this
 * script emits both from the same artifacts:
 *
 *   <channel>.yml | <channel>-mac.yml   the oracle's shape, for feed parity,
 *                                       inspection and the eventual server
 *   latest.json                         what the Tauri updater can verify,
 *                                       with the `.sig` content inline
 *
 * Emitting both is deliberate: the YAML is the published contract the oracle
 * serves, and `latest.json` is the only document the Tauri updater understands.
 * A feed server can answer from the YAML; until it exists, `latest.json` makes
 * a static release directory usable.
 *
 * Usage:
 *   node scripts/make-update-feed.mjs --target mac-arm64 --version 0.1.0 \
 *     --channel stable --artifacts target/release/bundle --out dist/feed \
 *     --base-url https://download.deepseek.com/dsh-desk/bin/mac-arm64/stable
 *
 * Exit status is 0 when every feed was written, 1 on any failed validation;
 * diagnostics start with `make-update-feed:`.
 */
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs'
import { basename, join, resolve } from 'node:path'

/** Supported targets. The first three are the oracle's target names; `linux-x64` is the port's own desktop target. */
const TARGETS = {
  'mac-arm64': {
    platform: 'darwin',
    feed: 'mac',
    tauri: 'darwin-aarch64',
    // The Tauri updater archive for a macOS bundle.
    payload: [/\.app\.tar\.gz$/u],
    installers: [/\.dmg$/u],
  },
  'mac-x64': {
    platform: 'darwin',
    feed: 'mac',
    tauri: 'darwin-x86_64',
    payload: [/\.app\.tar\.gz$/u],
    installers: [/\.dmg$/u],
  },
  'win-x64': {
    platform: 'win32',
    feed: 'win',
    tauri: 'windows-x86_64',
    // The NSIS installer is the Windows updater artifact.
    payload: [/-setup\.exe$/u],
    installers: [/\.msi$/u],
  },
  'linux-x64': {
    platform: 'linux',
    feed: 'linux',
    tauri: 'linux-x86_64',
    // Tauri archives the AppImage for the updater; a plain AppImage is
    // accepted from a build that produced only the bundle.
    payload: [/\.AppImage\.tar\.gz$/u, /\.AppImage$/u],
    installers: [/\.deb$/u],
  },
}

const CHANNELS = new Set(['stable', 'nightly'])

/**
 * Feed filename for one channel, the oracle's rule.
 * @param {'win' | 'mac' | 'linux'} platform - Feed platform family.
 * @param {'stable' | 'nightly'} channel - Selected channel.
 * @returns {string} `<channel>.yml` or `<channel>-mac.yml`.
 */
export function feedFilename(platform, channel) {
  return `${channel}${platform === 'mac' ? '-mac' : ''}.yml`
}

/** Report a fatal diagnostic on stderr and exit non-zero. */
function fail(message) {
  process.stderr.write(`make-update-feed: ${message}\n`)
  process.exit(1)
}

/** Report progress on stdout. */
function note(message) {
  process.stdout.write(`make-update-feed: ${message}\n`)
}

const USAGE = `Usage: make-update-feed.mjs --target <target> --version <semver> --channel <channel>
                                --artifacts <dir> --out <dir> [options]

Targets: ${Object.keys(TARGETS).join(', ')}

Options:
  --base-url <url>    Absolute HTTP(S) prefix the artifacts are published under.
                      Encoded YAML paths are absolute; without it the feed
                      names the bare artifact filenames.
  --payload <file>    Update archive to reference instead of discovering it in
                      --artifacts (the published object keeps that basename).
  --signature <file>  Tauri signature for --payload instead of <payload>.sig.
  --notes <text>      Release notes for latest.json.
  --pub-date <iso>    RFC 3339 release timestamp. Default: now.
  --staging <0-100>   Rollout percentage written as stagingPercentage.
  -h, --help          Show this help.
`

/** Read one option's value. */
function value(name, index, argv) {
  const next = argv[index + 1]
  if (next === undefined || next.startsWith('--')) fail(`${name} needs a value`)
  return next
}

/**
 * Parse the command line into options.
 * @param {string[]} argv - Arguments after the executable.
 * @returns {Record<string, string>} Parsed options.
 */
export function parseArguments(argv) {
  const options = {}
  for (let index = 0; index < argv.length; index++) {
    const argument = argv[index]
    switch (argument) {
      case '--target': options.target = value(argument, index, argv); index++; break
      case '--version': options.version = value(argument, index, argv); index++; break
      case '--channel': options.channel = value(argument, index, argv); index++; break
      case '--artifacts': options.artifacts = value(argument, index, argv); index++; break
      case '--out': options.out = value(argument, index, argv); index++; break
      case '--base-url': options.baseUrl = value(argument, index, argv); index++; break
      case '--payload': options.payload = value(argument, index, argv); index++; break
      case '--signature': options.signature = value(argument, index, argv); index++; break
      case '--notes': options.notes = value(argument, index, argv); index++; break
      case '--pub-date': options.pubDate = value(argument, index, argv); index++; break
      case '--staging': options.staging = value(argument, index, argv); index++; break
      case '-h':
      case '--help': options.help = '1'; break
      default: fail(`unknown option: ${argument} (try --help)`)
    }
  }
  return options
}

/**
 * Validate a semantic version the way the oracle validates a feed version.
 * @param {string} version - Candidate version.
 * @returns {string} The version.
 */
export function requireVersion(version) {
  if (typeof version !== 'string' || !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/u.test(version)) {
    fail(`--version ${JSON.stringify(version)} is not a semantic version`)
  }
  return version
}

/**
 * Validate a publication prefix and strip its trailing slash.
 * @param {string} baseUrl - Absolute HTTP(S) URL, optionally with a path.
 * @returns {string} Normalized prefix.
 */
export function requireBaseUrl(baseUrl) {
  let parsed
  try {
    parsed = new URL(baseUrl)
  }
  catch {
    fail(`--base-url ${JSON.stringify(baseUrl)} is not an absolute URL`)
  }
  if ((parsed.protocol !== 'https:' && parsed.protocol !== 'http:')
    || parsed.username !== '' || parsed.password !== '' || parsed.search !== '' || parsed.hash !== '') {
    fail('--base-url must be an absolute HTTP(S) URL without credentials, query, or fragment')
  }
  return `${parsed.origin}${parsed.pathname.replace(/\/+$/u, '')}`
}

/**
 * Digest one file the way electron-updater and the oracle's uploader do.
 * @param {string} path - File to read.
 * @returns {{ filename: string, size: number, sha512: string }} Feed file entry fields.
 */
export function digest(path) {
  const contents = readFileSync(path)
  if (contents.length === 0) fail(`${path} is empty`)
  return { filename: basename(path), size: contents.length, sha512: createHash('sha512').update(contents).digest('base64') }
}

/**
 * Resolve the single artifact matching one pattern.
 * @param {string} directory - Directory to search.
 * @param {RegExp} pattern - Filename pattern.
 * @param {string} label - Human name for diagnostics.
 * @param {boolean} required - Whether a missing match is fatal.
 * @returns {string | undefined} Absolute path.
 */
export function pick(directory, pattern, label, required = true) {
  const matches = readdirSync(directory).filter(name => pattern.test(name)).sort()
  if (matches.length === 1) return join(directory, matches[0])
  if (matches.length === 0) {
    if (!required) return undefined
    fail(`no ${label} in ${directory} (expected one file matching ${pattern})`)
  }
  fail(`${matches.length} ${label} files in ${directory}: ${matches.join(', ')}; pass --payload or publish one target per directory`)
}

/**
 * Resolve the first artifact matching any of one target's payload patterns.
 *
 * The patterns are ordered by preference: a Linux target takes Tauri's
 * `.AppImage.tar.gz` updater archive when the build produced one, and falls
 * back to a plain `.AppImage`.
 * @param {string} directory - Directory to search.
 * @param {RegExp[]} patterns - Filename patterns, most preferred first.
 * @param {string} label - Human name for diagnostics.
 * @returns {string} Absolute path.
 */
export function pickPayload(directory, patterns, label) {
  for (const pattern of patterns) {
    const matches = readdirSync(directory).filter(name => pattern.test(name)).sort()
    if (matches.length === 1) return join(directory, matches[0])
    if (matches.length > 1) {
      fail(`${matches.length} ${label} files in ${directory}: ${matches.join(', ')}; publish one target per directory`)
    }
  }
  fail(`no ${label} in ${directory} (expected one file matching ${patterns.map(String).join(' or ')})`)
}

/**
 * Quote one YAML scalar. The feed only carries strings and integers here, and
 * a JSON string is a valid YAML double-quoted scalar.
 * @param {string | number} text - Scalar to encode.
 * @returns {string} Encoded scalar.
 */
export function yamlScalar(text) {
  return typeof text === 'number' ? String(text) : JSON.stringify(text)
}

/**
 * Render the oracle-shaped feed document.
 * @param {{ version: string, url: string, size: number, sha512: string, releaseDate: string, stagingPercentage?: number }} feed - Feed fields.
 * @returns {string} YAML text.
 */
export function renderFeed(feed) {
  const lines = [
    `version: ${yamlScalar(feed.version)}`,
    'files:',
    `  - url: ${yamlScalar(feed.url)}`,
    `    sha512: ${yamlScalar(feed.sha512)}`,
    `    size: ${feed.size}`,
    `path: ${yamlScalar(feed.url)}`,
    `sha512: ${yamlScalar(feed.sha512)}`,
    `releaseDate: ${yamlScalar(feed.releaseDate)}`,
  ]
  if (feed.stagingPercentage !== undefined) lines.push(`stagingPercentage: ${feed.stagingPercentage}`)
  return `${lines.join('\n')}\n`
}

/**
 * Merge one platform into a static `latest.json` document.
 *
 * A release publishes every platform, and the jobs run one target each, so the
 * document is merged rather than overwritten. Two different versions in one
 * directory are a real inconsistency: the Tauri updater validates the whole
 * file before comparing versions, and a mixed file would offer one platform a
 * different release than another.
 * @param {string} path - Existing `latest.json` path.
 * @param {{ version: string, pubDate: string, notes?: string, platform: string, url: string, signature: string }} update - This target's document fields.
 * @returns {string} Serialized document.
 */
export function mergeLatestJson(path, update) {
  let document
  try {
    document = JSON.parse(readFileSync(path, 'utf8'))
  }
  catch (error) {
    if (error instanceof Error && 'code' in error && error.code === 'ENOENT') document = undefined
    else fail(`cannot read ${path}: ${error instanceof Error ? error.message : String(error)}`)
  }
  if (document !== undefined && document.version !== update.version) {
    fail(`${path} already describes ${JSON.stringify(document.version)}, not ${JSON.stringify(update.version)}; publish one version per directory`)
  }
  const platforms = { ...(document?.platforms ?? {}) }
  platforms[update.platform] = { signature: update.signature, url: update.url }
  const merged = {
    version: update.version,
    ...(document?.notes === undefined && update.notes === undefined ? {} : { notes: update.notes ?? document?.notes }),
    pub_date: update.pubDate,
    platforms: Object.fromEntries(Object.entries(platforms).sort(([left], [right]) => left.localeCompare(right))),
  }
  return `${JSON.stringify(merged, null, 2)}\n`
}

/** Execute the script. */
function main() {
  const options = parseArguments(process.argv.slice(2))
  if (options.help !== undefined) {
    process.stdout.write(USAGE)
    return
  }
  for (const required of ['target', 'version', 'channel', 'artifacts', 'out']) {
    if (options[required] === undefined) fail(`--${required} is required (try --help)`)
  }
  const target = TARGETS[options.target]
  if (target === undefined) fail(`unsupported target ${JSON.stringify(options.target)}; expected one of ${Object.keys(TARGETS).join(', ')}`)
  const version = requireVersion(options.version)
  if (!CHANNELS.has(options.channel)) fail(`--channel ${JSON.stringify(options.channel)} is not stable or nightly`)
  const directory = resolve(options.artifacts)
  let present
  try {
    present = statSync(directory).isDirectory()
  }
  catch (error) {
    fail(`cannot read --artifacts ${directory}: ${error instanceof Error ? error.message : String(error)}`)
  }
  if (!present) fail(`--artifacts ${directory} is not a directory`)
  const staging = options.staging === undefined ? undefined : Number(options.staging)
  if (staging !== undefined && (!Number.isSafeInteger(staging) || staging < 0 || staging > 100)) {
    fail('--staging must be an integer from 0 to 100')
  }
  const pubDate = options.pubDate ?? new Date().toISOString()
  if (Number.isNaN(Date.parse(pubDate))) fail(`--pub-date ${JSON.stringify(pubDate)} is not a timestamp`)
  const baseUrl = options.baseUrl === undefined ? undefined : requireBaseUrl(options.baseUrl)

  const payloadPath = options.payload === undefined
    ? pickPayload(directory, target.payload, `${options.target} update archive`)
    : resolve(options.payload)
  const payload = digest(payloadPath)
  const signaturePath = options.signature === undefined ? `${payloadPath}.sig` : resolve(options.signature)
  let signature
  try {
    signature = readFileSync(signaturePath, 'utf8').trim()
  }
  catch (error) {
    fail(`cannot read the signature ${signaturePath}: ${error instanceof Error ? error.message : String(error)} (an unsigned build has no .sig, and the updater needs the signature content, not a path)`)
  }
  if (signature === '') fail(`${signaturePath} is empty; the updater needs the signature content, not a path`)

  const installers = target.installers
    .map(pattern => pick(directory, pattern, `${options.target} installer`, false))
    .filter(path => path !== undefined)
    .map(path => digest(path))

  // The artifact basenames the port publishes contain spaces (`DeepSeek Harness…`),
  // so every segment is percent-encoded; the oracle's own names never needed it.
  const encodedFilename = encodeURIComponent(payload.filename)
  const url = baseUrl === undefined ? encodedFilename : `${baseUrl}/${encodedFilename}`
  const out = resolve(options.out)
  mkdirSync(out, { recursive: true })

  const feedName = feedFilename(target.feed, options.channel)
  const feedPath = join(out, feedName)
  const feed = renderFeed({
    version,
    url,
    size: payload.size,
    sha512: payload.sha512,
    releaseDate: pubDate,
    stagingPercentage: staging,
  })
  // Validate the merged document before either file is written: a version
  // conflict must leave the directory exactly as it was, not half-published.
  const latestPath = join(out, 'latest.json')
  const latest = mergeLatestJson(latestPath, {
    version,
    pubDate,
    notes: options.notes,
    platform: target.tauri,
    url,
    signature,
  })

  writeFileSync(feedPath, feed)
  note(`wrote ${feedPath} (${options.channel}, ${version}, ${payload.size} bytes, sha512 ${payload.sha512.slice(0, 16)}…)`)
  writeFileSync(latestPath, latest)
  note(`wrote ${latestPath} (${target.tauri})`)

  for (const installer of installers) {
    note(`installer beside the feed: ${installer.filename} (${installer.size} bytes, sha512 ${installer.sha512.slice(0, 16)}…)`)
  }
  if (options.channel === 'stable' && staging !== undefined && staging < 100) {
    note(`rollout limited to ${staging}% of installations; the oracle refuses to lower a published percentage`)
  }
}

if (import.meta.main) main()
