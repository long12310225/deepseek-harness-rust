#!/usr/bin/env node
// Desktop smoke: the real Tauri webview mounts the product shell.
//
// Run under a virtual display:
//   xvfb-run -a node tests/desktop/smoke.mjs
//
// Prerequisites: `tauri-driver`, `WebKitWebDriver`, `xvfb-run`, and a debug
// `target/debug/dsh-desktop-app` build. See tests/desktop/README.md.

import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { startSession, waitUntil } from './support.mjs'

function assert(condition, message) {
  if (!condition) throw new Error(message)
}

async function read(session, script) {
  const value = await session.execute(script)
  if (value === null || value === undefined) {
    throw new Error(`page script returned ${JSON.stringify(value)}: ${script}`)
  }
  return value
}

const session = await startSession()
let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    45_000,
  )
  assert(mounted === true, `the shell did not mount (predicate: ${JSON.stringify(mounted)})`)

  const title = await read(session, 'return document.title;')
  const text = await read(session, 'return (document.body.innerText || "").slice(0, 4000);')
  const bootEntries = await read(
    session,
    'return Array.isArray(globalThis.__DSH_BOOT__ && globalThis.__DSH_BOOT__.entries) ? globalThis.__DSH_BOOT__.entries.length : -1;',
  )
  const protocolVersion = await read(
    session,
    'return globalThis.dshDesktop ? globalThis.dshDesktop.protocolVersion : null;',
  )
  const native = await read(
    session,
    'return ({ tauri: typeof globalThis.__TAURI__, picker: typeof globalThis.__DSH_DIRECTORY_PICKER__, deviceInfo: typeof globalThis.dshDesktop?.deviceInfo });',
  )
  const controls = await read(
    session,
    'return Array.from(document.querySelectorAll("button,[role=button]")).map((element) => ((element.getAttribute("aria-label") || "") + " " + (element.textContent || "")).trim()).filter(Boolean);',
  )
  const titlebar = await read(
    session,
    'return { bar: document.getElementById("dsh-custom-titlebar") !== null, actions: Array.from(document.querySelectorAll("#dsh-custom-titlebar button")).map((element) => element.dataset.action), padding: getComputedStyle(document.body).paddingTop };',
  )
  const brand = await read(
    session,
    'return (() => { const mark = document.querySelector(".hHd-Xa_brandMark, .hHd-Xa_railMark"); if (mark === null) return null; const rect = mark.getBoundingClientRect(); return { paths: mark.querySelectorAll("path").length, width: rect.width, height: rect.height }; })();',
  )

  assert(title === 'DeepSeek Harness', `unexpected document title ${JSON.stringify(title)}`)
  assert(!text.includes('Failed to load plugins'), `the shell reported a plugin failure: ${text.slice(0, 800)}`)
  assert(bootEntries > 0, `no client-module boot rows: ${JSON.stringify(bootEntries)}`)
  assert(protocolVersion === 1, `desktop protocol missing: ${JSON.stringify(protocolVersion)}`)
  assert(native.tauri === 'object', `Tauri IPC global missing: ${JSON.stringify(native)}`)
  assert(native.picker === 'object', `native picker global missing: ${JSON.stringify(native)}`)
  assert(native.deviceInfo === 'function', `deviceInfo bridge missing: ${JSON.stringify(native)}`)
  assert(titlebar.bar === true, `custom titlebar missing: ${JSON.stringify(titlebar)}`)
  assert(
    ['minimize', 'maximize', 'close'].every((action) => titlebar.actions.includes(action)),
    `custom window controls missing: ${JSON.stringify(titlebar)}`,
  )
  assert(titlebar.padding === '36px', `custom titlebar clearance missing: ${JSON.stringify(titlebar)}`)
  assert(
    brand !== null && brand.paths > 0 && brand.width > 0 && brand.height > 0,
    `the brand fish mark is missing: ${JSON.stringify(brand)}`,
  )
  await session.click('[data-sidebar-toggle]')
  const rail = await waitUntil(
    session,
    'return (() => { const mark = document.querySelector(".hHd-Xa_railMark"); if (mark === null) return false; const rect = mark.getBoundingClientRect(); return mark.querySelectorAll("path").length > 0 && rect.width > 0 && rect.height > 0; })();',
    5_000,
  )
  assert(rail === true, `the collapsed brand fish mark is missing: ${JSON.stringify(rail)}`)
  await session.click('[data-sidebar-toggle]')
  await session.execute(
    'globalThis.dshDesktop.deviceInfo().then((value) => { globalThis.__dshDeviceInfo = value })',
  )
  const deviceInfo = await waitUntil(
    session,
    'return typeof globalThis.__dshDeviceInfo === "string" && globalThis.__dshDeviceInfo.length > 0 ? globalThis.__dshDeviceInfo : false',
    5_000,
  )
  assert(typeof deviceInfo === 'string', `deviceInfo call failed: ${JSON.stringify(deviceInfo)}`)

  await session.execute(
    "globalThis.dshDesktop.fileActions.save({url:'data:text/plain;base64,aGk=',name:'smoke.txt',mode:'download'}).then((value) => { globalThis.__dshSaved = value }, (error) => { globalThis.__dshSaved = { error: String(error) } })",
  )
  const saved = await waitUntil(
    session,
    'return typeof globalThis.__dshSaved === "object" && globalThis.__dshSaved !== null ? globalThis.__dshSaved : false',
    5_000,
  )
  assert(saved.status === 'saved', `fileActions.save failed: ${JSON.stringify(saved)}`)
  const savedText = readFileSync(join(session.downloads, 'smoke.txt'), 'utf8')
  assert(savedText === 'hi', `saved bytes differ: ${JSON.stringify(savedText)}`)

  await session.execute(
    'globalThis.dshDesktop.shortcuts.get([{ id: "page.save", defaults: { "desktop:linux": { code: "KeyS", modifiers: ["primary"] } } }, { id: "page.close", defaults: { "desktop:linux": { code: "KeyW", modifiers: ["primary"] } } }]).then((value) => { globalThis.__dshShortcuts = value }, (error) => { globalThis.__dshShortcuts = { error: String(error) } }); undefined',
  )
  await waitUntil(
    session,
    'return Boolean(globalThis.__dshShortcuts);',
    5_000,
  )
  const shortcuts = await read(
    session,
    'return globalThis.__dshShortcuts ? { status: globalThis.__dshShortcuts.status, revision: globalThis.__dshShortcuts.revision } : null;',
  )
  assert(shortcuts.status === 'ready', `shortcuts.get failed: ${JSON.stringify(shortcuts)}`)
  await session.execute(
    'globalThis.dshDesktop.shortcuts.get([{ id: "page.save", defaults: { "desktop:linux": { code: "KeyS", modifiers: ["primary"] } } }, { id: "page.close", defaults: { "desktop:linux": { code: "KeyW", modifiers: ["primary"] } } }]).then((s) => globalThis.dshDesktop.shortcuts.edit({ type: "set", id: "page.save", binding: { code: "KeyW", modifiers: ["control"] } }, s.revision)).then((value) => { globalThis.__dshShortcutConflict = value }, (error) => { globalThis.__dshShortcutConflict = { error: String(error) } }); undefined',
  )
  await waitUntil(session, 'return Boolean(globalThis.__dshShortcutConflict);', 5_000)
  const shortcutConflict = await read(
    session,
    'return globalThis.__dshShortcutConflict ? { status: globalThis.__dshShortcutConflict.status, conflicts: globalThis.__dshShortcutConflict.conflicts } : null;',
  )
  assert(
    shortcutConflict.status === 'conflict' &&
      shortcutConflict.conflicts.includes('page.close'),
    `shortcuts.edit conflict missing: ${JSON.stringify(shortcutConflict)}`,
  )
  await session.execute(
    'globalThis.dshDesktop.shortcuts.get([{ id: "page.save", defaults: { "desktop:linux": { code: "KeyS", modifiers: ["primary"] } } }, { id: "page.close", defaults: { "desktop:linux": { code: "KeyW", modifiers: ["primary"] } } }]).then((s) => globalThis.dshDesktop.shortcuts.edit({ type: "reset-all" }, s.revision)).then((value) => { globalThis.__dshShortcutSave = value }, (error) => { globalThis.__dshShortcutSave = { error: String(error) } }); undefined',
  )
  await waitUntil(session, 'return Boolean(globalThis.__dshShortcutSave);', 5_000)
  const shortcutSave = await read(
    session,
    'return globalThis.__dshShortcutSave ? { status: globalThis.__dshShortcutSave.status } : null;',
  )
  assert(shortcutSave.status === 'saved', `shortcuts.edit failed: ${JSON.stringify(shortcutSave)}`)

  await session.execute(
    'globalThis.dshDesktop.window.toggleMaximize().then((value) => { globalThis.__dshMax = value }, (error) => { globalThis.__dshMax = { error: String(error) } })',
  )
  const maximized = await waitUntil(
    session,
    'return typeof globalThis.__dshMax === "boolean" ? globalThis.__dshMax : false',
    5_000,
  )
  assert(typeof maximized === 'boolean', `window.toggleMaximize failed: ${JSON.stringify(maximized)}`)

  await session.execute(
    'globalThis.dshDesktop.window.setFullscreen(false).then((value) => { globalThis.__dshFull = value }, (error) => { globalThis.__dshFull = { error: String(error) } })',
  )
  const fullscreen = await waitUntil(
    session,
    'return typeof globalThis.__dshFull === "boolean" ? globalThis.__dshFull : false',
    5_000,
  )
  assert(typeof fullscreen === 'boolean', `window.setFullscreen failed: ${JSON.stringify(fullscreen)}`)

  await session.execute(
    'globalThis.dshDesktop.window.state().then((value) => { globalThis.__dshWindowState = value }, (error) => { globalThis.__dshWindowState = { error: String(error) } })',
  )
  const windowState = await waitUntil(
    session,
    'return globalThis.__dshWindowState && typeof globalThis.__dshWindowState === "object" && !globalThis.__dshWindowState.error ? globalThis.__dshWindowState : false',
    5_000,
  )
  assert(typeof windowState === 'object', `window.state failed: ${JSON.stringify(windowState)}`)

  const picker = controls.find((label) => /workspace|工作区/i.test(label))
  assert(picker !== undefined, `no workspace affordance: ${JSON.stringify(controls)}`)

  const newSession = controls.find((label) => /new (session|chat)|新建会话|新会话/i.test(label))
  assert(newSession !== undefined, `no new-session affordance: ${JSON.stringify(controls)}`)

  process.stdout.write(`${JSON.stringify({
    title,
    brand,
    bootEntries,
    protocolVersion,
    native,
    deviceInfo,
    shortcuts,
    shortcutConflict,
    saved,
    windowState,
    picker,
    newSession,
  }, null, 2)}\n`)
} catch (error) {
  failure = error
  await session.screenshot('smoke-failure.png').catch(() => {})
  const state = await session
    .execute('return { url: location.href, text: (document.body ? document.body.innerText : "").slice(0, 2000) };')
    .catch(() => ({}))
  process.stderr.write(`desktop smoke failed: ${error.message}\nstate: ${JSON.stringify(state)}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}

if (failure !== undefined) process.exit(1)
