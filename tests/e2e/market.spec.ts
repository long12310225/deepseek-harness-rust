// Plugin market against the deterministic fixture index.
import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcValue } from './support/rpc.ts'

const FIXTURE_INDEX = 'http://127.0.0.1/fixture/index.json'

test.describe('plugin market', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost({ marketFixture: true })
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('lists the fixture index and searches its plugins', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const indexes = (await rpcValue(page, 'pluginMarket/listIndexes', {})) as {
      url: string
      title?: string | null
    }[]
    expect(indexes.map((index) => index.url)).toContain(FIXTURE_INDEX)

    const search = (await rpcValue(page, 'pluginMarket/search', {
      url: FIXTURE_INDEX,
      query: { sort: { kind: 'index' }, offset: 0, limit: 10 },
    })) as {
      total: number
      nextOffset?: number
      entries: {
        name: string
        defaultVersion: string
        installation: { status: string }
        versions: { version: string }[]
      }[]
    }
    expect(search.total).toBe(2)
    expect(search.nextOffset).toBeNull()
    expect(search.entries.map((entry) => entry.name)).toEqual(['dsh-a', 'dsh-b'])
    expect(search.entries[0]?.defaultVersion).toBe('1.0.0')
    expect(search.entries[0]?.versions.map((version) => version.version)).toEqual(['1.0.0'])
    expect(search.entries[0]?.installation.status).toBe('not-installed')

    const refreshed = (await rpcValue(page, 'pluginMarket/listIndexes', {})) as {
      url: string
      title?: string | null
      error?: unknown
    }[]
    const fixture = refreshed.find((index) => index.url === FIXTURE_INDEX)
    expect(fixture?.title).toBe('Fixture market')
    expect(fixture?.error).toBeUndefined()
  })
})
