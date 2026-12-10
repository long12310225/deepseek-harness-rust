#!/usr/bin/env node
import { createHash } from 'node:crypto'
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const VERSION_PATTERN = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/

const CLI_PLATFORMS = {
  'linux-x64': { os: 'linux', cpu: 'x64', target: 'x86_64-unknown-linux-musl', binary: 'dsh' },
  'linux-arm64': { os: 'linux', cpu: 'arm64', target: 'aarch64-unknown-linux-musl', binary: 'dsh' },
  'darwin-x64': { os: 'darwin', cpu: 'x64', target: 'x86_64-apple-darwin', binary: 'dsh' },
  'darwin-arm64': { os: 'darwin', cpu: 'arm64', target: 'aarch64-apple-darwin', binary: 'dsh' },
  'win32-x64': { os: 'win32', cpu: 'x64', target: 'x86_64-pc-windows-msvc', binary: 'dsh.exe' },
}

const DESKTOP_PLATFORMS = {
  'darwin-arm64': { os: 'darwin', cpu: 'arm64', target: 'mac-arm64' },
  'darwin-x64': { os: 'darwin', cpu: 'x64', target: 'mac-x64' },
  'win32-x64': { os: 'win32', cpu: 'x64', target: 'win-x64' },
  'linux-x64': { os: 'linux', cpu: 'x64', target: 'linux-x64' },
}

function fail(message) {
  process.stderr.write(`stage-npm: ${message}\n`)
  process.exit(1)
}

function note(message) {
  process.stdout.write(`stage-npm: ${message}\n`)
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'))
}

function writeJson(path, value) {
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`)
}

function copy(source, destination, mode) {
  mkdirSync(dirname(destination), { recursive: true })
  copyFileSync(source, destination)
  if (mode !== undefined) chmodSync(destination, mode)
}

function copyTree(source, destination) {
    if (!existsSync(source)) return;
    mkdirSync(destination, { recursive: true });
    for (const entry of readdirSync(source, { withFileTypes: true })) {
        const from = join(source, entry.name);
        const to = join(destination, entry.name);
        if (entry.isDirectory()) copyTree(from, to);
        else copy(from, to);
    }
}

function copyLegal(destination) {
  for (const file of ['LICENSE', 'NOTICE']) {
    const source = join(REPO_ROOT, file)
    if (existsSync(source)) copy(source, join(destination, file))
  }
}

function writeCliPlatformReadme(destination, platform) {
  const label = platform.replace('-', ' ')
  writeFileSync(join(destination, 'README.md'), `# dsh-cli-${platform}

Native ${label} binary for [\`dsh-cli-rust\`](https://www.npmjs.com/package/dsh-cli-rust).

This package is an internal platform payload. Install the main package instead:

\`\`\`sh
npm install -g dsh-cli-rust
\`\`\`

Do not install this package directly unless you are debugging optional
dependency resolution. The main package's \`bin/dsh.js\` selects this binary
from \`process.platform\` and \`process.arch\`.

- Source: <https://github.com/long12310225/deepseek-harness-rust>
- Issues: <https://github.com/long12310225/deepseek-harness-rust/issues>
- License: MIT
`)
}

function writeDesktopPlatformReadme(destination, platform) {
  const label = platform.replace('-', ' ')
  writeFileSync(join(destination, 'README.md'), `# dsh-desktop-app-rust-${platform}

${label} desktop installer payload for
[\`dsh-desktop-app-rust\`](https://www.npmjs.com/package/dsh-desktop-app-rust).

This package is an internal platform payload. Install the main package instead:

\`\`\`sh
npm install -g dsh-desktop-app-rust
dsh-desktop install
\`\`\`

Do not install this package directly unless you are debugging optional
dependency resolution. Install \`dsh-desktop-app-rust\` first so the main
package's postinstall can select the payload for the current platform.

- Source: <https://github.com/long12310225/deepseek-harness-rust>
- Issues: <https://github.com/long12310225/deepseek-harness-rust/issues>
- License: MIT
`)
}

function versionFromArguments(value) {
  const version = value ?? readJson(join(REPO_ROOT, 'package.json')).version
  if (typeof version !== 'string' || !VERSION_PATTERN.test(version)) {
    fail(`invalid version ${JSON.stringify(version)}`)
  }
  return version
}

function platformConfiguration(platform, kind) {
  const table = kind === 'cli' ? CLI_PLATFORMS : DESKTOP_PLATFORMS
  const configuration = table[platform]
  if (configuration === undefined) {
    fail(`unknown ${kind} platform ${JSON.stringify(platform)}; expected ${Object.keys(table).join(', ')}`)
  }
  return configuration
}

function stageCliPlatform(options) {
  const configuration = platformConfiguration(options.platform, 'cli')
  const target = options.target ?? configuration.target
  const binary = resolve(
    process.cwd(),
    options.binary ?? join('target', target, 'release', configuration.binary),
  )
  if (!existsSync(binary)) fail(`binary not found: ${binary}`)
  const platformPackage = `dsh-cli-${options.platform}`
  const destination = join(options.dest, platformPackage)
  rmSync(destination, { recursive: true, force: true })
  mkdirSync(join(destination, 'bin'), { recursive: true })
  const executable = join('bin', configuration.binary)
  copy(binary, join(destination, executable), 0o755)

  if (options['web-host'] !== undefined) {
    const webHost = resolve(process.cwd(), options['web-host']);
    if (!existsSync(webHost)) fail(`web host not found: ${webHost}`);
    copy(webHost, join(destination, 'bin', options.platform === 'win32-x64' ? 'dsh-web-host.exe' : 'dsh-web-host'), 0o755);
  }

  if (options.platform === 'win32-x64') {
    const runner = resolve(
      process.cwd(),
      options['acl-run'] ?? join('target', target, 'release', 'windows-acl-run.exe'),
    )
    if (!existsSync(runner)) fail(`windows-acl-run.exe not found: ${runner}`)
    copy(runner, join(destination, 'bin', 'windows-acl-run.exe'), 0o755)
  }

  writeCliPlatformReadme(destination, options.platform)
  writeJson(join(destination, 'package.json'), {
    name: platformPackage,
    version: options.version,
    description: `DeepSeek Harness CLI native binary for ${options.platform}.`,
    license: 'MIT',
    repository: {
      type: 'git',
      url: 'git+https://github.com/long12310225/deepseek-harness-rust.git',
      directory: 'npm/cli',
    },
    homepage: 'https://github.com/long12310225/deepseek-harness-rust',
    bugs: { url: 'https://github.com/long12310225/deepseek-harness-rust/issues' },
    author: 'DeepSeek Harness Rust contributors',
    keywords: ['deepseek', 'harness', 'cli', 'binary', configuration.os, configuration.cpu],
    os: [configuration.os],
    cpu: [configuration.cpu],
    files: ['bin', 'README.md', 'LICENSE', 'NOTICE'],
    preferUnplugged: true,
  })
  copyLegal(destination)
  note(`staged ${platformPackage} ${options.version} (${executable})`)
}

function stageCliMain(options) {
  const template = readJson(join(REPO_ROOT, 'npm/cli/package.json'))
  const destination = join(options.dest, 'dsh-cli-rust')
  rmSync(destination, { recursive: true, force: true })
  mkdirSync(join(destination, 'bin'), { recursive: true })
  copy(join(REPO_ROOT, 'npm/cli/bin/dsh.js'), join(destination, 'bin/dsh.js'), 0o755)
  const optionalDependencies = {}
  for (const platform of Object.keys(CLI_PLATFORMS)) optionalDependencies[`dsh-cli-${platform}`] = options.version
  delete template.private
  template.version = options.version
  template.optionalDependencies = optionalDependencies
  writeJson(join(destination, 'package.json'), template)
  copyTree(join(REPO_ROOT, 'vendor/dsh-frontend/dist'), join(destination, 'web'))
  copyTree(join(REPO_ROOT, 'sidecar/plugin-host/dist'), join(destination, 'sidecar'))
  const readme = join(REPO_ROOT, 'npm/cli/README.md')
  if (existsSync(readme)) copy(readme, join(destination, 'README.md'))
  copyLegal(destination)
  note(`staged dsh-cli-rust ${options.version}`)
}

function desktopArtifact(directory, platform) {
  const files = readdirSync(directory).filter((name) => statSync(join(directory, name)).isFile())
  const choose = (patterns) => {
    for (const pattern of patterns) {
      const match = files.find((name) => pattern.test(name))
      if (match !== undefined) return match
    }
    return undefined
  }
  switch (platform.split('-')[0]) {
    case 'darwin': {
      const archive = choose([/\.app\.tar\.gz$/u])
      if (archive !== undefined) return { file: archive, kind: 'app-tar-gz' }
      const dmg = choose([/\.dmg$/u])
      if (dmg !== undefined) return { file: dmg, kind: 'dmg' }
      return undefined
    }
    case 'win32': {
      const setup = choose([/-setup\.exe$/u])
      return setup === undefined ? undefined : { file: setup, kind: 'nsis' }
    }
    case 'linux': {
      const deb = choose([/\.deb$/u])
      if (deb !== undefined) return { file: deb, kind: 'deb' }
      const appimage = choose([/\.AppImage$/u])
      return appimage === undefined ? undefined : { file: appimage, kind: 'appimage' }
    }
    default:
      return undefined
  }
}

function stageDesktopPlatform(options) {
  const configuration = platformConfiguration(options.platform, 'desktop')
  const artifactsDirectory = resolve(process.cwd(), options.artifacts)
  if (!existsSync(artifactsDirectory)) fail(`artifacts directory not found: ${artifactsDirectory}`)
  const selected = desktopArtifact(artifactsDirectory, options.platform)
  if (selected === undefined) {
    fail(`no desktop installer for ${options.platform} in ${artifactsDirectory}`)
  }
  const platformPackage = `dsh-desktop-app-rust-${options.platform}`
  const destination = join(options.dest, `desktop-${options.platform}`)
  rmSync(destination, { recursive: true, force: true })
  mkdirSync(join(destination, 'artifacts'), { recursive: true })
  const source = join(artifactsDirectory, selected.file)
  const stored = join('artifacts', basename(selected.file))
  copy(source, join(destination, stored))
  const contents = readFileSync(source)
  const manifest = {
    version: options.version,
    platform: options.platform,
    artifacts: [{
      file: stored,
      kind: selected.kind,
      size: contents.length,
      sha256: createHash('sha256').update(contents).digest('hex'),
    }],
  }
  writeJson(join(destination, 'install.json'), manifest)
  writeDesktopPlatformReadme(destination, options.platform)
  writeJson(join(destination, 'package.json'), {
    name: platformPackage,
    version: options.version,
    description: `DeepSeek Harness desktop installer for ${options.platform}.`,
    license: 'MIT',
    repository: {
      type: 'git',
      url: 'git+https://github.com/long12310225/deepseek-harness-rust.git',
      directory: 'npm/desktop',
    },
    homepage: 'https://github.com/long12310225/deepseek-harness-rust',
    bugs: { url: 'https://github.com/long12310225/deepseek-harness-rust/issues' },
    author: 'DeepSeek Harness Rust contributors',
    keywords: ['deepseek', 'harness', 'desktop', 'tauri', configuration.os, configuration.cpu],
    os: [configuration.os],
    cpu: [configuration.cpu],
    files: ['artifacts', 'install.json', 'README.md', 'LICENSE', 'NOTICE'],
  })
  copyLegal(destination)
  note(`staged ${platformPackage} ${options.version} (${selected.file})`)
}

function stageDesktopMain(options) {
  const template = readJson(join(REPO_ROOT, 'npm/desktop/package.json'))
  const destination = join(options.dest, 'dsh-desktop-app-rust')
  rmSync(destination, { recursive: true, force: true })
  copy(join(REPO_ROOT, 'npm/desktop/bin/dsh-desktop.js'), join(destination, 'bin/dsh-desktop.js'), 0o755)
  copy(join(REPO_ROOT, 'npm/desktop/install.mjs'), join(destination, 'install.mjs'))
  const icon = join(REPO_ROOT, 'desktop/src-tauri/icons/icon.png')
  if (!existsSync(icon)) fail(`icon not found: ${icon}`)
  copy(icon, join(destination, 'assets/icon.png'))
  const optionalDependencies = {}
  for (const platform of Object.keys(DESKTOP_PLATFORMS)) {
    optionalDependencies[`dsh-desktop-app-rust-${platform}`] = options.version
  }
  delete template.private
  template.version = options.version
  template.optionalDependencies = optionalDependencies
  writeJson(join(destination, 'package.json'), template)
  const readme = join(REPO_ROOT, 'npm/desktop/README.md')
  if (existsSync(readme)) copy(readme, join(destination, 'README.md'))
  copyLegal(destination)
  note(`staged dsh-desktop-app-rust ${options.version}`)
}

function main() {
  let parsed
  try {
    parsed = parseArgs({
      args: process.argv.slice(2),
      allowPositionals: true,
      options: {
        target: { type: 'string' },
        platform: { type: 'string' },
        binary: { type: 'string' },
        artifacts: { type: 'string' },
        'acl-run': { type: 'string' },
        'web-host': { type: 'string' },
        dest: { type: 'string' },
        version: { type: 'string' },
        help: { type: 'boolean', default: false },
      },
    })
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error))
  }
  if (parsed.values.help || parsed.positionals.length === 0) {
    process.stdout.write(`Usage: stage-npm.mjs <command> [options]

Commands:
  cli-platform       Stage one dsh-cli-<platform> package.
  cli-main           Stage the dsh-cli-rust package with optional dependencies.
  desktop-platform   Stage one dsh-desktop-app-rust-<platform> package.
  desktop-main       Stage the dsh-desktop-app-rust package.

Options:
  --platform <slug>  Platform package suffix.
  --target <target>  Cargo target triple (cli-platform).
  --binary <path>    Binary to stage (cli-platform).
  --acl-run <path>   windows-acl-run.exe (cli-platform, win32-x64).
  --web-host <path>  dsh-web-host binary (cli-platform).
  --artifacts <dir>  Built desktop installers (desktop-platform).
  --dest <dir>       Output directory. Default: dist/npm.
  --version <semver> Package version. Default: package.json version.
`)
    return
  }
  const command = parsed.positionals[0]
  const version = versionFromArguments(parsed.values.version)
  const options = {
    ...parsed.values,
    version,
    dest: resolve(process.cwd(), parsed.values.dest ?? 'dist/npm'),
  }
  switch (command) {
    case 'cli-platform':
      if (options.platform === undefined) fail('cli-platform needs --platform')
      stageCliPlatform(options)
      break
    case 'cli-main':
      stageCliMain(options)
      break
    case 'desktop-platform':
      if (options.platform === undefined) fail('desktop-platform needs --platform')
      if (options.artifacts === undefined) fail('desktop-platform needs --artifacts')
      stageDesktopPlatform(options)
      break
    case 'desktop-main':
      stageDesktopMain(options)
      break
    default:
      fail(`unknown command ${JSON.stringify(command)} (try --help)`)
  }
}

export { CLI_PLATFORMS, DESKTOP_PLATFORMS }

if (import.meta.main) main()
