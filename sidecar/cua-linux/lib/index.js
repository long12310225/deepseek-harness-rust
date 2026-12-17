import { access, constants } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import Schema from '@deepseek-ai/schemastery'
import { installCua } from '@deepseek-ai/dsh-cua'
import { CuaConfigFields } from '@deepseek-ai/dsh-cua/config'
import { COMMON_GUIDANCE, PLATFORM_INPUT_NOTES } from '@deepseek-ai/dsh-cua/guidance'
import { NativeError } from '@deepseek-ai/dsh-cua/native-client'

const CAPABILITIES = {
  platform: 'linux',
  permissions: { accessibility: true, screenRecording: true },
  methods: [
    'getCapabilities',
    'listApps',
    'findApps',
    'getApp',
    'launchApp',
    'activate',
    'show',
    'listWindows',
    'getState',
    'listActions',
    'getActionSchema',
    'performAction',
    'invoke',
    'mouseMove',
    'toggleMouse',
    'click',
    'setValue',
    'selectText',
    'typeText',
    'paste',
    'pressKey',
    'sendKeyEvent',
    'scroll',
    'drag',
    'screenshot',
  ],
  appLevelAccessibility: false,
  systemInput: true,
  keyboard: ['window'],
  browser: false,
  coordinateSpace: 'screenshot-pixels',
}

export const name = 'cua-linux'
export const inject = ['computerUse', 'tools', 'systemPrompt', 'subprocess', 'agents']

export const Config = Schema.object({
  ...CuaConfigFields,
  timeoutMs: CuaConfigFields.timeoutMs.default(60000),
  connectTimeoutMs: CuaConfigFields.connectTimeoutMs.default(60000),
  screenshotTimeoutMs: CuaConfigFields.screenshotTimeoutMs.default(60000),
  axTimeoutMs: CuaConfigFields.axTimeoutMs.default(10000),
  pasteReadTimeoutMs: CuaConfigFields.pasteReadTimeoutMs.default(60000),
  graceMs: CuaConfigFields.graceMs.default(60000),
  maxElements: CuaConfigFields.maxElements.default(2000),
  maxDepth: CuaConfigFields.maxDepth.default(25),
  textEventIntervalMs: CuaConfigFields.textEventIntervalMs.default(0),
})

function bundledHelperPath() {
  const arch = process.arch === 'arm64' ? 'linux-arm64' : 'linux-x64'
  const root = resolve(fileURLToPath(new URL('..', import.meta.url)))
  return join(root, 'native', 'bin', arch, 'dsh-cua-linux')
}

async function checkedHelper(path) {
  try {
    await access(path, constants.X_OK)
  } catch (error) {
    throw new NativeError(
      'NATIVE_UNAVAILABLE',
      `Linux Computer Use helper is not executable at ${path}: ${String(error?.message ?? error)}`,
    )
  }
  return path
}

function linuxGuidance() {
  const notes = [
    'Linux notes (X11/XWayland):',
    '- Window capture and input require an X11 DISPLAY (or XWayland). Pure Wayland sessions without XWayland are not supported.',
    '- Accessibility trees use AT-SPI2 when the application exposes it; otherwise the tree lists the target window.',
    '- Modifiers: ctrl/control/command map to Control, alt/option to Alt, shift to Shift, and win/super/meta to Super.',
  ].join('\n')
  return COMMON_GUIDANCE.replace(PLATFORM_INPUT_NOTES, notes)
}

function createChannel(owner, native) {
  const handle = owner.subprocess.spawn({
    argv: [native.helperPath],
    cwd: native.cwd,
    graceMs: native.graceMs,
    stdio: {
      stdin: 'pipe',
      stdout: 'pipe',
      stderr: { maxBytes: 65536 },
    },
  })
  if (!handle.stdin || !handle.stdout) {
    throw new NativeError('NATIVE_STARTUP', 'Linux CUA helper requires piped standard input and output')
  }
  let closed = false
  return {
    stdin: handle.stdin,
    stdout: handle.stdout,
    done: handle.done,
    close() {
      if (closed) return
      closed = true
      try {
        handle.stdin?.end()
      } catch {}
      try {
        handle.terminate()
      } catch {}
    },
    async waitForClose() {
      closed = true
      try {
        handle.stdin?.end()
      } catch {}
      const timer = setTimeout(() => {
        try {
          handle.terminate()
        } catch {}
      }, native.graceMs)
      try {
        await handle.done
      } finally {
        clearTimeout(timer)
      }
      try {
        await handle.waitForExit()
      } catch {}
    },
  }
}

export async function apply(ctx, config) {
  if (process.platform !== 'linux') {
    throw new Error('The Linux Computer Use provider requires Linux')
  }
  if (config.helperPath !== undefined && !config.helperPath.startsWith('/')) {
    throw new Error('Linux CUA helperPath must be absolute')
  }
  const helperPath = await checkedHelper(config.helperPath ?? bundledHelperPath())
  installCua(ctx, config, {
    helperPath,
    createChannel,
    getGuidance: () => linuxGuidance(),
    capabilities: CAPABILITIES,
    disposeNative: async () => {},
    heldInputState: true,
    permissionParameters: (_method, permission) => ({ permission }),
  })
}
