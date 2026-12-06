// `pluginInventory/list` against the real Rust web host.
//
// The fixture host runs without a sidecar, so the projection is the empty,
// unmanaged snapshot; the desktop bridge smoke exercises the populated case.
import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcValue } from './support/rpc.ts'

test.describe('pluginInventory namespace', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost()
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('serves the empty unmanaged snapshot without a bridge', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const snapshot = (await rpcValue(page, 'pluginInventory/list', {})) as {
      entries: unknown[]
      managementAvailable: boolean
    }
    expect(snapshot.entries).toEqual([])
    expect(snapshot.managementAvailable).toBe(false)

    const fastest = await rpcValue(page, 'pluginRegistryProbe/fastest', {})
    expect(fastest).toBeNull()
  })
})
