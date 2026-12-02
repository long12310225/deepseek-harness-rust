// Chat-turn parity at the browser level: a prompt accepted by the host runs a
// real agent turn against the mock LLM server, and the reply reaches the browser
// as session events on `session/follow`.
//
// The product surfaces that render these events (the chat transcript and the
// sidebar list) are client modules this host does not serve yet, so the
// assertions read the same frames the client's Connection and session manager
// consume instead of DOM text. The boot case pins that gap.
import { test, expect } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { openStream, waitForFrame, lastValueOfType, streamedEvents } from './support/mux.ts'
import { rpcValue } from './support/rpc.ts'

/** A stable Session identity for every prompt in this file. */
const SESSION_ID = '6f1c2b4a-3d5e-4f60-8a91-0b2c3d4e5f60'

/** Text the test sends. */
const PROMPT_TEXT = 'Say hello to the parity suite'

/** The recorded mock LLM success text (`tools/mock-llm/serve.mjs`). */
const MOCK_REPLY = 'Hello from mock.'

/** Follow payload addressing one Session. */
function follow(sessionId: string): { args: unknown } {
  return { args: { request: { address: { kind: 'session', sessionId } } } }
}

test.describe('chat turn', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost({ turns: true, seedSession: SESSION_ID })
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('a prompt streams the mock model reply on session/follow', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    await openStream(page, { streamId: 'follow', endpoint: 'session/follow', payload: follow(SESSION_ID) })
    await waitForFrame(page, 'follow', '"type":"snapshot"')

    const snapshot = await lastValueOfType(page, 'follow', 'snapshot')
    expect(snapshot?.['header']).toMatchObject({ id: SESSION_ID })
    expect(Array.isArray(snapshot?.['records'])).toBe(true)

    const accepted = await rpcValue(page, 'session/prompt', {
      request: {
        requestId: 'prompt-1',
        sessionId: SESSION_ID,
        mode: 'queue',
        content: [{ type: 'text', text: PROMPT_TEXT }],
      },
    })
    expect(accepted).toEqual({ accepted: true })

    // The reply arrives as a live frame, not as part of the opening snapshot.
    await waitForFrame(page, 'follow', MOCK_REPLY)

    const events = await streamedEvents(page, 'follow')
    const types = events.map((event) => event['type'])
    expect(types).toContain('user/message')
    expect(types).toContain('assistant/message')
    expect(types.indexOf('user/message')).toBeLessThan(types.indexOf('assistant/message'))

    const user = events.find((event) => event['type'] === 'user/message') as {
      data: { content: { type: string; text?: string }[] }
    }
    expect(user.data.content.map((block) => block.text).join('')).toBe(PROMPT_TEXT)

    const assistant = events.find((event) => event['type'] === 'assistant/message') as {
      data: { message: { role: string; content: { type: string; text?: string }[] } }
    }
    expect(assistant.data.message.role).toBe('assistant')
    const reply = assistant.data.message.content
      .filter((block) => block.type === 'text')
      .map((block) => block.text)
      .join('')
    expect(reply).toBe(MOCK_REPLY)
  })

  test('the session list shows the Session and the page history holds the turn', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const accepted = await rpcValue(page, 'session/prompt', {
      request: {
        requestId: 'prompt-2',
        sessionId: SESSION_ID,
        mode: 'queue',
        content: [{ type: 'text', text: PROMPT_TEXT }],
      },
    })
    expect(accepted).toEqual({ accepted: true })

    // The list row the sidebar renders: identity, activity time, and the two
    // live-Session facts this host can answer.
    await expect
      .poll(async () => {
        const list = (await rpcValue(page, 'session/list', {})) as { items: Record<string, unknown>[] }
        return list.items.find((item) => item['sessionId'] === SESSION_ID)
      })
      .toMatchObject({
        sessionId: SESSION_ID,
        agentAvailable: true,
        running: false,
        blank: false,
      })

    const list = (await rpcValue(page, 'session/list', {})) as { items: Record<string, unknown>[] }
    const row = list.items.find((item) => item['sessionId'] === SESSION_ID)
    expect(typeof row?.['updatedAt']).toBe('number')
    expect(row?.['updatedAt'] as number).toBeGreaterThan(0)

    // The history the transcript renders, read the way the client pages it.
    const page1 = (await rpcValue(page, 'session/page', {
      request: { address: { kind: 'session', sessionId: SESSION_ID }, maxMessages: 20 },
    })) as { records: { type: string; event: { type: string; data: any } }[]; cursor: number }
    expect(page1.cursor).toBeGreaterThan(0)
    const historyTypes = page1.records.map((record) => record.event.type)
    expect(historyTypes).toContain('user/message')
    expect(historyTypes).toContain('assistant/message')
    const assistant = page1.records
      .map((record) => record.event)
      .find((event) => event.type === 'assistant/message')
    expect(JSON.stringify(assistant?.data)).toContain(MOCK_REPLY)
  })
})
