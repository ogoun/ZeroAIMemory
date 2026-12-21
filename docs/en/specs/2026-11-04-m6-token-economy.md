# M6. Token savings — specification

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-11-04-m6-token-economy.md)

Status: **moved to specification v1.24** (2026-11-14, release `0.0.11-m6`; new §10.9 "Session snapshot" and §16.4 "Memory transfer: copy, restore, export and import", explicit revision of §10.7, the v7 block in §14.2, and across §4–§21; export and import, backup and restore moved from M7). This document remains the history of the solution; the current description is the specification, and in case of discrepancy the code and the specification take precedence. Decisions marked **[compiler decision]** and 25 compiler decisions of the M6 plan have been moved into the specification with the note "[compiler decision of the M6 plan, item N]" (summary — specification §21 item 18; **approved by the owner on 2026-11-14**). The acceptance figures on the holdout (§17) are the result of task 13b (`docs/plans/2026-11-04-m6-token-economy-log.md` stage journal, "M6 result").

**Implementation deviations from this specification** (by code; details, `файл:строка` and rationale — specification v1.24 and the stage journal):
1. **§4.3, §4.4.** The lines about knowledge of the client file **change** — the v2 view of `<title> [<kind>·возможно устарело] <ref>`, like server hints (coordinator decision, refinement of task 13a). The `[cache]` card line contains only the date (task 6).
2. **§5, §13.** The rule for rejected approaches is recorded in a form the server reads: `data: {kind: "decision", decision: {options, chosen, rationale}}`. ADR keys at the top level of `data` for a decision — 422 (on creation and `supersede`; `PATCH` — only for new keys), and the WebUI does not carry them over on replacement (review 13a, I1, m1, m2).
3. **§6.** `focus` together with `section|locator|since_rev|range` or another `tier`, `focus` without text, and `range` for `a:`/`b:`/`d:` — 400 for the whole request, not `invalid` for the element (task 7b).
4. **§7.1.** MCP accounting writes `McpServer::call_tool` (`mcp::account`, in the background after the response), not `tools::call` (decision 3 of task 3; deviation from item 8 of the plan). `CLAUDE_CODE_SESSION_ID` is removed: `.mcp.json` Claude Code — stdio `zam mcp` (review of task 3, I4). MCP without an explicit session does not get an implicit session in search, read, and `/recall`; an implicit session exists only for `memory_writes` and only at the top level (tasks 3, 19). The `session_id` and `X-Zam-Session` arguments differ — 400 (task 19). `(выдавалось, в выжимке)` — without the fragment (controller decision of 2026-11-06).
5. **§8.** Ideas are a priority within the budget, not a reserve. The L1 rule text — up to 200 tokens (a single-line paragraph, with the heading repeating the path omitted) instead of `note_l1`; when space runs short — an L0 line or the path. Pitfalls — without the fragment. The snapshot section comes after responses and ideas (tasks 8a, 8c, 17c). The output is trimmed by the server to the agent channel limit (`output_limit`: Claude Code 9000 characters, Codex 7500 bytes; a client without the field — 7500 bytes) — an addition to task 8a.
6. **§8a.** `PostCompact` reads the agent journal (the digest — from `compact_summary`, the rest — from the tail). The "`PostCompact` arrived" flag — the snapshot is no older than 5 minutes. The end flag for a catch-up snapshot — a local `ended` in `snapst-*`. `PostCompact` does not set `ended_at`. The command — `zam sessions snapshot` with the `session` group alias (task 17b). The prefilter is specific to the format. The fifth reduction step is files. The flag rules (`mask_flags`) — **the command field only**, and in the client, not in `zam-secrets` (the move is M7) (task 17a and review edits). The server truncates fields that exceed the limits instead of returning 422. `PUT` — only with `X-Zam-Session` equal to `{id}` (there is no path via the MCP binding). There is no session on the server — 404 without logging (task 17c).
7. **§10.** The "not at the ceiling" set is 59.6 % at a 60 % threshold (approved by the controller). A/A of the hybrid — 2 times instead of K = 3. `kind_boost_exempt` accounts for `contradicts` in both directions, `order_by_contradicts` — outbound only (task 10).
8. **§11.** `search.boost_area` = 1.0 — a controller decision on the grid, not "1.10 on a tie" (task 11).
9. **§12.** Session `holdout` is selected deterministically (blake3 of the session id), not randomly (task 12).
10. **§12a.** The criterion result is **3/10** against a threshold of 6. The owner's response of 2026-11-09, "Accept 3/10,
    the rest in M7" (revision of the importance scoring method). Ranks on the old client's data do not
    match v0.0.10-m5.7. Only the call weight matches, as the weights for link types have changed. The flag
    comes from the `POST /code/sync` and `features: code_recv` responses, not from the `recv_count`
    `/code/status` (task 14).
11. **§12b.2–§12b.4.** Liveness of the `.zam-backup` flag is verified by an OS lock, not by `pid`.
    `PRAGMA query_only` is not set. `system.db` is cleared twice (before and after the user bases,
    review 18a, I2). Migration of the old schema runs inside `restore`, not on first open (task
    18a). The `no_recent_backup` warning appears only in `GET /index/status` (it is not
    shown in the WebUI — M7), and only `[backup] dir` catalog copies are counted (`--zip` copy to another
    location (the warning is not cleared).
12. **§12b.5.** `imported_from` is migration column 0025 of `nodes` and `entries`, not a `data` field.
    (otherwise typed parsing of `data` would lose it). Import is asynchronous — 202 and polling of `GET /spaces/{space}/imports/{job}`. Archive file names beyond the specification — `~h<hash>` for long
    segments, NFC, `COM0`/`LPT0` (tasks 18b1, 18b2).
13. **§13.** Block v7 — "one `focus`" in the search bar (+1 token): **483 ru / 479 en** instead of the estimate
    482/478 (the implementer's decision for task 13a). Migration 0025 was appended after its first application —
    the intermediate build database is rebuilt (`schema_repair`, task 19, review I-1). The system database —
    without new `user_settings` rows. The `zam` text for an old server is "the server does not support
    space export: zam-server 0.0.11-m6 or later is required" (the same for import).
14. **§14.** The `recall.max_timeout_ms` key (1..=60000, 2000) was added by task 19 (it is missing from the summary).
    `recall.prompt_min_score_fts` without a value equals `recall.prompt_min_score`.
15. **§16 item 16, §17 item 20.** The query word on the stop stem stays in the threshold denominator (a match
    with the idea word is neutral). `LightSearch` is in `zam-store`. The `inner_search` microbenchmark is 5.7 ms
    against a target of ≤ 4 ms in debug (not met; closed by a release-mode bench measurement, the +15 ms threshold
    is met) (task 16).
16. **§16, §17 item 18, §17 item 21.** The "Sessions" WebUI page is new (`SessionsView.svelte`,
    `#/sessions`). `rules_heavy` is in `GET /index/status` and as a badge on the Rules space (there is no separate
    Rules page) [the plan author's decision, item 16]. Navigation via a report link is only
    `vscode://file/…`, the other `vscode:` are text (the M12 owner's reply, 2026-11-10).
17. **§3.5 (grids).** `search.brief_min_rel` is left at 0 (the rule conditions are met, but there is no cheaper option without
    regression outside the grid, no value; task 5). The grid for Codex is reduced to the 3–4 best points
    of Claude and the defaults (the owner's reply of 2026-11-08, item 11). The rule "difference ≤ 2 % — the larger
    budget" is interpreted by the total session token count (task 8c).
18. **§17 item 15.** In release, the hook's p95 is compared against the budget plus the spread of an empty call.
    Standalone expiry checks (`fail_open_when_server_down` and others) take the best of three calls —
    a deliberate compromise against HDD spin-ups (review 17d, Minor 4).
19. **§17 item 18.** There is no English "PDF / Print" signature. Offline packaging was verified manually on
    Windows cpu (tasks 15a, 15c).
20. **§17 item 19.** There is no live Codex journal (step 0 of task 17a — Claude Code 2.1.314 only):
    the Codex format was verified against documentation and `-doc-` fixtures. The Codex item remains open
    [plan author's decision, item 18].
21. **§17 item 25, §16 item 19 (CR-20).** `Idempotency-Key` is at the nodes (`POST /nodes`, `PUT`, and `PATCH /nodes/{id}`). `PATCH /entries/{id}` (`append` journal entries) and `answer|claim|propose|decide`
    have no key — M7. A retry returns the node in its current state, not the original response. A node in the trash returns 409 at
    `POST` and 404 at `PUT`/`PATCH`. The `timeout_ms` limit at `/recall` is `max(recall.max_timeout_ms, recall.timeout_ms)` (task 19, review M-1, M-3).
22. **§7.1 (Codex).** The `agent-<pid>.json` binding file is written for all ancestors of the hook process up to
    the agent (no deeper than 4, `BINDING_ANCESTORS_MAX`), and `zam mcp` takes the most recent matching file,
    not the first one (task 3, `crates/zam-cli/src/cmd/hook/binding.rs`).

Original status: **revision 4.8** (2026-11-10). Incorporated:
- owner decisions on 24 M6 questions (answer 23 changed by "Ideas"-5 response);
- owner responses from M5.6 (items 9–15). Among them — the code map ranking task (§12a) and M5.6 debts;
- review of revision 1 (verdict CHANGES REQUESTED. I3 and I4 removed, C3 and I9 relaxed);
- **revision 4 — after the M5.7 "Ideas" release** (`main` v0.0.10-m5.7, merge `9136305`, specification v1.23):
  - number shift: `0.0.11-m6` version, instruction block **v7**, migration **`0025`**, transfer to
    **specification v1.24** (M5.7 journal, "Transfer to M6", items 1–4, 9);
  - owner response "Ideas"-5: the `### Идеи` section is included in TS-2 measurements (§3.1, §3.3);
  - "Transfer to M6" from the M5.7 journal, items 5–11, and final M5.7 review comments — §7.2, §8, §9,
    task 16 "M5.7 debts";
  - owner responses on M5.5 (items 1, 5, 6 — into M6) — task 15;
  - Owner decision on baton-1 = A: **session snapshot** from the agent journal (§8a, task 17) and the rule
    of the "record rejected approaches" protocol (§13).
- **Revision 4.1 — edits from the review of revision 4** (CHANGES REQUESTED):
  - C1 — journal formats in §8a corrected: Claude digest — `isCompactSummary` after
    `compact_boundary`, primary source — `PostCompact.compact_summary`; `type: "summary"` —
    header; Codex — `compacted`, requests — `event_msg`/`user_message`. A whitelist of extractable fields was introduced. Live fixtures became step 0 of task 17 (owner question 2);
    I1–I8 — snapshot budget (separate stream, hard limit ≤ 50 ms, release), display quotas and digest tail,
  - I1–I8 cover the snapshot budget (a separate thread with a hard deadline of 50 ms or less in release builds), display quotas and the tail
    criteria §17 item 19, micro-measurement of task 16, `zam session snapshot`/`recv_count` matrix;
    acceptance criteria in §17 item 19, the microbenchmark in task 16, the `SessionEnd`/`PostCompact` matrix,
  - Minor changes include prefixes `snapq-`/`snapst-`, `gc_sessions`, primary key `tokens_unattributed`, a revision of the specification
    §10.7, a common ancestor in Codex (§7.1), line references, the default v7 block without the rule
    in the block (line count), `hint_recall` without idea hints, §17 item 21.
- **Revision 4.2** (review of 4.1 APPROVED, minor changes). `SessionEnd` sets `ended_at` via `PATCH /sessions/{id}`. `Kind::accepts` in `checkpoint` uses `PostCompact`/`SessionEnd`. Only `last_seen_at` determines whether a session is alive. The server detects when work resumes. Journal fixtures are kept together in `crates/zam-cli/tests/fixtures/transcripts/`.
- **Revision 4.3** (plan review, C1–C2). Two fingerprints (`nuggets_fingerprint`, `corpus_fingerprint`), corpus expansion before the freeze (task 1c), a separate TC-2 corpus. The idea stop list uses `idea_stem` stems. Each stem can be followed by up to three characters.
- **Revision 4.4** (2026-11-05, owner chose option C for memory migration). The new §12b covers `zam-server backup`/`restore`, space export and import, and a guide and test for migration from Windows to Linux. This work moved from M7. Both owner responses to the revision 4 questions are recorded in §15 (option A).
- **Revision 4.5** (review of §12b, CHANGES REQUESTED, owner chose option A for axioms).
  - `restore` without `reindex --full`, using the `.zam-reindex` flag. Skipping inference requires the same model and
    the same chunking fingerprint.
  - New IDs for external archives (shared Qdrant collection), `imported_from` for retries.
  - Attachments by body path, database order in the backup, WAL and reading a closed database.
  - Import body via `.incoming`. Axioms from an external archive go to `theorem`.
- **Revision 4.7** (task 18c review, coordinator decision on 2026-11-10). The migration guide in §12b.6 now puts the master key in place **before** `restore` (steps 8 and 9 swapped). `restore` verifies the key itself. Separate instructions cover migration without a key (§12b.3, §12b.6).
- **Revision 4.6** (re-review of the transfer):
  - One link scanner for reassigning ids, derived tables are built by write;
  - `PASSIVE` and the copy flag — in `zam-store/src/db.rs`, `.zam-backup` has an expiration;
  - `immutable=1` — only under its own `.zam.lock`;
  - `restore` sets `meta.reindex_pending` in every database;
  - The "this is my archive" flag (`own`) for migration via `export/import`.
- **Revision 4.8** (solution by the owner of M11, 2026-11-10): "last known state" in the digest is **only for an interrupted session**; after a normally completed session and after `/clear` of a section there is none (§8a "Display", §15, §17 item 19). `recovery` (after context compression) — unchanged. Review of the solution (R1): a completed session that was continued (`resume`), `POST /sessions` registration makes it unfinished again.

The `m6-token-economy` branch has been rebased onto `main` v0.0.10-m5.7. Research — `docs/research/2026-11-04-m6-token-economy.md` (hereafter "research"), baton review — `docs/research/2026-11-04-baton-review.md`. After acceptance, the content is transferred to specification v1.24, the document remains as the history of the solution.

**"v0.0.9" in the text** — behavior before M6. M5.7 added the `idea` view and idea hints, but did not change ranking of other views, budgets, or output format. Therefore on sets without ideas, v0.0.9 and v0.0.10-m5.7 should produce identical output. This is verified in task 1a by byte-level comparison of responses from `queries.toml`, `docs-queries.toml`, and TS-1. Any discrepancy is recorded in the journal, and then v0.0.10-m5.7 serves as the "pre-M6" baseline for search quality. Token baselines B4 and B5.6 are unchanged (solutions 1–2).

## 0. Owner's principle

**Quality over tokens** (owner's solution 2026-11-04, responses 3, 6, 7, 9).
- Any default is chosen first by completeness and quality constraints, then by economy.
- If the 30 % target is not met without quality loss, output is **not reduced**: the actual result is recorded in the report and in the specification.
- Calibration of values on a real large task is done after project finalization (after M7) and recorded in the release plan.

**Expectation for the target.** The owner decided: full ids, L2 read in full by default, repeat — full. At the same time, the main savings path on TS-1 is an honest card budget, which yields an estimate R ≈ 0.81–0.91 (−9…−19 %, research §5). **The 30 % target on TS-1 will most likely not be met.** This is an expected and acceptable outcome for the stage (§17 item 1).

## 1. Purpose

Reduce the tokens that memory returns to the agent without losing answer facts. This includes search cards, digest, recovery package, hook hints, subagent package, and MCP responses. All changes are confirmed by reproducible measurement. At the same time, items deferred to M6 are closed:
- M3 items 16–17 — view boost and `boost_area`;
- M4 items 11–12 — `post_tool` threshold and baseline;
- M4.5 M-9 — FTS-only threshold;
- M5 question 7 — attachment weight;
- M5.6 — agent A/B "with card / without", diff impact on `checkpoint`, mini-map in digest;
- M5.5 — `vscode:`/`file:` link schemas in reports, server-side report thumbnails, "PDF / print" (owner's responses items 1, 5, 6);
- M5.7 — "Hand off to M6", items 5–11, and final review remarks.

New from owner's solution 2026-11-05 ("memory transfer", V) — **memory transfer between machines** (§12b): `zam-server backup`/`restore`, space export and import, verified migration Windows → Linux. This was moved from M7.

New from owner's solution baton-1 = A — **session snapshot** (§8a): insurance for when the agent session is interrupted (limit, closed window) and the task's `next_step` is stale.

Two identified bugs are fixed:
- `session_seen` is not reset after compact (research §2.4).
- MCP without its own session (§7.1).

## 2. Goals, non-goals, anti-goals

**Goals.**
- Measurement in "agent view": tokens are counted by the text the agent receives (MCP results, `tools/call`, `additionalContext` hooks). Completeness is factual, based on nuggets.
- Bases:
  - B4 — re-shot on `v0.0.5-m4`, required for TC-1.
  - B5.6 — on `v0.0.9-m5.6`, required for TC-2.
  - B5.7 — on `v0.0.10-m5.7`, reference for TC-2 (ideas in both arms, §3.3).
- Comparison using paired bootstrap with a non-inferiority test. Tuning on the dev split, acceptance on holdout.
- Output:
  - Honest card budget and card format v2 (tail of the line only).
  - `yyyy-MM-dd HH:mm:ss` UTC date in all text output to the agent.
  - `POST /cache` without echo.
  - `session_seen` epochs, "already issued" marker.
  - Explicit focused read.
  - Compact deterministic digest with Rules reserve.
  - Budgets by grids.
- Eval sets:
  - `gotcha`/`failure` outside the ceiling.
  - Domains and `boost_area`.
  - Attachment weight.
  - `hints.toml` ≥ 120 cases.
  - Session set with a "heavy" profile.
- Bind MCP to the agent session, account for MCP issuance and search in `session_tokens`.
- Agent A/B test bench for the owner, `checkpoint_impact` (disabled), `hooks.holdout` (0).
- **Code map ranking** against the §17 item 3 criterion of M5.6 (owner's response to M5.6 item 10, §12a).
- **M5.6 debts:**
  - Licenses in the client archive and offline packaging (items 13–14).
  - Repeat the `user-login` e2e run after `Retry-After` (item 15).
  - Anchor character address for `id`.
  - Scanner stop indicator in `FIXPOINT_MAX`.
  - `focus_inputs_load_survives_timeout_single_read` flakiness.
- **M5.5 debts** (owner's responses to items 1, 5, 6): `vscode:` and `file:` schemas in report links with a "copy path" button, server-side thumbnails for report images, and a "PDF / print" button with a hint.
- **M5.7 debts** (task 16): accounting for idea impressions across `session_seen` epochs, `IdeasView` chunk reserve, a stop list of common verbs for ideas, cheap hint-idea search at low `top_k`, `done_at` when restoring an idea, and doc links to test functions.
- **Session snapshot** (§8a, baton-1 decision = A). A hook without an LLM reads the `transcript_path` tail and extracts a compression summary, the latest user requests, changed files, and commands. The text is masked and size-limited. The snapshot is enabled by default and has a toggle. `recovery` and the digest feed it as the "last known state".
- **Protocol rule:** "record rejected approaches and why" (§13).
- **Memory migration** (§12b, from M7):
  - `zam-server backup` without stopping the server (inventory, totals, blob increment).
  - `zam-server restore` on a clean directory (version checks, `reindex` from embeddings).
  - Scheduled automatic backups (disabled by default).
  - Space export and import (`.md` + `_attachments/`, selective, `certainty` as-is,
    downgrading foreign axioms to `theorem`).
  - Migration instructions and test for Windows → Linux.

**Non-goals (this phase).**
- Short links — owner's decision 4: full ids everywhere.
- Partial reading by default — decision 6: L2 in full, focus only when explicitly requested.
- Reducing re-reads — decision 7: always in full.
- Generative or token-level compression on the server (LLMLingua and similar, specification §4.1, §9.5).
- Model-based sentence pruning (Provence-like) — a candidate after M6.
- **Explicitly deferred:**
  - rtk compatibility — no criterion, only a mention in `eval/README.md`;
  - M5.5 item 6, `Expect: 100-continue` when writing the report — moved to M7;
  - research, item 18 of the table in §1 (write timeline, trigrams, and FTS typos for `post_tool`) —
    after M7, based on eval only;
  - date normalization in FTS — M7 (decision 18);
  - OCR — a separate stage after M7. **Be sure to ask the owner about the engine before starting**
    (decision 19);
  - Rules candidates — M7 (decision 20);
  - memory migration stays partially in M7: backup page and import in WebUI, `zam-server doctor`,
    `rollback --to`, blob garbage collector (§12b);
  - **not taken** from baton (decision baton-1): session transfer via public paste services,
    overwriting project files, background update checks, copying project rules
    (`CLAUDE.md`, `AGENTS.md`) into the snapshot;
  - M5.5, "Minor → M7" (report feed without `body`, `//host/…` link, alignment of block lines) and
    blob garbage collector — M7, as in the M5.5 journal.

**Anti-goals** (a failure, even if it "works").
- The saving comes from changing the methodology, not from changing the output: the comparison arms differ in something other than the server and client code.
- Nuggets are lost beyond the non-inferiority boundary. Rules get pushed out or trimmed below L1. The digest stops reporting on tasks, human replies, and accesses.
- `seen` hides text from the agent that it does not have: after compact or resume, for a subagent on a shared MCP connection, or during an implicit session.
- Older clients (`zam` v0.0.10-m5.7, agents with block v6) break. For `zam` v0.0.9 the M5.7 restriction applies: it does not read `w:` links.
- The session snapshot extracts more from the agent journal than the fields retrieved: agent replies, tool output, file contents, unmasked secrets. Or journal parsing failure blocks the hook (an error instead of silence, exceeding the budget).
- The `### Идеи` section disappears from the digest because of M6 budgets, or the idea is proposed again in the same session after a new `session_seen` epoch.
- Defaults were picked after a run to fit the result, or were picked and accepted on the same scenarios.

## 3. Measurement methodology

### 3.1. Typical scenarios

**TC-1 "first contact"** — criterion §19 against B4. The `eval/scenarios.toml` set is expanded to ≥ 45 scenarios (currently 20). The path goes through MCP: `POST /mcp`, JSON-RPC `tools/call`, session bound explicitly (§7.1).
1. `memory_search` (brief, shoulder defaults).
2. Select expected sources by cards (oracle, as in M4).
3. `memory_read` of the selected, `budget_tokens = 4000` in both shoulders (as `READ_BUDGET` in `xtask/src/eval/tokens.rs`), `tier` by default (L2).
4. Read-through per §3.4.
5. `memory_cache_put`.

Tokens — sum of the result texts of `tools/call`, tokenizer bge-m3. Control — path (b), repeat via cache, and path (c), naive `mode=chunks` 4000. **For reference** (not part of the criterion): the "explicit focus" policy, as recommended by block v7. The agent reads with `focus` of the targets whose `~T` in the card is >
`read.focus_min_tokens`.

Composition of the replenishment:
- ≥ 8 scenarios for long notes;
- ≥ 6 for insight;
- ≥ 4 for attachments (`eval/docs`);
- ≥ 6 with three or more sources;
- ≥ 4 with a single source.

**TC-2 "session"** — the second mandatory metric against **B5.6**. B4 is for reference, at the intersection of events. The `eval/sessions.toml` set, ≥ 12 sessions across two profiles:
- **standard** (≥ 8 sessions): 2–4 Rules, 0–2 tasks;
- **heavy** (≥ 4 sessions): ≥ 10 Rules notes, ≥ 3 `in_progress`/`blocked` tasks, ≥ 2 human replies awaiting an access request, a glossary, a code map, ≥ 4 project ideas (`new`/`deferred`, `origin: human`; one with a triggered `horizon`) and one `accepted` idea with a closed task.

The corpus of both profiles contains ideas (standard — 0–3). The `### Идеи` section of the digest and the idea hint lines to `prompt` **are included in the TC-2 measurements** (owner's reply "Ideas"-5). Comparison with the baseline without ideas — §3.3. An idea is shown once per session, so the `### Идеи` section can only appear on the first `session_start` of the session (journal M5.7, "Hand off to M6", item 6).

Session events:
- `session_start` (startup);
- 3–6 `prompt`, of which in ≥ 1 session of each profile — a request that a project idea fits;
- 1–3 questions per the TC-1 protocol;
- 0–2 `post_tool` errors;
- 0–2 file reads (knowledge about a file);
- 0–1 `subagent_start` with a task and subagent MCP calls;
- 0–1 repeated question;
- 0–1 `PreCompact` and `session_start source=compact`.
- `checkpoint`;
- For sessions with an agent journal (fixture `transcript_path`, §8a) — a session snapshot at `Stop`/`PreCompact`. In ≥ 2 sessions of the heavy profile the session "breaks off": the next `session_start` (startup) receives "last known state" in the digest.

Reproduction:
- Hooks — as a `zam hook <событие>` binary: the event JSON on stdin, as from Claude Code, stdout as
  `additionalContext`;
- MCP — **via `zam mcp` (stdio proxy)**, as with the agent, in two variants: bound to a session (§7.1) and the **implicit path** without binding (`zam mcp` v0.0.10-m5.7, the server selects the session by R13). The M6 arm `--implicit-mcp` has its own client without `ZAM_SESSION_ID` and a binding file: neither it nor the v0.0.10-m5.7 client `X-Zam-Session` sends them.

Tokens — per event.

Session completeness:
- question nuggets.
- `hint_recall` expected hints.
- Mandatory digest and recovery lines: tasks, human answers, access credentials, all Rules, ideas from the `### Идеи` section (up to 3, as selected by M5.7) — each one must appear in the output.

**Events absent from `v0.0.5-m4`** (C2). For B4 they are excluded from both arms, and the comparison is made "on the intersection of events":
- `subagent_start` and `/recall(brief)` (M4.5).
- `recovery` and `session_start source=compact|resume` as a recovery package (M4.5).
- Session journal and error retry line (M4.5).
- Knowledge about the file when reading it (M4.5).
- Digest sections: tasks, human answers, open questions, environment, glossary, verified commands (M4.5), code map line (M5.6).
- Term hints in `prompt` (M4.5).
- `PostToolUse` success (M4.5).

Requests for access to the solution in the digest are present from M4.

**What is absent from `v0.0.9-m5.6`** (B5.6): ideas (M5.7: `### Идеи` section, idea hint line) and the session snapshot (M6). How to compare them with these — §3.3.

### 3.2. Answer completeness — nuggets

For the `nuggets = [{source, text}]` scenario: 1–4 verbatim fragments per source (20–200 characters) without which the answer does not exist. `cargo xtask eval --check` checks:
- The fragment occurs in the source exactly once (whitespace is normalized, as with `chunk` requests in `evidence`).
- The fragment is not part of the source's L0.
- Each source `expect` has a nugget.
- **At least 40% of the nuggets must have low lexical overlap with the question.** Shared word stems (Snowball for Russian and English, excluding stop words) may account for at most 20% of the words in a nugget. This keeps FTS card snippets from automatically highlighting the answer.

**Metrics:**
- The primary one is `Σ найденных нагетов / Σ нагетов` **micro-averaged recall** across scenarios.
- The second is `L = #{полон в базе, неполон в M6} − #{неполон в базе, полон в M6}` **pure losses**.
- For reference — the average recall across scenarios and the previous "recall (a)".

A nugget is considered found if it is fully contained in the scenario text returned to the agent. Comparison is done after stripping the indentation and Markdown markers that the server adds.

**Freeze** (I2, plan review, C1). Two fingerprints are recorded in a separate commit **before** starting the tasks that change the output (§16, 1c → 1b → 5, 7):
- `nuggets_fingerprint` — the TS-1 scenarios, the nuggets, and the texts of their sources.
- `corpus_fingerprint` — the entire corpus that TS-1 loads (`eval/corpus`, `eval/docs`). It must be identical across all arms of a single run and match the frozen value.

Therefore **all corpus additions** are made before the freeze, in task 1c: the domains (§11), hard neighbors, and `contradicts` pairs for boosting the type (§10). The TS-2 entities — rules, tasks, answers, accesses, ideas — live in a **separate corpus** `eval/sessions-corpus/`. TS-1 does not load it: B4 and B5.6 have no `idea` type, and a shared corpus would give the arms different data. Further edits to nuggets and the corpus are made only upon a proven annotation error, with a journal entry and a re-run of all arms.

**Independent annotation.** ≥ 20 % of the scenarios (by grain) are annotated by a second annotator — a separate agent that has the corpus and the questions but no M6 code and no results. The agreement (the share of nuggets matching in meaning) is written into the report. If agreement is < 0.7, the discrepancies are resolved before the freeze.

### 3.3. Bases

- **B4** — tag `v0.0.5-m4`: `--server-bin` and the new `--zam-bin`, the new xtask, the same sets.
- **B5.6** — tag `v0.0.9-m5.6`.
- **B5.7** — tag `v0.0.10-m5.7`, the reference TS-2 base, and the "v0.0.9 ≡ v0.0.10" search-quality check (header) **[compiler's decision]**.
- **Ideas in TS-2** (owner's answer to "Ideas"-5). The ideas are included in the measurement, but B5.6 does not have them. To make the comparison fair, the order is recorded before the run **[compiler's decision]**:
  1. **The primary measurement** (criterion §17 item 2) — M6 with `ideas.proactive = on`, as shipped,
     against B5.6. The corpus ideas are not loaded in B5.6: the `idea` type is absent there, this is detection
     features. The entire token cost of these features (the `### Идеи` section and idea hints) falls on the
     M6 arm. This **conservative** comparison charges the cost of M5.7 to M6.
  2. **Common features, for reference.** Repeat the comparison with `ideas.proactive = off` in M6. This isolates the
     effect of M6 relative to B5.6.
  3. **B5.7 comparison, for reference.** Both arms have ideas enabled. This measures the effect of M6 with identical
     functionality.
  4. The report lists idea tokens by events (`session_start`, `prompt`) in M6 and B5.7 as a separate line.

  If the main measurement fails but the reference item 2 passes, criterion §17 item 2 is not met. Both results and the idea share are recorded in the journal and the specification (the §0 principle). The rule is not revised after a run.
- A **session snapshot** exists only in M6. Its tokens (the digest section and `recovery`, §8a) count toward the M6 shoulder of the main measurement. For reference, they are shown as a separate line.
- **Capability-detecting loader** (I8):
  - xtask detects the server version (`GET /health`, `version`) and sends only supported fields and
    keys;
  - configuration overrides (`ZAM_*`) — only keys that exist in that version: on an old
    server, an unknown key in `deny_unknown_fields` would crash startup;
  - a target that the old server cannot create (entry type, field) is excluded from all shoulders, with
    a list in the report.
- **Re-snapshot on the final imprint** (I8). B4, B5.6, B5.7, and M6 are captured in the last task (§16, 13) on the final imprint of the corpus, scenarios, and nuggets. Intermediate runs serve only for selection.
- The historical M4 value is 3725 tokens per scenario. It is for reference only: about 710–730 tokens of it are echo of the REST `POST /cache` JSON response, which the agent does not see (research §2.2). In agent form, the base is ≈ 3000.

### 3.4. Simulated agent (without an LLM)

1. Select the expected sources (oracle) from the cards. If none are found, the scenario is incomplete and the search tokens count.
2. Read in a single `memory_read`, `budget_tokens = 4000`.
3. **Completion read** (C4, I9). If a nugget was not returned and the source has a skip marker, the source is completion-read once. The triggers are real response lines:
   - `…ещё N токенов` (element truncation);
   - `(budget)` (element did not fit);
   - `[пропущено: <адрес> (<подпись>) · ~N t]` (explicit focus, §6).

   The address from the marker is completion-read first (`range` for the note, `locator` for document parts), otherwise L2 of that source in a separate call with a budget of 4000. The cost of the completion read counts toward the scenario tokens.
4. The digest is a `summary_of`, and its tokens are counted separately: this is agent output.

The policy is the same across all shoulders. For reference, the policy without the oracle is also counted: read cards 1–3 in order.

### 3.5. Statistics and decision rules

- `R = Σ токенов M6 / Σ токенов базы`. The 95 % interval is a paired scenario bootstrap (TS-2 sessions), 10 000 samples, fixed seed, `ratio_estimate`.
- **Model-free counter** (task 5, controller B's solution, review I-2, owner decision 2026-11-06): without a model, `tokenizer.json` bge-m3 from the server bundle computes output sizes and budgets (`tokenizers/bge-m3-int8/`, `/health` → `token_counter: bundled`, `tokenizer_id`). The model-free chunker splits using the same `ApproxCounter` as before. Without a file (build from sources) is the fallback path, `EstimateCounter` with two roles. **Sizes are unbiased**: `Nt`, `tokens`, `~N tok` — estimated by subseries (CamelCase, digits, abbreviations, writing classes), the per-layer sum against bge-m3 is ×0.99–1.06 (prose, output with id, code, notes, identifiers, scripts). **The budget guarantee applies to the entire response**: `fits` = `1,11·оценка + 3 ≤ бюджет`. On the verification half of whole responses (grouped split: TS-1 scenario, TS-2 session, synthetic seed, after deduplication), bge-m3 exceeds the budget in 0 of 512 responses, with 13.4 % underfill (`eval/tools/estimate_fit.py` on the pinned inputs `eval/tools/estimate_coef.json`). Decisive measurements are taken on the hybrid, where the counter is exact.
- **Recall non-inferiority** (decision 3):
  - micro-recall: the lower bound of the one-sided 95 % interval Δ ≥ **−0.02** (bootstrap by
    scenarios weighted by nugget counts).
  - Pure losses `L ≤ 1` on holdout.
- **Search quality**:
  - Δ nDCG@10 and Δ recall@5 versus v0.0.9 — lower bound ≥ −0.01.
  - `reliable_first` = 1.000 on the default path.
- **Split** (I1). TS-1 scenarios and TS-2 sessions are divided into **dev (⅔)** and **holdout (⅓)** stratified by scenario type. Membership is determined by the `id` hash with a fixed salt. Grids are tuned on dev, acceptance (§17 items 1–2) is performed only on holdout.
- **Selection rule** (decision 9, recorded in the plan before the run): among the values that meet all non-inferiority conditions on dev, pick the **cheapest**. If the token difference is ≤ 2 %, take the **larger budget**. If no value cheaper than the current one meets the conditions, keep the v0.0.9 value:
  - `search` brief — 800;
  - `recall.digest_tokens` — 1500;
  - `recall.recovery_tokens` — 2000;
  - `recall.brief_tokens` — 800;
  - `code.brief_tokens` — 150;
  - hint fragment — 60.
- **Order of coordinate-wise grids** — each on dev with the defaults of the preceding ones:
  1. `search.budget_tokens` × `search.brief_min_rel`;
  2. `recall.snippet_tokens`;
  3. `recall.digest_tokens` × `recall.digest_entries`;
  4. `recall.recovery_tokens`;
  5. `recall.brief_tokens` × `code.brief_tokens`.

  Then run a **joint confirmation run** of all selected values on holdout (§16, 13). If it fails, roll back the last changed value and repeat the run.
- Final runs are performed on fp16 CUDA (the criterion) and int8 CPU (control: the non-inferiority conclusions must match, `R` for reference).

### 3.6. Report

`eval/results/<date>-m6-<model>-tokens.{json,md}` contains:
- for TS-1 and TS-2 (dev and holdout separately): tokens per step and per event, `R` against baselines with intervals, recall, pure losses, excluded targets and events.
- for TS-2 — profiles separately, the three comparisons from §3.3 (main, `ideas.proactive = off`, versus B5.7), the "ideas" and "session snapshot" rows.
- For reference: the breakdown of card cost, the share of repeated output, digest agreement across two starts, the `session_tokens` distribution by event, and the reference "explicit focus" policy.

JSON stores the responses in full.

## 4. Cards v2 and the honest budget

### 4.1. Card row

```
1. n:01M5ZW9X5TEXXA5Z35ZWAXPHBK Knowledge/ru/windows/crlf-bash-scripts › Причина  [.82] r7 · 2026-10-10 14:03:22 · 340t
   Скрипт с CRLF падает в bash с ошибкой «$'\r': command not found»…
2. i:01M60A7Q4T7QK2M9ZWAXPHBK9C insight/gotcha «Bash-скрипты должны иметь LF»  [.77] hyp · 2026-09-28 08:00:01 · 120t
```

- Id is full (UUIDv7 in Crockford base32, 26 characters, decision 4). For attachment chunks, `a:<chunk>` is 32 hex blake3, unchanged.
- Tail:
  - score `[.82]`;
  - `r7`;
  - update date `yyyy-MM-dd HH:mm:ss` UTC (§4.4);
  - size `340t`;
  - reliability `ax`, `th`, `hyp`;
  - entry status — only if not `active`.

  Order within the line (task 5, per the examples above): `[балл] r<N> · <надёжность> · <статус> · <дата> · <N>t`; `r` — only for notes, entries and attachments have no revision in the tail; score — two digits without a leading zero, one — `1.0`. The function is `card_tail` (`api/search/mod.rs`).
- The relative age ("3 d ago") is removed from the Markdown card: there is an exact date, and the line becomes deterministic. `age_days` remains in JSON.
- Spaces and paths — unchanged.
- Markers `(seen)`, `stale`, `via` — as now, MCP — §7.3.
- Legend of abbreviations — in the description of `memory_search` and in `zam guide`.

The effect is about −3 tokens per heading (60 → 57, study §2.3). The main effect is §4.2.

### 4.2. Honest budget and cutoff

- `pack_items` (`crates/zam-server/src/api/search/mod.rs`) counts the cost of **the entire card line**: number, id, path, section, tail, `stale`, `via`, fragment. The `brief`/`notes` response in Markdown together with `~N tok` fits within `budget_tokens` according to the server counter. The first card is always returned, the fragment is trimmed if necessary.
- The budget check is a single point, `TokenCounter::fits` (`zam_store::fits_budget`); packing by sums of parts compares the sum with `budget_cap` (`zam_store::budget_cap`). With an exact counter this is `count ≤ budget`, without a model — with an estimation margin (§3.5). The same applies to `/read`, the code map, the `/recall` digest, MCP. The sizes in the response (`~N tok`, `Nt`, `tokens`) are unbiased, the margin is not included in them.
- `[search] budget_tokens` — a new key, 1..=200000. The `DEFAULT_BUDGET_TOKENS` constant is removed. The default is chosen by the grid {400, 600, 800} per §3.5, on a tie — 800.
- `[search] brief_min_rel` (0..=1, 0 — disabled, this is the v0.0.9 behavior): a card with a score below `r × лучший` is not returned. Grid {0; 0.4; 0.5}. Applies in `brief`/`notes`, an explicit `top_k` does not override it.
- JSON — the same selection, fields unchanged.

### 4.3. Hint lines

`/recall`:
- was: `ZeroAIMemory: <title> [<kind>, <certainty>] — i:<id>`;
- now: `ZeroAIMemory: <title> [<kind>·<cert>] i:<id>` with the full id.

The fragment under the hint — key `recall.snippet_tokens` (currently the `SNIPPET_TOKENS` constant 60), grid {40, 60}.

Task 5: the same format — for client hints by the trigger cache (`pre-tool`, `post-tool` without a network), so that the hint does not change depending on server availability. The client file knowledge lines ("about file … in memory: … [type] — ref; …") and the idea lines (`[high] — w:`) are unchanged: for ideas — the equivalence reference is B5.7. The `snippet_tokens` grid is at TS-2: TS-1 (MCP without hooks) does not invoke `/recall`.

### 4.4. Date and time in output to the agent (decisions 5, 5a)

- **Storage** — UTC (verified by audit in task §16, 6: all `*_at` in SQLite are UTC).
- **Text output to the agent** — `yyyy-MM-dd HH:mm:ss` in UTC, without `T`, `Z`, or offset: Markdown MCP, `additionalContext` hooks, `zam` text output, digest, packages, `[cache]` strings.
- Only the WebUI (browser) converts to local time.
- The **JSON API** remains in RFC 3339 UTC (`…T…Z`) — the machine contract for the WebUI and clients (owner decision 24).
- Output locations (inventory via grep across the code):
  - `crates/zam-server/src/api/search/mod.rs:1688, 1740, 2781` — cards and date (`%Y-%m-%d`);
  - `crates/zam-server/src/api/search/cache_step.rs:156` — `[cache]` string, digest date, and author;
  - `crates/zam-server/src/api/recall.rs` — the "Verified commands: … (verified
    `<verified_at>`)" string, human answers, tasks;
  - `crates/zam-server/src/api/code.rs:1250, 1259` — `updated_at`, `ranked_at` of the card status in
    text form;
  - the code card header ("snapshot <age>") and `mcp/tools.rs` MCP renderers with dates (journal,
    history, digests, questions, Vault);
  - `zam` output (`history`, `log`, `cache`, `sessions`, `code status`).

  The full list is compiled at the start of the task, and a trap test verifies that Markdown output contains no `\d{4}-\d{2}-\d{2}T`.

## 5. Write responses

- REST `POST /cache` without `echo` (I5) removes **only `summary`** from the response. `id`, `ref` (the already existing `c_<id>` form), `query`, `tokens`, `state`, `sources`, `space`, `promoted`, `stale` remain. `echo: true` returns the previous form.
- MCP `memory_cache_put`, `memory_update_entry` — a single line (≤ 80 tokens, tested). `memory_log` remains multiline when it carries warnings (`warnings`: `term_alias`, `decision_near_axiom`, `secrets_detected`…). The limit is one line plus one line per warning.

## 6. Explicit focused read (decision 6)

- By default everywhere — **the full L2**: REST, MCP, CLI. Focus is only on the agent's explicit request: `memory_read {items: [{id, focus: "<query>"}]}`, `tier=focus` with `focus`, `zam read --focus "<query>"`. Without request text — 400 for the `invalid` element ("focus text required"). There is no implicit "last search of the session": this way focus does not depend on the session (C1).
- **Output:**
  - table of contents line: H1–H3 headings of the target, selected ones marked with `*`; no more than 40 headings and 150
    tokens, the rest is `…ещё N заголовков`;
  - sheets with top scores by `focus` (sheet FTS lexicon and dense cosine, without a reranker), not
    more than `read.focus_leaves`, in document order;
  - between non-adjacent ones — `[пропущено: <адрес> (<подпись>) · ~N t]`, this is the trigger for reading through §3.4.
    (address and signature — see "Task 7b clarifications" below).
- **Entirely without focus** (`focus` is ignored, `warnings: ["focus skipped: short"]` in JSON):
  - target with full text ≤ `read.focus_min_tokens`;
  - journal write.

  `focus` together with `section`, `locator` or `since_rev` — 400 `invalid` items.
- **Attachments:**
  - `d:<id>` and `b:<sha256>` — focus selects document fragments; instead of headings — `locator_text`.
    (`стр. 12`, `лист «Итоги» A2:F40`), table of contents — up to 40 parts;
  - `a:<chunk>` — the fragment as a whole (it is the unit itself).
- `session_seen` — only the issued sheets are marked (`part = chunk_id`), not the entire target.
- **Latency** (I10): focus includes query embedding and reading sheet vectors, so the target is the same as for "`chunks` search without reranking" in specification §17: p95 ≤ 120 ms CPU, ≤ 50 ms GPU (5 targets). "5 targets" means one `/read` call with 5 targets and **one** `focus` (controller decision, review 7b, I-5); different `focus` across the targets of a call means embedding for each text, which is not covered by the normative (block v7 recommends one `focus` per batch).

  The "did not fit" mechanism — the `read.focus_timeout_ms` (80) budget for embedding and vectors, the call budget — `focus_timeout_ms × K` (K is the number of distinct `focus` texts across targets where focus is possible), no more than `read.focus_timeout_max_ms` (300). The p95 normative is measured with a single `focus`. If the budget is exhausted, the model is unloaded, or the search is `degraded` — focus works only on FTS lexicon of sheets and `warnings: ["focus lexical"]`. Reading without focus is not slowed down.
- **Task 7b clarifications** (implementer decisions and review 7b, stage journal):
  - `tier: "focus"` equals `focus` without `tier`; `focus` with a different `tier`, with `section`, `locator`,
    `since_rev` or `range` — 400. Sheet score is RRF (k = 60) of the ordering by FTS word matches (columns
    `text`, `heading_path`; not `context_prefix`) and the ordering by dense cosine; lexicon without matches
    — the first sheets. In the md heading — `· фокус`, in json — `tier: "focus"` and `focus_parts` (addresses
    of parts in order, `shown`, `tokens`).
  - **Note — byte addresses.** Sheets are located in the revision text in order; the issued piece is
    bytes from the start to the end of the sheet (overlaps of neighboring sheets and heading lines between them — as one
    piece, heading lines before the piece). A gap — **one per interval** between issued
    pieces (and at the edges), no more than `focus_leaves + 1` in total: `[пропущено: range:r<rev>:S-E (<первая секция> — <последняя>, секций: K) · ~N t]`. The `range:r<rev>:S-E` address is the bytes of `[S, E)`.
    of the L2 revision `rev` (the one the focus was issued for): element `/read {id, range: "r<rev>:S-E"}` (MCP — field `range`, CLI — `--range r<rev>:S-E`) returns exactly the missing part, including the parent's own text above the subsections and the text up to the first
    heading (caption `начало`). The fragments and the gaps together make up the whole text without overlaps. The caption is
    the H1–H3 sections whose **own** text (before the first subsection) intersects the interval being
    parsed (chunker joins of short sections do not affect the caption). Duplicate section paths
    are unambiguous — the address is byte-based. The note changed after the focus — `range` returns the text of
    **that** revision with warning `range: rev7, текущая rev8`. The revision was removed by the retention period —
    element error `not_found` "revision N is unavailable — re-read with focus". `range` without a revision,
    not L2, with `section`/`since_rev`/`focus` — 400. At the end of the text or in the middle of a UTF-8 character —
    `invalid` with the reason. For a journal entry and an attachment — `invalid`. Bytes are counted against the same
    L2 text the agent sees (L2 is not masked: only index slicing masks), and permissions and
    Vault use the same access path as L2. When reading the current revision, `range` marks sheets that lie entirely
    within the range as issued to the session (`session_seen`).
  - **Document — `locator`.** Skipping consecutive parts: `[пропущено: page:3 — page:7 (стр. 3 — стр. 7) · ~N t]` — the address of the first and last part (reading by `locator` returns whole units
    ), the caption is informational. A part without `locator` — address `оглавление` (to read the rest — the table of contents
    of the document and its parts). Before the issued chunk — `[<подпись части>]`.
  - `N` for a note is the tokens the server counter skipped. For a document — an estimate
    `chunks.token_count` (the chunker counter; without a model it diverges from the issuance counter), and the
    server counter covers only the issued chunks. The size of the issued focus is the sum of the parts, without re-tokenizing.
    **Budget** (`max_tokens` or the batch budget):
    sheets are selected by score until the fragments and the notes reserve fit (the first one always does), and the table of contents line
    fills the remainder. Marked table-of-contents entries beyond 40/150 are included as a window around them.
    (`…ещё N выше · …`).
  - **Whole, without a focus:** no more than `focus_leaves` sheets — `focus skipped: short` (without
    embeddings). A short document `d:`/`b:` (sum of chunks ≤ threshold) and `a:` — same. If there are no sheets,
    the slicing is from another revision (indexing lagged behind), or the sheet was not found in the text (the secret is in the sheet —
    slicing is done on the masked text) — `focus skipped: not indexed`.
  - **Vectors** come from the `embeddings` SQLite cache: only a loaded model is required, a live Qdrant is not
    needed (the `degraded` search does not change the focus because of Qdrant). **Timeout** — one per call `/read`:
    embedding runs for different texts `focus` (only for targets where focus is possible: node, path, bare
    id, `d:`, `b:`) are launched at the start of the call as shared futures. Call targets are processed
    concurrently, text parsing and tokenization of parts run in a pool of blocking tasks. The target waits
    for the embedding and vectors no longer than the remaining time. If there is no remaining time, it falls back to lexical matching immediately. A ready query
    embedding is reused even after a vector read failure for another target. Batch embedding of focus
    queries (`Embedder::embed_queries`, without an LRU of queries) is implemented and disabled by default —
    based on measurements (stage journal, second review 7b: on CPU int8 there is no gain, on GPU p95 and rollbacks
    are worse by timeout. Agreement of the top-3 lists with the single one is 1.000). Embeddings of call texts are one
    blocking task in element order: before each text there is a cancellation flag, and after the response
    the remaining texts are not embedded. Focus output size is one exact count of the ready text.
  - **Known limitation:** a note with a secret in a list is not focused — slicing is done on the
    masked text, and the list is not found in the L2 text (`focus skipped: not indexed` → L2
    as a whole).
- Block v7 explains when to call focus: an expensive model, a long entry (`~T` > about 600 in the card), and one fact is needed. In all other cases use L2 (§13).

## 7. MCP session, epochs, "already issued"

### 7.1. Binding MCP to a session (C1)

Current state:
- `zam mcp` does not send `X-Zam-Session` (`crates/zam-cli/src/cmd/mcp.rs:5`).
- The server substitutes the user's latest unfinished session from the last 12 hours.
  (`implicit_session`, `crates/zam-server/src/mcp/mod.rs:266`);
- `subagent-start` creates a `<session>:<agent_id>` session (`subagent_start.rs:78`), but the subagent's MCP calls go through the same `zam mcp` connection as the parent's.

**Rule.** Accounting in `session_tokens`, `session_seen` marks, `(seen)` labels, and "already issued" are allowed only with an **explicit** session. Explicit means the `X-Zam-Session` of the request or the binding below.

For an implicit session (R13):
- issue without marks and without flags;
- tokens count toward the user counter `unattributed` (`GET /sessions/unattributed`, by day);
- log a `implicit` indicator to the DEBUG journal.

**`zam mcp` binding.** Session sources, in order:
1. the `ZAM_SESSION_ID` variable;
2. ~~Agent session variable (`CLAUDE_CODE_SESSION_ID`)~~ was **withdrawn** (controller decision, task 3 review, I4, m6). The Claude Code environment variable reference (`env-vars.md`, `mcp.md`) lists only `CLAUDE_CODE_BRIDGE_SESSION_ID` (Remote Control) and `CLAUDE_CODE_REMOTE_SESSION_ID` (cloud). According to the Claude Code 2.1.132 changelog, Bash tool subprocesses receive `CLAUDE_CODE_SESSION_ID`. Commands `zam` and `cmd::agent_session` read it as a fallback. The MCP subprocess does not receive it and the reference omits it, so `zam mcp` skips it. Verify this in a live agent by checking for the variable in Bash and its absence in MCP. This also explains why MCP over HTTP has no session. Starting with M6, the Claude Code `.mcp.json` uses stdio `zam mcp`. This agent subprocess shares an ancestor with the hooks and outlives the session. After `/clear`, a new `session_id` arrives through `SessionStart` and the binding file.
3. **binding file**. The `session-start` hook writes `.zeroaimemory/cache/agent-<pid>.json {session_id, agent_pid, started_at}`, where `pid` is the hook's parent process, that is, the agent process. `zam mcp` looks for the file along its ancestor chain (the chain is built once at run; if it fails to read, it is rebuilt on lookup) no more than once per 1 s, so a new session after `/clear` arrives with the next call; of the suitable files in the chain, the newest one is taken (task 3 review, m2–m4). `agent_pid` is the first agent in the writer's chain. The file is accepted only if this pid is in the reader's chain and the file is no older than 12 h (pid reuse, task 3 review, I1). The agent process is the same for the hook and for the MCP proxy. Several parallel agents in one repository are distinguished by
   pid.

   **Codex** (review 4, Minor). In Codex, the hook and the MCP server may be launched through intermediate processes (a shell, `sh -c`), and their direct parents differ. Therefore the file is looked up by **common ancestor**: the hook writes a file for the pid of each ancestor up to the agent process (no more than 4 levels, process name — `codex`/`claude`/`node`). `zam mcp` walks its own ancestor chain and takes the first file found. Verify the chain on a live agent (checklist for the owner).

Every `session-start` updates the file: a new session, `/clear`, `resume`. If there is not a single source, use the implicit path, as now.

**Subagents on a shared connection.** MCP calls from a subagent arrive with the parent's session: the agent does not tell the MCP server who is calling. Therefore, for MCP requests:
- `(seen)` **does not hide the fragment**: the card keeps the fragment and the ` (выдавалось)` mark;
- hide only via an explicit `skip_seen: true` from the agent;
- **exception — the digest source in the same response** (controller decision 2026-11-06, task 7a review): a `(выдавалось)` card whose target is the source of the active digest `[cache] … все актуальны` issued by **this same** response goes without a fragment and with the `(выдавалось, в выжимке)` mark, in JSON — `seen: true`, `in_cache: true`, without `snippet`. The source text is already in this response, so a subagent on a shared connection sees it the same way. Conditions: only an active digest (for `[cache, stale: …]` the fragment remains); the target and revision must match the source exactly; a source section covers the card only if the entire text of its chunk lies within the section text (repeat review 7a: merging a short section with the next one, and an H4 leaf running into a neighboring H4, follow the path of the first — the path is not judged), nested subsections are covered; a card from another section and any failed check — with a fragment; an explicit `skip_seen: false` still returns the fragment without a mark; a note with secrets (chunks are cut by the masked text) and a chunk with a repeated block heading keep the fragment — this is expected behavior (the chunk text is not present verbatim in the section);
- REST, CLI, and hooks behave as before.

Accounting goes into the parent's session with a `mcp` event. This is an acceptable inaccuracy, it is recorded in
`eval/README.md`.

### 7.2. `session_seen` epochs

- `sessions.seen_epoch` (0). `session_seen.epoch` is part of the primary key (migration §13, task
  §16, 2).
- The epoch is incremented:
  - `session_start` with `source` `compact | resume | clear`;
  - `event: recovery`;
  - the `checkpoint` hook on `PreCompact` (I9): `POST /sessions {id, new_epoch: true}` in parallel with
    the queue reset, within the hook's 100 ms budget;
  - an explicit `POST /sessions {id, new_epoch: true}`.
- Marks from earlier epochs do not count as issued for `(seen)`, `prompt`, and "already issued". For analytics, they are kept until the session expires.
- **Exception — idea display** (owner's answer 3 on "Ideas": one idea — one display per session, journal M5.7, "Hand off to M6", item 5). Idea display is counted **without an epoch**: an idea marked in any epoch of the session counts as displayed.
  - `zam_store::seen_entry_ids` and `any_idea` (checking the session's "first start") and candidate selection
    `proactive_ideas` does not filter by epoch on the display set.
  - A new epoch (`new_epoch`, `PreCompact`, `source=compact|resume|clear`) does not return ideas to
    either the `### Идеи` section or the `prompt` hints.
  - `ideas_seen_across_epochs` test: an idea is displayed in epoch 0, then `PreCompact` and
    `session_start source=compact`, then `prompt` with a matching query — the idea is absent. In a new session
    the idea is present.

### 7.3. "Already issued" (decision 7)

- `POST /read` of a goal issued in full by this same session in the same revision and epoch returns the **full text** with a marker in the `· уже выдавалось в этой сессии` heading (Markdown) and `seen: true` (JSON). No truncation and no `force`. The marker is about 11 tokens.
- MCP cards — §7.1. REST `brief` — `(seen)`, as it is now.
- The `prompt`/`post_tool` hints do not change.

## 8. Digest, restoration, package for the subagent

- **Rules — reserve beyond `digest_tokens`** (decision 10):
  - all Rules notes, L1 of each ≤ `RULE_L1_TOKENS` (200), up to `RULES_MAX` (20), are issued **before and
    outside** the budget of the other sections and are not displaced;
  - **L1 rule** (controller's decision on review 8a) — the rule text (note body without
    frontmatter, secrets masked) up to `RULE_L1_TOKENS`, rather than the `note_l1` table of contents with the first
    phrase of the section: the second phrase of the rule (exception, prohibition) is not lost. Text longer than the limit
    ends with "…", and in the Rules section — the same line "rules truncated ("…" — cut off) —
    fully memory_read n:<id>", as with L0 under the channel limit (there is one such line per section);
  - **rule wrapper** (task 8c, controller's decision "remove the wrapper, not the text"): the line
    of the rule — `<путь> [надёжность] n:<id>` (the `ZeroAIMemory:` label and the word "rule" under the
    `### Правила` heading are omitted, as with an L0 line); the text paragraph — as a single line (soft
    Markdown wrapping — space; lists, quotes, tables, headings, hard breaks and code blocks —
    as-is); the first heading `# …`, all of whose words appear in the rule path
    (`# Secrets` at `security/secrets`) is omitted. On the TS-2 corpus (20 rules), the Rules section
    −9.7 % bge-m3 tokens (1699 → 1535), −9.9 % bytes (7383 → 6651; the heading repeats the path in 7
    of 20); no rule is longer than 72 tokens, so the grid
    `rule_l1_tokens` {80, 120, 200} is degenerate (the output is identical) and the limit stays at 200
    (rule §3.5: a difference of ≤ 2 % — take the larger budget), there is no configuration key;
  - in the recovery package — likewise;
  - in `brief` to the subagent — L0 Rules, as it is now;
  - more than 10 Rules, or their L1 totalling > 1500 tokens — a warning on the Rules page in the WebUI and
    in `index/status` (`rules_heavy`);
  - **rule priority** (review 8a, I1): reliability (`axiom` → `theorem` → others), then
    recency of creation (older first), then path; output — by path. Beyond `RULES_MAX` and when
    trimming to the channel limit, rules are dropped from the end of the priority order — names (`security/*`,
    `process/*`) have no effect on the order; anything not shown is reported as the line "ZeroAIMemory: not shown —
    rules: N (memory_tree Rules)", a rule never disappears silently;
  - **agent channel limit** (review 8a, C1, controller decision): the hook sends `output_limit {unit: chars|bytes, max}` — the channel limit (Claude Code 9000 characters, Codex 7500 bytes) minus
    the journal summary and service lines; the server fits all of `text`, client-side truncation is only
    a fallback (with an entry written to `hooks.log`). Rules come first by priority, the remaining sections — in
    `min(digest_tokens, остаток предела)`; if it does not fit — (1) for rules from the end of the L1 priority order
    is replaced by the L0 line (the first L0 phrase, up to 40 tokens, longer — with "…"; if a second
    phrase exists in L0, the period of the first is replaced with "…" (if the first phrase already ends with "…" — one marker only, not
    "……"); a known limitation: an ellipsis with a space
    ("e.g. ", "i.e. ") counts as the end of a phrase; a rule whose
    L1 no longer than L0 × 1.4, not truncated — the step proceeds to the next), and in the Rules section — a single
    line "rules truncated ("…" — cut) — full memory_read n:<id>";
    (2) unblock the remaining sections by `Section.keep` resilience — first 0 (solutions,
    environment, roots, revisit, changelog, mini-map), then 1 (traps except the first, verified
    commands, glossary, open questions — in this order, from the end of the text), then 2 (notifications,
    tasks, answers, ideas — mandatory TS-2 lines), and lastly the first trap (resilience 3,
    `KEEP_FIRST_TRAP`); within a section — from the end;
    if the limit would unblock a section with resilience ≥ 1, the remaining rules go L1 → L0 (any gain: L0 —
    a whole first phrase) before such sections are unblocked; the L0 line of a rule —
    `<path> — <phrase> n:<id>` (the `ZeroAIMemory:` label and the word "rule" under the section heading
    are omitted); **(1″)** (review edits 8b, TS-2 Codex `sh-05`) before unblocking a section with resilience
    ≥ 2 (mandatory lines, first trap), L0 lines of rules are truncated from the end of priority to
    the `<path> … n:<id>` path — the rule remains with a reference; (3) if even the L0 rules do not fit — rules from the end of priority, with the
    line "not shown — rules: N". Truncated L0 lines and index headings end with "…".
    Beyond `digest_tokens` come Rules and the code map line (reserve; under the limit the map is not
    unblocked); `rules_tokens` reserve accounting — Rules only. If step (2) unblocked at least one section
    block, at the end of the section (unblocked entirely — at the end of the digest; identical such lines — merged
    with a sum) — a line without case inflection "ZeroAIMemory: not shown — <what>: N (<where in full>)":
    traps, solutions, revisit — `memory_search kinds=[insight]`, tasks — `kinds=[task]`, answers
    and open questions — `kinds=[question]`, ideas — `kinds=[idea]`, changelog —
    `kinds=[changelog]`, glossary — `kinds=[term]`, roots and verified commands — `memory_tree`,
    environment — `memory_vault`, other lines (notifications) — `memory_recall` (MCP without a limit).
    These lines count toward the channel limit, but not toward `digest_tokens` (a few tokens over
    budget; controller decisions per 421b75d and review 8a round 3).
    Legacy client hook without `output_limit` (with `source`/`code_map`) — 7500 bytes. MCP (including
    `memory_recall` with `source`) and REST without the field — no limit.
- **Section order** — unchanged (research §2.1). Add the "Last known state" section (§8a), which goes immediately after "Tasks".
- **`### Идеи` section** (M5.7, specification §7.13) — only on the first `session_start` session, up to 3 ideas. The lines of the section are the mandatory lines of TS-2 (§3.1). The section is not displaced by the `digest_tokens` budget, unlike tasks and human replies: the compact M6 indexes do not truncate it. **Controller decision (review 8a, M5):** this is priority within the budget (the section comes before the indexes), not a reserve beyond it — otherwise the `digest_tokens` grids with the condition "mandatory lines = 1.0" and §17 item 3 would lose their meaning. M6 packages (`recovery`, `brief`, focus) contain no ideas (M5.7 journal, "Hand off to M6", item 6).
- **Compact index sections** (remaining budget):
  - changelog and revisit — `c:<id> «заголовок» · Nt`.
  - Solution roots — one line per root (path and L0 up to 20 tokens).
  - Pitfalls — heading, fragment only if budget remains.

  `DIGEST_ENTRIES_MAX` → `recall.digest_entries` key (1..=20, 5).
- **Mini code map** (decision 16): `recall.digest_code_map_tokens` key (0..=1000, **0**). At 0 — only the M5.6 pointer line (≤ 80 tokens). Enable via A/B.
- **Determinism.** With an unchanged base, two runs (different sessions, same UTC day) produce a byte-identical `text`.
  - The order does not depend on the `usage` written by the digest itself (`recall_shown`), nor on `session_seen`
    of other sessions. Where ranking by `usage` currently applies (folder rollups), only `useful`
    scores and `updated_at` are counted.
  - Time windows (`ANSWERS_DAYS` 14, `RECOVERY_DECISIONS_DAYS` 7) are counted from the start of the current day.
    UTC.
  - The text contains no relative age.
  - **Exception** (review 8a, I3): task claims (`claim`) and task statuses (`in_progress`,
    `open` with claim) are session state. `[open · захвачена этой|другой сессией]` lines and
    the order "own claims first" differ between sessions, and the guarantee does not
    apply to them. Without claims — byte-identical.

  Test with frozen clock (`test-hooks` feature).
- **Budgets** — grids on the dev TS-2 per §3.5. Condition: completeness of mandatory lines = 1.0.

  | Key | Grid | Value v0.0.9 | Choice (task 8c) |
  |---|---|---|---|
  | `recall.digest_tokens` (without Rules) | {800, 1000, 1500} | 1500 | **1500**: 800 does not pass (Claude 679/693 — ideas from heavy sessions, in all repeats); 1000 on a free GPU passes for both agents (693/693), but the difference is ≤ 2 % (Claude R 0.996, Codex 1.003) — per §3.5 the larger budget is taken. There is no margin (in a run with a busy GPU, Claude dropped idea `i06` `sh-05`). |
  | `recall.digest_entries` | {3, 5, 8} at 1500 | 5 | **5**: at 3, tasks and answers drop out (663/693). 8 changes nothing on `session_start`, `recovery` +0.6 %. |
  | `recall.recovery_tokens` | {1200, 1500, 2000} | 2000 | **2000**: the grid is degenerate — packages without Rules on TS-2 are under 1200, and the output is identical (≤ 2 % — take the larger budget). |
  | `recall.brief_tokens` | {500, 800} | 800 | **800**: 500 gives −1.43 % of session tokens (Claude, R 0.986 [0.971–1.001]; Codex −1.21 %, R 0.988) — ≤ 2 %, so the larger budget is taken. In addition, the subagent loses 4 of 12 rules, the decisions, and the code map. |
  | `code.brief_tokens` | {100, 150} | 150 | **150**: the grid is degenerate (the `### Код` section of the fixture is under 100 tokens). |

  The run was performed on dev TS-2, hybrid bge-m3 fp16 CUDA, `--repeat 3`. Claude — all 10 `eval/grid-m6-recall.toml` points, Codex — defaults and 4 variants (owner's decision of 2026-11-08). The numbers and the analysis are in the journal, task 8c.

- **Accounting** (specification §10.8). `session_tokens` receives `search` events, `read` (REST and CLI with a session), and `mcp` (`tools/call` results with an explicit or bound session). Report:
  - `zam sessions tokens [<id> | --last N] [--by-holdout]`;
  - the WebUI sessions page — "events · calls · tokens" and the share of "already issued" marks.

  Done in task 8b:
  - `search` and `read` — only with an explicit session and not from MCP (`via_mcp`): the call and the response tokens
    (`/read` — `total_tokens`, `/search` — Markdown of the same selection, and in `format=json`). MCP calls —
    `mcp` on a single line (counted by `tools/call`); `/read` reads from MCP — another `mcp_read` line.
    (`calls` and `reread_calls`, `tokens` 0 — tokens in `mcp`, the total is not doubled; review 8b). Share
    "already issued" — `reread_calls / calls` `read` lines (REST and CLI reads) and `mcp_read`
    (MCP reads);
  - **Rules — a separate accounting line** (§17 item 3): `rules` event (`calls` — digests and
    recovery packages with Rules, `tokens` — `rules_tokens` of the response), while `session_start` and
    `recovery` — without a Rules reserve (`tokens` of the response − `rules_tokens`): the lines are summed without
    double counting; the code map line stays in the event. From MCP — everything in `mcp`;
  - `GET /sessions?tokens=true` — every `tokens` session has one; a session has a `holdout` field;
  - `GET /index/status` — `rules: {solution, count, l1_tokens, warning}` (the user's Rules
    for the request — personal space, the same as what goes into the digest under any decision; `solution` —
    a GUID from `X-Zam-Solution` or `null`; `l1_tokens` — L1 rules exactly as the digest issues them,
    with a snapshot cache by `(заметка, ревизия)`; for the administrator without `X-Zam-User` — `null`) and the same field for each database `dbs[]`;
    `?only=rules` — a lightweight `{rules}` response for the badge in the WebUI tree. `warning: "rules_heavy"` —
    more than 10 rules or L1 totaling more than 1500 tokens.

## 8a. Session snapshot (solution by the owner of baton-1 = A)

**Purpose.** The working state is maintained as work progresses: tasks with `next_step`, the session journal, decisions. But if the agent hits a limit or the window is closed, `next_step` may not get updated. The agent journal (`transcript_path` in the hook input) is a free source of facts: it is read without an LLM and without agent tokens. Tokens are spent only on displaying the snapshot. Parsing — `docs/research/2026-11-04-baton-review.md`.

**Revision of the specification §10.7 principle** "metadata, not content." Under this principle, the session journal, hashes, and recovery packages carry no prompt or command text. The snapshot is an **explicit and limited exception** by the decision of the owner of baton-1. It contains the text of recent requests, commands, and the summary — after masking, within the scope of this section and only in the `session_snapshots` table. The local session journal, the client `hooks.log`, and the server journal still carry no text. Specification v1.24 §10.7 is explicitly rewritten with this caveat.

**Agent independence.** The core (server) does not know agent formats: it accepts, stores, and displays a **neutral snapshot**. Formats are parsed by the `zam` client in adapters (`crates/zam-cli/src/cmd/hook/snapshot/{claude,codex}.rs`, common type `Snapshot`). A new format means a new adapter.

**Formats: what is known and what to verify** (review 4, C1). Below is what is known from documentation and source code analysis. **All of this must be verified against a live journal** of the current agent version (task 17, step 0).
- **Claude Code** (`~/.claude/projects/<slug>/<uuid>.jsonl`):
  - compaction summary — a `type: "user"` entry with `isCompactSummary: true`, following
    `{"type": "system", "subtype": "compact_boundary"}`. The `type: "summary"` entry is a **session header
    for `/resume`**, not a summary, and is not used;
  - **the primary source of the summary for Claude is the `PostCompact` hook**: the `compact_summary` field in the input
    (`docs/research/2026-10-28-agent-hook-events.md` §1). The agent journal is a fallback source;
  - the "compaction occurred" indicator — a `compact_boundary` entry at the tail, not the session journal `Ev::Compact`:
    `PreCompact` for Claude does not always fire (issue #50467);
  - human requests — `type: "user"` with a `message.content` string or `text` blocks, without
    `isMeta`, `isSidechain`, `isCompactSummary`, and `toolUseResult`;
  - each entry has a `sessionId`. Entries with a foreign `sessionId` are skipped: after `/resume`
    old entries also end up in a single file.
- **Codex** (`~/.codex/sessions/…/rollout-*.jsonl`):
  - summary — a `type: "compacted"` entry, text in `payload.message`. The `compaction` entry inside
    `response_item` carries `encrypted_content`: it cannot be read and is not used;
  - human requests — `type: "event_msg"` with `payload.type: "user_message"`. `response_item` entries
    with `role: "user"` **are not used**: they contain `<environment_context>` and `<user_instructions>`
    (`AGENTS.md` content), and project rules are not copied into the snapshot (§2);
  - Session id — `session_meta` entry (`payload.id`);
  - `PostCompact` exists in Codex, but without a summary (`trigger` only). Codex also has `SessionEnd`
    Whether Codex passes `transcript_path` to hooks — verify on a live agent. If it
    does not pass it, `zam session snapshot` remains with Codex.

**Allowlist of extracted content** (instead of a denylist). Only four things are taken:
1. **summary**: `PostCompact.compact_summary`; in Claude — `isCompactSummary` after `compact_boundary`; in Codex — `compacted.payload.message`;
2. **human requests** per the rules above. In the request text, Claude additionally discards `<bash-input>`, `<bash-stdout>`, `<bash-stderr>`, `<local-command-stdout>`, `<command-name>`, `<command-message>`, `<command-args>`, `<system-reminder>` insertions, hook output (including the ZeroAIMemory digest), images, and other non-text elements `content[]`. A request that has nothing left after this is not taken;
3. **changed files** — only `input.file_path` at `tool_use` with names `Edit`, `Write`, `MultiEdit`, `NotebookEdit` (Claude) and paths from `apply_patch` (Codex). Paths are relative to the solution root, anything outside the root is skipped;
4. **commands** — only `input.command` at `tool_use` `Bash` (Claude) and `shell`/`exec_command` (Codex), first line. Error indicator is determined by `is_error` or the exit code if the result is in the tail. The output itself is not taken.

Everything else is skipped: agent responses and reasoning, tool output, file contents, project rules, subagent entries (`isSidechain: true`), unknown types and fields.

**Reading and budget** (review 4, I1).
- The file is read **from the end** in blocks, no more than `hooks.snapshot_tail_kb` KiB (2048). The first, truncated line is discarded.
- Before JSON parsing, lines go through a **substring prefilter**: `"isCompactSummary"`,
  `"compact_boundary"`, `"type":"user"`, `"tool_use"`, `"compacted"`, `"user_message"`,
  `"session_meta"`. Remaining lines are not parsed. A line longer than 1 MiB is skipped and counted in `skipped`.
- The snapshot is built **in a separate thread with a hard deadline** `hooks.snapshot_ms` (25 ms, range 5..=50). The deadline covers **all I/O**: opening, reading, parsing, masking.
- If the deadline expires, the hook **does not wait** for the thread beyond the deadline: `decision: block` at `Stop` and `session-start` output are not delayed. Whatever has already been assembled (`status: partial`) is placed in a local queue if the thread managed to finish; otherwise nothing.
- `PUT` runs in parallel with the other hook requests and also counts against its budget. If it does not finish in time, the snapshot stays in the queue.
- `hook_budgets` is measured on a **release build** of `zam` (`release` profile, as shipped). Debug is for reference only.

**When the snapshot is taken** (hooks `checkpoint` and `session-start`, client key `hooks.session_snapshot`):
- `PostCompact` (Claude) — the summary is taken from the hook input, the journal is not read. This is a new `checkpoint` hook event, without output;
- `PreCompact` — requests, files, commands before compaction;
- `SessionStart source=compact` — summary from the journal if `PostCompact` did not arrive. **`PUT` of the snapshot runs before `/recall`** so that `recovery` sees a fresh snapshot;
- `Stop` — only if the journal has grown by ≥ 16 KiB since the last snapshot or a new human request has appeared, and no more than once every 60 s. State — `.zeroaimemory/cache/snapst-<session>.json` (`transcript_path`, size, time);
- `SessionEnd` (Claude Code and Codex) — a new `checkpoint` hook event, without output. It also sets `ended_at` sessions for existing `PATCH /sessions/{id} {ended: true}` (`api/sessions.rs`; the `POST /sessions` body — `deny_unknown_fields`, the `ended` field there would return 400);
- **Catch-up snapshot** on `session-start source=startup`. If the latest session of this project (by `snapst-*`) has no `ended_at` and the agent journal has grown since its last snapshot, then it was interrupted. The snapshot for this session is taken **before** `/recall`, within the same hard deadline: the case is rare. If it does not fit in time, the snapshot is skipped and the run proceeds as usual **[compiler's decision]**.

**Masking.**
- Every text field is scanned by `zam_secrets::mask_text` (`crates/zam-secrets/src/lib.rs`: `scan_secrets` → `mask_secrets`, label `‹secret›`) on the client — before writing to the queue and before sending.
- The server repeats `scan_secrets` for each field. On a match it masks the value itself, responds with `warnings: ["secrets_masked"]`, and writes a WARN without the matched text.
- The scanner's emphasis on `FIXPOINT_MAX` follows task 15 (`secrets_scan_depth`).
- **Residual risk:** a password stated in words ("the password is blue whale") will not be recognized by the scanner. This is recorded in `guide` (the "Session snapshot" section: do not dictate secrets in chat) and in
  `eval/README.md`.

**Limits.** An entry after masking is ≤ `snapshot.max_bytes` (16 KiB UTF-8, the entire JSON body). The build order is unambiguous:
1. each field is limited on its own: requests — up to 5 of 500 characters each, files — up to 20, commands — up to 10 of 200 characters each, digest — up to 8 KiB (§ "Digest" below);
2. if the total still exceeds the limit, it is trimmed step by step until the entry fits:
   - commands — starting with the oldest;
   - then requests — starting with the oldest;
   - then the digest — from the beginning, the tail is kept.

The server responds with 413 on exceeding the limit.

**The digest is a tail, not a head** (review 4, I2). The key content of a compression digest is at the end: in Claude these are sections like "Current Work", "Pending Tasks", "Next Step". Therefore the **tail** is stored and displayed. If the text contains `Current Work`, `Pending Tasks`, `Optional Next Step`/`Next Step` headings (or their Russian equivalents), they are taken in full, and the rest is taken up to the limit from the end. Section names need to be verified against a live journal.

**Storage and API.**
- The server uses table `session_snapshots(session_id TEXT PRIMARY KEY REFERENCES sessions(id), taken_at, trigger, agent, status, skipped, bytes, data)` (migration `0025`, §13). `data` is JSON `{compact_summary?, prompts[], files[], commands[{cmd, failed?}]}`. A session belongs to a database user, so `owner_id` is not needed.
- Deletion. There is no foreign key cascade. The table is included in the **explicit list** of `gc_sessions` (`crates/zam-store/src/sessions.rs`, together with `session_seen` and `session_tokens`). Snapshots older than `snapshot.keep_days` are deleted once a day by the maintenance worker (`maintenance`).
- `PUT /sessions/{id}/snapshot` is available **only with an explicit session**: `X-Zam-Session` matches `{id}`, or there is a binding per §7.1. `rw` token. Without an explicit session — 400 `session-required`.
- `GET /sessions/{id}/snapshot` is available only to the user who owns the session. Another user's session, including for a member of a shared solution, returns 404, as if it does not exist.
- **Session journal M4.5** (`.zeroaimemory/cache/events-<session>.jsonl`) stores only metadata. A `Ev::Snapshot {trigger, status, bytes, prompts, files, cmds}` event is written to it — counters without text. The journal summary at `recovery` (`render_summary`) receives the line "session snapshot <yyyy-MM-dd HH:mm:ss>, extracted automatically". The snapshot text itself is stored on the server **[compiler's decision; owner question 1]**.
- If the server is unavailable or outdated, the snapshot waits in the `.zeroaimemory/cache/snapq-<session>.json` queue (permissions 0600) and is sent with the next hook. For an outdated server (404/405 on `PUT`) — no more than 3 attempts per session. `snapq-` and `snapst-` prefixes are added to `gc_cache` (`crates/zam-cli/src/cmd/hook/cache.rs`), cleaned up after 7 days, same as `shown-*`.
- The client's `hooks.log` writes only the event, size, and status — without the snapshot text.
- WebUI — a "Session snapshot" block on the session page, read-only. The text is displayed **as plain text** (without `{@html}` and without Markdown rendering). The UTC time is converted to local time in the browser.

**Display — "last known state"** (review 4, I3).
- Heading: `### Последнее известное состояние (снимок <yyyy-MM-dd HH:mm:ss>, извлечено автоматически)`. Then, if present, the line "task k:<id> has not been updated since <time>", followed by the summary, queries, files, and commands.
- **"Long-not-updated" task**: the snapshot session has a task `in_progress`/`blocked` that it picked up, and the latest task revision is at least `recall.snapshot_stale_min` (30 min) older than the snapshot. Or there is no task, but the snapshot contains changed files.
- **`recovery`** (`compact`/`resume` of the same session) — the same section under the same condition, but without the summary: after compression it is already in the agent's context.
- The **digest** (`startup`/`clear`) takes the **latest snapshot among other interrupted sessions** of this user in this solution. The window is counted from the start of the UTC day, like other windows in §8: `recall.snapshot_digest_days` days (2). An interrupted session is one that is neither completed nor live (**revision 4.8, owner decision M11**: the section costs up to 400 tokens per start, and after a normal session end the state is already in memory — in tasks and `next_step`):
  - **a completed session is not selected at all** — neither immediately nor later: it has `ended_at`
    (`SessionEnd`; likewise the previous session ends at `/clear`) or its snapshot was taken at
    `SessionEnd` (trigger `session_end`), although the `ended_at` mark never reached the server (the server was
    unavailable, and the snapshot arrived later from the queue) **[implementer decision]**. Selection happens when the
    snapshot is chosen: a completed session's snapshot does not override an earlier snapshot of an interrupted one ("interrupted
    A, then completed B" — A is shown). A completed session's snapshot is stored and visible in
    WebUI. If both the mark and the `SessionEnd` snapshot are lost — the session looks interrupted and
    is shown (acceptable: there is no way to tell the difference);
  - **a completed session was continued** (`claude --resume`/`--continue`, same id): session
    registration — `POST /sessions {id, …}` without `tokens`, `new_epoch`, and `holdout`, sent by the hook
    `session-start` on every start — takes `ended_at`; the session runs again and after an interruption
    is shown like any interrupted one (and in the WebUI session list it is not "completed"). Other
    requests after `SessionEnd` — a query with `X-Zam-Session`, a `PUT` snapshot, token accounting, a new
    epoch, an A/B label — the mark is not removed: a tail of queries does not "revive" the session. A race between
    `SessionEnd` of the old process and registration of the new one: request timestamps are absent,
    the last one to arrive wins **[implementer decision]** — the reverse order leaves the mark
    until the next registration, at the cost of a section not shown once;
  - an agent without hooks does not send the `manual` trigger snapshot (`zam session snapshot`) `SessionEnd`: its
    session after 10 minutes of silence looks interrupted and is shown — this is by design;
  - the session is still live: `last_seen_at` is less than 10 min old. Decided **by the server only via `last_seen_at`**:
    `snapst-*` is local and knows nothing about a session on another machine. A concurrently running
    session is not an "abandoned" one.

  A snapshot of an abandoned session is **not shown** if work continued after the snapshot, which is evident from observable server signs: later `taken_at` for the same user in this solution has another session that either (a) wrote to memory (`memory_writes > 0` and `last_seen_at` > `taken_at`), or (b) created a revision of the snapshot's task (`entry_revisions` of the task: `session_id` from another session, `ts` > `taken_at`), or (c) holds an active lock on this task (`data.claimed_by.session` — another session). A revision lock creates nothing and stores no time, but the snapshot's session locked the task earlier, so an active foreign lock is more recent.

  The selection depends only on the database and the UTC day, not on `session_seen`. The digest is therefore deterministic (§8).
- **Budget** — `recall.snapshot_tokens` (0..=2000, 400), inside `digest_tokens`/`recovery_tokens`. Part quotas: files ≤ 80 tokens, commands ≤ 80, queries ≤ 120, digest — the remainder (in `recovery` there is no digest). Rules, tasks, human replies, access credentials, and ideas are not displaced by the snapshot. At 0 the snapshot is not shown but is stored.
- `brief` does not contain anything for the snapshot's subagent.

**`zam session snapshot`** (revision 4, I4) — for agents without hooks and for manual snapshots: `zam session snapshot --transcript <file> [--format claude|codex] [--session <id>]`.
- The session is taken in order: `--session`, `ZAM_SESSION_ID`, id from the journal itself (Claude — `sessionId` of the last entry, Codex — `session_meta.payload.id`).
- A session that does not exist on the server is registered via `POST /sessions {id, agent}`, as in
  `session-start`.
- Not a single source — code 1 and the text "specify --session".

**[author's decision]**: a mandatory explicit id would make the command inconvenient for the agent, and the id in the journal is always present.

**Switches.**
- Client `hooks.session_snapshot` (`true`). With `false` the agent's journal is not opened at all, and `PostCompact`/`SessionEnd` only set `ended_at`.
- Server `recall.snapshot_tokens = 0` — do not show.
- Both keys are documented in `zam guide` and on the "Agent connection → Hook hints" page.

**Fixtures** — `crates/zam-cli/tests/fixtures/transcripts/<агент>-<версия>-<случай>.jsonl`.
- **The basis is real anonymized journals of current versions** of Claude Code and Codex, with the version in the file name. The journals are located outside the project directory (`~/.claude`, `~/.codex`), and the rules forbid reading them without the owner's permission. Therefore **step 0 of task 17** is to obtain the owner's permission or an anonymized fragment from them — in the same place, `crates/zam-cli/tests/fixtures/transcripts/` (question to the owner 2). There are no other directories for journal fixtures.
- Until then — fixtures based on documentation: mark `-doc-` in the name, and "not verified against a live journal" in the test header. **Without live fixtures the criterion in §17 item 19 is not considered fulfilled.**
- Bait keys are assembled by string concatenation, not as a literal: otherwise push protection blocks the submission.
- Cases:
  - digest at the tail and beyond the tail; `type: "summary"` (header) — not a digest;
  - `isSidechain`, `isMeta`, foreign `sessionId`, insertions `<bash-stdout>`, `<local-command-stdout>`,
    `<command-name>`, `<system-reminder>`, image in `content[]`;
  - Codex: `<user_instructions>` and `<environment_context>` in `response_item`, `compaction` with
    `encrypted_content`;
  - a broken and truncated line, an unknown `type`, a new field, a line > 1 MiB;
  - secrets: in the request and in the command with the password in flags (`mysql -pXXX`, `--password X`,
    `curl -u user:pass`, `Authorization: Bearer …`);
  - a path outside the root; an empty journal and no file;
  - a 50 MiB journal: only the tail is read, the retention period is met.

## 9. Hook hints: thresholds (solution 13)

- `hints.toml` is expanded to ≥ 120 cases. Of these, ≥ 48 are `post_tool`, half of them irrelevant, with a **distribution of error lengths** after `normalize_error`: ≤ 3 words, 4–8, 9–20, > 20 — at least 10 cases in each bucket (I11). The errors are taken from real classes: build, tests, git, encodings, network.
- **Coverage threshold** — currently `need = clamp(⌈n/3⌉, 2, COVERAGE_CAP = 4).min(n)` (`crates/zam-search/src/recall.rs:192–201`). Grid: divisor {3, 2} × `COVERAGE_CAP` {3, 4, 6}; report by length buckets. Rule:
  1. Δ `hint_recall` — lower bound ≥ −0.02;
  2. among those that pass — the largest Δ `hint_precision` with a lower bound > 0;
  3. otherwise leave as is.
- **Word matching in `post_tool`** (M5.7 journal, “Hand off to M6”, item 10). `zam_search::recall::term_coverage` and `coverage_enough` currently compare words without morphological analysis, stop-word filtering or normalization of “ё” to “е”. M5.7 idea hints already compare stems (`idea_stem_match`, `idea_words_match`, stop words `zam_markdown::is_stop_word`). The grid gains a third dimension for the matching rule `{как есть, основы + стоп-слова + ё→е}`. Compare the variants for each divisor and `COVERAGE_CAP` using the same rules 1–3. Keep the current behavior on a tie. Measure on `hints.toml`, including length buckets and `--mode fts`. Move shared matching code to `zam-search` and switch idea hints to it with an equivalence test on `ideas_recall`.
- **FTS-only threshold** (M4.5 M-9) — `recall.prompt_min_score_fts`, in effect when `prompt` search has degraded to FTS. Grid on `hints.toml --mode fts`: {0.2; 0.3; 0.4; 0.5; 0.6}. Rule — the largest value at which `hint_recall` FTS-only ≥ 0.5 and `silence_rate` ≥ 0.7. Otherwise 0.6.
- The grids — after the format task (§16, 5) and re-verification after task 7: the hint lines change.
- **Task 9 result (2026-11-08, with review edits)**, `eval/results/2026-11-08-fts-hints-grid-m6-hints{,-fts}.md` (FTS, A/A byte-by-byte; grid collection time limit — 60 s: at 200 ms the long errors gave `recall timeout` and A/A diverged). The set is 180 cases, `post_tool` 112 (56/56) by buckets ≤ 3 / 4–8 / 9–20 / > 20 — 22/33/28/29.
  - **Case origin** (`source` field): `m4` — the M4 set (`e-01`–`e-24`, 24 cases);
    `task9` — the executor of task 9, who wrote both the grid and the cases (`e-25`–`e-52`, 28) — **for reference only**;
    `independent` (`x-01`–`x-30`) and `independent_b` (`y-01`–`y-30`) — two independent authors who did not
    see the selection code, the grid, or the results. The decisive part — `m4` + both independent ones (84 cases,
    42 relevant); the report — by parts `m4`, `task9`, `independent`, `independent_b`,
    `independent_all`, `all`.
  - **Selection rule** (clarified by the task 9 review before the re-run): item 1 — Δ `hint_recall` with a lower
    bound ≥ −0.02 **or** a pure loss (base hits − point hits on relevant
    cases) of no more than 1 expected hint at N ≥ 25 relevant: the completeness step — `1/N` (at
    N = 42 — 0.024 > 0.02), and the bootstrap bound below −0.02 with any loss — without an allowance the rule degenerates into "not a single loss"; item 2 —
    the largest Δ `hint_precision` whose lower bound, **with the Bonferroni correction** for 11
    comparisons (`0,05/11`) > 0, and Δ `hint_precision` ≥ 0 in both `m4` and `independent_all`;
    item 3 — otherwise leave as is.
  - `recall.post_tool_coverage` — new key `{divisor, cap, word_match}`, default
    **`{2, 6, plain}`** (was `{3, 4, plain}`): on the decisive part Δ `hint_precision` +0.252
    (one-sided [+0.188…], Bonferroni +0.156), 0 losses out of 42 (and 0 overall), Δ `silence_rate`
    +0.357; by parts Δ accuracy — `m4` +0.247, `independent` +0.280, `independent_b` +0.215;
    `task9` (for reference) +0.228 with one loss. Reserve points that passed the rule —
    `{2, 4, plain}` and `{3, 6, plain}` (→ 12, risk §17 item 2). `stems` (basics, no stop words, `ё`→`е`; for `post_tool` words with
    digits — whole words only, review I-2) was not selected: `{3, 6, stems}` — +0.111, `{2, 4, stems}` —
    +0.117 with less silence.
  - `recall.prompt_min_score_fts` — **not set = `prompt_min_score`** (review M-1): silence
    FTS-only 0.267 at any value 0.2–0.6 (the ≥ 0.7 condition is not met in a single case, the decisive
    part — 30 cases `prompt` M4) — a separate value was not selected. Applies to hints
    `prompt` and hint-ideas; the package to the subagent (`brief`) — always `prompt_min_score`.
  - Common word codes — `zam_core::text` (stop list) and `zam_search::recall` (`StemWord`,
    `WordMatch`, `CoverageRule`); hint-ideas — on it, top-5 = reference M5.7 (67/67); the rule
    "whole codes" was not applied to ideas (→ M7, task journal 9).

## 10. Type boost (solution 11)

- **Set** (`eval/kind-queries.toml` or a `g` group in `queries.toml` — plan choice): ≥ 24 queries, expected answer — insight `gotcha`/`failure`. "Hard neighbors":
  - a note on the same topic;
  - insight `discovery`/`experiment` with similar text;
  - for ≥ 8 — a `hypothesis gotcha` ↔ `theorem` contradiction pair with a `contradicts` link.

  Set condition: at boost 1.0, nDCG@10 < 1 for ≥ 60 % of queries. Checked before the grid, written to the report.
- **`[search] kind_boost_mode`:**
  - `always` (v0.0.9);
  - `unless_contradicted` — the boost is not applied to an entry that is contradicted by a `contradicts` link
    the active entry with the higher `certainty` **among all candidates after merging, before pruning
    `top_k`** (not only the visible ones);
  - `reliable_only` — boost applies only to `theorem`/`axiom`.
- **Grid:** `{always, unless_contradicted} × {1,0; 1,05; 1,10; 1,15}` and `reliable_only × 1,10`. Runs — hybrid on CUDA and CPU, and `rerank=on` on CUDA.
- **Rule:** the best average nDCG@10 of the set at `reliable_first` = 1.000 on the default path, with Δ on the main set ≥ −0.005 (lower bound). Without improvement (lower bound of Δ against `always × 1,05`
  ≤ 0) — `always × 1,05`.

## 11. Domains, `boost_area`, attachment weight

- **Domain set** (decision 12): ≥ 30 queries with `area`, passed as `X-Zam-Area` (loader support). Corpus targets get domains (`backend`, `frontend`, `infra`, ≥ 8 per domain). Query types, ≥ 10 each:
  - `same` — answer in the current domain, with a nearby neighbor of the same topic from another one;
  - `other` — answer in another domain;
  - `none` — no domain.
- **Grid** `boost_area` ∈ {1.0; 1.05; 1.10; 1.20; 1.30}. Rule: the best nDCG@10 by `same`, provided `other` and `none` are no worse than without the boost (lower bound of Δ against 1.0 ≥ −0.01), and no regression on the main set. On a tie — 1.10.
- **Attachment weight** (decision 14). New key `search.w_attach` (0..=10, 1.0). At 1.0 the behavior is **byte-for-byte identical to v0.0.9** (test on `docs-queries.toml` output). Grid {0.7; 1.0; 1.3; 1.6} on `eval/docs-queries.toml`. Condition — document quality does not drop, no regression on the main set. On a tie — 1.0.
- **Result (task 11, 2026-11-08; journal).** `search.boost_area` = **1.0** (was 1.10 with M3 without measurement): on the CUDA hybrid, any boost > 1 is worse than `none` (1.10: −0.110 [lo −0.193], 5 of 12) and `other` (−0.026, 2 of 12). The `same` gain at 1.10 (+0.035, 4/0) is not significant by the sign test (p = 0.0625). The whole set (36), 1.0 − 1.10 = +0.033. CPU int8 — the same, and with reranking the `other`/`none` boost changes nothing. Controller decision: per the §11 rule, only 1.0 is admissible. `search.w_attach` = **1.0**: 1.3 and 1.6 raise documents (+0.13/+0.22 recall@5) but drop the main set (−0.036/−0.140 nDCG@10), and 0.7 drops documents. At 1.0 the eval document output is byte-for-byte the same as before the task.

## 12. Agentic A/B and real sessions (decisions 15, 17, 21)

- **`cargo xtask ab`** — offline report:
  - Claude Code transcripts (`--transcripts <directory>`, only the `usage` message fields:
    `input_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `output_tokens`. Files
    are not copied);
  - `GET /sessions/{id}`;
  - arm and outcome labels (`eval/ab/runs.toml`: task, arm, repeat, session, `pass|fail`).

  Output by arm: input, cache, and output tokens, memory. Tool calls. Success rate. Bootstrap intervals by task.
- **Arms:**
  - `memory` against `off` (hooks disabled, MCP not connected);
  - `map` against `nomap`;
  - `impact` against without it.
- **Task template** — `eval/ab/tasks.toml`, 10 tasks per project repository with a verification command. Owner run: ≥ 10 tasks × 2 arms × 2 repeats. Combined with a real large task after finalization. Does not block M6 acceptance.
- **Effect of the diff in `checkpoint`** (I12). Client key `hooks.checkpoint_impact` (`false`).
  - Input — paths from the session's queue of changed files and edit symbols from the journal (`Ev::Edit`), up to 20
    files.
  - `POST /code/impact {solution, files: [{path, symbols?}]}` runs **in parallel** with `GET /sessions/{id}`, with its own 60 ms timeout inside the 100 ms hook budget. If it does not respond, no lines.
  - Output — up to 3 lines «edit affects `<путь>#<символ>` → i:<id> «…»» **inside** the single
    `Stop` reminder. The reminder lines themselves do not trigger it (`decision: block` — only under the
    previous conditions).
- **Control group** `hooks.holdout` (client key, 0..=0,5, **0**).
  - The `session-start` hook puts the session into "quiet" mode with probability p: `POST /sessions {id, holdout: true}`.
  - The `holdout` field is stored in `sessions` and returned in `GET /sessions/{id}`.
  - In such a session the server returns an empty `text` at `/recall` (accounting is still kept).
  - The subagent inherits the parent's label (`parent_id`), and after compact the label is preserved (same session).
  - MCP tools work: the agent calls them itself.

## 12a. Code map ranking (owner's response to M5.6 item 10)

**Baseline.** Criterion §17 item 3 of the M5.6 specification: ≥ 6 of 10 key types (`KEY_TYPES` in `xtask/src/code_bench.rs:30`) within the first 15 central symbols. The v0.0.9 result is **1/10**, without `tests/fixtures` — 3/10 (M5.6 journal, task 2, I2, and task 9C). Causes from the 9C analysis:
1. the extractor's `crates/zam-code/tests/fixtures/*/sample.*` reference patterns match common names (`Result`, `Option`, `String`, `format`) and take 4 of the 15 slots;
2. calls by recipient (`x.is_empty()`, `.len()`) collapse into a few files where the name is defined by a method;
3. the link-type weight is uniform: `ref_kind_weight` (`crates/zam-code/src/rank.rs:95`) returns 1.0 for all `RefKind`.

**Changes.** The weighting rule is fixed **before measurement** and is not tuned to the set.
- **Default exclusion** `**/tests/fixtures/**` — it is in the client's default exclusion list `[code] exclude`. The user list supplements it, and `exclude_defaults = false` disables it. Files already loaded under the pattern are removed by the next synchronization. The existing `--prune` bulk-deletion safeguard applies.
- **Call by recipient.** The extractor distinguishes `x.f()`, `self.f()`, `a.b.f()`, and direct mention (`f()`, `T::f()`, `use …::f`). No separate type is introduced, so that an old server does not receive an unknown value.
  - **Protocol.** A link is aggregated by `(name, kind)` (`RefAgg` in `zam-code/src/proto.rs`,
    `deny_unknown_fields`), and a single line mixes direct calls and calls by recipient.
    Therefore the flag is not a boolean `recv` but a `recv_count: Option<u32>` counter (how many of `count` are
    by recipient; `serde(default, skip_serializing_if = "Option::is_none")`) **[compiler's solution,
    review 4, I5]**.
  - **Storage.** In migration `0025` — column `code_refs.recv_count INTEGER NOT NULL DEFAULT 0`.
    The primary key `(file_id, name, kind)` does not change.
  - **Re-parsing.** `EXTRACT_VERSION` (`proto.rs`) 2 → 3: client M6 re-reads all files
    of the solution on the first synchronization, as with previous extractor changes.
  - **Compatibility.** The client sends `recv_count` only if the server supports it (version from
    `GET /code/status` or `/health`). An old server receives the previous format: calls by recipient
    are merged into `call`. On server M6, data from an old client carries `recv_count = 0` — that is, all
    direct calls, weight as in v0.0.10.
  - **Migration test** — map for 0024 → 0025: `code_refs` rows are intact, `recv_count = 0`, ranks
    after recalculation match v0.0.10-m5.7. Call weight in ranking — `(count − recv_count) × 1,0 + recv_count × 0,25`.
- **Link-type weight** — a fixed table in `ref_kind_weight`:

  | Type | Weight |
  |---|---|
  | `type` (parameter, field, return type, annotation) | 2,0 |
  | `impl` | 2,0 |
  | `call` direct | 1,0 |
  | `import` | 1,0 |
  | `other` | 1,0 |
  | `call` with `recv` | **0,25** |

  Numbers are declared before measurement and do not change on a miss (principle §0). Tuning weights on this same set is prohibited: the set is 10 types from one repository.
- **Measurement:**
  - repeat `cargo xtask code-bench` on the project repository (the same `HEAD` snapshot as in 9C, and
    the final `HEAD` M6);
  - ablation — each of the three changes separately and together. **For reference only**: no selection from ablations is made, the combined variant is adopted;
    is made, the combined variant is adopted;
  - control of other code-bench targets:
    - Card budgets 200/500/1000/2000 ≤ budget.
    - `m56_acceptance::acceptance_map_budget_and_focus` focus and hubs.
    - Synchronization speed and p95 `zam --version`, background synchronization runs — no worse than 9C.
      + 10 %;
    - Extractor metrics (precision and recall of 1.000 on the reference sets).
    - Card character count and gaps.
- **Acceptance:** ≥ 6/10 — criterion M5.6 is closed. Fewer — record the actual count with the ablation in specification §7.12 and the journal. Weights are not changed.
- **Anchor symbol address** (deferred to the final M5.6 review). For `qual` where `zam_code::is_line_anchor` is true (`L10`, `L1-L2`), WebUI (`CodeView.svelte`) and MCP `memory_code` return a link to the card by `id` (`GET /code/symbols/{id}`) with the hint "clarify `path`" instead of `путь#qual` (400).

## 12b. Memory transfer between machines (owner decision 2026-11-05, "memory transfer", answer B)

**Why.** The owner called memory transfer between machines "very important." Therefore four parts are moved from M7 to M6:
1. `zam-server backup` and `restore` — copy and restore of the entire server.
2. Export and import of the space in `.md`.
3. A verified migration guide.
4. A Windows → Linux migration test on a staging environment.

Based on specification §6.1 (data catalog), §6.3 (`certainty` on import), §7.6 (master key), §12 (export and import routes), §13.2–§13.3 (commands), §16.2 (backup).

### 12b.1. What is tied to the machine (schema and code review, 2026-11-05)

| Where | What | Output |
|---|---|---|
| `users/*.db`, `system.db` | There are no file system paths. `nodes.path`, `file_refs.path`, `code_files.path` paths are relative to the space or the solution root. Blobs are addressed by `sha256`, and the blob file is `blobs/<user_id>/<aa>/<sha256>` from `data_dir`. | Transferred as-is. |
| `machine` in `entries`, `entry_revisions`, `node_revisions`, `vault_*`, `sessions`, `answer_cache`, `code_snapshots`. | The author's machine name — attribution, history. | Remains: this is a fact of history, not a binding. An implicit R13 session is selected by `sessions.machine`, but sessions last 12 hours and are not needed after migration. |
| `embeddings.model_id` | The vector key is the model. | `reindex` works without inference only if the model on the new machine is the same (`model_id` matches). Otherwise the missing vectors are recomputed — slower, but correct. |
| `qdrant/`, `previews/`, `models/`, `logs/` | Derived data and cache. | Not included in the copy: Qdrant is restored by `reindex`, previews are rebuilt, and models are re-downloaded. |
| `master.key`, `[vault] master_key_file`, `ZAM_MASTER_KEY` | Vault master key | is **not included** in the copy (specification §7.6). It is transferred separately, with an explicit warning |
| `system.db: web_sessions` | WebUI login cookie | is cleared after `restore`: old browser sessions on the new machine are invalid |
| `system.db: tokens` | Token hashes | are transferred. After the move, agents only need to change the address (`ZeroAIMemoryUrl`, `~/.zeroaimemory/config.toml`) |
| Server configuration (`data_dir`, `[vault]`, `[qdrant]`, `[models] dir`) | Absolute paths | are not included in the copy: on the new machine, use its own configuration |
| Client: `.zeroaimemory/solution.toml` (GUID), `.zeroaimemory/cache/` | Solution GUID and local cache | The GUID travels with the repository, the cache is rebuilt from scratch |

Test `restore_has_no_machine_bindings` (task 18c) verifies this on the copy: no text cell in the restored databases, except for the `machine` attribution columns, contains the absolute path `data_dir` of the old machine or its name.

### 12b.2. `zam-server backup`

- **Without stopping the server.** The command runs as a separate process. It does **not take** an exclusive lock on the data directory (`.zam.lock`, `DataDir::open`) and opens the databases in read-only mode. The exception is `restore`: while it is running, `.zam.lock` contains the `restore` marker (see §12b.3), and then `backup` refuses with code 1 "restore in progress".
- **Disk space.** Before making the copy, free space in `backup.dir` is checked. At least the sum of the database sizes and new blobs plus 10 % is required. Otherwise, the operation is refused before any write.
- **Order and database consistency** (review 4.4, item 5):
  1. `system.db` → `VACUUM INTO`;
  2. **the user list is taken from the `users` table of the `system.db` copy**, not from the `users/` directory;
  3. `users/<id>.db` of each user from the list → `VACUUM INTO`;
  4. blobs from the `blobs` table of each database copy.

  Each database is a consistent snapshot of its own read transaction. There is no common snapshot across all databases, so discrepancies are possible. They are acceptable and are marked `drift` in the inventory:
  - a user created after the `system.db` snapshot is not included in the copy;
  - a solution, access, or token changed between snapshots — the `system.db` copy reflects the moment of its
    snapshot;
  - A user database that has no file (not yet created) — skip with a note.

  `restore` takes a copy from `drift`: each database is opened on its own, and the server already knows how to skip decision registry entries that have no owner database (as with a remote user).
- **Reads do not interfere with the writer** (review 4.4, item 6, review 4.5, item 2).
  - `VACUUM INTO` holds a read transaction, and for that time the WAL cannot be truncated to the end.
  - Two places in the code perform `wal_checkpoint(RESTART)`, both in `crates/zam-store/src/db.rs`:
    - The checkpoint background thread — after `PASSIVE`, if the WAL is larger than `wal_restart_bytes`.
    - The writer safety net — if the WAL is larger than `wal_limit_bytes` (64 MiB).
  - **Copy flag.** `backup` writes the `.zam-backup` file to `data_dir`: `{pid, started_at}`. The background
    checkpoint thread reads the file once per its own interval (`checkpoint_interval`) and sets
    `AtomicBool backup_active` in `Db`. While the flag is set:
    - both places perform only `PASSIVE`.
    - **`wal_limit_bytes` is relaxed for the duration of the copy**: the writer safety net `RESTART` does not run, and the WAL
      grows by the volume of entries written during the copy.

    This is the deliberate price of a copy without stopping. Once the flag is cleared, the very first `RESTART`
    returns the WAL to normal.
  - **Flag expiration.** A file older than `backup.flag_max_hours` (6 h) or one with a `pid` dead
    process is ignored, with a WARN "abandoned copy flag" — for example, `backup` was killed. `backup`
    removes the file regardless of the outcome.
  - **Writes are not blocked.** A server that opens the database in parallel does not get `SQLITE_BUSY` beyond
    its own `busy_timeout`: the `backup` connection only reads (`query_only = 1`).

  **Closed database without `-wal`/`-shm`.** A `SQLITE_OPEN_READONLY` connection on a file without `-shm` in a directory without write permissions gives `CANTOPEN`.
  - Therefore `backup` opens databases with the right to create `-shm`: `READ_WRITE` without writing data.
    `query_only = 1`.
  - **`immutable=1`** — only if `backup` **itself took `.zam.lock`** (the server is not running) and holds
    it until the end of the copy. Otherwise the server would lazily open the same database (the document pipeline opens
    databases every 2 s), and the copy with `immutable=1` would read an inconsistent file. The directory is read-only when the lock is held — refusal, code 1.
    Read-only when the lock is held — refusal, code 1.
  - All three cases are covered by tests.
- **Blobs.** The list is taken **from the database copy**, not from the directory. Files are copied after the database snapshot. Blobs are immutable, and there are no blob deletions before M7 (the garbage collector is M7), so the list and the files are consistent. If a file is missing, the copy fails, and the manifest lists the missing ones.
- **Incremental blobs.** If the copy directory contains a previous copy, a blob with the same `sha256` is linked with a hard link. If that fails (different volume, or a file system without hard links — exFAT, FAT32), the blob is copied and `linked: 0, copied: N` is written in the result. Each copy is self-contained, and space grows only for new blobs.
- **Manifest** `manifest.json`:
  - `format` = 1, `server_version`, `created_at` (UTC);
  - `source_machine` (for reference);
  - `schemas` — `{файл: user_version}`;
  - `files` — `[{path, size, sha256}]`;
  - `embedding_models` — `model_id` by databases;
  - `chunkers` — `meta.chunker` and `meta.chunker_attachments` by databases;
  - `drift` — list of discrepancies;
  - `master_key_included: false`.
- The **master key** is not included in the copy. The command prints a warning: "The Vault master key is not included in the copy: save `<path>` or `ZAM_MASTER_KEY` separately; without it, Vault secrets cannot be decrypted on a new machine." The `--with-master-key` key is **not entered** **[author's decision, approved in review: specification §7.6 — a backup without the key does not expose secrets]**.
- **Copy format.** By default — a `<backup.dir>/<yyyy-MM-dd_HHmmss>/` directory. With the `--zip <file>` flag — a single zip64 archive: databases compressed, blobs — `store`.
- **Command:** `zam-server backup [--config PATH] [--dir D] [--zip FILE] [--json]`. Code 0 — the copy is verified. Summary: number of databases, blobs (linked and copied), bytes, time.

### 12b.3. `zam-server restore`

- **Command:** `zam-server restore <directory|archive.zip> [--config PATH] [--replace] [--no-reindex]`.
- **Only on a stopped server.** The command takes `.zam.lock` and writes a `restore` marker into it. If the lock is held — code 1 and "stop the server".
- **Empty data directory** — without `system.db` and without `users/`. If the directory is not empty — refusal, code 1. With `--replace`, the previous `system.db`, `users/`, and `blobs/` are moved into `<data_dir>/backups/pre-restore-<yyyy-MM-dd_HHmmss>/` (nothing is deleted).
- **Checks before writing:**
  - `sha256` of all files in the manifest;
  - schema version of each database:
    - **newer than the program** — refusal (`SchemaTooNew`, as when opening);
    - **older** — the database is copied, and on first open the normal forward migration runs with
      `bak-v<N>`.
  - Any failure — before writing even a single file.
- **Writing.** Databases and blobs are **copied**, not linked with hard links: restored data must not share files with the copy. Then `web_sessions` is cleared.
- **Vectors** (review 4.4, C1, review 4.5, item 4). `restore` does not run `reindex` itself and does not do `--full`: `--full` is re-chunking and recomputing vectors (`reindex.rs`).
  - `restore` schedules `meta.reindex_pending` **in every restored database** (`REINDEX_KEY`,
    `crates/zam-store/src/jobs.rs`) with the specification “entire database, from cache”.
  - The indexing worker performs it on the first database open by the server — for **any** Qdrant,
    managed or external. Points are written from the `embeddings` cache, and an interrupted rebuild
    repeats on the next run (`REINDEX_KEY` already works this way).
  - The cleared-storage flag `.zam-reindex` in `qdrant/` is set **as well**. It
    is handled only by the managed Qdrant supervisor (`zam-index/src/supervisor/stamp.rs`).
  - Install the model and Qdrant before the first `serve`, as described in §12b.6.
  - `--no-reindex` skips these markers.
- **When inference can be skipped.** **Both** fingerprints must match.
  - chunking: `embeddings.model_id` and `model_id` of the copy = the fingerprint of the current program.
  - Chunking requires `meta.chunker` and `meta.chunker_attachments` in the backup to match the current program’s fingerprint.

  Otherwise, the system must repeat chunking (`rechunk_*_if_stale`) or recompute missing `model_id` vectors. This can take hours for a large database on the two-core test machine. `restore` previews the outcome with “vectors from cache” or “recompute due to a different model or chunking scheme, N chunks”.
- **Master key.** If the key is missing or fails to match `user_keys`, `restore` still succeeds. The Vault stays unavailable and the command warns “Vault key mismatch. Secrets are unavailable. Restore the original `master.key`”. Section 12b.6 puts the key in place **before** `restore`. An absent warning confirms the match. The separate procedure for migration without a key expects this warning.
- **Summary.** Counts of restored databases and blobs, schema versions, `drift` from the inventory, and whether vectors will come from cache or require recomputation, with the reason.

### 12b.4. Scheduled backups

- `[backup] schedule = "off" | "daily"` (default **`off`**), `at = "03:30"` (UTC), `keep = 7`, `dir` (default `<data_dir>/backups`).
- The maintenance worker (`maintenance`) runs the same backup code as `zam-server backup`.
  - The pure function `schedule::tick(now, last, cfg) -> Action` determines when a backup is due. Tests call it
    directly.
  - Delete backups beyond `keep`, starting with the oldest.
- **Why scheduled backups default to off** **[specification author’s decision, approved in review and delegated by the owner]**
  - the copy is placed on the same disk as the data, and its size equals the size of the databases, including embeddings.
  - On the owner's machine, drive H: is 97 % full, and the enabled-by-default copy could fill it.
    fill it.
- **Instead:** `GET /index/status` receives `backup: {last_at, schedule, warning: "no_recent_backup" | null}`. Warn when the latest copy is older than `backup.warn_days` (7) days or is missing. The WebUI shows it under "Index status".
- **Backup page in the WebUI** (specification §15) — M7: in M6, manage via CLI and config.

### 12b.5. Export and import of a space

**Archive format** — `GET /spaces/{space}/export?paths=<префикс>[,…]&kinds=<вид>[,…]&history=true|false` → `application/zip` (stream, zip64):
- **`manifest.json`** — `format` 1, `server_version`, `source_user_id`, `space`, `created_at`,
  filters, file count, `archive_fingerprint` — blake3 over all archive files except the manifest, in write order: per file — name length (u64 LE), UTF-8 name, content length (u64 LE), and blake3 of the content (32 bytes); the content hash is computed as a stream (implementation 18b1, review).
- **Notes** — `<path>.md` with frontmatter: `id`, `path`, `rev`, `certainty`, `tags`, `refs`, `l0`,
  `l0_source`, `created_at`, `updated_at`, `attachments: [{sha256, name, mime, size, created_at, file, doc}]` (`file` — the file path in the archive, `doc` — the attachment document id: import rewrites
  `d:` links; 18b1, 18b2). The body is the same as in the database.
- **Attachments** — at the same path as in the body, `_attachments/<sha256[0..16]>/<name>` (specification §6.5, `blobs.rs`). This keeps body links working in the unpacked archive as well. One attachment shared by several notes is stored in the archive only once.
- **Journal entries** (`changelog`, `insight`, `release`, `term`, `task`, `question`, `idea`, `report`) — `_journals/<kind>/<id>.md`. The frontmatter holds all entry fields: `status`, `certainty`,
  `data`, `tags`, `area`, `refs: [{path, symbol?, hash?, symbol_hash?, commit?, solution?}]`,
  `triggers`, as well as `kind`, `title`, `supersedes_id`, `superseded_by_id`, `retract_reason`, `rev`, `author`, `created_at`, `updated_at`, `files` (like `attachments` for notes, without `doc`). Report files go in the shared `_attachments/<sha16>/<name>`, as with notes.
- **Links** — `_links.jsonl` (`{src, type, dst}`).
- **History** — on `history=true` (by default) `_history/<id>.jsonl`: revisions with attribution and `reason` of `certainty` changes.

**File names for Windows** (review 4.4, Minor). A note path may contain `: ? * | < > "`, reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), a trailing dot or space, and two paths may differ only in case. In that case the file name is encoded: forbidden characters become `%XX`, a reserved name gets the suffix `_`, and the second of a case-differing pair gets `~2`. The original path is always written in the frontmatter (`path`), and import takes it from there.

**Not exported:**
- Vault — secrets never enter the export;
- the code map — derived, restored by `zam code sync`;
- embeddings, digest cache, sessions, and session snapshots;
- deleted items (trash).

**Export permissions:**
- **WebUI session** — any space the user can read, including Human and reports;
- **token** — the same as what the token can read: no Human (specification §11) and no reports (they are invisible to agents, M5.5);
- **Shared-solution participant** (`ro`/`rw`) — can export the solution space: reading it is already available to them;
- each export writes two audit entries without text to `system.db`: `space.export {space, user, owner, filter}` — before the body (if it was not written, 500 and the archive is not served) and `space.export.done {space, user, owner, files, bytes, complete, reason}` — at the end of the stream, including on interruption (`reason`: `client`, `stall`, `deadline`, `stop`, `error`) (review 18b1, N1);
- at the same time — no more than two exports per server and one per user (an export holds a database read transaction for the entire stream; while it runs, the only database checkpoints are `PASSIVE`); if busy — 503 `/problems/busy` with `Retry-After`: if the download has not started, retry later. An export longer than `export.max_secs` or on server shutdown is interrupted
  (`complete: false`);
- administrator — with `X-Zam-User`.

**Import** — `POST /spaces/{space}/import?own=…&on_conflict=skip|revision&axioms=demote|keep&dry_run=…`.
- **Receiving the body.** The body is a zip up to `import.max_bytes` (2 GiB): the route has its own body limit instead of the general one. The stream is written to `<data_dir>/.incoming/<id>.part`, as with attachments, and is deleted on any outcome, including a connection interruption; `.part` left over from an interrupted process are removed at server startup. Acceptance — two per server and one per user (if busy — 503 with `Retry-After`), an idle watchdog of 10 min, an overall limit of `max(30 мин, max_bytes / 1 МиБ/с)` and an average speed of no less than 16 KiB/s after the first minute (408).
- **Task** (review 18b2, controller decision). After the body is received the server responds 202 `{job, status}`; validation and writing run in the background (a client disconnect does not interrupt them), one task per server, the rest wait in a queue (stage `queued`, queue position — field `queue` of the polling response). Unfinished tasks (receiving, queue, writing) — one per user and no more than four per server, otherwise 503 with `Retry-After`. Before acceptance — a space check: after acceptance there must be `import.min_free_bytes` (2 GiB) + 2 × expected size (body and unpacked attachments) free on the data catalog disk, over and above the space reserved by ongoing acceptances and tasks with a still pending `.part`, otherwise 507 `/problems/insufficient-storage`. Expected size — `Content-Length`; without it — the client's estimate `X-Zam-Expected-Bytes` (sent by the catalog's `zam import`: the sum of file sizes plus zip overhead with a margin) plus the server's margin (1/32 and 64 KiB), no more than `import.max_bytes`; without an estimate — `import.max_bytes`. A body larger than the estimate with margin — 413 and interruption, as with `max_bytes` (understating it does not bypass the reservation); an estimate larger than `max_bytes` — 413 before the body, not a number — 400. 2 × expected size is reserved
  until deletion of `.part` (after unpacking the attachments); the reservation is released together with `.part` on all paths (controller decision: a percentage of disk size would reject imports on large disks). Summary lists (`conflicts`, `unresolved`, `warnings`, `remapped`) are truncated to 1000 items, full lengths — `*_total`. A panic inside a task becomes a task error (500) with audit. A connection interruption in the middle of acceptance — audit `space.import.done` with `reason: client`. Server shutdown waits for import tasks together with exports for no longer than 1 s. A rejection before or during acceptance (413, 503, 507) reads the rest of the body for no more than 16 MiB and 5 s: a client writing the body as a stream gets to read the response instead of receiving a write interruption; a client with `Expect: 100-continue` (which is how `zam import` sends it) gets the rejection before acceptance without reading the rest and does not send the body. `zam import` sends it and so does `Connection: close`: ureq 3.4.2 reads an early response on `Expect` only until the server closes the connection, and a proxy with keep-alive that answered before the body would hold the CLI until the response timeout (10 min); with `Connection: close` the server must close the connection after the response (RFC 9112 §9.6). A body larger than 16 MiB on a rejection without `Expect` or in the middle of acceptance — the server aborts the acceptance without a response, and `zam import`
  shows the hint "server interrupted archive reception" with probable causes (archive larger than `import.max_bytes`, server busy). The server's response, if it arrived, matters more than the interruption of the write. A failure to pack a directory into `zam import` (file cannot be read) is a body read error, not its end: the request is interrupted, the server does not accept the task (audit `reason: client`), and the CLI shows the packing cause. `GET /spaces/{space}/imports/{job}` — `{state: running|done|failed, stage: queued|validating|extracting|writing|done|failed, progress {total, done}, report?, error?}`. The same user or an administrator sees it, everyone else gets 404. Tasks are stored in process memory, and the result is kept for no less than an hour. After a server restart, polling returns 404 (repeating the import is safe). Stopping the server ends the task with a 503 error. If at least one batch has been written, rendering, indexing, and the document pipeline are notified even on error. `dry_run` is also a task. The write into the space is held during validation (a single transaction with rollback).
- **Permissions** — **space owner or administrator**. A member of a shared solution does not import **[solution author's decision, accepted in review: import writes many entries on behalf of the database owner]**.
- **`system` service operation** (specification §6.3): statuses, `data`, and history are carried over as is, without elevation. Revision attribution is the original one from `_history`, plus the import revision `author_kind: system`, `reason: «импорт <archive_fingerprint> от <source_user_id>»`.

**Own or foreign archive** (review 4.4, C2, review 4.5, Minor). An archive is **own** if the `source_user_id` inventory owner equals the database user **or** the user explicitly specified `own=true` (CLI `--own`). The flag is a direct statement by the user: "this is my archive." It is needed when moving through `export/import` to a new server where the owner has a different `user_id`. Without the flag and with a different `source_user_id`, the archive is **foreign**, including a `.md` folder without an inventory.
- **Own archive — axioms as is, ids are preserved**, if there are no collisions on this server.
  - Before writing, it is checked that the ids of the archive's entries and nodes are not taken in the server's databases, and that the
    Qdrant points for their chunks do not exist.
  - If there is a collision (for example, the same archive has already been imported by another user), only
    the colliding ids are reassigned, with a `id_remapped` report and a list.
- **Foreign archive — new ids** and an "old → new" mapping table. The assigned ids are deterministic (review 18b2, controller's decision): UUIDv5 from (recipient user, space, archive source `<source_user_id>/<space>` inventory, original id. For a "`.md` folder" it is `path:<path>`). A repeat after an interruption yields the same ids, so links from already written batches do not dangle. A repeat of a "`.md` folder" is matched by path and `content_hash`. The "`.md` folder" source is `folder:<имя каталога>` (`zam import <directory>` passes the name as the `folder` parameter): two different folders do not share ids. `imported_from.source` stores the source, and a repeat is matched by the pair (source, key). A renamed directory is a new source: its notes are not matched with the previous import and receive new ids. A path occupied by the previous import, under `skip`, is a `path-taken` conflict, and under `revision` the note is placed alongside (`<path> (импорт <yyyy-MM-dd>)`). The previous notes are not changed. If a deterministic id already exists in this database, in this space, and of the same kind, it is an own element (a previous attempt, including an interrupted one. For a document attachment, it is a node of this space). If the id is taken not by this import (a different space or kind, another server database,
  a Qdrant point of another tenant), a random id is used and a `id_remapped` entry is written. `imported_from` is also written for folders.
- **Rewriting links** (review 4.5, item 1) uses **one scanner** across all text fields (body, `l0`, frontmatter, `title`) and across strings inside `data` and `refs`. It searches for links with letters `ENTRY_REF_LETTERS` (`i c r t k q p w e`, `zam-store/src/entries/mod.rs`) ∪ {`n`, `d`} in the `TargetRef` canon (`zam-core/src/target.rs`), following the `refs_in_text` pattern. Plus an **explicit list of link columns**: `entries.supersedes_id`, `entries.superseded_by_id`, `data.task_id`,
  `data.prev_task_ids`, `data.question_id`, `data.idea`, `data.blocked_by`, `data.links`,
  `data.answer.decision_id`, `_links.jsonl` (`src`, `dst`). A `data.task_space` of the "start" question equal to the archive's space is the destination space. The `data.adopted_by` idea is a user id and is not rewritten.
  - `d:<id>` (attachment documents) are rewritten to new ones: documents are recreated when writing
    attachments.
  - `a:<chunk>` — into `unresolved`: the chunk id depends on the splitting.
  - A link not from the table is left as is, in `unresolved`.
  - Edge ends with `dst_space_id` outside the archive or database are skipped, `links_skipped`.
- **Derived tables from the archive are not copied.** Wikilink edges and frontmatter, `file_refs`, `triggers`, the glossary (aliases), idea and task links, attachment documents, and chunks are built through the normal `zam-store` write path — the same way as when creating an entry via the API. Test: after an export → import cycle, `file_refs` and `triggers` match the originals (accounting for new ids).

  **Why:** the Qdrant collection is shared across all users of the server, and the point id is a UUIDv5 derived from `chunk_id`, which does not depend on the user (`zam-index/src/vector.rs`, `zam-store/src/nodes/chunks.rs`). If user B on the same server imported user A's archive with the same ids, B's points would overwrite A's points.
- **Axioms** — owner's decision of 2026-11-05, answer **A** (own archive — including `own=true`):
  - **someone else's archive** — by default `axiom` → **`theorem`**, a revision with is written to the history
    `reason: «импорт: аксиома другого пользователя — понижена до theorem»`;
  - `axioms=keep` (CLI `--axioms keep`) — leave as is: this is a direct user instruction.
  - **Own archive** — leave as is.

  This changes the specification §6.3 rule "service operations carry statuses over as is": when importing someone else's archive, the axiom is downgraded by default. The change is carried into specification v1.24 (task 13c).
- **Re-import and conflicts** (review 4.4, item 3). Each imported entry and note stores `imported_from {archive_fingerprint, source_id, source_rev, content_hash}` — in the `imported_from` column of the entry and node (migration `0025`. Implementation 18b2: not in `data`, because `data` of tasks, questions, ideas, and terms is normalized by typed parsing on every server write and would lose the field). A repeat of the same archive is compared by `source_id` + `content_hash`, not by revision: the system import revision changes the number.
  - **Match** — skip (`skipped`).
  - **Differ** — conflict on `on_conflict`:
    - `skip` (default) — the entry goes into the `conflicts` report.
    - `revision` — new revision.
  - **Notes: id takes priority over path.**
    1. If a node exists with `imported_from.source_id` or (own archive) the same id — it is the same note, even
       if the path is different. The path changes only on `revision` (`move`).
    2. Otherwise the path is occupied by another node — `path-taken` conflict. On `revision` the note is placed alongside:
       `<path> (импорт <yyyy-MM-dd>)`.
    3. Otherwise — create.
- **Tasks** — `claimed_by` captures are reset: the old machine's sessions are gone.
- **Questions and ideas** — statuses carried over as is. A question-proposal without its own idea becomes `obsolete`.
- **Reports** — with their original `created_at` and files, in a single transaction. Report immutability triggers are not violated. The token has no access to report import, nor to reading them.
- **Links to targets outside the archive or the store** (selected part, deleted) — skip with a report
  `links_skipped`.
- **Indexing** — normal queue: embeddings are computed again.
- **Batches.** Import runs in batches of 200 items per transaction. The entire archive is validated before the first write, so a retry after an interruption is safe.
- **Archive security:**
  - Paths with `..`, absolute paths with `\`, links — reject the entire archive (422);
  - Unpacked size limit — `import.max_bytes` (2 GiB); compression ratio ≤ 100 — both per
    file (`size ≤ packed × 100 + 64 КиБ`) and for the archive as a whole; a size that does not match
    the header — reject;
  - Texts (everything except attachments) — ≤ `import.max_text_bytes` (256 MiB): their plan is held in memory;
  - Files — ≤ `import.max_files` (100 000);
  - The secrets scanner works as it does during a regular write (`secrets_detected`).
- **Import report:** `{created, revised, skipped, conflicts: [{id|path, reason}], demoted_axioms, id_remapped, remapped, unresolved, links_skipped, warnings}`. `dry_run=true` — the same report without writing.

**CLI:**
- `zam export [--space S] [--path P]… [--kind K]… [--no-history] -o <file.zip>`;
- `zam import <file.zip|directory> [--space S] [--own] [--on-conflict skip|revision] [--axioms demote|keep] [--dry-run]`.

The `.md` catalog `zam` is packed into zip by itself and sent as a stream (`zip` — new dependency `zam-cli`, the crate is already in the workspace). A catalog without `manifest.json` is a "`.md` folder": all files are notes, the archive belongs to someone else.

**WebUI:** the "Export (.zip)" item in the workspace menu — a link to `GET …/export`. Import in WebUI
— M7.

### 12b.6. Migration instructions and verification on the test stand

- `deploy/README-install.md`, the "Moving to another machine" section:
  1. `zam-server backup` on the old machine;
  2. the master key separately;
  3. transferring the copy of the catalog;
  4. installing the set on the new machine (a different OS — its own archive);
  5. its own config;
  6. **model** — `zam-server models fetch` (the same model as on the old machine, otherwise the vectors
     will be recomputed: on 2 CPU cores this takes hours on a large database);
  7. **Qdrant** — `zam-server qdrant fetch` (managed) or the address of an external one;
  8. **the key — before `restore`**: put the file in place `[vault] master_key_file` (or `ZAM_MASTER_KEY` in
     the team environment). A key file in the `restore` data catalog does not cause problems: "not empty" means
     `system.db`, `users/`, `blobs/` (§12b.3);
  9. `zam-server restore` — installs `.zam-reindex` and **verifies the key** against the restored
     `user_keys`: if the line "Vault: key does not match…" is absent — the key is confirmed; if the line is present — the key
     is wrong or not found (the instruction says what to check; data has been restored, no need to repeat
     `restore`);
  10. `zam-server serve` — rebuilds Qdrant from the vector cache;
  11. for clients — a new address, tokens remain the same;
  12. verification (`zam status`, search, `zam vault get`).

  The order "key before `restore`" is the coordinator's decision on the review of task 18c (2026-11-10): under the previous order (key after `restore`) the warning was always printed and meant nothing. A separate **migration without a key** is described (step 8 is skipped): the warning is expected, Vault is locked (`503 /problems/vault-locked`), everything else works; the key is placed later, the server is restarted. The server is not started before `restore`: the first run on an empty directory would create its own databases and its own `master.key`.

  Separately — the path through `export/import` when a single space is migrated. When moving to a new server, the owner's own archive is imported with `--own`: the owner has a different `user_id` there, and without the flag the archive would be treated as foreign (new ids, axioms downgraded).
- **Windows → Linux migration test** (task 18c):
  - Windows 11, cpu server (the same int8 model as on the test bench): a body with notes, attachments
    (PDF, DOCX), Vault (secret), ideas, a report with an image, a code map;
  - `zam-server backup` with the server running, under write load;
  - transfer to the Linux test bench (Debian 13, 2 cores / 2 GB) together with `master.key`;
  - `restore`;
  - checks:
    - search — the same top-5 on 10 queries;
    - attachments open (`/blobs`, previews);
    - `zam vault get` returns the secret;
    - ideas and report are in place, the code map is served;
    - `integrity_check` ok;
    - `restore_has_no_machine_bindings`;
    - without a key — Vault is unavailable with a clear error, everything else works.
  - Numbers (size, copy time, recovery time, Qdrant rebuild time) — in the journal and specification §18.
  - Item §17 point 24 is confirmed by the **test bench journal** (`.tmp/m6/task18c/` log and an entry in the
    stage journal), not by an automated test.

## 13. Compatibility, versions, migrations

- **REST/JSON** — fields are added: `seen` at `/read`, `warnings` of focus, `holdout`, `new_epoch`. `POST /cache` without `summary` in the response — `echo: true` for the previous form (CHANGELOG, "Response changes").
- **Markdown v2** (trailer and date) — the agent reads the text, no client-side parsing required. xtask `refs_in_text` is verified on new lines.
- **Snapshot REST** — new `PUT|GET /sessions/{id}/snapshot` (§8a). An old server responds with 404 or
  405. Client M6 silently keeps the snapshot in the local queue and sends it up to 3 times per session so as not to hit the old server on every `Stop`.
- **Clients** (compatibility baseline — `0.0.10-m5.7`):
  - `zam` v0.0.10-m5.7 with server M6 — without MCP binding (implicit path, no markers) and without a snapshot;
    hooks work.
  - **`.mcp.json` of earlier versions** (`"type": "http"`, `Bearer ${ZAM_TOKEN}`) with server M6 —
    works, but without a session: implicit path, no "already issued" markers, accounting is done in
    `unattributed`. New fragment — stdio `zam mcp`; recreate via `zam init` or the
    "Agent connection" page (CHANGELOG, task 3 review, I4);
  - `zam` M6 with server v0.0.10-m5.7: `zam mcp` sends `X-Zam-Session` (binding) — the old server
    accepts the header as an ordinary session: `/recall` accounting and `session_seen` markers on it, without
    `mcp` event and without the "(issued)" marker (task 3 review, M8; in the matrix — task 13c); `zam` v0.0.9 — the same, plus the M5.7 limitation: it does not read `w:` references;
  - `zam` M6 with server v0.0.10-m5.7: the `POST /sessions` body on the old server is
    `deny_unknown_fields` (`crates/zam-server/src/api/sessions.rs`), so `new_epoch` and
    `holdout` return 400. The new hook sends them as a separate request and on 400 silently continues without them.
    The main session registration does not change the form. Verified by a compatibility test;
  - **new `SessionEnd` and `PostCompact` hook events** (review 4, I8). Settings fragments
    of hooks are generated by the **server** (`crates/zam-server/src/agent_setup/mod.rs`: `claude_settings`,
    `codex_hooks`), `zam init` only merges them. Server M6 adds `SessionEnd` → `zam hook checkpoint` for Claude Code and Codex and `PostCompact` → `zam hook checkpoint` for Claude Code
    (for Codex, `PostCompact` has no digest, so there is no point in installing it). Matrix:

    | Pair | What happens |
    |---|---|
    | `zam` M6 + server v0.0.10-m5.7 | Fragment from the old server: `SessionEnd`/`PostCompact` are not installed. Snapshot — only on `Stop`/`PreCompact`/`SessionStart compact`. `PUT` returns 404/405, the snapshot stays in the queue (up to 3 attempts), `ended_at` is not installed |
    | Server M6 + `zam` v0.0.10-m5.7 | Fragment with new events that the old `zam hook checkpoint` does not know about: `Kind::accepts` (`crates/zam-cli/src/cmd/hook/mod.rs`, `handle`) returns empty output. Nothing is sent, no reminder, exit code 0, no delay |
    | Both M6 | Full behavior §8a |

    Compatibility test: old `zam` binary on `SessionEnd` and `PostCompact` — empty stdout, exit code
    0, not a single request to the server (the mock server counts requests).
- **Instruction block v7** (`AGENT_BLOCK_VERSION = 7`). Decision 8 — "new block — yes"; the number is shifted because v6 took M5.7 (specification M5.7 §12). Based on the v6 block from M5.7, which already contains the ideas line.
  - **Budget.** v6 in the worst case of the test — **496 ru / 491 en** out of 500, a margin of 4 tokens. Worst
    case: GUID `d6c5a5d9-…-d8fd4c9fb6f6`, address 78 characters, name 128 → 40, Rules open.
  - **Line measurement** (bge-m3, separate lines without service tokens; script
    `.tmp/m6/tok_v7.py`, 2026-11-04):

    | Edit | ru | en |
    |---|---|---|
    | search line + ``(длинное и дорогая модель — `focus`)`` | +13 | +13 |
    | trap line + "rejected approach → `insight` decision …" | +21 | +16 |
    | `axiom` line without "; `certainty` replace with `reason`" | −13 | −13 |
    | code line without "function — `путь#Тип::метод`" | −14 | −13 |
    | reports line without ", comparisons" | −4 | −3 |

  - **Main variant v7** (review 4: the fallback step from rev. 4 became the main one) **[editor's
    decision]**:
    - the search line with `focus` is added. ru: ``- Перед задачей — `memory_search` → `[cache]` или `memory_read` пачкой (длинное и дорогая модель — `focus`) → сводку в `memory_cache_put`.``; en: ``(long text and an expensive model — `focus`)``;
    - "; `certainty` replace with `reason`" and "function —
      `путь#Тип::метод`" are carried over into the protocol. The protocol already has them: "Reliability … Changes with `reason`"
      (section "Decisions and contradictions") and "Reference to symbol — `путь#Тип::метод`" (section "Code map").
      Both phrases are added to the `MOVED_TO_GUIDE` of the `agent_setup` test;
    - **The rejected-approaches rule is not included in the block.** It lives in the protocol and in the field description
      schemas `memory_log` (below). The baton-1 owner's response requires a rule in the protocol.
    - The report line does not change.

    Estimate: 496 + 13 − 13 − 14 ≈ **482 ru**, 491 + 13 − 13 − 13 ≈ **478 en**. Exact numbers for the whole
    block — measured in task 13.
  - **Not selected:** the rule inside the block itself yields ≈ 503 ru (≈ 499 with a shortened report line, at
    the limit). This is not needed by every session and leaves no margin.
  - **Rule for rejected approaches** (baton-1 solution). In the `guide.{ru,en}.md` protocol, section
    "Write", item `insight`: "After rejecting an approach following verification — write `insight` with `kind: decision`: in `decision.options` — the rejected one, in `chosen` — the selected one, in `rationale` —
    'rejected, because…'. Or `failure` with the result. Context compression loses these details
    first." MCP descriptions are already at the limit (`memory_log` 293/300), so the explanation goes into
    the `data.kind` field of the `description` schema.
  - ≤ 500 bge-m3 tokens (ru and en test, worst case). Actual numbers — in the stage journal and the specification.
    §14.2.
  - **Composition principle** (M5.6 item 9 and M5.5 item 3 owner response): the block contains only what is needed in
    every session. Clarifications, exceptions, and rare scenarios — in the `guide.{ru,en}.md` protocol and
    MCP descriptions.
  - **`INSTRUCTIONS` in `initialize`** (`crates/zam-server/src/mcp/mod.rs`) is updated with the same
    idea.
  - `memory_read` and `memory_search` descriptions — `focus`, tail legend, "already issued".
  - `guide.{ru,en}.md`:
    - "Focused reading" section (when and how).
    - Rule for rejected approaches.
    - "Session snapshot" section: what is extracted, toggle, `zam session snapshot`, "do not dictate
      secrets in chat".
    - In item 1 "Cards", line 17 `guide.ru.md` (and en) still describes the age as "N days ago" —
      fixed in task 5 under the v2 format.
  - Reminder v6 → v7 — one, same as before.
- **Migrate the user database `0025`** (I6; `0024` is occupied by `0024_ideas.sql` M5.7, where `entries` is rebuilt):
  - `session_seen` is **rebuilt** on top of 0024: a new table with `epoch INTEGER NOT NULL DEFAULT 0` in the primary key `(session_id, owner_id, target_kind, target_id, part, epoch)`; a copy of the rows
    from `epoch = 0`; drop the old one; rename; indexes. The primary key from
    `0013_sessions_usage.sql` and the corrections from subsequent migrations (`blob`) is preserved;
  - `sessions.seen_epoch INTEGER NOT NULL DEFAULT 0`, `sessions.holdout INTEGER NOT NULL DEFAULT 0`;
  - table `tokens_unattributed(day, event, calls, tokens, PRIMARY KEY (day, event))`, entry —
    `UPSERT` with additions;
  - table `session_snapshots` (§8a), primary key `session_id`. It is included in the explicit list
    `gc_sessions`, and the expiry `snapshot.keep_days` is observed by the maintenance worker;
  - column `code_refs.recv_count INTEGER NOT NULL DEFAULT 0` (§12a);
  - columns `nodes.imported_from TEXT`, `entries.imported_from TEXT` — import origin
    (§12b.5, task 18b2);
  - **Fixture — database at 0024** (M5.7 journal, "Hand off to M6", item 3). It is produced from the fixture
    0023 for M5.7 acceptance (`acceptance_migration_from_m56_db`) by running the migration. Added to it are
    an idea, a question-proposal, a task from "start", and `session_seen` idea marks. Population is done
    in the same test function, the database is built outside `users/` and put in place by a hard reference already
    closed: the document pipeline opens every user's databases every 2 s and would migrate it
    mid-population;
  - checks: rows preserved (`session_seen` — in epoch 0), `sqlite_master` objects, five
    report triggers via direct SQL, `foreign_key_check` empty, `integrity_check` ok, the idea is still "shown" in its session after
    migration. Rollback — `bak-v24`.
- **System database** — no migrations (user keys are `user_settings` rows).
- **Configuration** — new keys with pre-M6 default behavior up to the grids. Exception — the session snapshot: it is new and, by the owner's decision, enabled by default. `deploy/config.example.toml`, specification §17/§23.
- **Memory transfer** (§12b):
  - new commands `zam-server backup|restore`, `zam export|import`;
  - routes `GET /spaces/{space}/export`, `POST /spaces/{space}/import`;
  - field `backup` in `GET /index/status`.

  Older clients do not call the new routes. `zam` M6 with an old server on `export`/`import` gets a 404 and prints "server does not support export: version 0.0.11-m6 required". A copy taken by M6 is restored only by a program of the same or a newer version (`SchemaTooNew`, §12b.3). In specification v1.24, export/import and backup/restore move from M7 to M6 (§12, §13.2–§13.3, §16.2,
  §19).
- **Version** — `0.0.11-m6` (decision 23, changed by the owner's reply to "Ideas"-5).

## 14. Configuration (summary)

| Key | Range | Before grids (= before M6) | Section |
|---|---|---|---|
| `search.budget_tokens` | 1..=200000 | 800 | §4.2 |
| `search.brief_min_rel` | 0..=1 | 0 | §4.2 |
| `search.kind_boost_mode` | `always`, `unless_contradicted`, `reliable_only` | `always` | §10 |
| `search.boost_gotcha` / `boost_failure` | > 0 | 1,05 | §10 |
| `search.boost_area` | > 0 | 1.0 (was 1.10, task 11) | §11 |
| `search.w_attach` | 0..=10 | 1,0 | §11 |
| `read.focus_leaves` | 1..=10 | 3 (grid {2, 3, 4} in the reference policy) | §6 |
| `read.focus_min_tokens` | 0..=20000 | 600 | §6 |
| `read.focus_timeout_ms` | 1..=10000 | 80 | §6 |
| `read.focus_timeout_max_ms` | 1..=10000, ≥ `focus_timeout_ms` | 300 | §6 (call timeout ceiling, review 7b) |
| `recall.digest_tokens` | 1..=20000 | 1500 (without Rules) | §8 |
| `recall.recovery_tokens` | 1..=20000 | 2000 | §8 |
| `recall.brief_tokens` | 1..=20000 | 800 | §8 |
| `recall.digest_entries` | 1..=20 | 5 | §8 |
| `recall.digest_code_map_tokens` | 0..=1000 | 0 | §8 |
| `recall.snippet_tokens` | 0..=200 | 60 | §4.3 |
| `recall.prompt_min_score_fts` | 0..=1 | 0.6 (result: not set = `prompt_min_score`) | §9 |
| `recall.post_tool_coverage` | `{divisor 1..=10, cap 2..=32, word_match plain \| stems}` | `{3, 4, plain}` (per grid — `{2, 6, plain}`) | §9 (task 9) |
| `code.brief_tokens` | 0..=1000 | 150 | §8 |
| client `hooks.checkpoint_impact` | bool | `false` | §12 |
| client `hooks.holdout` | 0..=0,5 | 0 | §12 |
| client `[code] exclude_defaults` | bool | `true` (`**/tests/fixtures/**`) | §12a |
| `recall.snapshot_tokens` | 0..=2000 | 400 (new, 0 — do not show) | §8a |
| `recall.snapshot_stale_min` | 0..=1440 | 30 | §8a |
| `recall.snapshot_digest_days` | 1..=30 | 2 (UTC days, same as the §8 windows) | §8a |
| `snapshot.max_bytes` | 1024..=65536 | 16384 | §8a |
| `snapshot.keep_days` | 1..=90 | 14 | §8a |
| client `hooks.session_snapshot` | bool | `true` (baton-1 decision) | §8a |
| client `hooks.snapshot_tail_kb` | 64..=16384 | 2048 | §8a |
| client `hooks.snapshot_ms` | 5..=50 | 25 (all input/output, separate thread) | §8a |

Final defaults follow the grids and the §3.5 rules. They are recorded in the specification with explicit numbers. Session snapshot keys are not part of the grids. `recall.snapshot_tokens` is checked against TS-2 for reference. The completeness of mandatory lines with it must remain 1.0.

**Memory transfer** (§12b), server:

| Key | Range | Default | Section |
|---|---|---|---|
| `backup.dir` | path | `<data_dir>/backups` | §12b.2 |
| `backup.schedule` | `off`, `daily` | `off` | §12b.4 |
| `backup.at` | `HH:MM` UTC | `03:30` | §12b.4 |
| `backup.keep` | 1..=365 | 7 | §12b.4 |
| `backup.warn_days` | 1..=365 | 7 | §12b.4 |
| `export.max_secs` | 1..=604800 | 14400 (4 h) | §12b.5 |
| `import.max_bytes` | 1 MiB..=64 GiB | 2 GiB | §12b.5 |
| `import.max_files` | 1..=1000000 | 100000 | §12b.5 |
| `import.max_text_bytes` | 1 MiB..=64 GiB | 256 MiB | §12b.5 |
| `import.min_free_bytes` | 0..=1 TiB | 2 GiB | §12b.5 |
| `backup.flag_max_hours` | 1..=168 | 6 | §12b.2 |

M5.7 added the server keys `[ideas]` and the user key `ideas.proactive` (specification v1.23). M6 does not change them. TS-2 uses `ideas.proactive` (§3.3).

## 15. Owner decisions (2026-11-04)

1. **TS-1 baseline** — B4: re-shoot on `v0.0.5-m4` using the MCP methodology, 30 % is calculated from it.
2. **TS-2** is mandatory, the requirement is meaningfully cheaper (upper bound `R` < 1.00), 30 % is for reference. **TS-2 baseline — B5.6** is mandatory, B4 is for reference at the intersection of events (clarified after review C2). **Revised by the owner on 2026-11-08** (`.tmp/m6/owner-answers.md`, item 12): "Treat it as acceptable that when rules and ideas are passed, cost grew by 15 %" — condition §17 item 2: `R` full against B5.6 (standard, holdout) — point estimate ≤ 1.15, `R` without Rules against B5.7 (standard) — point estimate ≤ 1.00, intervals — in the report.
3. **Completeness tolerance** δ = 0.02 (from the second review of task 4 — and for both `hint_recall` TS-2 variants, §17 item 2: the threshold was tightened by the controller from −0.05 to −0.02 before holdout was opened). The "quality over tokens" principle: first the completeness constraint, then savings. If 30 % cannot be reached without loss of quality — do not cut, record the shortfall.
4. **Short links — no:** full ids everywhere. The v2 format compresses only the tail of the string.
5. **Date in the card** — `yyyy-MM-dd HH:mm:ss`, the rest of the service string is compressed. 5a. **Time zone** — store and serve to the agent strictly in UTC everywhere, without a suffix. Only the browser (WebUI) converts to local time.
6. **Focused reading** — only on the agent's explicit request, by default L2 in full. Explain in the instruction block when it is worth using focus: expensive models, long entries. TS-1 savings from focus are not counted in the criterion.
7. **Re-reading** — always in full, with a note that "it was already served in this session". The `session_seen` epochs and the MCP binding to the session are still needed.
8. **Block v6** — yes. *(Revision 4: the number is **v7**, v6 was taken by M5.7; specification M5.7 §12, M5.7 journal, "Hand over to M6", item 1.)*
9. **Budgets** — as grids by the rule recorded before the run: first completeness, on a tie — the larger budget. Results — into the journal and the specification. After the project is finalized — a trial run on a real large task and calibration (release plan, after M7).
10. **Rules in the digest** — always, L1 (≤ 200 tokens), a reserve beyond `digest_tokens`, they are not displaced.
    When there are many rules — show a warning in the WebUI.
11. **View boost** — a grid of `always` / `unless_contradicted` / `reliable_only` modes and a multiplier,
    the rule is set before the run. Without improvement — `always × 1,05`.
12. **`boost_area`** — a grid of 1.0–1.3 over a set of ≥ 30 (`same`/`other`/`none`). The condition is `other` and
    `none` is no worse than without the boost. On a tie — 1.10.
13. **`post_tool` threshold and FTS-only threshold** — select by `hints.toml` ≥ 120 (≥ 48 `post_tool` with different
    error lengths). First don't lose `hint_recall`, then reduce noise. Without improvement — leave as is.
14. **`w_attach`** — new key `search.w_attach`, 1.0 ≡ v0.0.9 byte-for-byte. Select by
    `eval/docs-queries.toml`, condition — quality on documents does not drop. On a tie — 1.0.
15. **`checkpoint_impact`** — implement disabled, separate timeout within the 100 ms hook budget,
    in parallel with `GET /sessions`. Enable via A/B.
16. **Code map in the digest** — pointer line only, key for the mini-map size, default 0.
    Decide via A/B.
17. **Agentic A/B** — `cargo xtask ab` stand in M6. Owner run of ≥ 10 tasks × 2 arms × 2
    repeats, combine with a real large task after finalization. Does not block M6 acceptance.
18. **Date normalization in FTS** — M7.
19. **OCR** — not in M6, separately after M7. **Be sure to ask the owner about the engine** — he will provide
    options.
20. **Rules candidates** — M7.
21. **`hooks.holdout`** — implement, default 0. Session tag, inheritance by subagent and after
    compact, field in the API.
22. **Criterion tokenizer** — bge-m3 (offline, like M4). `count_tokens` Claude — optionally,
    for reference with the owner's key.
23. **Version** — ~~`0.0.10-m6`~~ → **`0.0.11-m6`**: changed by the owner's response to "Ideas"-5, 0.0.10
    took M5.7. There as well: "The `### Идеи` section in the digest is included in the TS-2 measurements" (§3.1, §3.3).
24. **Dates in the JSON API** — RFC 3339 UTC (`…T…Z`) as the machine contract. The owner's format — throughout
    the text for the agent, storage — UTC (§4.4).

**Owner responses on the results of M5.6 (2026-11-04)**, relating to M6:
- **Items 1–8** — controller decisions per §15 of the M5.6 specification are confirmed.
- **Item 9** — the transfer of three phrases from the v5 block into the protocol is confirmed. The same principle applies in v6 (revision 4 — v7): the block contains what is needed in every session (§13).
- **Item 10** — refine map ranking in M6 (exclude `tests/fixtures` by default, recipient invocation gets lower weight, "as type" reference gets higher weight) and rerun code-bench. If < 6/10, record the result (§12a).
- **Item 11** — `post-tool` sends hashes of all characters in the file (≤ 5000): confirmed, no changes.
- **Item 12** — the edge weight threshold for "Overview" remains 0 (up to 120 edges). The owner will check on their own projects and set the threshold by measurement if overloaded. No changes in M6.
- **Item 13** — `LICENSES/` (cargo-about summary for `zam`) in the `zam-*.zip` client archive (§16, 13).
- **Item 14** — offline packaging: LICENSE texts for tree-sitter-typescript and tree-sitter-java go into `deploy/licenses/`, in `about.toml` `clarify.git` is replaced with `clarify.files` with the same SHA-256.
  (§16, 13).
- **Item 15** — `user-login` e2e flake: retry in the spec after `Retry-After`, do not change the entry limit.
  (§16, 15).

**Owner responses on M5.5 (2026-11-04)** relating to M6 (M5.5 journal, "Owner responses": "Items 1, 5, 6 are implemented in M6 (debt task)") — task 15:
- **Item 1** — reference schemas in reports: allow `http`, `https`, `mailto`, `vscode:`, `file:` (`ftp` — no). Browsers block navigation from an http(s) page to `file:`, so such links are displayed with a "copy path" button.
- **Item 5** — server-side report thumbnail previews using the same mechanism as M5 attachments.
- **Item 6** — hint "In the print dialog, select 'Save as PDF'", button renamed to "PDF / print".
- Items 2–4 confirm what was done in M5.5 (404 for token, shortened block line, `filename` + `filename*`). Item 3 — "v6 on the same principle", in M6 this applies to v7 (§13).

**Owner responses on "Ideas" (2026-11-04)** relating to M6: "Ideas"-5 — `0.0.11-m6` version, `### Идеи` section is included in TS-2 measurements. Responses 3 (one display per session) and 8 (linking a general idea only to the session task) are retained in M6 (§7.2, task 16).

**Owner decision baton-1 (2026-11-04): A.** "Session snapshot" from the agent journal is done in M6: `transcript_path` (compression digest, recent requests, changed files, commands), without LLM, enabled by default, with secret masking and size limit. Plus the protocol rule "record rejected approaches and why" (§8a, §13, task 17).

**Open for the owner** (non-blocking):
- `CLAUDE_CODE_SESSION_ID`: whether Bash subprocesses (change journal 2.1.132) have it and whether the MCP subprocess does not — verify on a live agent (§7.1, checklist, `zam mcp` does not read it).
- Whether Codex passes `transcript_path` to hooks and whether Claude Code has `SessionEnd` on window close — verify on a live agent (§8a, checklist).
- Revision 4 questions (below): 1 — where to store the snapshot text, 2 — agent journal samples for fixtures (§8a, task 17, step 0).

**Explicitly deferred from M5.6** (M5.6 journal, "Deferred (final branch review)"), not related to M6:
- M2 — `code_map_rows` under `#[cfg(test)]`, at the next map store edit.
- M4 — exact `code.max_files` check in the `code_put_files` transaction.
- Short keys immediately after the letter (AKIA/ASIA, "previous byte not from `[A-Z0-9]`") — M7, separate false-positive analysis.

**Owner decision 2026-11-05, "memory transfer" — B.** Memory transfer between machines is "very important" and is done in M6 in full:
- A verified migration guide.
- `zam-server backup`/`restore` — without stopping the server, inventory, totals, `restore` on a clean machine with
  `reindex`;
- `export`/`import` — zip `.md` + `_attachments`, selectively by sections.
- A Windows → Linux migration test on a staging environment.

This is carried over from M7. The automatic backup schedule is per the author's decision (§12b.4).

**Owner's response 2026-11-05, axioms on import — A.** Axioms from a foreign archive are downgraded to `theorem` by default, with a note in the history. Keeping them is available via an explicit `axioms=keep` flag: this is a direct user instruction. Your own archive is transferred as is. **This changes the specification decision in §6.3** ("service operations transfer statuses as is", "downgrade option… possibly M7") — carried into specification v1.24 (task 13c).

**Owner's response for M11 (2026-11-10):** "last known state" in the digest is shown only for an interrupted session and (in `recovery`) after context compression. After a normally completed session and after `/clear` — no: saving up to 400 tokens at startup (M6 target — growth ≤ 15 % over v0.0.9). The snapshot of a completed session is still stored and visible in WebUI (§8a "Display", revision 4.8).

**Owner's responses to revision 4 questions (2026-11-05):**
1. Session snapshot storage — **A**: on the owner's server (after masking, ≤ 16 KiB, 14 days).
2. Agent journal samples — **A**: permission granted to read one recent journal each from Claude Code (this project) and Codex. Short anonymized excerpts are extracted into `crates/zam-cli/tests/fixtures/transcripts/`, the journals themselves are not copied.

The question text below is preserved as history.

**Revision 4 questions** (history, answers above):

1. **Where to store the session snapshot text.** What it is and why: a snapshot is a short extract from the agent journal (recent requests, files, commands, summary). It needs to be stored somewhere so that the next session, including on another machine or with another agent, can see "where things left off." The M4.5 local session journal intentionally does not store request text, only counters.
   - **A (recommended)** — on the server, in the user's sessions table, after masking and with a
     limit of 16 KiB. Locally — only counters and a queue in case the server is unavailable.
     Pros: the server builds the digest and `recovery`, the snapshot is visible in WebUI and from another machine. Cons:
     request text (masked) is sent to the owner's server.
   - **B** — local only (`.zeroaimemory/cache/`, 7 days), the hook appends the snapshot to the
     digest itself. Pro: request text does not leave the machine. Cons: not available in WebUI or on another machine,
     and the hook will need a separate query to determine the "task has not been updated for a long time" condition.
2. **Can one of your agent journals be read for samples.** What it is and why: the snapshot parses Claude Code journal files (`~/.claude/projects/…`) and Codex (`~/.codex/sessions/…`). Their format is not officially documented anywhere and changes from version to version. Without a real sample, the parser is written by guesswork, and snapshot acceptance (§17 item 19) does not count. These files are located outside the project directory, and I do not access them without your permission.
   - **A (recommended)** — allow reading one recent journal each from Claude Code and Codex. I will
     extract short excerpts, anonymize them (replace text, paths, names, keys) and place them in
     `crates/zam-cli/tests/fixtures/transcripts/`, without copying the journals themselves.
   - **B** — you place the anonymized excerpts into `crates/zam-cli/tests/fixtures/transcripts/` yourself
     (`<агент>-<версия>-<случай>.jsonl` name).
   - **C** — withhold the samples. Build the snapshot from documentation and label it “not verified against a live
     journal", and the snapshot criterion remains open pending samples.

## 16. Tasks (major grouping; order — dependencies)

Tasks 14 and 15 were added in revision 3, tasks 16 and 17 — in revision 4. All of them are performed before task 13, which remains the last one. The **"measurement"** label on an item means that the solution is decided based on the numbers recorded in the stage journal.

**1a. Measurement framework and statistics (on the current 20 scenarios).**
- MCP client xtask (`tools/call`) with an explicit session;
- policy §3.4 (`budget_tokens` 4000, triggers `…ещё N токенов`, `(budget)`, `[пропущено: …]`);
- loader with capability detection, `--zam-bin`;
- micro-completeness, clean losses, `R`, non-inferiority, dev/holdout split;
- responses entirely in JSON;
- pilot run B4, B5.6 and B5.7;
- control "v0.0.9 ≡ v0.0.10-m5.7" on sets without ideas: byte-level comparison of responses `queries.toml`, `docs-queries.toml` and TS-1 (header).

*No dependencies.*

**1c. Corpus replenishment before freeze** (plan review, C1): `backend`/`frontend`/`infra` areas (§11), hard neighbors and `contradicts` pairs (§10), separate TS-2 corpus `eval/sessions-corpus/` (§3.1). *After 1a; before 1b.*

**1b. TS-1 set and nuggets.**
- ≥ 45 scenarios (§3.1), nuggets with checks §3.2 (≥ 40 % with low overlap);
- independent annotation ≥ 20 % with agreement;
- split;
- **freeze `nuggets_fingerprint` and `corpus_fingerprint`** as a separate commit.

*After 1c; before 5 and 7.*

**2. `0025` schema.** Rebuild `session_seen` with `epoch` on top of 0024, `sessions.seen_epoch`/`holdout`, `tokens_unattributed`, `session_snapshots`, `zam-store` functions. Migration test — on a 0024 database fixture with ideas, a question-sentence, and a task derived from an idea (§13), `bak-v24`. *No dependencies; before 3, 7, 12, 17.*

**3. Bind MCP to a session (C1).**
- session sources `zam mcp` and file `agent-<pid>.json` from `session-start`;
- "explicit session only" rule for accounting and labels, `unattributed` counter;
- `(seen)` behavior in MCP;
- "subagent via MCP" test.

*After 2.*

**4. TS-2 session set.**
- `eval/sessions.toml` (two profiles, ≥ 12 sessions) and `eval --sessions`: `zam hook` via stdin, `zam mcp` with and without binding;
- ideas in the corpus of both profiles, queries with a matching idea, loading ideas only where the server knows them (capability discovery);
- `transcript_path` fixtures for a session snapshot, sessions with a "break" (§3.1);
- completeness of mandatory lines (with ideas), repeat-delivery rate, determinism check;
- three comparisons from §3.3 and the "ideas" and "session snapshot" lines in the report;
- pilot on B5.6, B5.7, and B4 (event intersection).

*After 1a and 3.*

**5. Cards v2 and honest budget.**
- `pack_items` across the entire line, `search.budget_tokens`, `brief_min_rel`, v2 tail, `/recall` lines,
  `recall.snippet_tokens`;
- `POST /cache` without `summary`;
- `guide.{ru,en}.md`, item 1 "Cards" (line 17): remove the age "N days ago", describe the tail
  v2;
- of the grid §3.5 items 1–2 on dev TS-1.

*After 1b.*

**6. UTC date in all text output to the agent.**
- inventory (grep, §4.4) and a single formatting function;
- audit of UTC storage;
- trap test on `\d{4}-\d{2}-\d{2}T` in Markdown;
- WebUI — local time in the browser (verify that the JSON has not changed).

*In parallel with 5; shared card rendering — order 5 → 6 or a single edit branch.*

**7. Epochs, "already delivered", explicit focus.**
- eras (including `PreCompact` in `checkpoint`), marking in `/read`;
- idea display without an era (§7.2): `seen_entry_ids`, `any_idea`, `proactive_ideas`, test
  `ideas_seen_across_epochs`;
- `focus` in REST, MCP, and CLI (table of contents, gaps, attachments, deadline, and lexical rollback);
- "explicit focus" reference policy in the report.

*After 2, 3, 1b.*

**8. Digest, recovery, `brief`, accounting.**
- Rules reserve and `rules_heavy` warning, index sections, determinism (no `usage` from displays, 24-hour UTC window);
- `### Идеи` section outside eviction, no ideas in `recovery`/`brief`/focus (§8);
- `recall.*` keys, mini-map 0, grids §3.5 items 3–5 on dev TC-2;
- `search`/`read`/`mcp` events in `session_tokens`, `zam sessions tokens`, WebUI session page.

*After 4 and 5.*

**9. Hint thresholds.** `hints.toml` ≥ 120 with length buckets. Test a grid of divisor × `COVERAGE_CAP` × word matching rule `post_tool` (§9, current behavior or stems with stop words and normalization of “ё” to “е”, **measure** as suggested in the M5.7 journal, “Hand off to M6”, item 10). Move matching to `zam-search` with an equivalence test for idea hints, `prompt_min_score_fts`. *After 1a. Run the grid after 5. Recheck after 7.*

**10. View boost.** Set outside the ceiling, `kind_boost_mode` (candidates up to `top_k`), grid §10. *No dependencies on output.*

**11. Domains, `boost_area`, `w_attach`.** Domains in the corpus, `X-Zam-Area` in the loader, set, grids. *After 10 (shared insight corpus — edit order).*

**12. A/B stand.** `cargo xtask ab`, `eval/ab/{tasks,runs}.toml`, `hooks.checkpoint_impact`, `hooks.holdout`, instructions in `eval/README.md`. *In parallel; accounting and `holdout` — after 2 and 8.*

**18a. `zam-server backup`/`restore`** (§12b.2–§12b.4): `VACUUM INTO`, blobs by list from a copy with increment, inventory, `restore` checks, `--replace`, `web_sessions` cleanup, `reindex`, auto-copies, and `backup` in `index/status`. *After 2.*

**18b1. Export** (§12b.5): archive format (attachments by body path, names for Windows), permissions, audit, `zam export`, WebUI "Export (.zip)" item. *After 18a.*

**18b2. Import** (§12b.5): body acceptance via `.incoming`, archive validation, batch application, own or foreign archive (new ids and link rewriting), `imported_from`, conflicts, axioms → `theorem`, `zam import <directory>`. *After 18b1.*

**18c. Migration instructions and verification** (§12b.6): `deploy/README-install.md` section, `restore_has_no_machine_bindings` test, Windows → Linux migration on the stand. *After 18a and 18b2; before 13.*

**19. Native client (zero-agent proposals, owner's solution 2026-11-06, answer "A";
`docs/research/2026-11-06-zero-agent-memory-requests{,-answer}.md`):**
- **CR-8** — MCP accounting goes to the session specified by the `X-Zam-Session` header **or** `session_id` argument (currently `mcp/mod.rs` reads only the header); `session_id` in `memory_search` schemas, `memory_read`; when both are present — the header, mismatch — 400;
- **CR-7** — `timeout_ms` in the `/recall` body (1..=`recall.max_timeout_ms`, default 2000; without the field — `recall.timeout_ms`); `source`, `agent_block_version`, `timeout_ms` in the schema
  `memory_recall`;
- **CR-20** — `Idempotency-Key` on `POST /nodes`, `PUT`/`PATCH /nodes/{id}` with journal entry semantics (repeat — 200 and the original response, different body — 422, key retention period — same as entries); `idempotency_key` in `memory_write`;
- **CR-9 (part)** — `/health.features` official: flag per function (`focus`, `snapshot`, `epochs`, `idempotent_nodes`, `recall_timeout`, `backup`, `export`…), list and `/api/v1` compatibility rule (adding fields — no version change; removal or meaning change — only `/api/v2`) — in `docs/` and README; OpenAPI — M7;
- **Application minor items** — the `brief` subagent without `session_id` does not suppress parent hints (`subagent_start.rs`), `w:` prefix in MCP link lists, full `memory_update_entry` description (`propose`, `decide` without `rev`). `focus` — 7b, a task captured in `open` in the digest — 8a, README and comments — 13c. *After 7b and 8a, before 13a.* The remaining CRs are M7 or a separate stage (response file).

**13. Instruction, confirmation, release.**
- v7 block (main variant of §13, worst-case measurement ru/en), `MOVED_TO_GUIDE`, v6 → v7 reminder, `INSTRUCTIONS`, MCP descriptions, `guide` (focus, rejected-approach rule, session snapshot).
- **Resleep B4, B5.6, B5.7 and M6 on the final fingerprint** and a joint confirmation run on holdout (fp16 CUDA and int8 CPU), all quality sets.
- `m6_acceptance.rs`, compatibility smoke test.
- **Packaging** (M5.6 responses, items 13–14):
  - `LICENSES/` with a cargo-about summary for `zam` in the `zam-*.zip` client archive.
  - LICENSE texts for tree-sitter-typescript and tree-sitter-java — into `deploy/licenses/`.
  - In `about.toml`, `[[…clarify.git]]` is replaced with `clarify.files` with the same SHA-256.
  - Verify packaging offline (without network).
- Specification v1.24 (§7.11 reports, §7.12, §7.13 ideas, §8.3, §9, §10, §10.7 session snapshot, §12–§14, §16.3, §17–§19, §23), CHANGELOG `[0.0.11-m6]` (compatibility with 0.0.10-m5.7), `deploy/README-install.md` (section "From 0.0.10-m5.7 to 0.0.11-m6": migration 0025 and `bak-v24`, v7 block, `SessionEnd` hook, session snapshot and toggle), `0.0.11-m6` version, stage journal with the actual result for the 30 % target and for the code map criterion.

*Last.*

**14. Code map ranking** (§12a).
- `**/tests/fixtures/**` excluded by default.
- `recv` flag on recipient-targeted calls in the extractor and protocol, with server version detection.
- `ref_kind_weight` table declared before measurement.
- `cargo xtask code-bench` repeat with ablation (reference only) and control of other targets.
- Anchor symbol address via `id` in WebUI and MCP `memory_code`.

*Independent of the others. The result is entered into the specification in task 13.*

**15. M5.5 and M5.6 debts.**
- **Link schemas in reports** (M5.5, response item 1). `http`, `https`, `mailto`, `vscode:`, `file:` are allowed. Others (`ftp`, `javascript:`, `data:` outside images, etc.) still return 422. The rule is common to the CLI (`zam report`, check before sending) and the server (body link check). These are external links: they are not fetched in multipart.
  - WebUI (`ReportView.svelte`, Markdown report rendering): `file:` and `vscode:` have a
    "copy path" button (`file:` → OS path, `vscode:` → path after `vscode://file/`). The browser does not
    navigate from an http(s) page to `file:`, so the `file:` link is not clickable. The `vscode:` link
    is clickable (the protocol handler prompts the user) and also receives the button. All external
    links — `rel="noopener noreferrer"`.
  - In print and PDF, such links display the address text.
  - Tests: server (422 for `ftp:`/`javascript:`, 201 for the five allowed), CLI, e2e (the button
    copies the path, `file:` without navigation).
- **Server-side report thumbnails** (M5.5, response to item 5) — using the same mechanism as M5 attachments: `GET /api/v1/previews/{sha256}?kind=thumb&px=<N>` (`api/previews.rs`, preview cache, `docs::pool::image_thumb` workflow). The report feed takes the thumbnail instead of the original image file, while SVG (not an image for preview) stays as is. Permissions match those for downloading a report blob: agent tokens cannot see reports, so previews return 404, same as a nonexistent sha (M5.5 invisibility). Verification: e2e feed test — PNG previews load, not originals. The `npm run size` limit is not exceeded.
- **"PDF / Print"** (M5.5, response to item 6). The "Download PDF" button is renamed to "PDF / Print" (en "PDF / Print"), with a hint next to it: "In the print dialog, select 'Save as PDF'" (`ReportView.svelte`, `lib/print.ts`). e2e `acceptance_pdf_from_cli_report` — uses the new label.
- **Secret scanner** (`crates/zam-secrets/src/lib.rs`, `FIXPOINT_MAX`): a hard limit no longer fails silently. The retry count is returned from `scan_secrets`. On hitting the limit — WARN in the server journal without finding text, and `warnings: ["secrets_scan_depth"]` on the entry. A test for an input that reaches the limit (generated and pinned by a fixture), and a test that normal inputs stay within ≤ 3 retries.
- **Flaky** `focus_inputs_load_survives_timeout_single_read`: the second request must reliably reach focus during the read delay. Synchronize with a barrier or a `test-hooks` feature stop point, not with timing. Verification — 20 consecutive `code_api` runs without failures.
- **e2e `web/e2e/user-login.spec.ts`**: on 429, wait `Retry-After` and retry once. The input rate limit (5 per minute per IP) is unchanged.

*Independent. Shared WebUI date rendering — after task 6.*

**16. M5.7 debts** (M5.7 journal, "Hand off to M6", items 8, 11. Final M5.7 branch review). Idea display tracking per epoch (item 5) goes into task 7, `term_coverage` at `post_tool` (item 10) — into task 9, the `### Идеи` section in benchmarks (items 6–7) — into tasks 4 and 8.
- **Cheap idea-hint search at low `top_k`** (item 11. **Benchmark**). Currently, lightweight idea search at `prompt` (`kinds: [idea]`, `top_k` 5) builds channel hits up to 50 and snippets. At 50 ideas, this is 8 ms median in debug versus 3 ms for the main search. On a Linux test bench (2 cores, 2 GB), the p95 increase at `prompt` with 50 ideas is 12.8–13.9 ms against a +15 ms threshold, with a margin of about 1–2 ms.
  - **Change** — applies only to lightweight idea search. The main search is untouched: snippets for
    candidates are not built (title and body for lexical confirmation are read from the database by
    id), and channel hits are limited to `max(4 × top_k, 20)`.
  - **Equivalence** (review 4, I7): the top-5 idea hints **match** v0.0.10-m5.7 on
    the `ideas_recall` set, in `m57_acceptance`, and on a pinned query set (≥ 40, with
    positive and negative cases). The test compares the M6 response against a reference captured on
    v0.0.10-m5.7.
  - **Fallback.** Reducing depth changes RRF (the score depends on ranks across channels). If
    the top-5 diverges, depth stays at 50 and only snippets are removed.
  - **Primary metric** — a deterministic micro-benchmark `inner_search` of lightweight idea search
    (test-bench on a fixture of 50 ideas, warm cache, 200 calls). Target — median ≤ 4 ms in debug
    (currently 8). Values are printed (`ZAM_TIMING m6`).
  - **Reference — p95 `prompt` on the Linux test bench**: release build, p95 median from 5 consecutive runs
    each run — 40 calls per solution mixed together, as in M5.7. The goal is an increase of ≤ +7.5 ms
    (half the threshold). The threshold of +15 ms from M5.7 remains the criterion. Record the numbers in the journal.
- **Stop list of common verbs — for ideas only** (final review of M5.7, **measurement**). Add a separate ru/en list to `idea_terms`. It is stored **in the form of `idea_stem` stems** — the first `max(4, длина − 3)` characters, as with the current idea comparison (plan review, C2): `сдел`, `добав`, `исправ`, `обнов`, `поправ`, `почин`, `модул`, `тест`, `функци`, `файл`, `make`, `add`, `fix`,
  `updat`, `chang`, `modul`, `test` (17).
  - A query word (after `idea_norm_word`) is considered a service word if it starts with a stem from the
    the list and exceeds the stem by at most three characters. For example, “добавьте” is a stop word. The rule excludes “changelog”
    and “модульный”.
  - The common `STOP_WORDS` does not change. It affects section boundaries.
  - Verification — the five queries from the final review table of M5.7 produce the same answers, plus ≥ 6 new
    negatives of the form "add a test for the authorization module" against the idea "Export reports to PDF" — without
    hints.
  - The condition is that no positive `ideas_recall` pair is lost.
- **`done_at` when restoring an idea** (final review of M5.7, Minor 1). `on_entry_restored_tx` (`crates/zam-store/src/ideas.rs`) assigns `accepted` → `done` restoration time to the idea (`now`). The correct value is the time the task transitions to `done` (its `done` revision). Test `restored_idea_reconciles_with_task_status` checks that `done_at` = the task's time.
- **Doc links to test functions.** Documentation in `crates/zam-server/src/api/recall.rs` references `idea_words_match`/`idea_stem_match` that exist only under `#[cfg(test)]` (`78f150e` review). Links must point to working functions or become plain text. `cargo doc --no-deps` with `-D rustdoc::broken_intra_doc_links` is clean.
- **`IdeasView` chunk headroom** (item 8): 7.76 KB out of 8 (`.size-limit.json`). Common parts — the date format (function converting UTC → local time from task 6) and the solution buttons "start / postpone / decline" — are moved into a shared module. The goal is **≤ 7.2 KB before** the possible addition of the "Suggested to revert" icon (question 11 of M5.7, option B). The 8 KB limit is not raised. If the owner chooses B, the icon is added here, into the freed space, and the measurement is repeated (≤ 8 KB).

*After items 7 and 9 (shared matching code). Measurements are taken on the Linux and Windows test benches.*

**17. Session snapshot** (§8a, baton-1 decision = A).
- **Step 0** — live fixtures: the owner's permission to read one of their own Claude Code and Codex journals (outside the project directory), or an anonymized fragment from the owner in `crates/zam-cli/tests/fixtures/transcripts/` (owner question 2). Then verify the §8a formats marked "check against a live journal" and fix the adapters. Before step 0, `-doc-` fixtures are used, and the §17 item 19 criterion is not closed.
- Claude and Codex journal adapters in `zam`: allowlist, reading from the end, pre-filter, a separate thread with a hard deadline. Shared type `Snapshot`. `zam session snapshot` (session source order, registration).
- `mask_text` masking in the client and re-verification on the server, limits and an unambiguous truncation order, summary tail.
- Hooks: `PostCompact` (Claude, summary from input), `PreCompact`, `Stop` (16 KiB / 60 s), `SessionStart source=compact` (`PUT` up to `/recall`), `SessionEnd` (Claude and Codex, `ended_at` via `PATCH /sessions/{id}`). `Kind::accepts` at `Checkpoint` (`crates/zam-cli/src/cmd/hook/mod.rs`) is extended to `PostCompact` and `SessionEnd`, with the `checkpoint` 100 ms budget applied to them (test: event is accepted, budget is met, output is empty), catch-up snapshot at `startup`. New events are in the `claude_settings`/`codex_hooks` server fragments. `snapst-*` state, `snapq-*` queue (`gc_cache`), `Ev::Snapshot` event in the session journal.
- `PUT|GET /sessions/{id}/snapshot` (explicit session, 404 for others), `session_snapshots` in `gc_sessions` and in the maintenance worker.
- "Last known state" section in `recovery` and in the digest (in the digest — only an interrupted session. Condition "task has not been updated for a long time", `recall.snapshot_tokens` budget, determinism), block on the session page.
  WebUI;
- `hooks.session_snapshot` and `recall.snapshot_tokens` toggles, `guide`.
- Journal fixtures and tests §8a; `hook_budgets` with a 50 MiB journal.

After 2 and 3 (explicit session); the demo — together with 8 or after it (shared digest render).

## 17. Acceptance criteria

1. **TS-1 vs B4** (holdout; fp16 CUDA — the criterion, int8 CPU — a mandatory control with the same completeness conclusions). Required:
   - Lower bound of Δ micro-completeness ≥ −0.02.
   - Pure `L ≤ 1` losses.
   - Upper bound of the 95 % interval `R` < 1.00.

   `R ≤ 0,70` target (−30 %). If it is not met, the stage is accepted with the actual `R` value and the interval recorded in the specification and journal (§0 principle). The report also covers the same for B5.6, for the naive path, and a reference "explicit focus" policy.
2. **TS-2 vs B5.6** (holdout, standard profile; the primary measurement is §3.3 — M6 with ideas and a session snapshot, B5.6 without them):
   - **`R` full vs B5.6, standard profile, holdout — point estimate ≤ 1.15**; the increase
     is explained by Rules and "Ideas": **`R` without the Rules section vs B5.7, standard profile —
     point estimate ≤ 1.00** (the `rules` row class — the `### Правила` section at `session_start` and
     `recovery`, subtracted in both arms). The 95 % intervals for both `R` are published in the report (owner's decision
     of 2026-11-08: "Treat it as acceptable that when rules and ideas are passed along, spend grows by
     15 %"; `.tmp/m6/owner-answers.md`, item 12; the previous condition — upper bound `R` < 1.00 —
     was replaced before the holdout was opened);
   - Mandatory digest and recovery rows (with ideas `### Идеи`) — 1.0 in both profiles.
   - `hint_recall` events — lower bound of the one-sided 95 % interval Δ ≥ −0.02 for **both**
     variants: "counting entries issued earlier in the session" and "strictly in the event response" (the threshold
     was tightened by the controller from −0.05 to −0.02 before the holdout was opened, second review of task 4; the principle
     "quality over tokens"). It is computed **on the hints present in both arms**: the expected idea hints (M5.7) are excluded from the comparison with B5.6, because in B5.6
     they cannot exist. Their completeness is checked separately: every expected TS-2 idea hint is issued
     in M6 (share 1.0) and matches B5.7.

   Heavy profile, B4, the comparison with `ideas.proactive = off`, and the other comparisons with B5.7 are reference only. The increase due to the Rules reserve (decision 10) and the `### Идеи` section is allowed within the limits of the condition above.
3. **Honest budget.** On all TS-1 requests, `queries.toml`, and sessions, the `brief`/`notes` answer in Markdown ≤ `search.budget_tokens` as counted by the server. The `/recall` sections ≤ their budgets (Rules — on top, accounted for as a separate line). Synthetic data — budgets 100, 400, 800, 2000.
4. **Search quality for v0.0.9** (≡ v0.0.10-m5.7 on idea-free sets, header):
   - Δ nDCG@10 and Δ recall@5 on the main set — lower bound ≥ −0.01 (fp16 and int8);
   - `reliable_first` = 1.000 on the default path;
   - with `rerank=on` — no lower than v0.0.9.
5. **Date.** The Markdown output of MCP, hooks, and `zam` does not contain ISO time with `T`/`Z`. Card dates — `yyyy-MM-dd HH:mm:ss` UTC. JSON is unchanged. WebUI displays local time.
6. **MCP session** — the "subagent via MCP" scenario (`zam mcp`, shared connection):
   - with binding, accounting goes to the parent session, and MCP cards do not lose fragments due to calls
     to the subagent;
   - without binding (implicit path) there are no marks or tags, accounting goes to `unattributed`;
   - the subagent session from `subagent-start` receives its own `brief` package.
7. **Epochs and "already issued"** — the "search → read → `PreCompact` and `session_start source=compact` → search → read" scenario over REST and hooks:
   - before compact, a repeated read returns the full text with a mark;
   - after compact — without a mark, and `brief` does not mark `(seen)` as issued before compact;
   - an idea shown before compact is not returned after compact in either the digest or the hint
     `prompt` (`ideas_seen_across_epochs`); in a new session — it is returned.
8. **Focus** — only via explicit `focus`:
   - without it, `/read` responses are byte-for-byte identical to those with `tier=L2`;
   - p95 with focus ≤ 120 ms CPU int8 and ≤ 50 ms GPU (5 targets);
   - lexical fallback by deadline — with `warnings`;
   - table of contents ≤ 150 tokens;
   - `d:`/`b:` — fragments with `locator_text`.
9. **Digest determinism.** Two `session_start` from different sessions in a row against an unchanged database (frozen clock) produce a byte-for-byte identical `text`. Rules at `digest_tokens` 100 are all issued.
10. **View boost.** The set is not at the ceiling (≥ 60 % of queries have nDCG@10 < 1 at 1.0). The grid has been run, selection by
    the §10 rule is recorded with numbers.
11. **`boost_area` and `w_attach`.** A set of ≥ 30 queries of three types. The grids have been run, selection follows the rules
    §11. `w_attach = 1,0` produces a byte-for-byte output of v0.0.9.
12. **Hints.** `hints.toml` ≥ 120 (≥ 48 `post_tool`, length bins). Solutions of §9, including
    the `post_tool` word-matching rule, recorded with intervals per bin.
13. **Compatibility:**
    - `zam` v0.0.10-m5.7 ↔ server M6 and `zam` M6 ↔ server v0.0.10-m5.7 — smoke tests for search, read,
      hooks (including `SessionEnd` with the old `zam`), ideas, and MCP are green; a snapshot with the old
      server stays in the queue without hook errors;
    - `POST /cache` with `echo: true` — the previous format;
    - the v7 block is ≤ 500 tokens (ru and en, worst case), actual figures are in the journal; the reminder
      v6 → v7 is one;
    - `INSTRUCTIONS` has been updated; `guide` contains a rule for rejected approaches and a "Session snapshot"
      section.
14. **`0025` migration** — M5.7 base (0024, with ideas, a question-proposal, and a task from an idea) →
    M6 without loss: `session_seen` rows in epoch 0, the idea remains "shown" in its session,
    `sqlite_master` objects and report triggers are in place, `foreign_key_check` is empty, `bak-v24`.
15. **Hook budgets** of specification §10.3 are unchanged, `hook_budgets` is green, including `checkpoint` with
    `checkpoint_impact = true` (≤ 100 ms), `session-start` with a binding write, `checkpoint`, and
    `session-start` with a session snapshot on a 50 MiB journal (catch-up snapshot too). The profile is
    **release** `zam`, as in the package; debug is for reference. p95
    `/recall(prompt)` — no worse than v0.0.10-m5.7 + 10 %; p95 growth for `prompt` with 50 ideas — ≤ +15 ms
    (M5.7 criterion), target ≤ +7.5 ms — task 16.
16. **A/B stand.** `cargo xtask ab` on a fixture (two transcripts, `/sessions` responses, `runs.toml`) produces
    a report by arms with intervals. `holdout` is inherited by the subagent. A run on a live agent is out of
    acceptance.
17. **Code map** (§12a). `cargo xtask code-bench` in the project repository: key types in the first 15
    central ones — **≥ 6/10**, or the actual number with ablation in specification §7.12 with unchanged weights
    §12a. Other code-bench targets no worse than 9C (budgets ≤ budget, focus and hubs, speed + 10 %).
    Extractor benchmarks — 1.000. `tests/fixtures` files are missing from the code map. Client M6 with
    an old server synchronizes (without `recv`). Symbol `L10` is accessible from WebUI and MCP via `id`.
18. **M5.5 and M5.6 debts:**
    - `vscode:` and `file:` links in the report are accepted by CLI and server, `ftp:`/`javascript:` — 422. In
      WebUI they have a "copy path" button, `file:` without navigation (e2e).
    - The report feed loads server-side thumbnails (`kind=thumb`), report preview token — 404.
    - "PDF / print" button with a "Save as PDF" hint.
    - Scanner stop at `FIXPOINT_MAX` produces WARN and `warnings`.
    - 20 consecutive `code_api` runs — green.
    - e2e `user-login` passes with a retry after `Retry-After`.
    - `zam-*.zip` contains `LICENSES/`.
    - Packaging without network passes (`clarify.files`).
19. **Session snapshot** (§8a). e2e `m6_acceptance` on Claude and Codex fixtures. **Without live
    fixtures (task 17, step 0) the item is not considered complete.**
    - **Interruption.** A session with task `in_progress`, edits, and commands ends without `Stop` and
      `SessionEnd`. The next `session_start` (startup) shows "Last known state"
      with requests, files, commands, and the tail of the notes. After updating `next_step` of the task,
      the section disappears.
    - **Normal end and `/clear`** (revision 4.8). A session with edits ends with `SessionEnd`
      (`ended_at`). The next `session_start` (startup and clear) does not show the section, snapshot
      remains in `GET /sessions/{id}/snapshot` and in the WebUI. "Truncated A, then completed B" —
      snapshot A is displayed.
    - **Parallel session.** A live session (`last_seen_at` younger than 10 min, journal changing) —
      its snapshot does not enter another session's digest. A snapshot after which there was a session with
      memory entries — also does not.
    - **After compact** `recovery` shows a snapshot without the summary. `PUT` ran up to `/recall`.
      The `PostCompact.compact_summary` summary is preserved at Claude.
    - **Format.** `type: "summary"` does not count as a summary. Fixture negatives do not enter requests:
      `<bash-stdout>`, `<local-command-stdout>`, `<command-name>`, `<system-reminder>`,
      `isSidechain`, `isMeta`, a foreign `sessionId`, and at Codex — `<user_instructions>` and
      `<environment_context>`. There are no agent responses, tool output, or file contents in the snapshot
      (verified by fixture markers).
    - **Secrets.** Lures in the request and in commands (`-pXXX`, `--password X`, `curl -u u:p`,
      `Bearer`) do not reach the server, the database, the digest, the WebUI, or
      `hooks.log` (`‹secret›`) in plaintext. In `hooks.log` the client has no snapshot text at all.
    - **Limits.** Entry ≤ 16 KiB, truncation order as in §8a, over the limit — 413. Corrupt and
      unknown lines are skipped, `skipped` is counted. No journal — no snapshot and no error.
      `Stop` captures only on growth ≥ 16 KiB or a new request and no more than once per 60 s.
    - **Permissions.** `PUT` without an explicit session — 400. A foreign snapshot (another user, a participant of a shared
      solution) — 404.
    - **Retention.** The snapshot is deleted by `snapshot.keep_days` and together with the session in `gc_sessions`.
    - **Old server.** No more than 3 `PUT` attempts per session, then the snapshot remains in `snapq-*`.
    - **WebUI.** Snapshot text with `<script>`/`<img onerror>` is rendered as text (e2e for XSS).
    - **Toggles.** `hooks.session_snapshot = false` — the agent journal is not opened: no
      `snapst-*` and no `PUT` requests. `recall.snapshot_tokens = 0` — the section does not exist.
    - The digest with the snapshot is deterministic (clause 9).
    - `hook_budgets` (release): journal 50 MiB, the `hooks.snapshot_ms` deadline is met, `decision: block` does not lag behind `Stop`.
20. **M5.7 debts** (task 16):
    - The top-5 hint ideas after the search cost reduction match the v0.0.10-m5.7 reference.
      (`ideas_recall`, `m57_acceptance`, a set of ≥ 40 queries).
    - `inner_search` micro-measurement — median ≤ 4 ms in debug with 50 ideas. If it is not reached,
      the actual value is written to the journal. The p95 growth of `prompt` on the test bench (median of 5
      runs, release) is recorded, the +15 ms threshold is met.
    - Stop list of idea verbs: the previous five answers from the M5.7 table and ≥ 6 new negatives without
      hints.
    - `done_at` of the restored idea — task time.
    - `cargo doc` without broken internal links.
    - `IdeasView` ≤ 7.2 KB before the possible badge (question 11 of M5.7), ≤ 8 KB after.
21. **Other changes to output and accounting** (by tasks that had no dedicated item):
    - MCP `memory_cache_put` and `memory_update_entry` responses — one line, ≤ 80 bge-m3 tokens.
      (test, §5).
    - `rules_heavy` — more than 10 Rules, or L1 Rules totaling > 1500 tokens, produce a warning in
      `index/status` and on the Rules page of the WebUI (test and e2e).
    - `zam sessions tokens [<id> | --last N]` outputs "events · calls · tokens", the
      WebUI sessions page shows the same plus the share of "already issued" (CLI test, e2e).
    - A `holdout` session receives an empty `text` at `/recall` when accounting is running. The subagent and the session
      after compact inherit the label (test).
    - The `agent-<pid>.json` binding file is written by `session-start` and read by `zam mcp` (including
      through a common ancestor in Codex, §7.1). After `/clear` and `resume` a new session is created in it (test on a
      process-tree fixture).
22. **Backup and restore** (§12b.2–§12b.4):
    - the copy is taken while the server is running under write load;
    - each database in the copy passes `integrity_check`, the inventory totals match, and the master key is not present in the copy;
    - a second copy adds only new blobs (hard links);
    - `restore`:
      - it refuses over a non-empty directory without `--replace`, when `.zam.lock` is occupied, and on a schema
        newer than the program;
      - a schema older than the program is migrated forward;
      - a corrupted copy file is detected before writing;
      - after `restore` and the first `serve`, search returns the same top-5 as before the copy. Qdrant
        is rebuilt from the `embeddings` cache without inference and without re-chunking — with the same model
        (`model_id`) and the same chunking fingerprint (`meta.chunker`). `web_sessions` is empty;
      - blobs are restored as copies, not as links;
    - `backup` under load: the writer does not receive `SQLITE_BUSY` beyond `busy_timeout`, and the WAL
      grows no more than the volume of writes during the copy time (the test limit is derived from the copy duration);
      after the copy the WAL returns to normal;
    - an abandoned `.zam-backup` (a dead `pid` or older than 6 h) is ignored with a WARN;
    - a closed database without `-wal`/`-shm` is readable; `immutable=1` — only under its own `.zam.lock`, otherwise
      it refuses;
    - free space is checked before the copy; during `restore` `backup` refuses;
    - after `restore` each database has `meta.reindex_pending` set, and the external Qdrant is also
      rebuilt from the cache;
    - an automatic copy at `schedule = "daily"` (frozen clock) is taken and cleaned up according to `keep`;
      `no_recent_backup` in `index/status`.
23. **Export and import** (§12b.5):
    - The round-trip path "export → import into an empty database" preserves notes (body, frontmatter),
      attachments, entries of all journal types with statuses, `certainty` and history, links, and id;
    - Vault, the code map, and the trash are not included in the archive;
    - the token does not export Human and reports;
    - a participant in a shared solution exports but does not import;
    - `space.export` audit (before the body) and `space.export.done` (on completion) are written;
    - foreign axioms are downgraded to `theorem` by default on import (with a revision in the history),
      your own copy is kept as is, `axioms=keep` is applied on request;
    - a user A archive imported by user B on the same server receives new id values,
      links and relations are rewritten, A's search remains unchanged;
    - re-importing the same archive produces only `skipped` (per `imported_from`);
    - the scanner rewrites links in all letters (`e:`, `d:`, `supersedes_id`/`superseded_by_id` columns,
      `data.blocked_by`); `a:` becomes `unresolved`;
    - after the export → import round trip, `file_refs` and `triggers` match;
    - `own=true` on a new server preserves id and axioms, and reassigns id with a report on collision;
    - conflicts are handled per `on_conflict`; `dry_run` writes nothing;
    - an archive containing `..`, an absolute path, a symlink, or a zip bomb is rejected entirely;
    - the `.md` folder is imported by the `zam import <directory>` command.
24. **Recovery on a clean machine with a different OS** (§12b.6). A copy taken on Windows 11 with the
    server running is restored on a Linux (Debian 13) test bench. Bench checks:
    - search, attachments, Vault with the migrated key, ideas, report, code map;
    - `restore_has_no_machine_bindings` is green;
    - without the key, Vault is unavailable with a clear error message, and everything else works;
    - The `deploy/README-install.md` "Migration to another machine" instructions were followed step by step verbatim.

    Record the numbers in the journal and specification §18. The item is confirmed by the stand journal.

25. **Native client** (task 19): `memory_recall`/`memory_search`/`memory_read` with
    `session_id` in arguments without a header are counted in this session, `tokens_unattributed` does not
    grow. Two identical `PATCH append` with one `Idempotency-Key` produce a single insert.
    `/recall` with `timeout_ms: 1000` under an artificial 600 ms step delay returns the full digest
    without `recall timeout`. The client identifies each M6 function by `/health.features`.
