#!/usr/bin/env node
// Verifies that the Linux desktop profile exposes and activates the built-in
// Computer Use provider and its plugin card.
import { join } from 'node:path'
import { rpcValue, startSession, waitUntil } from './support.mjs'

const home = process.env.DSH_DESKTOP_BRIDGE_HOME
if (home === undefined || home === '') {
  process.stdout.write('skipped: set DSH_DESKTOP_BRIDGE_HOME to a prepared Harness home\n')
  process.exit(0)
}
const node = process.env.DSH_DESKTOP_NODE
const session = await startSession({
  profileFrom: join(home, 'profiles/web'),
  env: {
    DSH_BOOTSTRAP_INSTALL: '0',
    ...(node === undefined ? {} : { DSH_SIDECAR_NODE: node }),
  },
})
try {
  await waitUntil(session, 'return document.readyState === "complete" && document.getElementById("root")?.childElementCount > 0', 90000)
  const inventory = await rpcValue(session, 'pluginInventory/list', {}, 15000)
  const cua = inventory.entries.filter((entry) => /dsh-cua(-linux)?$/.test(entry.moduleName ?? ''))
  if (!cua.some((entry) => entry.moduleName === '@deepseek-ai/dsh-cua' && entry.enabled && entry.fiberPhase === 'active')) {
    throw new Error(`Computer Use UI provider is not active: ${JSON.stringify(cua)}`)
  }
  if (!cua.some((entry) => entry.moduleName === '@deepseek-ai/dsh-cua-linux' && entry.enabled && entry.fiberPhase === 'active')) {
    throw new Error(`Linux Computer Use provider is not active: ${JSON.stringify(cua)}`)
  }
  const status = await rpcValue(session, 'cuaAccess/systemStatus', {}, 15000)
  if (status?.captureAvailable !== true) {
    throw new Error(`cuaAccess/systemStatus did not report a usable helper: ${JSON.stringify(status)}`)
  }
  const input = await rpcValue(session, 'cuaAccess/systemInputConfiguration', {}, 15000)
  if (input?.blocked !== false) {
    throw new Error(`cuaAccess/systemInputConfiguration is not writable by the profile: ${JSON.stringify(input)}`)
  }
  const applications = await rpcValue(session, 'cuaAccess/applications', {}, 15000)
  if (!Array.isArray(applications?.allowedApps) || !Array.isArray(applications?.blockedApps)) {
    throw new Error(`cuaAccess/applications returned an unexpected shape: ${JSON.stringify(applications)}`)
  }
  const icons = await rpcValue(session, 'cuaAccess/applicationIcons', {}, 15000)
  if (icons === null || typeof icons !== 'object') {
    throw new Error(`cuaAccess/applicationIcons returned an unexpected shape: ${JSON.stringify(icons)}`)
  }
  await session.execute(`(() => {
    const element = Array.from(document.querySelectorAll('button,[role=button],a')).find((candidate) => /插件|plugin/i.test((candidate.getAttribute('aria-label') || '') + ' ' + (candidate.textContent || '')))
    if (element) element.click()
  })()`)
  await new Promise((resolve) => setTimeout(resolve, 2500))
  const text = await session.execute('return document.body.innerText')
  if (!text.includes('自动电脑操作') && !text.includes('Computer use')) {
    throw new Error('plugin page does not show the built-in Computer Use card')
  }
  process.stdout.write('PASS desktop cua-linux profile integration\n')
} finally {
  await session.quit()
}
