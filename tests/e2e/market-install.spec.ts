// Install a bundle from a loopback fixture registry through the real sidecar.
import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcValue } from './support/rpc.ts'

test.describe('plugin market install', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost({ fixtureRegistry: true })
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('installs the market target and reloads its plugin', async ({ page }) => {
    expect(host.marketIndex).toBeTruthy()
    const indexUrl = host.marketIndex as string
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    await rpcValue(page, 'pluginMarket/setIndexes', { urls: [indexUrl] })
    const indexes = (await rpcValue(page, 'pluginMarket/listIndexes', {})) as { url: string }[]
    expect(indexes.map((index) => index.url)).toContain(indexUrl)

    const search = (await rpcValue(page, 'pluginMarket/search', {
      url: indexUrl,
      query: { sort: { kind: 'index' }, offset: 0, limit: 10 },
    })) as {
      total: number
      entries: {
        name: string
        defaultVersion: string
        installation: { status: string }
        versions: { version: string; install: { spec: string; registry?: string | null } }[]
      }[]
    }
    expect(search.total).toBe(1)
    const entry = search.entries[0]
    expect(entry?.name).toBe('dsh-fixture-bundle')
    expect(entry?.defaultVersion).toBe('1.1.0')
    expect(entry?.installation.status).toBe('not-installed')
    expect(entry?.versions.map((version) => version.version)).toEqual(['1.1.0', '1.0.0'])
    const target = entry?.versions.find((version) => version.version === '1.0.0')?.install
    expect(target?.spec).toBe('dsh-fixture-bundle@1.0.0')
    expect(target?.registry).toBeTruthy()

    const installed = (await rpcValue(page, 'pluginManager/installBundle', {
      spec: target?.spec,
      options: { registry: target?.registry, enabled: true },
    })) as { application: string; target: string; version?: string | null; bundle?: string | null }
    expect(installed.application).toBe('applied')
    expect(installed.target).toBe('dsh-fixture-bundle')
    expect(installed.version).toBe('1.0.0')
    expect(installed.bundle).toBe('dsh-fixture-bundle')

    const withUpdate = (await rpcValue(page, 'pluginMarket/search', {
      url: indexUrl,
      query: { sort: { kind: 'index' }, offset: 0, limit: 10 },
    })) as { entries: { installation: { status: string } }[] }
    expect(withUpdate.entries[0]?.installation.status).toBe('update-available')
    const updated = (await rpcValue(page, 'pluginManager/updateBundle', {
      name: 'dsh-fixture-bundle',
      version: '1.1.0',
      options: { registry: target?.registry },
    })) as { result: { changed: boolean; version?: string | null } }
    expect(updated.result.changed).toBe(true)
    expect(updated.result.version).toBe('1.1.0')

    const bundles = (await rpcValue(page, 'pluginManager/listBundles', {})) as {
      name: string
      availability: string
      installed: boolean
      enabled: boolean
      version?: string | null
    }[]
    const row = bundles.find((bundle) => bundle.name === 'dsh-fixture-bundle')
    expect(row).toBeTruthy()
    expect(row?.availability).toBe('profile')
    expect(row?.installed).toBe(true)
    expect(row?.enabled).toBe(true)
    expect(row?.version).toBe('1.1.0')

    const inventory = (await rpcValue(page, 'pluginInventory/list', {})) as {
      entries: { entryId: string; fiberPhase?: string | null }[]
    }
    expect(
      inventory.entries.some(
        (entry) =>
          entry.entryId.includes('fixture-bundle-tool') && entry.fiberPhase === 'active',
      ),
    ).toBe(true)

    const after = (await rpcValue(page, 'pluginMarket/search', {
      url: indexUrl,
      query: { sort: { kind: 'index' }, offset: 0, limit: 10 },
    })) as { entries: { installation: { status: string } }[] }
    expect(after.entries[0]?.installation.status).toBe('installed')
  })
})
