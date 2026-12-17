/**
 * Fixture plugin: the tool/command/event/settings surface the sidecar test drives.
 *
 * It registers as an effect-owning plugin (every registration goes through
 * ctx.tools/ctx.commands/ctx.on), declares a Config schema so the settings
 * inventory has a namespace to report, and records its own disposal so a
 * shutdown test can observe teardown.
 */
export const name = 'fixture-basic'
export const inject = ['tools', 'commands', 'bridge']

/** Standard-schema Config with a JSON projection, so settings can be described. */
export const Config = {
  '~standard': {
    version: 1,
    vendor: 'fixture',
    validate(value) {
      const input = value === undefined || value === null ? {} : value
      return { value: { greeting: typeof input.greeting === 'string' ? input.greeting : 'hello' } }
    },
  },
  toJSON() {
    return {
      type: 'object',
      properties: { greeting: { type: 'string', default: 'hello' } },
      additionalProperties: false,
    }
  },
}

export function apply(ctx) {
  const config = ctx.fiber?.config ?? {}
  ctx.tools.register({
    name: 'fixture_echo',
    description: 'Echo the arguments and the plugin config back.',
    parameters: {
      type: 'object',
      properties: { text: { type: 'string' } },
      required: ['text'],
      additionalProperties: false,
    },
    outputSchema: {
      type: 'object',
      properties: { text: { type: 'string' }, greeting: { type: 'string' } },
      required: ['text', 'greeting'],
      additionalProperties: false,
    },
    execute(args) {
      return { value: { text: String(args?.text ?? ''), greeting: String(config.greeting ?? '') } }
    },
  })

  ctx.tools.register({
    name: 'fixture_exec',
    description: 'Report the call identity and owning agent session the host passed.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute(_args, exec) {
      return {
        value: {
          callId: exec.callId ?? null,
          sessionId: exec.sessionId ?? null,
          agentSessionId: exec.agent?.session?.id ?? null,
          agentId: exec.agent?.id ?? null,
        },
      }
    },
  })

  ctx.tools.register({
    name: 'fixture_fail',
    description: 'Fail with a structured plugin error.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute() {
      const error = new Error('fixture failure')
      error.code = 'FIXTURE_FAILED'
      error.reason = 'the fixture always fails'
      throw error
    },
  })

  ctx.tools.register({
    name: 'fixture_crash',
    description: 'Terminate the sidecar process, to observe crash containment.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute() {
      process.exit(7)
    },
  })

  ctx.tools.register({
    name: 'fixture_host',
    description: 'Call a Rust-hosted service through the bridge proxy.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    async execute() {
      const sum = await ctx.bridge.callService('hostMath', 'add', [2, 3])
      return { value: { sum } }
    },
  })

  ctx.tools.register({
    name: 'fixture_after_dispose',
    description: 'Answer only while the plugin is mounted.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute() {
      return { value: { mounted: true } }
    },
  })

  ctx.commands.register({
    name: 'fixture-cmd',
    description: 'Echo the raw command input.',
    input: { hint: 'any text' },
    handler(invocation) {
      return { echoed: invocation.rawInput, config: config.greeting ?? null }
    },
  })

  ctx.on('fixture/ping', (payload) => {
    ctx.bridge.emit('fixture/pong', { echoed: payload, plugin: name })
  })

  ctx.effect(() => () => {
    ctx.bridge.emit('fixture/disposed', { plugin: name })
  }, 'fixture.dispose-hook')
}
