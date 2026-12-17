#!/usr/bin/env node
// End-to-end Linux CUA helper test under Xvfb. Spawns a Gtk test application,
// drives the native JSONL protocol, and verifies screenshot/input/AT-SPI paths.
import { spawn } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const REPO_ROOT = resolve(new URL('..', import.meta.url).pathname)
const helperPath = join(REPO_ROOT, 'sidecar/cua-linux/native/bin/linux-x64/dsh-cua-linux')
const dir = mkdtempSync(join(tmpdir(), 'dsh-cua-helper-'))
const clicks = join(dir, 'clicks.txt')
const appScript = join(dir, 'app.py')
writeFileSync(
  appScript,
  `import gi, sys
gi.require_version('Gtk','3.0')
from gi.repository import Gtk
out = sys.argv[1]
win = Gtk.Window(title='CUA Test Window')
win.set_default_size(420, 240)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
entry = Gtk.Entry()
entry.set_name('cua-entry')
button = Gtk.Button(label='Click Me')
def clicked(_):
    with open(out, 'a') as f:
        f.write('CLICK:' + entry.get_text() + '\\n')
button.connect('clicked', clicked)
box.pack_start(entry, False, False, 0)
box.pack_start(button, False, False, 0)
win.add(box)
win.connect('destroy', Gtk.main_quit)
win.show_all()
Gtk.main()
`,
)

const appEnv = { ...process.env, GDK_BACKEND: 'x11' }
delete appEnv.WAYLAND_DISPLAY
const app = spawn('python3', [appScript, clicks], { env: appEnv, stdio: ['ignore', 'ignore', 'pipe'] })
let appErr = ''
app.stderr.on('data', (chunk) => { appErr += chunk.toString() })
const helper = spawn(helperPath, [], { stdio: ['pipe', 'pipe', 'pipe'] })
let buffer = ''
let nextId = 0
const pending = new Map()
let helperErr = ''
helper.stderr.on('data', (chunk) => { helperErr += chunk.toString() })
helper.stdout.setEncoding('utf8')
helper.stdout.on('data', (chunk) => {
  buffer += chunk
  let newline = buffer.indexOf('\n')
  while (newline >= 0) {
    const line = buffer.slice(0, newline).trim()
    buffer = buffer.slice(newline + 1)
    if (line !== '') {
      const frame = JSON.parse(line)
      if (frame.id !== undefined && pending.has(frame.id)) {
        const { resolve, reject } = pending.get(frame.id)
        pending.delete(frame.id)
        if (frame.error) reject(new Error(`${frame.error.code}: ${frame.error.message}`))
        else resolve(frame.result)
      }
    }
    newline = buffer.indexOf('\n')
  }
})

function request(method, params = {}) {
  const id = `r${++nextId}`
  return new Promise((resolveCall, reject) => {
    pending.set(id, { resolve: resolveCall, reject })
    helper.stdin.write(`${JSON.stringify({ id, method, params })}\n`)
    const timer = setTimeout(() => {
      if (pending.delete(id)) reject(new Error(`timeout waiting for ${method}`))
    }, 15000)
    timer.unref()
  })
}
const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms))
const checks = []
function check(name, condition, detail) {
  checks.push({ name, ok: Boolean(condition), detail })
  if (!condition) throw new Error(`${name}${detail === undefined ? '' : `: ${detail}`}`)
}

try {
  await sleep(1500)
  const caps = await request('getCapabilities')
  check('platform is linux', caps.platform === 'linux', caps.platform)
  check('screenshot capability', caps.methods.includes('screenshot'))
  let running = []
  let window
  let handle
  let appId
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const apps = await request('findApps', { query: 'python' })
    const found = apps.find((app) => /python/i.test(app.name ?? ''))
    if (found) {
      appId = found.id
      const selected = await request('getApp', { selector: found.identity ?? found.id })
      handle = selected.appHandle
      const windows = await request('listWindows', { appHandle: handle })
      window = windows.find((entry) => entry.title === 'CUA Test Window')
      if (window) break
    }
    await sleep(200)
  }
  check('found running application', Boolean(appId), appErr)
  check('authorization id is 64 hex', /^[a-f0-9]{64}$/.test(appId ?? ''), appId)
  check('found Gtk test window', Boolean(window), appErr)
  const windowId = window.windowId
  check('window is on screen', window.isOnScreen === true)
  const state = await request('getState', { appHandle: handle, windowId, maxElements: 80, maxDepth: 8 })
  check('state has snapshot', Boolean(state.snapshotId))
  check('tree lists Click Me', state.tree.includes('Click Me'), state.tree)
  const buttonMatch = /\[(e\d+)\] button "Click Me"/.exec(state.tree)
  check('tree has button element', Boolean(buttonMatch), state.tree)
  const actions = await request('listActions', { appHandle: handle, windowId, snapshotId: state.snapshotId, elementId: buttonMatch[1] })
  check('button advertises click action', actions.includes('click'), JSON.stringify(actions))
  const shot = await request('screenshot', { appHandle: handle, windowId })
  check('screenshot dimensions', shot.pixelWidth === 420 && shot.pixelHeight === 240, `${shot.pixelWidth}x${shot.pixelHeight}`)
  const png = Buffer.from(shot.data, 'base64')
  check('screenshot is png', png.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])))
  await request('click', { appHandle: handle, windowId, x: 100, y: 20 })
  await request('typeText', { appHandle: handle, windowId, text: 'hello cua' })
  await request('click', { appHandle: handle, windowId, x: 60, y: 60 })
  await sleep(400)
  let text = readFileSync(clicks, 'utf8')
  check('coordinate click and type reached Gtk', text.includes('CLICK:hello cua'), text)
  const invoked = await request('invoke', { appHandle: handle, windowId, snapshotId: state.snapshotId, elementId: buttonMatch[1] })
  check('AT-SPI invoke dispatched', invoked.dispatched === true)
  await sleep(300)
  text = readFileSync(clicks, 'utf8')
  check('AT-SPI invoke produced a second click', text.split('\n').filter((line) => line.startsWith('CLICK:')).length >= 2, text)
  const pressed = await request('sendKeyEvent', { appHandle: handle, windowId, key: 'Shift_L', direction: 'down' })
  check('key down dispatched', pressed.dispatched === true)
  const held = await request('getHeldInputs', {})
  check('held input tracked', held.length >= 1, JSON.stringify(held))
  const released = await request('releaseHeldInputs', {})
  check('held input released', released.length >= 1, JSON.stringify(released))
  const scroll = await request('scroll', { appHandle: handle, windowId, x: 100, y: 100, deltaLinesX: 0, deltaLinesY: 1 })
  check('scroll dispatched', scroll.dispatched === true)
  const drag = await request('drag', { appHandle: handle, windowId, fromX: 20, fromY: 100, toX: 80, toY: 100, durationMs: 50, steps: 2 })
  check('drag dispatched', drag.dispatched === true)
  const perms = await request('permissionStatus')
  check('permission status shaped for client', perms.platform === 'windows' && perms.captureAvailable === true, JSON.stringify(perms))
  await request('cleanup', {})
  process.stdout.write(`PASS cua-linux helper (${checks.length} checks)\n`)
} finally {
  helper.kill('SIGTERM')
  app.kill('SIGTERM')
  await sleep(150)
  rmSync(dir, { recursive: true, force: true })
}
