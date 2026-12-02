# Rules

Behavioral rules learned during the port. `rust-anything rules --add` is the
preferred way to append; keep this file in sync.

1. The pinned upstream commit is the oracle. When behavior is ambiguous, read
   the oracle source, docs, or a recorded case; never choose the "more
   reasonable" behavior.
2. Never loosen a compatibility verdict. Do not use float tolerance,
   accept-known-diffs, or edited recordings to make a gate pass.
3. Record first, then port. A unit is not done until its recorded cases replay.
4. Model-visible content must be reconstructible from the session log.
5. Every registration is an effect and must have a dispose path.
6. Waterfall listeners must call `next()`. Fail loud on misconfiguration.
7. No hardcoded tunables; config fields are validated and explicit.
8. Branded IDs cross boundaries; no `as unknown`; errors use `HarnessError`
   codes.
9. Exactly one trailing newline per file.
10. Do not silently drop capability. Disable with an explicit reason.
11. Do not modify the read-only oracle repository. Only read, build, record.
12. No real API keys in the repo; CI uses mock/replay only.
