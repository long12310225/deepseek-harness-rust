# SDK fixtures

`initialize-prompt-wait.jsonl` is a paced SDK transcript recorded against
`@deepseek-ai/dsh@0.2.3-alpha.3` with the local mock LLM server. It covers
initialize, prompt receipt, streamed session events, `session/wait`, and
shutdown.

Why not `rust-anything app record`: that recorder writes static stdin and closes
the pipe, so `shutdown` disposes the runtime before async `initialize` settles.
The error-path SDK cases still use `app record`; success paths use
`compat/oracle/record-sdk.mjs`.

Metadata lives beside the transcript in `initialize-prompt-wait.meta.json`.
