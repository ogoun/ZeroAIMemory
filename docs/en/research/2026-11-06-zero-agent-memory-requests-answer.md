# ZeroAIMemory response to zero-agent proposals (2026-11-06)

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-06-zero-agent-memory-requests-answer.md)

Source document: [`2026-11-06-zero-agent-memory-requests.md`](2026-11-06-zero-agent-memory-requests.md). Owner decision 2026-11-06 (option "A"): minor fixes go into M6 (`0.0.11-m6`), major features go into M7 or a separate "Memory for your own agent" phase, the rest as needed.

## 1. Accepted in M6

| ID | What we do | Where in the M6 plan |
|---|---|---|
| CR-8 | MCP accounting takes the session from the header **or** the `session_id` argument. `session_id` in schemas `memory_search`, `memory_read`. Confirmed by reading the code: `mcp/mod.rs:257` looks only at the header. | Task 19 (new) |
| CR-7 | `timeout_ms` in `RecallReq` with an upper limit from configuration. `source`, `agent_block_version` in schema `memory_recall`. | Task 19 |
| CR-20 | `Idempotency-Key` on `POST /nodes`, `PUT`/`PATCH /nodes/{id}` (journal entry semantics: repeat → 200 and the original response, different body → 422). `idempotency_key` in `memory_write`. | Task 19 |
| CR-9 (part) | `/health.features` is the official way to discover capabilities, a flag per feature. `/api/v1` compatibility rule in the documentation. OpenAPI goes into M7. | Task 19 + 13c |
| Appendix | `focus` in `memory_read` (7b). Captured task in `open` in the digest (8a). `brief` subagent without `session_id` suppresses parent hints (check together with epochs 7a, fix in 19). README and outdated comments (13c). `w:` prefix in link lists (19). `memory_update_entry` description (19). Session snapshot — 17c. | various |

## 2. Moved to M7 / separate phase

CR-4 (changelog), CR-6 (atomic task issuance), CR-10 (deduplication under race), CR-12 (batch write), CR-19 (entry provenance), CR-2 (tokens with scope), CR-3 (subagent identity), CR-1 (`artifact` view), CR-18 (Knowledge utilities in hints), CR-5 (trigger descriptions and masking with test examples). Reason: these are new entities and a security model that need their own specification. Designing them at the end of M6 is a quality risk.

## 3. As needed

CR-11, CR-13, CR-14, CR-15, CR-16 — each has a workaround. There is no current need.

## 4. What is incorrect in the description

Verification of task 19 (2026-11-11, branch `m6-portability`): every claim in CR-7, CR-8, CR-20 and the appendix lines was checked against the code and by test. Line numbers in the request were given at the `13b0bac` cut and have since shifted — this is not considered a discrepancy. Verdict: **correct**, **inaccurate** (the gist is right, the detail is not) or **incorrect**.

### CR-7

| Claim | Verdict | Check |
|---|---|---|
| `recall.timeout_ms` = 200 ms and is designed for hooks | correct | `config.rs` (default 200), `recall_timeout_ms_param_full_digest`: absent when the delay is 600 ms — `recall timeout` |
| `source` is accepted by `memory_recall` but is not declared in the schema. The same applies to `agent_block_version`. | correct | `mcp/tools.rs`: both fields were present in `pick` but not in the schema. `mcp_recall_schema_has_source_block_timeout` |
| With `timeout_ms: 1000` on a slow disk, a full digest will be produced. | Correct after the fix. | Same test: the collection step is delayed by 600 ms, the response is full, with no warning. |

### CR-8

| Claim | Verdict | Check |
|---|---|---|
| `account()` inspects only the header. | correct | `mcp/mod.rs`: `explicit = rest.header(SESSION_HEADER).is_some()`, `session_touch(…, None)` |
| `/recall` treats the session as explicit based on the body field. | correct | `api/sessions.rs::request_session`: `body \|\| !implicit` |
| `memory_recall` with `session_id` and no header falls through to `tokens_unattributed`. | Correct, and worse. | According to the code: `account()` without a header writes to `unattributed`, while REST `/recall` marked "issued" in the argument session — accounting and marks diverged. Test `mcp_session_id_arg_accounts_session` failed before the fix (with `memory_read` and `session_id` there were no marks at all), and after the fix — three calls are accounted for in the argument session, `unattributed` is empty. |
| `memory_search` and `memory_read` do not have the `session_id` field. | Inaccurate. | It was not in the MCP schema, but REST `/search` and `/read` have long accepted the `session_id` body field. MCP simply did not forward it (`pick` without the field). |
| (Not mentioned) Header and argument together. | Addition (according to the code). | Previously, with `memory_recall` the argument took precedence (body overrode header), while accounting followed the header. Now differing values produce a 400 error (`mcp_session_header_and_arg_conflict_400`). |

### CR-20

| Claim | Verdict | Check |
|---|---|---|
| `Idempotency-Key` exists only for `POST /spaces/{space}/entries` and `/supersede`. | correct | Report, idea, question, and task follow the same route. `PATCH /entries/{id}` (`append` journal write action) also lacks the key — see "Remaining" below. |
| `POST /nodes` and `PATCH /nodes` have no protection. | Correct, and also for `PUT`. | The header was not read by any of the three. |
| Repeating `op: append` will duplicate the text. | correct | `patch_append_idempotent` before the fix: two `PATCH append` with the same key — two insertions. `memory_write_idempotency_key`: without a key it remains unchanged (`append` and `prepend` apply to the current text regardless of `base_rev ≤ current`). |
| Journal entry semantics: "a repeat returns 200 and the original result" | Inaccurate. | Journal entries with M3 return 200 on a repeat along with the **current** state of the entry, not the stored first response. Nodes behave the same way (`patch_append_idempotent`: a repeat after someone else's edit shows the latest revision). |

### Appendix rows

| Observation | Verdict | Check |
|---|---|---|
| `memory_read` with `focus` returns 400 until task 7b | Was correct. Closed by 7b | `mcp_read_focus` |
| `brief` without `session_id` marks the display in the header (parent) session and disables its hints | Inaccurate on the mechanism, correct on the consequence | The `subagent-start` hook always sends `session_id` in the body. Without `agent_id` it **explicitly** substituted the parent id (comment: "the display is counted in the parent session"). The consequence is confirmed: `subagent_brief_does_not_mute_parent_hints` before the edit — the parent's `prompt` hint for the trap from the package is cleared. Now the package without `agent_id` goes in the subagent's own session with the parent's `parent_id` |
| `memory_writes` grows from `claim`, `release`, `POST /cache`, and status changes | correct | All of them are in `memory_routes` (`api/mod.rs`). `mcp_read_and_cache_put_roundtrip` (the digest entry write — `memory_writes = 1`) |
| The digest shows only `in_progress` and `blocked`. The captured `open` is not visible | Was correct. Closed by 8a | `api/recall.rs` ("Tasks" section: `open` with a live capture) |
| `.zeroaimemory/area.toml` is described in the specification but is not read | correct | Neither the client nor the server reads the file (code search) → 13c (specification) |
| README lags behind | correct | → 13c |
| Outdated comments: the token's "expiration" | correct | The token has no expiration column (`migrations/system/0001_init.sql`). The `mcp/mod.rs` comment was fixed in task 19, the rest → 13c |
| The `memory_update_entry` description is incomplete: `propose` and `decide` also lack `rev` | correct | The description listed four actions, the `rev` field schema has six. Fixed, `mcp_ref_prefixes_include_w` |
| The `w:` prefix works but is not listed | correct | `memory_read w:<id>` reads the idea. The lists in the MCP descriptions and code documentation have been supplemented (`mcp_ref_prefixes_include_w`) |
| Session snapshot: the route is missing | Was correct. Closed by 17c | `PUT\|GET /sessions/{id}/snapshot` |

### What was done in M6 (task 19)

Developer description for the client — [`docs/api-compat.md`](../api-compat.md): `/api/v1` compatibility rule, `features` flags (including the new `recall_timeout`, `idempotent_nodes`, `mcp_session_arg`, as well as `epochs`, `unattributed`, `holdout`, `backup`, `export`, `import`), explicit MCP session, `/recall` deadline, idempotency table.

### Remaining (M7)

- `Idempotency-Key` on journal entry edit (`PATCH /entries/{id}`, including `append`) and on `POST /entries/{id}/answer|claim|propose|decide` — the same class of retry as CR-20, but outside the request. Together with CR-12 (batch write, per-item idempotency).
- OpenAPI for `/api/v1` (CR-9).

## 5. Related owner solution (2026-11-06)

Secret masking on full read by the agent (L2, `range`, MCP): in M7. The agent receives `‹secret›`, the original text stays in the database and is visible in the WebUI. The agent takes keys from Vault.
