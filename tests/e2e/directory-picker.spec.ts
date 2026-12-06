// The `directoryPicker` Remote namespace against the real Rust web host.
//
// The fixture host composes the browse backend, so the in-app listing and
// child creation run against the temp account home, and the native `pick`
// verb answers the oracle's capability refusal. This is the host half of the
// Choose Workspace flow; the Tauri webview renders the native half.
import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcFailure, rpcValue } from './support/rpc.ts'

interface DirectoryListing {
  path: string
  home: string
  crumbs: { name: string; path: string; hidden: boolean }[]
  entries: { name: string; path: string; hidden: boolean }[]
  truncated: boolean
}

test.describe('directoryPicker namespace', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost()
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('lists the home directory by default and creates a child', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const home = (await rpcValue(page, 'directoryPicker/list', {})) as DirectoryListing
    expect(home.path).toBe(host.home)
    expect(home.home).toBe(host.home)
    expect(home.crumbs.at(-1)?.path).toBe(host.home)
    expect(home.truncated).toBe(false)

    const created = await rpcValue(page, 'directoryPicker/createDirectory', {
      path: host.home,
      name: 'workspace',
    })
    expect(created).toBe(`${host.home}/workspace`)

    const after = (await rpcValue(page, 'directoryPicker/list', {
      path: host.home,
    })) as DirectoryListing
    expect(after.entries.map((entry) => entry.name)).toContain('workspace')
    expect(after.entries.find((entry) => entry.name === 'workspace')?.path)
      .toBe(`${host.home}/workspace`)
  })

  test('refuses the native pick under the browse composition', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const failure = await rpcFailure(page, 'directoryPicker/pick', {})
    expect(failure.code).toBe('directory-picker/unavailable')
    expect(failure.message).toContain('needs the native capability')
    expect(failure.details).toEqual({ capability: 'browse' })
  })

  test('maps invalid payloads and non-qualified paths', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const invalid = await rpcFailure(page, 'directoryPicker/createDirectory', {
      path: host.home,
      name: 'a/b',
    })
    expect(invalid.code).toBe('gateway/bad-request')
    expect(invalid.message).toBe('invalid payload for host.createDirectory')

    const relative = await rpcFailure(page, 'directoryPicker/list', { path: 'relative' })
    expect(relative.code).toBe('directory-picker/unreadable')
    expect(relative.details).toEqual({ path: 'relative' })
  })
})
