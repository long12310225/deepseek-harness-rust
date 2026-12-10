#!/usr/bin/env node
import { createHash } from 'node:crypto'
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { install, installedExecutable, uninstall } from '../../npm/desktop/install.mjs'

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const ROOT = mkdtempSync(join(tmpdir(), 'dsh-npm-test-'))
const failures = []
const check = (name, condition, detail) => {
  if (!condition) failures.push({ name, detail })
}
const run = (command, args, options = {}) => spawnSync(command, args, {
  cwd: REPO_ROOT,
  encoding: 'utf8',
  stdio: 'pipe',
  ...options,
})
const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'))
const rootPackage = readJson(join(REPO_ROOT, 'package.json'))
const version = rootPackage.version

try {
  const fakeBinary = join(ROOT, 'fake-dsh')
  writeFileSync(fakeBinary, '#!/bin/sh\nprintf "dsh %s\\n" "$DSH_FAKE_VERSION"\n')
  chmodSync(fakeBinary, 0o755)
  const fakeRunner = join(ROOT, 'windows-acl-run.exe')
  writeFileSync(fakeRunner, 'fake runner')

  const dist = join(ROOT, 'dist')
  for (const platform of ['linux-x64', 'linux-arm64', 'darwin-x64', 'darwin-arm64', 'win32-x64']) {
    const args = [
      'scripts/stage-npm.mjs', 'cli-platform',
      '--platform', platform,
      '--binary', fakeBinary,
      '--acl-run', fakeRunner,
      '--dest', dist,
    ]
    const result = run(process.execPath, args)
    check(`stage cli ${platform}`, result.status === 0, result.stderr)
  }
  const mainResult = run(process.execPath, ['scripts/stage-npm.mjs', 'cli-main', '--dest', dist])
  check('stage cli main', mainResult.status === 0, mainResult.stderr)

  const cliPackage = readJson(join(dist, 'dsh-cli-rust/package.json'))
  check('cli name', cliPackage.name === 'dsh-cli-rust')
  check('cli version', cliPackage.version === version)
  check('cli source template is private', readJson(join(REPO_ROOT, 'npm/cli/package.json')).private === true)
  check('cli staged is public', cliPackage.private === undefined)
  check('cli optional dependencies', Object.keys(cliPackage.optionalDependencies ?? {}).length === 5)
  check('cli package includes the web client', existsSync(join(dist, 'dsh-cli-rust/web/index.html')))
  check('cli package includes the plugin host', existsSync(join(dist, 'dsh-cli-rust/sidecar/index.js')))
  check('cli repository link', cliPackage.repository?.url === 'git+https://github.com/long12310225/deepseek-harness-rust.git')
  check('cli homepage link', typeof cliPackage.homepage === 'string' && cliPackage.homepage.includes('github.com'))
  check('cli readme link', readFileSync(join(dist, 'dsh-cli-rust/README.md'), 'utf8').includes('github.com/long12310225/deepseek-harness-rust'))
  const cliPlatform = readJson(join(dist, 'dsh-cli-linux-x64/package.json'))
  check('cli platform readme links the main package', readFileSync(join(dist, 'dsh-cli-linux-x64/README.md'), 'utf8').includes('dsh-cli-rust'))
  check('cli platform repository link', cliPlatform.repository?.directory === 'npm/cli')

  if (process.platform !== 'win32') {
    const project = join(ROOT, 'project')
    mkdirSync(join(project, 'node_modules'), { recursive: true })
    cpSync(join(dist, 'dsh-cli-rust'), join(project, 'node_modules/dsh-cli-rust'), { recursive: true })
    cpSync(join(dist, 'dsh-cli-linux-x64'), join(project, 'node_modules/dsh-cli-linux-x64'), { recursive: true })
    const shim = run(process.execPath, [join(project, 'node_modules/dsh-cli-rust/bin/dsh.js'), '--version'], {
      env: { ...process.env, DSH_FAKE_VERSION: version },
    })
    check('cli shim runs the native binary', shim.status === 0 && shim.stdout.trim() === `dsh ${version}`, shim.stderr)
  }

  const artifacts = join(ROOT, 'artifacts')
  const artifactNames = {
    'mac-arm64': 'DeepSeek Harness.app.tar.gz',
    'mac-x64': 'DeepSeek Harness.app.tar.gz',
    'win-x64': 'DeepSeek Harness-setup.exe',
    'linux-x64': 'DeepSeek Harness.AppImage',
  }
  for (const [target, name] of Object.entries(artifactNames)) {
    mkdirSync(join(artifacts, target), { recursive: true })
    writeFileSync(join(artifacts, target, name), `payload for ${target}`)
  }
  for (const [platform, target] of Object.entries({
    'darwin-arm64': 'mac-arm64',
    'darwin-x64': 'mac-x64',
    'win32-x64': 'win-x64',
    'linux-x64': 'linux-x64',
  })) {
    const result = run(process.execPath, [
      'scripts/stage-npm.mjs', 'desktop-platform',
      '--platform', platform,
      '--artifacts', join(artifacts, target),
      '--dest', dist,
    ])
    check(`stage desktop ${platform}`, result.status === 0, result.stderr)
  }
  const desktopMainResult = run(process.execPath, ['scripts/stage-npm.mjs', 'desktop-main', '--dest', dist])
  check('stage desktop main', desktopMainResult.status === 0, desktopMainResult.stderr)

  const desktopPackage = readJson(join(dist, 'dsh-desktop-app-rust/package.json'))
  check('desktop name', desktopPackage.name === 'dsh-desktop-app-rust')
  check('desktop version', desktopPackage.version === version)
  check('desktop staged is public', desktopPackage.private === undefined)
  check('desktop optional dependencies', Object.keys(desktopPackage.optionalDependencies ?? {}).length === 4)
  check('desktop repository link', desktopPackage.repository?.url === 'git+https://github.com/long12310225/deepseek-harness-rust.git')
  check('desktop homepage link', typeof desktopPackage.homepage === 'string' && desktopPackage.homepage.includes('github.com'))
  check('desktop readme link', readFileSync(join(dist, 'dsh-desktop-app-rust/README.md'), 'utf8').includes('github.com/long12310225/deepseek-harness-rust'))
  const desktopPlatform = readJson(join(dist, 'desktop-linux-x64/package.json'))
  check('desktop platform readme links the main package', readFileSync(join(dist, 'desktop-linux-x64/README.md'), 'utf8').includes('dsh-desktop-app-rust'))
  check('desktop platform repository link', desktopPlatform.repository?.directory === 'npm/desktop')
  check('desktop includes the installer', existsSync(join(dist, 'dsh-desktop-app-rust/install.mjs')))
  check(
    'desktop postinstall installs instead of launching',
    typeof desktopPackage.scripts?.postinstall === 'string' && desktopPackage.scripts.postinstall.includes('install --if-missing'),
  )
  check('desktop includes the icon', existsSync(join(dist, 'dsh-desktop-app-rust/assets/icon.png')))

  if (process.platform === 'linux') {
    const platformRoot = join(ROOT, 'fake-desktop-package')
    const payload = Buffer.from('fake appimage')
    const artifactDirectory = join(platformRoot, 'artifacts')
    mkdirSync(artifactDirectory, { recursive: true })
    const artifactPath = join(artifactDirectory, 'DeepSeek Harness.AppImage')
    writeFileSync(artifactPath, payload)
    writeFileSync(join(platformRoot, 'install.json'), `${JSON.stringify({
      version,
      platform: 'linux-x64',
      artifacts: [{
        file: 'artifacts/DeepSeek Harness.AppImage',
        kind: 'appimage',
        size: payload.length,
        sha256: createHash('sha256').update(payload).digest('hex'),
      }],
    }, null, 2)}\n`)
    writeFileSync(join(platformRoot, 'package.json'), `${JSON.stringify({
      name: 'dsh-desktop-app-rust-linux-x64',
      version,
    }, null, 2)}\n`)

    const project = join(ROOT, 'desktop-project')
    mkdirSync(join(project, 'node_modules'), { recursive: true })
    cpSync(join(dist, 'dsh-desktop-app-rust'), join(project, 'node_modules/dsh-desktop-app-rust'), { recursive: true })
    cpSync(platformRoot, join(project, 'node_modules/dsh-desktop-app-rust-linux-x64'), { recursive: true })
    const launcher = run(process.execPath, [
      join(project, 'node_modules/dsh-desktop-app-rust/bin/dsh-desktop.js'),
      'install', '--dry-run', '--quiet',
    ])
    check('desktop launcher resolves the scoped platform package', launcher.status === 0, launcher.stderr)

    const home = join(ROOT, 'home')
    const previousDataHome = process.env.XDG_DATA_HOME
    process.env.XDG_DATA_HOME = join(home, '.local/share')
    try {
      const result = install({ packageRoot: platformRoot, platform: 'linux-x64', home, ifMissing: false })
      const executable = installedExecutable('linux-x64', home)
      check('desktop install copies the AppImage', existsSync(executable) && statSync(executable).mode & 0o111)
      check('desktop install returns the path', result.installed === executable)
      check(
        'desktop install writes a desktop entry',
        readFileSync(join(home, '.local/share/applications/deepseek-harness.desktop'), 'utf8').includes('Exec='),
      )
      uninstall({ platform: 'linux-x64', home })
      check('desktop uninstall removes the AppImage', !existsSync(executable))
    } finally {
      if (previousDataHome === undefined) delete process.env.XDG_DATA_HOME
      else process.env.XDG_DATA_HOME = previousDataHome
    }

    if (spawnSync('dpkg-deb', ['--version'], { encoding: 'utf8' }).status === 0) {
      const debSource = join(ROOT, 'deb-source')
      mkdirSync(join(debSource, 'DEBIAN'), { recursive: true })
      mkdirSync(join(debSource, 'usr/bin'), { recursive: true })
      mkdirSync(join(debSource, 'usr/share/icons/hicolor/512x512/apps'), { recursive: true })
      writeFileSync(join(debSource, 'DEBIAN/control'), [
        'Package: deepseek-harness-test',
        `Version: ${version}`,
        'Architecture: amd64',
        'Maintainer: test',
        'Description: test',
        '',
      ].join('\n'))
      writeFileSync(join(debSource, 'usr/bin/deepseek-harness'), '#!/bin/sh\nexit 0\n')
      chmodSync(join(debSource, 'usr/bin/deepseek-harness'), 0o755)
      writeFileSync(join(debSource, 'usr/share/icons/hicolor/512x512/apps/deepseek-harness.png'), 'icon')
      const deb = join(ROOT, 'test.deb')
      const built = run('dpkg-deb', ['--build', debSource, deb])
      check('test deb builds', built.status === 0, built.stderr)

      const debPayload = readFileSync(deb)
      const debPackage = join(ROOT, 'fake-deb-package')
      mkdirSync(join(debPackage, 'artifacts'), { recursive: true })
      writeFileSync(join(debPackage, 'artifacts/DeepSeek Harness.deb'), debPayload)
      writeFileSync(join(debPackage, 'install.json'), `${JSON.stringify({
        version,
        platform: 'linux-x64',
        artifacts: [{
          file: 'artifacts/DeepSeek Harness.deb',
          kind: 'deb',
          size: debPayload.length,
          sha256: createHash('sha256').update(debPayload).digest('hex'),
        }],
      }, null, 2)}\n`)

      const debHome = join(ROOT, 'deb-home')
      const previousDataHome = process.env.XDG_DATA_HOME
      process.env.XDG_DATA_HOME = join(debHome, '.local/share')
      try {
        const result = install({ packageRoot: debPackage, platform: 'linux-x64', home: debHome, ifMissing: false })
        const executable = installedExecutable('linux-x64', debHome)
        check('desktop install extracts the deb', existsSync(executable) && result.installed === executable)
        check(
          'desktop deb install writes a desktop entry',
          readFileSync(join(debHome, '.local/share/applications/deepseek-harness.desktop'), 'utf8').includes('Exec='),
        )
        uninstall({ platform: 'linux-x64', home: debHome })
        check('desktop uninstall removes the deb install root', !existsSync(join(debHome, '.local/opt/deepseek-harness')))
      } finally {
        if (previousDataHome === undefined) delete process.env.XDG_DATA_HOME
        else process.env.XDG_DATA_HOME = previousDataHome
      }
    }
  }

  const workflow = join(REPO_ROOT, '.github/workflows/npm.yml')
  check('npm workflow exists', existsSync(workflow))
  if (existsSync(workflow)) {
    const text = readFileSync(workflow, 'utf8')
    for (const token of ['dsh-cli-', 'desktop-main', 'desktop-platform', 'stage-npm.mjs', 'publish-npm.mjs']) {
      check(`npm workflow mentions ${token}`, text.includes(token))
    }
  }

  const publishScript = run(process.execPath, ['--check', 'scripts/publish-npm.mjs'])
  check('publish script parses', publishScript.status === 0, publishScript.stderr)
} finally {
  rmSync(ROOT, { recursive: true, force: true })
}

if (failures.length > 0) {
  for (const failure of failures) process.stderr.write(`npm FAIL ${failure.name}: ${failure.detail ?? ''}\n`)
  process.exit(1)
}
process.stdout.write(`${JSON.stringify({ suite: 'npm', failures: 0 }, null, 2)}\n`)
