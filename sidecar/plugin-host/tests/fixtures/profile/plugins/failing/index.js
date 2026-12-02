/** Fixture plugin that fails while activating: the host must contain it and keep serving. */
export function apply() {
  throw new Error('fixture plugin failed to activate')
}
