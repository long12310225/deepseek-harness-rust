/** Fixture plugin mounted by the home-level patch layer. */
export const inject = ['tools']

export function apply(ctx) {
  ctx.tools.register({
    name: 'fixture_home',
    description: 'Marker tool from the home-level patch layer.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute: () => ({ layered: 'home' }),
  })
}
