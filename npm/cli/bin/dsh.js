#!/usr/bin/env node
const { spawn } = require('node:child_process')
const path = require('node:path')

const platform = `${process.platform}-${process.arch}`
const packageName = `dsh-cli-${platform}`
let packageRoot

try {
  packageRoot = path.dirname(require.resolve(`${packageName}/package.json`))
} catch {
  process.stderr.write(`dsh: no native binary for ${platform}\n`)
  process.stderr.write(`dsh: reinstall dsh-cli-rust (the optional dependency ${packageName} is missing)\n`)
  process.exit(1)
}

const executable = path.join(packageRoot, 'bin', process.platform === 'win32' ? 'dsh.exe' : 'dsh')
const mainRoot = path.resolve(__dirname, '..')
const env = { ...process.env }
const staticDir = path.join(mainRoot, 'web')
const sidecarDir = path.join(mainRoot, 'sidecar')
const webHost = path.join(packageRoot, 'bin', process.platform === 'win32' ? 'dsh-web-host.exe' : 'dsh-web-host')
if (!env.DSH_STATIC_DIR && require('node:fs').existsSync(path.join(staticDir, 'index.html'))) {
  env.DSH_STATIC_DIR = staticDir
}
if (!env.DSH_SIDECAR_DIST && require('node:fs').existsSync(path.join(sidecarDir, 'index.js'))) {
  env.DSH_SIDECAR_DIST = sidecarDir
}
if (!env.DSH_WEB_HOST_BIN && require('node:fs').existsSync(webHost)) {
  env.DSH_WEB_HOST_BIN = webHost
}
const child = spawn(executable, process.argv.slice(2), {
  stdio: 'inherit',
  env,
  windowsHide: false,
})

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    if (!child.killed) child.kill(signal)
  })
}

child.on('error', (error) => {
  process.stderr.write(`dsh: cannot start ${executable}: ${error.message}\n`)
  process.exit(1)
})

child.on('exit', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal)
    return
  }
  process.exit(code ?? 1)
})
