import { spawn, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { delimiter, dirname, join, resolve, sep } from 'node:path'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'

const PACKAGE_NAME = 'dsh-desktop-app-rust'
const APP_NAME = 'DeepSeek Harness'
const APP_BUNDLE = `${APP_NAME}.app`
const require = createRequire(import.meta.url)
const here = dirname(fileURLToPath(import.meta.url))

const USAGE = `Usage: dsh-desktop [command] [options]

Commands:
  install      Install the desktop application for the current user.
  launch       Launch the installed application (default).
  uninstall    Remove the installed application. User data is kept.

Options:
  --force                 Reinstall even when the application is present.
  --if-missing            Skip installation when the application is present.
  --dry-run               Print the selected artifact without installing.
  --no-verify             Skip the SHA-256 check of the packaged artifact.
  --require-signature     Fail when the macOS or Windows signature is not valid.
  --install-root <dir>    Override the per-user installation directory.
  --platform <slug>       Override the platform package (for example linux-x64).
  --quiet                 Suppress progress messages.
  --version               Print this package's version.
  -h, --help              Show this help.
`

function note(message, quiet) {
  if (!quiet) process.stdout.write(`dsh-desktop: ${message}\n`)
}

function fail(message) {
  process.stderr.write(`dsh-desktop: ${message}\n`)
  process.exit(1)
}

function platformSlug(platform = process.platform, arch = process.arch) {
  return `${platform}-${arch}`
}

function platformFamily(platform) {
  return platform.split('-')[0]
}

function executableName(platform) {
  return platformFamily(platform) === 'win32' ? 'deepseek-harness.exe' : 'deepseek-harness'
}

function packageRootFor(platform, explicit) {
  if (explicit !== undefined) return resolve(explicit)
  const packageName = `${PACKAGE_NAME}-${platform}`
  try {
    return dirname(require.resolve(`${packageName}/package.json`))
  } catch {
    throw new Error(
      `no native desktop package for ${platform}; the optional dependency ${packageName} is missing. Reinstall dsh-desktop-app-rust without --ignore-scripts.`,
    )
  }
}

function readManifest(root) {
  const path = join(root, 'install.json')
  let manifest
  try {
    manifest = JSON.parse(readFileSync(path, 'utf8'))
  } catch (error) {
    throw new Error(`cannot read ${path}: ${error instanceof Error ? error.message : String(error)}`)
  }
  if (typeof manifest.version !== 'string') throw new Error(`${path} has no version`)
  if (typeof manifest.platform !== 'string') throw new Error(`${path} has no platform`)
  if (!Array.isArray(manifest.artifacts) || manifest.artifacts.length === 0) {
    throw new Error(`${path} has no artifacts`)
  }
  return manifest
}

function artifactOrder(platform) {
  switch (platformFamily(platform)) {
    case 'darwin': return ['app-tar-gz', 'dmg']
    case 'win32': return ['nsis']
    case 'linux': return ['deb', 'appimage']
    default: throw new Error(`unsupported platform ${platform}`)
  }
}

function selectArtifact(manifest, platform, root) {
  for (const kind of artifactOrder(platform)) {
    const artifact = manifest.artifacts.find((candidate) => candidate.kind === kind)
    if (artifact === undefined) continue
    const path = resolve(root, artifact.file)
    if (path !== root && !path.startsWith(`${root}${sep}`)) {
      throw new Error(`artifact ${artifact.file} escapes ${root}`)
    }
    if (!existsSync(path)) throw new Error(`artifact is missing: ${path}`)
    return { ...artifact, path }
  }
  throw new Error(`the ${platform} package contains no installable artifact (${artifactOrder(platform).join(', ')})`)
}

function sha256(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex')
}

function verifyArtifact(artifact, verify) {
  if (!verify) return
  const actual = sha256(artifact.path)
  if (actual !== artifact.sha256) {
    throw new Error(`checksum mismatch for ${artifact.file}: expected ${artifact.sha256}, got ${actual}`)
  }
  const size = statSync(artifact.path).size
  if (size !== artifact.size) {
    throw new Error(`size mismatch for ${artifact.file}: expected ${artifact.size}, got ${size}`)
  }
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, {
    cwd: options.cwd,
    encoding: 'utf8',
    stdio: options.inherit ? 'inherit' : 'pipe',
  })
  if (result.error !== undefined) throw new Error(`cannot run ${command}: ${result.error.message}`)
  if (result.status !== 0) {
    const detail = options.inherit ? '' : `: ${(result.stderr ?? '').trim()}`
    throw new Error(`${command} exited with ${result.status}${detail}`)
  }
  return result
}

function findApp(root) {
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, entry.name)
    if (entry.isDirectory() && entry.name.endsWith('.app')) return path
  }
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue
    const found = findApp(join(root, entry.name))
    if (found !== undefined) return found
  }
  return undefined
}

function verifyMacSignature(app, requireSignature) {
  if (!requireSignature) return
  run('codesign', ['--verify', '--deep', '--strict', '--verbose=2', app])
  run('spctl', ['--assess', '--type', 'execute', '--verbose=2', app])
}

function verifyWindowsSignature(file, requireSignature) {
  if (!requireSignature) return
  const escaped = file.replaceAll("'", "''")
  const result = run('powershell', [
    '-NoProfile',
    '-NonInteractive',
    '-Command',
    `(Get-AuthenticodeSignature -FilePath '${escaped}').Status`,
  ])
  const status = result.stdout.trim()
  if (status !== 'Valid') throw new Error(`${file} is not validly signed: ${status}`)
}

function appPath(platform, home, installRoot) {
  const root = installRoot ?? (platformFamily(platform) === 'darwin' ? join(home, 'Applications') : home)
  return join(root, APP_BUNDLE)
}

function defaultLinuxRoot(home) {
  return join(home, '.local', 'opt', 'deepseek-harness')
}

function windowsCandidates(home, installRoot) {
  if (installRoot !== undefined) return [join(installRoot, executableName('win32'))]
  const local = process.env.LOCALAPPDATA ?? join(home, 'AppData', 'Local')
  const programFiles = process.env.ProgramFiles ?? 'C:\\Program Files'
  return [
    join(local, 'Programs', APP_NAME, executableName('win32')),
    join(local, APP_NAME, executableName('win32')),
    join(programFiles, APP_NAME, executableName('win32')),
  ]
}

export function installedExecutable(platform = platformSlug(), home = homedir(), installRoot) {
  switch (platformFamily(platform)) {
    case 'darwin':
      return join(appPath(platform, home, installRoot), 'Contents', 'MacOS', executableName(platform))
    case 'linux': {
      const root = installRoot ?? defaultLinuxRoot(home)
      const debExecutable = join(root, 'usr', 'bin', 'deepseek-harness')
      if (existsSync(debExecutable)) return debExecutable
      return join(root, 'deepseek-harness.AppImage')
    }
    case 'win32':
      return windowsCandidates(home, installRoot).find((candidate) => existsSync(candidate))
    default:
      return undefined
  }
}

function installMac(root, artifact, options) {
  const installRoot = options.installRoot ?? join(options.home, 'Applications')
  const target = join(installRoot, APP_BUNDLE)
  mkdirSync(installRoot, { recursive: true })
  rmSync(target, { recursive: true, force: true })

  if (artifact.kind === 'app-tar-gz') {
    const staging = mkdtempSync(join(tmpdir(), 'dsh-desktop-'))
    try {
      run('tar', ['-xzf', artifact.path, '-C', staging])
      const source = findApp(staging)
      if (source === undefined) throw new Error(`no .app bundle inside ${artifact.file}`)
      verifyMacSignature(source, options.requireSignature)
      run('ditto', [source, target])
    } finally {
      rmSync(staging, { recursive: true, force: true })
    }
    return target
  }

  if (artifact.kind === 'dmg') {
    const mount = mkdtempSync(join(tmpdir(), 'dsh-desktop-dmg-'))
    let attached = false
    try {
      run('hdiutil', ['attach', '-nobrowse', '-readonly', '-mountpoint', mount, artifact.path])
      attached = true
      const source = findApp(mount)
      if (source === undefined) throw new Error(`no .app bundle inside ${artifact.file}`)
      verifyMacSignature(source, options.requireSignature)
      run('ditto', [source, target])
    } finally {
      if (attached) run('hdiutil', ['detach', mount])
      rmSync(mount, { recursive: true, force: true })
    }
    return target
  }

  throw new Error(`unsupported macOS artifact ${artifact.kind}`)
}

function installWindows(root, artifact, options) {
  verifyWindowsSignature(artifact.path, options.requireSignature)
  run(artifact.path, ['/S'], { inherit: true })
  const executable = windowsCandidates(options.home, options.installRoot).find((candidate) => existsSync(candidate))
  if (executable === undefined) {
    throw new Error('the installer completed but deepseek-harness.exe was not found; run the installer manually')
  }
  return executable
}

function quoteDesktopExec(path) {
  return `"${path.replaceAll('"', '\\"')}"`
}

function extractDeb(artifact, destination) {
  mkdirSync(destination, { recursive: true })
  const dpkg = spawnSync('dpkg-deb', ['-x', artifact.path, destination], { encoding: 'utf8' })
  if (dpkg.error === undefined) {
    if (dpkg.status !== 0) {
      throw new Error(`dpkg-deb exited with ${dpkg.status}: ${(dpkg.stderr ?? '').trim()}`)
    }
    return
  }
  if (dpkg.error.code !== 'ENOENT') throw new Error(`cannot run dpkg-deb: ${dpkg.error.message}`)
  const staging = mkdtempSync(join(tmpdir(), 'dsh-deb-'))
  try {
    run('ar', ['x', artifact.path], { cwd: staging })
    const data = readdirSync(staging).find((name) => /^data\.tar(?:\.|$)/u.test(name))
    if (data === undefined) throw new Error(`${artifact.file} has no data.tar member`)
    run('tar', ['-xf', data, '-C', destination], { cwd: staging })
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}

function writeLinuxDesktopEntry(home, executable, iconSource) {
  const dataHome = process.env.XDG_DATA_HOME ?? join(home, '.local', 'share')
  if (iconSource !== undefined && existsSync(iconSource)) {
    const iconDir = join(dataHome, 'icons', 'hicolor', '512x512', 'apps')
    mkdirSync(iconDir, { recursive: true })
    copyFileSync(iconSource, join(iconDir, 'deepseek-harness.png'))
  }
  const applications = join(dataHome, 'applications')
  mkdirSync(applications, { recursive: true })
  const desktopExec = `/usr/bin/env DSH_SIDECAR_NODE=${quoteDesktopExec(process.execPath)} ${quoteDesktopExec(executable)}`
  const entry = [
    '[Desktop Entry]',
    'Type=Application',
    `Name=${APP_NAME}`,
    `Exec=${desktopExec} %U`,
    'Icon=deepseek-harness',
    'Terminal=false',
    'Categories=Development;',
    'MimeType=x-scheme-handler/dsh;',
    'StartupWMClass=dsh-desktop-app',
    '',
  ].join('\n')
  writeFileSync(join(applications, 'deepseek-harness.desktop'), entry)
}

function installLinuxDeb(root, artifact, options) {
  const installRoot = options.installRoot ?? defaultLinuxRoot(options.home)
  rmSync(installRoot, { recursive: true, force: true })
  extractDeb(artifact, installRoot)
  const executable = join(installRoot, 'usr', 'bin', 'deepseek-harness')
  if (!existsSync(executable)) {
    throw new Error(`${artifact.file} does not contain usr/bin/deepseek-harness`)
  }
  const icon = join(installRoot, 'usr', 'share', 'icons', 'hicolor', '512x512', 'apps', 'deepseek-harness.png')
  writeLinuxDesktopEntry(options.home, executable, existsSync(icon) ? icon : undefined)
  return executable
}

function installLinux(root, artifact, options) {
  if (artifact.kind === 'deb') return installLinuxDeb(root, artifact, options)
  if (artifact.kind !== 'appimage') throw new Error(`unsupported Linux artifact ${artifact.kind}`)
  const installRoot = options.installRoot ?? defaultLinuxRoot(options.home)
  const target = join(installRoot, 'deepseek-harness.AppImage')
  mkdirSync(installRoot, { recursive: true })
  copyFileSync(artifact.path, target)
  chmodSync(target, 0o755)
  const icon = join(root, 'assets', 'icon.png')
  writeLinuxDesktopEntry(options.home, target, existsSync(icon) ? icon : undefined)
  return target
}

export function install(options = {}) {
  const platform = options.platform ?? platformSlug()
  const home = options.home ?? homedir()
  const root = packageRootFor(platform, options.packageRoot)
  const manifest = readManifest(root)
  if (manifest.platform !== platform) {
    throw new Error(`package ${root} is ${manifest.platform}, not ${platform}`)
  }
  const existing = installedExecutable(platform, home, options.installRoot)
  if (existing !== undefined && existsSync(existing) && !options.force) {
    note(`already installed at ${existing}; use --force to reinstall`, options.quiet)
    return { installed: existing, skipped: true }
  }
  const artifact = selectArtifact(manifest, platform, root)
  verifyArtifact(artifact, options.verify !== false)
  if (options.dryRun) {
    note(`would install ${artifact.path}`, options.quiet)
    return { artifact: artifact.path, platform, dryRun: true }
  }

  let installed
  switch (platformFamily(platform)) {
    case 'darwin': installed = installMac(root, artifact, { ...options, home }); break
    case 'win32': installed = installWindows(root, artifact, { ...options, home }); break
    case 'linux': installed = installLinux(root, artifact, { ...options, home }); break
    default: throw new Error(`unsupported platform ${platform}`)
  }
  note(`installed ${installed}`, options.quiet)
  return { installed, platform, artifact: artifact.path }
}

export function launch(args = [], options = {}) {
  const platform = options.platform ?? platformSlug()
  const home = options.home ?? homedir()
  const executable = installedExecutable(platform, home, options.installRoot)
  if (executable === undefined || !existsSync(executable)) {
    throw new Error('the desktop application is not installed; run: dsh-desktop install')
  }
  const nodeDirectory = dirname(process.execPath)
  const node = process.env.DSH_SIDECAR_NODE ?? process.env.DSH_NODE ?? process.execPath
  const env = {
    ...process.env,
    DSH_NODE: process.env.DSH_NODE ?? node,
    DSH_SIDECAR_NODE: node,
    PATH: `${nodeDirectory}${delimiter}${process.env.PATH ?? ''}`,
  }
  const child = spawn(executable, args, { detached: true, stdio: 'ignore', env })
  child.unref()
  return executable
}

export function uninstall(options = {}) {
  const platform = options.platform ?? platformSlug()
  const home = options.home ?? homedir()
  const family = platformFamily(platform)
  const installRoot = options.installRoot

  if (family === 'win32') {
    const executable = windowsCandidates(home, installRoot).find((candidate) => existsSync(candidate))
    if (executable === undefined) {
      note('the desktop application is not installed', options.quiet)
      return { removed: [] }
    }
    const uninstaller = join(dirname(executable), 'uninstall.exe')
    if (!existsSync(uninstaller)) {
      throw new Error(`no uninstaller beside ${executable}; remove it from Settings > Apps`)
    }
    run(uninstaller, ['/S'], { inherit: true })
    note(`removed ${dirname(executable)}`, options.quiet)
    return { removed: [dirname(executable)] }
  }

  const removed = []
  if (family === 'darwin') {
    const app = appPath(platform, home, installRoot)
    if (existsSync(app)) {
      rmSync(app, { recursive: true, force: true })
      removed.push(app)
    }
  }
  if (family === 'linux') {
    const root = installRoot ?? defaultLinuxRoot(home)
    if (existsSync(root)) {
      rmSync(root, { recursive: true, force: true })
      removed.push(root)
    }
    const dataHome = process.env.XDG_DATA_HOME ?? join(home, '.local', 'share')
    for (const path of [
      join(dataHome, 'applications', 'deepseek-harness.desktop'),
      join(dataHome, 'icons', 'hicolor', '512x512', 'apps', 'deepseek-harness.png'),
    ]) {
      if (!existsSync(path)) continue
      rmSync(path, { force: true })
      removed.push(path)
    }
  }
  note(removed.length === 0 ? 'nothing was installed' : `removed ${removed.join(', ')}`, options.quiet)
  return { removed }
}

export function main(argv = process.argv.slice(2)) {
  let parsed
  try {
    parsed = parseArgs({
      args: argv,
      allowPositionals: true,
      options: {
        force: { type: 'boolean', default: false },
        'if-missing': { type: 'boolean', default: false },
        'dry-run': { type: 'boolean', default: false },
        'no-verify': { type: 'boolean', default: false },
        'require-signature': { type: 'boolean', default: false },
        'install-root': { type: 'string' },
        platform: { type: 'string' },
        quiet: { type: 'boolean', default: false },
        version: { type: 'boolean', default: false },
        help: { type: 'boolean', default: false },
      },
    })
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error))
  }

  const { values, positionals } = parsed
  if (values.help) {
    process.stdout.write(USAGE)
    return
  }
  if (values.version) {
    const packageJson = JSON.parse(readFileSync(join(here, 'package.json'), 'utf8'))
    process.stdout.write(`${packageJson.name} ${packageJson.version}\n`)
    return
  }

  const command = positionals[0] ?? 'launch'
  const options = {
    force: values.force,
    ifMissing: values['if-missing'],
    dryRun: values['dry-run'],
    verify: !values['no-verify'],
    requireSignature: values['require-signature'],
    installRoot: values['install-root'],
    platform: values.platform,
    quiet: values.quiet,
  }

  try {
    switch (command) {
      case 'install':
        install(options)
        break
      case 'launch':
        launch(positionals.slice(1), options)
        break
      case 'uninstall':
        uninstall(options)
        break
      case '--version':
      case 'version': {
        const packageJson = JSON.parse(readFileSync(join(here, 'package.json'), 'utf8'))
        process.stdout.write(`${packageJson.name} ${packageJson.version}\n`)
        break
      }
      default:
        fail(`unknown command ${JSON.stringify(command)} (try --help)`)
    }
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error))
  }
}

if (import.meta.main) main()
