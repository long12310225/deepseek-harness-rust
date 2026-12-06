#!/usr/bin/env node
// Desktop click-through: a fatal bridge bootstrap failure serves the recovery
// document instead of the client shell.
//
// Runs without a prepared profile:
//   xvfb-run -a node tests/desktop/recovery.mjs

import { startSession, waitUntil } from './support.mjs'

const session = await startSession({
  env: {
    DSH_SIDECAR_ENTRY: '/nonexistent/dsh-sidecar.mjs',
  },
})

let failure
try {
  const recovered = await waitUntil(
    session,
    'return (document.body.innerText || "").includes("DeepSeek Harness could not start")',
    60_000,
  )
  if (recovered !== true) {
    const text = await session.execute('return (document.body.innerText || "").slice(0, 1200);')
    throw new Error(`the recovery document did not render: ${JSON.stringify(text)}`)
  }
  const text = await session.execute('return (document.body.innerText || "").slice(0, 2000);')
  if (!text.includes('dsh-status --ensure-web-profile --install')) {
    throw new Error(`the recovery command is missing: ${JSON.stringify(text)}`)
  }
  if (text.includes('描述你想要构建的内容')) {
    throw new Error('the client shell rendered instead of the recovery document')
  }
  process.stdout.write(
    `${JSON.stringify({ recovery: true, command: 'dsh-status --ensure-web-profile --install' }, null, 2)}\n`,
  )
} catch (error) {
  failure = error
  await session.screenshot('recovery-failure.png').catch(() => {})
  process.stderr.write(`desktop recovery smoke failed: ${error.message}\ndriver log:\n${session.log()}\n`)
} finally {
  await session.quit()
}
if (failure !== undefined) process.exit(1)
