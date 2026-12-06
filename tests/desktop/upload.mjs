#!/usr/bin/env node
// Desktop click-through: the composer's file picker uploads through the raw
// `/api/session/uploadFileBinary` route and shows the staged attachment in the
// real Tauri webview. A dropped File takes the same route.
//
// Opt-in (needs a prepared web profile):
//   DSH_DESKTOP_BRIDGE_HOME=/path/home \
//   xvfb-run -a node tests/desktop/upload.mjs

import { createHash } from 'node:crypto'
import { existsSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'

import { startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const onePixelPng = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
)
const node = process.env.DSH_DESKTOP_NODE
const session = await startSession({
  profileFrom: join(home, 'profiles/web'),
  env: {
    DSH_BOOTSTRAP_INSTALL: '0',
    ...(node === undefined ? {} : { DSH_SIDECAR_NODE: node }),
  },
})
const textPath = join(session.workspace, 'upload.txt')
const textBytes = Buffer.from('uploaded payload\n')
writeFileSync(textPath, textBytes)
const imagePath = join(session.workspace, 'shot.png')
writeFileSync(imagePath, onePixelPng)

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex')
const objectExists = (bytes) =>
  existsSync(join(session.home, 'attachments', 'objects', digest(bytes)))

let failure
try {
  const mounted = await waitUntil(
    session,
    'return (() => { const root = document.getElementById("root"); return document.readyState === "complete" && root !== null && root.childElementCount > 0 })();',
    120_000,
  )
  if (mounted !== true) throw new Error('the shell did not mount')

  const label = await session.execute(
    'return Array.from(document.querySelectorAll("button")).map((element) => (element.getAttribute("aria-label") || "").trim()).find((candidate) => /选择工作区|Choose workspace/i.test(candidate)) || null;',
  )
  if (label === null) throw new Error('no workspace affordance')
  await session.click(`button[aria-label=${JSON.stringify(label)}]`)
  const title = basename(session.workspace)
  const created = await waitUntil(
    session,
    `return document.body.innerText.includes(${JSON.stringify(title)})`,
    30_000,
  )
  if (created !== true) throw new Error(`workspace ${JSON.stringify(title)} did not appear`)

  await session.type('input[type=file]', textPath)
  const textStaged = await waitUntil(
    session,
    'return (document.body.innerText || "").includes("upload.txt") && (document.body.innerText || "").includes("17B") && !(document.body.innerText || "").includes("上传失败")',
    20_000,
  )
  if (textStaged !== true) throw new Error('the text upload did not stage an attachment')
  if (!objectExists(textBytes)) throw new Error('the text upload did not reach the attachment store')

  await session.type('input[type=file]', imagePath)
  const imageStaged = await waitUntil(
    session,
    'return (() => { const image = document.querySelector("img[alt=\\"shot.png\\"]"); return image !== null && image.closest("button")?.getAttribute("aria-busy") !== "true" && !(document.body.innerText || "").includes("上传失败") })()',
    20_000,
  )
  if (imageStaged !== true) throw new Error('the image upload did not stage an attachment')
  if (!objectExists(onePixelPng)) throw new Error('the image upload did not reach the attachment store')

  const dropBytes = Buffer.from('dropped payload\n')
  const dropped = await session.execute(
    `return (() => {
      try {
        const transfer = new DataTransfer()
        transfer.items.add(new File(['dropped payload\\n'], 'dropped.txt', { type: 'text/plain' }))
        for (const type of ['dragenter', 'dragover', 'drop']) {
          document.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer }))
        }
        return true
      } catch (error) { return String(error) }
    })()`,
  )
  if (dropped !== true) throw new Error(`the drop dispatch failed: ${JSON.stringify(dropped)}`)
  const dropStaged = await waitUntil(
    session,
    'return (document.body.innerText || "").includes("dropped.txt") && (document.body.innerText || "").includes("16B") && !(document.body.innerText || "").includes("上传失败")',
    20_000,
  )
  if (dropStaged !== true) throw new Error('the dropped file did not stage an attachment')
  if (!objectExists(dropBytes)) throw new Error('the dropped file did not reach the attachment store')

  const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
  if (text.includes('Failed to load plugins')) {
    throw new Error(`the shell reported a plugin failure: ${text.slice(0, 600)}`)
  }
  process.stdout.write(
    `${JSON.stringify({ workspace: title, files: ['upload.txt', 'shot.png', 'dropped.txt'], route: 'api/session/uploadFileBinary' }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('upload-failure.png').catch(() => {})
  process.stderr.write(`desktop upload smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
