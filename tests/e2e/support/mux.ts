// The `/api/remote.mux` stream carrier, driven from the page.
//
// A browser WebSocket carries the same frames the client bundle's Connection
// uses: `open` up, `item`/`error`/`end` down. The collector lives on the page so
// assertions can wait for a frame without moving stream state into the test
// process.
import type { Page } from '@playwright/test'

/** One stream this test opened. */
export interface StreamOpen {
  /** Logical stream identity. */
  streamId: string
  /** Remote endpoint, such as `session/follow`. */
  endpoint: string
  /** The endpoint's decoded carrier payload. */
  payload: unknown
}

/** One frame the host delivered. */
export interface MuxItem {
  streamId?: string
  value?: Record<string, unknown>
}

interface Collector {
  items: MuxItem[]
  errors: string[]
  sockets: Record<string, WebSocket>
}

const HOLDER = '__dshE2eMux'

/**
 * Install the page-side collector once per document.
 * @param page - page already on the host origin.
 */
async function ensureCollector(page: Page): Promise<void> {
  await page.evaluate((holderName) => {
    const globals = window as unknown as Record<string, unknown>
    if (globals[holderName] !== undefined) return
    globals[holderName] = { items: [], errors: [], sockets: {} }
  }, HOLDER)
}

/**
 * Open one logical stream on a fresh multiplexer socket.
 * @param page - page already on the host origin.
 * @param open - the stream to open.
 */
export async function openStream(page: Page, open: StreamOpen): Promise<void> {
  await ensureCollector(page)
  await page.evaluate(
    ({ holderName, open }) => {
      const collector = (window as unknown as Record<string, Collector>)[holderName]
      const origin = location.origin.replace(/^http/, 'ws')
      const socket = new WebSocket(`${origin}/api/remote.mux`)
      collector.sockets[open.streamId] = socket
      socket.addEventListener('message', (event: MessageEvent) => {
        try {
          collector.items.push(JSON.parse(String(event.data)) as MuxItem)
        } catch (error) {
          collector.errors.push(`${String(error)}: ${String(event.data)}`)
        }
      })
      socket.addEventListener('open', () => {
        socket.send(JSON.stringify({
          type: 'open',
          streamId: open.streamId,
          endpoint: open.endpoint,
          payload: open.payload,
        }))
      })
    },
    { holderName: HOLDER, open },
  )
}

/**
 * Every frame collected so far.
 * @param page - page whose collector is read.
 * @returns the frames in arrival order.
 */
export async function muxItems(page: Page): Promise<MuxItem[]> {
  return page.evaluate(
    (holderName) => (window as unknown as Record<string, Collector>)[holderName]?.items ?? [],
    HOLDER,
  )
}

/**
 * Wait until one collected frame contains `needle` on its stream.
 * @param page - page whose collector is read.
 * @param streamId - logical stream the frame belongs to.
 * @param needle - substring the frame's JSON must contain.
 * @param timeoutMs - how long to wait.
 */
export async function waitForFrame(
  page: Page,
  streamId: string,
  needle: string,
  timeoutMs = 30_000,
): Promise<void> {
  await page.waitForFunction(
    ({ holderName, streamId, needle }) => {
      const collector = (window as unknown as Record<string, Collector>)[holderName]
      return collector.items.some(
        (item) => item.streamId === streamId && JSON.stringify(item).includes(needle),
      )
    },
    { holderName: HOLDER, streamId, needle },
    { timeout: timeoutMs },
  )
}

/**
 * The latest stream item whose `value.type` matches.
 * @param page - page whose collector is read.
 * @param streamId - logical stream to read.
 * @param type - the item value's `type`.
 * @returns the matching value, or `undefined`.
 */
export async function lastValueOfType(
  page: Page,
  streamId: string,
  type: string,
): Promise<Record<string, unknown> | undefined> {
  const items = await muxItems(page)
  const matching = items.filter(
    (item) => item.streamId === streamId && item.value?.type === type,
  )
  return matching.at(-1)?.value
}

/**
 * Every `event` record delivered on one stream.
 * @param page - page whose collector is read.
 * @param streamId - logical stream to read.
 * @returns the session events, in arrival order.
 */
export async function streamedEvents(page: Page, streamId: string): Promise<Record<string, unknown>[]> {
  const items = await muxItems(page)
  return items
    .filter((item) => item.streamId === streamId && item.value?.type === 'event')
    .map((item) => item.value?.event as Record<string, unknown>)
}
