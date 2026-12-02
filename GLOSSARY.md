# Glossary

- **Bundle / profile / patch**: Cordis composition layers. A profile selects a
  bundle; patches insert, remove, or reconfigure plugin rows.
- **Composition row**: one plugin entry in `cordis.patch.yml` with `id`, `name`,
  optional `inject`, `config`, and `disabled`.
- **Session generation**: an immutable committed `session.vN.jsonl[.zstd]`.
- **Surface op**: a positional replacement/patch against the projected session
  surface; it never changes node membership.
- **deriveMessages**: the deterministic projection from session events to the
  model message list.
- **dsh_* extension**: DeepSeek request body extension (`dsh_plugin_packages`,
  `dsh_session_log`) with versioned payloads.
- **Acceptance watermark**: `throughSeq` recorded when DeepSeek accepts a
  session-log upload.
- **Card union**: tool presentation union `generic|terminal|diff|search|read|web`.
- **Typert Remote**: `/api/<namespace>/<method>` call convention used by the
  React client, with `remote.mux` for streams.
- **Handoff**: desktop-to-host boot injections and readiness/shutdown seam.
- **Wave**: an independently gated slice of the port.
