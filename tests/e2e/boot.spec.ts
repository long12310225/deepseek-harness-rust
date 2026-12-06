// Boot parity: the host serves the vendored client document with the boot graph
// the shell reads, authenticates the entry URL, and refuses it without the
// launch token.
//
// The last case records the shipped host's own boot outcome. The vendored
// `dist/` is the client shell only: every product UI module (chat, sidebar,
// settings, approval) arrives as a host-served client-module boot row, and this
// host publishes none. The shell therefore renders its documented "Failed to
// load plugins" panel instead of the application; the assertion pins that state
// so the suite fails loudly the moment the host starts publishing rows, which
// is what unblocks the DOM-level product assertions.
import { test, expect } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'

/** The oracle's refusal body for a document request without a credential. */
const UNAUTHORIZED_BODY = 'dsh web authentication required; reopen the URL printed by dsh web.'

test.describe('web host boot', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost()
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('serves the client document with the injected boot graph', async ({ page }) => {
    const response = await page.goto(host.entryUrl, { waitUntil: 'load' })
    expect(response?.status()).toBe(200)
    await expect(page).toHaveTitle('DeepSeek Harness')

    const boot = await page.evaluate(() => (globalThis as unknown as Record<string, any>).__DSH_BOOT__) as Record<string, any>
    expect(Object.keys(boot).sort()).toEqual(['batches', 'entries', 'release', 'rev'])
    expect(Array.isArray(boot.entries)).toBe(true)
    expect(Array.isArray(boot.batches)).toBe(true)
    expect(typeof boot.release.version).toBe('string')
    expect(boot.release.version).not.toBe('')
    expect(typeof boot.rev).toBe('string')

    // The owner access baseline the shell reads beside the graph.
    expect(await page.evaluate(() => (globalThis as unknown as Record<string, unknown>).__DSH_REMOTE_ACCESS__))
      .toEqual({ type: 'baseline', owner: true })

    // `applyIndexInjections` runs from the head, before the entry module.
    expect(await page.evaluate(() => document.getElementById('root') !== null)).toBe(true)
  })

  test('serves the shell bundle the document references', async ({ page }) => {
    const requested: { url: string; status: number }[] = []
    page.on('response', (response) => {
      const url = new URL(response.url())
      if (url.pathname.startsWith('/assets/')) {
        requested.push({ url: url.pathname, status: response.status() })
      }
    })
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const entry = requested.find((asset) => asset.url.endsWith('.js'))
    expect(entry, 'the shell module is requested').toBeDefined()
    expect(entry?.status).toBe(200)
    expect(requested.some((asset) => asset.url.endsWith('.css') && asset.status === 200)).toBe(true)
  })

  test('refuses the document without the launch token', async ({ page }) => {
    const response = await page.goto(`${host.url}/`, { waitUntil: 'load' })
    expect(response?.status()).toBe(401)
    await expect(page.getByText(UNAUTHORIZED_BODY)).toBeVisible()
  })

  test('the desktop runtime mounts the shell with the keyboard capability', async ({ page }) => {
    await page.addInitScript(() => {
      const mark = (): void => {
        if (document.documentElement) document.documentElement.dataset.platform = 'linux'
      }
      mark()
      window.addEventListener('DOMContentLoaded', mark, { once: true })
      ;(window as unknown as Record<string, unknown>)['dshDesktop'] = {
        protocolVersion: 1,
        keyboard: { subscribe: () => () => {}, closeWindow: async () => {} },
      }
    })
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    await expect(page.getByText('Failed to load plugins', { exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'New session' }).first()).toBeVisible()
  })

  test('the shell reports the missing client-module view', async ({ page }) => {
    // This host publishes no client-module rows, so the `__ModuleLoader__`
    // queue facade is injected but the product surface cannot mount and the
    // shell names the missing bootstrap module.
    const bare = await startHost({ clientModules: false })
    try {
      await page.goto(bare.entryUrl, { waitUntil: 'load' })
      await expect(page.getByText('Failed to load plugins', { exact: true })).toBeVisible()
      await expect(
        page.getByText('client-modules: HTML did not preload @deepseek-ai/dsh-client-modules/client.js', { exact: true }),
      ).toBeVisible()

      const boot = await page.evaluate(() => (globalThis as unknown as Record<string, any>).__DSH_BOOT__) as Record<string, any>
      expect(boot.entries).toEqual([])
      expect(boot.batches).toEqual([])
    } finally {
      await bare.close()
    }
  })
})
