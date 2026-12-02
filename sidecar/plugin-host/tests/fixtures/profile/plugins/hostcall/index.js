/** Fixture plugin exercising the Rust service proxy. */
export const inject = ['bridge']

export function apply(ctx) {
  ctx.effect(() => () => {}, 'fixture-hostcall')
}
