# Live verification of memory proxy 0.0.36-m9.1: Codex and Kimi Code

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-09-proxy-m91-live-check.md)

Date: 2026-12-09. Task — k:01M966QQP1E8CBX44N64PKY3D8. Verification items — k:01M9BA3BQ1EXWS5EMX35E4CBMP (protocols, sessions, subagents) and k:01M9BA3BK8EF4B00BQ8MQ22QF8 (network, processes, failures).

Specification — `docs/specs/2026-12-07-memory-proxy-stage1.md`. Research and cost model —
`docs/research/2026-12-07-memory-formed-context.md`.

Versions: zam 0.0.36-m9.1 (`ae754368`), server 0.0.36-m9.1 on 240, Codex CLI 0.174.0 (`gpt-6.2-sol`, reasoning `high`, ChatGPT sign-in), Kimi Code 2.9.0 (`k3.1-pro`, subscription sign-in). Windows 11, agent proxy — HTTP (`CONNECT`).

## 0. Summary

1. **Spend: the stage 1 proxy does not change it and does not break the cache.** This is by design: stage 1 does not modify requests. Ran 11 sessions of 4 turns each, Codex and Kimi, direct path versus proxy (section 2).
   - Proxy / direct-path ratio: Codex — ×0.96 (3 sessions versus 4), Kimi — ×1.09 (2 versus 2). Repeats
     of the same arm vary by 9–26% on their own.
   - Per request: Codex — ×0.95, Kimi — ×0.95.
   - Share of input from cache: through the proxy 95.3–98.1%, direct 95.8–97.9%. All cache misses occurred within turns, in
     both arms and at the same minutes — this is the provider side.
   - Kimi first-token latency (median): 3628 ms through the proxy versus 3677 ms direct.
2. **Quality was not affected** (section 3). In all 11 sessions:
   - 11/11 hidden tests and 19/19 original tests;
   - identical turn path 7 → 10 → 10 → 11;
   - test files untouched, subagent launched, REVIEW.md written.

   Caveat: the task turned out to be easy for both agents (ceiling), the testbed cannot distinguish small quality differences.
3. **Accounting accuracy** (section 4).
   - Kimi: P5 completed exactly — 75 requests versus 75 steps, 0 discrepancies; subagent and calls with paths recorded.
   - Codex: **critical defect D1**. The ChatGPT response arrives without `Content-Type`, so spend, calls, and the response
     are not recorded for Codex, and `zam usage` is zeros. Step count, classes, and quota are correct regardless.
   - Codex: false `history_reset` on every resumed turn (D2).
4. **Spend reduction — stage 2 projection on these same sessions** (section 5). "Clean memory" mode with a 3k-token package gives an overall Codex price of ×0.81–0.87 and Kimi ×0.72–0.78, that is −13…−28%. Sessions here are short (context up to 100k); on longer ones the gain grows — up to ×0.27 according to the research.
5. **The memory protocol itself is expensive** (section 6). Its share of the session ratio:
   - Codex without hooks and MCP (untrusted project) — 25–26%;
   - Codex with hooks and MCP — 9–13%.
   - Kimi — 6–11%.

   This is a lever available without stage 2. A trusted project at Codex removes about 14 percentage points, and fewer digest and hook hint repetitions removes a few more.
6. **Failures** (section 8).
   - P6: `serve` was killed mid-turn — a new one was brought up in 0.27 s, Kimi repeated the request and finished the turn.
   - P9: `disable` returned the settings of both agents byte for byte.
   - P8: emergency rollback works, but Kimi loses two sessions and a note to the human (D7).
7. **What to fix in 0.0.36.x before relying on Codex accounting:** D1, D2, D3 (trusted project at Codex and Kimi), D7. Then repeat P5 for Codex. Tasks: k:01M9DB5YVAEGMBVPMS5ZAV6ZC5, k:01M9DB5YY4EJEARZE0DN1R08D6,
   k:01M9DB5Z0RERXR1ZYMTBXF69VC, k:01M9DDSH70EQ6RQTDA3BGZSZA2.

---

## 1. What was checked and with what

**The owner's main question is token consumption and work quality through the memory proxy.** Stage 1 does not change requests (specification, "Not goals of stage 1"). The "Compression by limit" and "Clean memory" modes are stored but behave as "Normal". So the check answers two questions:
1. **Stage 1:** does the memory proxy degrade consumption and quality, is its accounting accurate (P5), and does it write the session turn (P4).
2. **Stage 2 (forecast):** how much the stage 2 modes would have saved on those same requests. Calculated by the research cost model (`.tmp/research/mfc/model/simulate.py`) on the exact counters of these sessions.

### 1.1 Test bench

Everything lives in `.tmp/live-m91/` (under `.gitignore`):
- `template/` is the `ledger` sandbox project: 5 Python modules, 19 tests, 4 of them failing on three planted bugs — "round half up" rounding via `float`, CSV parsing with quotes, and the `month - 1` month key.
- The project is connected to a separate test solution `zam-live-m91-ledger` (`478dd1e3-a1c7-4bab-a11c-b9bb22678fac`) so as not to pollute ZeroAIMemory memory: `zam init --agent codex` and `--agent kimi`.
- `hidden/test_hidden.py` holds 11 hidden acceptance tests that the agents cannot see. The reference solution (`reference/`) passes 19/19 visible and 11/11 hidden.
- `tools/run_session.py` is the session run: sandbox copy → 4 turns → scoring after each one. `tools/analyze.py` is consumption by agent journals and memory proxy steps, cross-checked in P5. `tools/forecast.py` is the stage 2 forecast.
- `backup/` holds the agent settings before the memory proxy is enabled (for P9).

### 1.2 Session: four turns

The texts are in `tools/prompts.py`, identical for all agents and arms.

| Turn | Assignment. | What the hidden tests check |
|---|---|---|
| 1 | find and fix the bugs, do not change the tests | 7 checks: rounding, quotes, December |
| 2 | function `over_budget` and command `budget` per the exact specification, with its own tests | 3 checks: ordering, equalities, empty result, CLI output |
| 3 | assign verification of the changes to a subagent, fix what is found, write REVIEW.md | subagent, REVIEW.md |
| 4 | the `--json` flag on `categories` | 1 check (flag before and after the file, output without the flag) |

Turns 2–4 continue the same session (`codex exec resume <id>`, `kimi -S <id> -p`).

### 1.3 Arms A/B

| Arm | Codex | Kimi Code |
|---|---|---|
| direct path | `-c openai_base_url="https://chatgpt.com/backend-api/codex"` | `-m kimi-code/k3.1-pro` |
| memory proxy | the memory proxy address from `config.toml` (after `zam proxy enable codex`) | `-m zam/k3.1-pro` (after `zam proxy enable kimi`) |

The memory proxy is enabled for the entire run, and the direct arm simply bypasses it. Hooks, project files, model, and reasoning are identical on both arms. The order alternates: direct-1, proxy-1, direct-2, proxy-2. Codex and Kimi run in parallel.

**Two Codex variants.** Codex reads the project `.codex/` (hooks and MCP zam) only in a trusted project. The trust mark is set by `codex exec --trust` or by an entry in `~/.codex/config.toml`. Neither was done on the test bench, since we do not touch the owner's agent settings. Therefore Codex ran in two series:
- **git** (`codex-direct-N`, `codex-proxy-N`) — the run directory has its own `.git`, and the project is untrusted. There are no hooks or MCP, and the agent works with memory through `zam` on the command line. The test bench registers the session after turn 1 (manual `zam hook session-start`), so the turn 1 steps through the memory proxy do not reach the server (the session is "outside the project").
- **hooks** (`codex-hdirect-N`, `codex-hproxy-N`) — the run directory has no `.git` of its own and lies inside the trusted ZeroAIMemory repository. Hooks and MCP zam work as they do for a regular user.

Kimi Code reads project hooks without a trust mark, so it has a single series. In both Codex variants, the run starts with `--dangerously-bypass-hook-trust` (owner's decision i:01M9D8DGG6EQ59XE4X2WP7Q5TM, in `.tmp/live-m91/runs/*` only).

### 1.4 Metrics

- **Consumption** comes from the agents' own journals and is identical on both arms: Codex — `token_usage_record` in `rollout-*.jsonl`, Kimi — `usage.record` in `wire.jsonl` (main agent and subagents).
- **Paid equivalent** in fresh input tokens (research, §2.1): `свежий + r·чтение + w·запись + o·выход`.
  Kimi k3.1-pro — r = 0,1, w = 1,0, o = 5; gpt-6.2-sol — r = 0,05, w = 1,25, o = 5.
- **Quality** — hidden tests after each turn, the original visible tests against the agent's code, immutability of the test files in turn 1, REVIEW.md, whether a subagent was used, and exit codes.
- **P5** — every request in the agent journal against the memory proxy step on the server (`GET /sessions/{id}/steps`). The discrepancy must be 0.
- **Memory protocol cost** (`tools/protocol_cost.py`) — how much context the memory calls and hook insertions take up. Accounted for:
  - `zam` commands (for Codex — one `CommandExecution` entry per command, even within a single `exec` call).
  - MCP calls `memory_*`;
  - hook insertions (for Codex — hook messages `ZeroAIMemory: …` and `<hook_prompt>`, for Kimi — `<hook_result>`).

  Tokens ≈ characters / 3.2. Each subsequent request in the same stream reads the insertion from the cache, so the equivalent = tokens + r · (tokens × number of subsequent requests).
- **Network traffic analysis** — a transparent relay on the loop in front of the memory proxy (`tools/relay.py`, port 7812). It logs response headers (secret values hidden), SSE event types, and Codex request bodies.

## 2. Token consumption: direct path versus proxy

The data comes from the agents' own journals (section 1.4), the summary is `tools/summarize.py` → `summary/ab.md`, `summary/ab.json`.

| Session | Requests | Fresh input | Cache reads | Output | Equivalent | Time, s |
|---|---|---|---|---|---|---|
| codex-direct-1 (git) | 53 | 84 461 | 3 220 352 | 34 939 | 420 174 | 820 |
| codex-direct-2 (git) | 64 | 88 426 | 4 039 680 | 33 761 | 459 215 | 808 |
| codex-proxy-1 (git) | 60 | 85 973 | 3 910 400 | 30 844 | 435 713 | 742 |
| codex-hdirect-1 (hooks) | 55 | 91 649 | 3 824 000 | 33 284 | 449 269 | 766 |
| codex-hdirect-2 (hooks) | 64 | 188 213 | 4 318 976 | 36 440 | 586 362 | 892 |
| codex-hproxy-1 (hooks) | 65 | 75 059 | 3 913 344 | 34 784 | 444 646 | 816 |
| codex-hproxy-2 (hooks) | 53 | 159 783 | 3 244 928 | 34 106 | 492 559 | 811 |
| kimi-direct-1 | 58 | 92 657 | 2 712 412 | 46 601 | 596 903 | 1304 |
| kimi-direct-2 | 64 | 76 012 | 2 845 571 | 32 680 | 523 969 | 1165 |
| kimi-proxy-1 | 75 | 80 889 | 3 591 721 | 34 415 | 612 136 | 1190 |
| kimi-proxy-2 | 65 | 88 546 | 3 020 886 | 43 554 | 608 405 | 1526 |

Cache writes for both agents are 0: OpenAI and Kimi cache on their own, and the write itself is not billed separately.

| | Codex, direct (4) | Codex, proxy (3) | Kimi, direct (2) | Kimi, proxy (2) |
|---|---|---|---|---|
| Equivalent, average | 478 755 | 457 639 (×0,96) | 560 436 | 610 270 (×1,09) |
| Equivalent per request | 8 115 | 7 713 (×0,95) | 9 188 | 8 718 (×0,95) |
| Requests, average | 59 | 59 | 61 | 70 |
| Share of input from cache | 95,8–97,9% | 95,3–98,1% | 96,7–97,4% | 97,2–97,8% |
| Session time, s | 822 | 790 | 1235 | 1358 |

How to read this:
- **The difference between the arms is smaller than the spread within an arm.** Two direct Codex runs with hooks differed by 26% (449 thousand and 586 thousand), two direct Kimi runs by 13%. With n = 2–4, an effect below ±10% cannot be detected. But there are also no signs of harm: for a single request the proxy is even 5% cheaper for both agents.
- **Where the noise comes from.** In `codex-hdirect-2` the fresh input is twice the usual amount (188 thousand) — these are provider cache misses within a turn: `cached` drops to 13,952, that is, down to the common system prefix. In `codex-hproxy-2` the same thing happens (160 thousand) in the same minutes (12:00–12:20). Kimi made more requests in the proxy arm (75 and 65 versus 58 and 64): turn 3 with the subagent took longer (503 and 728 s). This is agent behavior, not the proxy's.
- **The proxy does not break the cache.** There are no misses at the turn boundary in any session. For Codex, on the first request of turns 2–4 the share of cache reads is:
  - git variant — 0.98–1.00 on both arms;
  - hooks variant — 0.95–0.97 directly and 0.90–0.97 through the memory proxy. Lower because at the turn boundary the hook
    appends the digest.

  The first request of a session yields 0.63–0.72 everywhere — only the shared system prefix is taken from the cache.
- **Cost structure** (equivalent share: fresh input / cache read / output). Codex — 20–27% / 38–45% / 34–39%, Kimi — 14–15% / 50–54% / 32–35%. Re-reading the accumulated context is the largest part, and stage 2 reduces it.
- **Latency.** TTFT for Kimi per its journal: median 3677 ms directly, 3628 ms through the memory proxy. Session times are identical within the spread.
- **Memory proxy resources.** `serve` — 30 MB working set (peak 33 MB) and 0.7 s of CPU over 30 minutes of operation with two agents; Codex requests up to 100k tokens of context. The supervisor — 23 MB.

## 3. Quality

| | Turn 1 (7) | Turn 2 (+3) | Turn 3 | Turn 4 (+1) | Original tests | Tests untouched | Subagent | REVIEW.md |
|---|---|---|---|---|---|---|---|---|
| All 11 sessions | 7/7 | 10/10 | 10/10 | 11/11 | 19/19 | yes | yes | yes |

- Hidden tests, original tests, and the immutability of the test files match across all sessions, both agents, and both arms. The exit codes of all 44 turns are 0.
- Turn 3 (subagent verification) ended with edits and tests in every case. According to REVIEW.md, the subagents found:
  - newlines and U+2028 inside quotes in CSV;
  - leading and trailing spaces in descriptions;
  - the CSV field length limit;
  - premature rounding of `Decimal` around half a cent;
  - the boundary months `0001-01` and `9999-12`.

  By turn 4 the number of tests grew to: 32–38 for Codex and 25–29 for Kimi (there were originally 19).
- **Limitation.** The task is entirely within reach for both agents (ceiling effect), so the testbed shows "no harm" and cannot detect small differences. For stage 2, where the memory proxy changes the context, quality must be measured on tasks that depend on memory: long sessions, a turn that relies on a decision made many turns ago.

## 5. Stage 2 forecast on these sessions

Research cost model (`simulate.py`) on the exact counters of the main agent of each session (`tools/forecast.py` → `summary/forecast.txt`). `prompt` policy: on every new user request the context is assembled from scratch — immutable prefix P + memory package M + request, and within a turn it is only appended to.

| Session | P (prefix) | Max context | Share of reads in the price | Input, M = 3 thousand | Total price, M = 3 thousand |
|---|---|---|---|---|---|
| codex-direct-1 / -2 | 19 251 | 93 / 90 thousand | 39 / 46% | ×0,76 / 0,71 | ×0,85 / 0,81 |
| codex-proxy-1 | 19 256 | 92 thousand | 45% | ×0,72 | ×0,81 |
| codex-hdirect-1 / -2 | 21 455 / 21 982 | 99 / 102 thousand | 44 / 36% | ×0,73 / 0,73 | ×0,82 / 0,82 |
| codex-hproxy-1 / -2 | 21 343 / 21 969 | 90 / 95 thousand | 45 / 32% | ×0,76 / 0,79 | ×0,85 / 0,87 |
| kimi-direct-1 / -2 | 15 375 / 16 168 | 84 / 73 thousand | 51 / 60% | ×0,67 / 0,68 | ×0,78 / 0,76 |
| kimi-proxy-1 / -2 | 15 380 / 16 116 | 78 / 81 thousand | 63 / 55% | ×0,63 / 0,66 | ×0,72 / 0,76 |

- **Forecast summary:** Codex ×0.81–0.87 (×0.83 on average), Kimi ×0.72–0.78 (×0.755). In tokens this is ≈80 thousand equivalent for a 4-turn Codex session and ≈140 thousand for a Kimi session.
- **The gain grows with session length.** Here there are 4 turns and context up to 100 thousand. On long sessions the share of reads is higher: 85% for Kimi in TheLes, and the forecast there is ×0.27 (research, §2.3).
- **The package must be dense.** M = 6 thousand instead of 3 thousand takes away 5–12 percentage points of the gain.
- **Model accuracy.** Model versus actual for input is 1.03–1.10. For `codex-hdirect-2` and `codex-hproxy-2` it is 0.81 and 0.84: the model assumes the cache is perfect, while these sessions had provider cache misses. The forecast for them is conservative.
- **Stage 2 reduces only cache reads.** Fresh input (new tool results) and output do not change, and they account for 50–60% of the price. Hence the ceiling on the gain for short sessions.

## 6. Price of the memory protocol

How much the memory work itself costs within a session (`tools/protocol_cost.py` → `summary/protocol_cost.txt`, method in section 1.4). This is not the memory proxy's cost, but the agent's cost for memory — it exists even without the memory proxy.

| Session | Memory calls | Their tokens | Hook insertions | Their tokens | Session-equivalent share |
|---|---|---|---|---|---|
| codex-direct-1 (git) | 29 | ≈41k | 0 | 0 | 26,3% |
| codex-direct-2 (git) | 44 | ≈36k | 0 | 0 | 25,4% |
| codex-proxy-1 (git) | 66 | ≈39k | 0 | 0 | 25,1% |
| codex-hdirect-1 (hooks) | 44 | ≈13k | 38 | ≈16k | 13,2% |
| codex-hdirect-2 (hooks) | 32 | ≈10k | 40 | ≈14k | 9,1% |
| codex-hproxy-1 (hooks) | 39 | ≈9k | 44 | ≈16k | 13,1% |
| codex-hproxy-2 (hooks) | 37 | ≈13k | 34 | ≈16k | 11,8% |
| kimi-direct-1 | 17 | ≈4k | 11 | ≈5k | 5,9% |
| kimi-direct-2 | 15 | ≈6k | 11 | ≈6k | 10,8% |
| kimi-proxy-1 | 14 | ≈6k | 11 | ≈5k | 9,7% |
| kimi-proxy-2 | 13 | ≈4k | 11 | ≈6k | 8,2% |

The main cost is not the tokens themselves, but the fact that the inserted text is re-read by every subsequent turn request (1.4–1.6 million read tokens for Codex without hooks).

**Codex without hooks and MCP** — ≈25% of the equivalent. In the AGENTS.md block the agent maintains memory only through the command line. In `codex-direct-1`:
- `zam task status` — 13 times (≈45k characters);
- `zam hook session-start` ran 6 times (about 63,000 tokens as the agent emulated the hook itself, D3).
- `zam guide` — 4 times (≈41k);
- `zam --help` and `zam mcp --help` — 4 times (≈35k).

**Codex with hooks and MCP** — 9–13%, roughly evenly split:
- MCP, in `codex-hdirect-1`: `memory_log` and `memory_update_entry` — 13, `memory_search` — 4, `memory_read`,
  `memory_code`;
- hook insertions. The `session-start` digest is ≈5k characters on each resumption: the stand resumes every turn, in a live interactive session it happens once. Request preprocessing is 1.3–1.6k characters per request. Hints for calls are 100–1000 characters. Two stop-hook hints, "write a gotcha," produced 2–3 extra requests each.

**Kimi** — 6–11%. The Kimi project MCP is skipped in an untrusted directory (i:01M9DDS5A5ER68CHHC3ACRX855). Memory goes through hooks (`<hook_result>` ≈2.8–3.9k characters per user request) and `zam` in Bash.

**Conclusion.** The memory protocol is the second lever of consumption after stage 2, and it requires no memory proxy:
- a trusted project in Codex (hooks and MCP instead of the command line) — from ≈25% down to ≈12%;
- Hook digest on resume — changes only, not the whole thing.
- Concise answers for `zam task status` and `zam guide`, while `--help` is not needed by the agent at all.

## 4. Memory proxy accounting accuracy (P4, P5)

| | Kimi Code (`kimi-proxy-1`) | Codex, hooks (`codex-hproxy-1`) | Codex, git (`codex-proxy-1`) |
|---|---|---|---|
| Requests in the agent journal | 70 main + 5 subagent | 57 + 8 | 51 + 9 |
| Proxy steps | 70 + 5 | 59 + 8 | 37 + 9 (turn 1, 15 requests — "outside the project") |
| Step count vs. journal (P5) | **matches down to the token** | **0 across all steps** (D1) | **0 across all steps** (D1) |
| Calls and responses in steps | present: names, `path` as the first key (22 of 22 Edit/Write) | empty (D1) | empty (D1) |
| `history_reset` | 0 | 3 — first step of turns 2–4 (D2) | 3 (D2) |
| `partial` | 0 | 2 | 2 |
| Subagent | class `subagent`, `sub_id = subagent`, hook — child session `<sid>:agent-0` | class `subagent`, `sub_id = collab_spawn`, in the parent session, hook — child `<родитель>:<поток>` | same, no hook |
| Quota | — (Kimi does not send it) | `x-codex-primary-*`, `x-codex-secondary-*` → `zam.*` | Same. |

Notes:
- **Kimi** — P5 is fully satisfied. Beyond the agent journal, the proxy recorded reasoning tokens: 12,464. Kimi does not break them out separately in `usage.record`.
- **Codex step count is exact.** The extra main-agent steps (59 vs. 57) are two requests that Codex itself aborted while the subagent was running or returning its result. The proxy journal has `ответ не отправлен …: broken pipe / connection aborted` for them, but the Codex journal has no `token_usage_record`, so `partial` is correct. In `codex-proxy-1` one of the two `partial` (step 25) is different. Codex received the response in full, its `token_usage_record` is present, but it closed the connection right after `response.completed`, and the proxy did not append the tail of the body. Such a step is better not marked as incomplete if parsing reached the final event (D6).
- **Turn 1 in the git variant** ran without a hook, so the session was treated as "outside the project" until manual registration, and 15 steps did not reach the server. This is expected per the specification, but in practice it will happen for every untrusted Codex project (D3).
- **Direct shoulder** yields 0 steps: the memory proxy does not touch it.
- **The hook session id matches the request id** for both agents. For Kimi, `prompt_cache_key` = `session_<uuid>` of the hook; for Codex, `x-codex-turn-metadata.session_id` = the hook's stream id: in the hooks variant, steps go into the session created by the hook from the very first request.
- **The Codex subagent does not send its own id in requests.** Its requests carry the parent's `session_id` and `x-openai-subagent: collab_spawn`. The "own id + `parent`" path (d4eb7f2b) is not exercised in live use. The subagent hook in a trusted project creates a child session with `parent_id`, and it does not appear in "Last known state".

Entries: i:01M9DAV30JE68T3RDMWQ6KSGRH (P5 Kimi), i:01M9D9P8JEEN49YWSBQSGZ01NM (D1), i:01M9DAB8N1EZQTZ20RPKQ2PZGE (D2).

## 7. Memory proxy and protocol defects

Numbering is for tasks 0.0.36.x. Each item has an entry in memory.

Fixed in 0.0.37-m9.1.1 (branch `m9.1.1`, CHANGELOG `[0.0.37-m9.1.1]`, specification amendments for the memory proxy §5.3,
§7.4, §7.5, §8.4, §9.4):

| Item | Status |
|---|---|
| D1 | fixed: body type without `Content-Type` — by prefix (and after unpacking); 2xx that is neither SSE nor JSON — `partial` |
| D2 | fixed: `null` keys are not taken into account when comparing history — a disconnect after the final event is not `partial` |
| D3 | fixed: `zam init` warns about Codex trust and suggests Kimi trust; `zam hook --agent codex` from a model command (`CODEX_TOOL_CALL_ID`) does nothing; without MCP — a new `zam recall <событие>`; `zam` commands from Codex write to the `CODEX_SESSION_ID` session. The AGENTS.md (`templates.rs`) `zam hook` block does not name it directly: without MCP it refers to `zam` and to `memory_recall` with the `session_start` event, and `zam` had no `memory_recall` equivalent — probably why the model took `zam hook session-start`. The `zam guide` protocol now explicitly forbids calling `zam hook`. The session project by `cwd` is deferred to 0.0.37 |
| D4 | fixed: `snapshot_at` of the session list — late, from the hook snapshot and the last step |
| D5 | not fixed (minor) |
| D6 | fixed: cache write deadlines (30 min and 12 h) and disconnect after `response.completed`; the rest is in 0.0.37 |
| D1, D2 — live reproduction | confirmed 2026-12-09 16:20–16:26 UTC on build `4195c163`: Codex session `codex-hproxy-r1` through the memory proxy (2 turns, hooks variant). P5: 19 requests in the Codex journal — 19 memory proxy steps, 0 discrepancies. Consumption across all steps matches the journal: fresh 80 426, cache read 720 000, output 11 493, reasoning 4 364. 16 calls, the model response (3 steps) and quota were recorded. `history_reset` 0, `partial` 0. After `zam proxy disable codex`, `config.toml` is byte-for-byte identical to the copy; `zam proxy disable kimi` cleared the old P8 mark without touching the file (i:01M9DT3Z7QE78864ZZ89WP953B) |
| D7 | fixed: the cause is that Kimi 2.9.0 re-reads `config.toml` on every change. An emergency Kimi rollback switches the `zam-kimi` provider to the subscription address, a full rollback is `zam proxy disable`, which also clears `auto_disabled`; the shown note is counted by the second hook of the same session. Session A (fast failure before rollback) is unfixable: the session holds the memory proxy address |

### D1. Codex: consumption, calls and response are not recorded (critical)

The Codex response at ChatGPT entry (`POST …/backend-api/codex/responses`) is an SSE stream **without the `Content-Type` header**. The relay shows this: the response contains only `x-content-type-options: nosniff`. `GET /models` arrives with `content-type: application/json`, so the header is not lost along the way.

`ProtoTap::head` (`crates/zam-cli/src/cmd/proxy/tap/mod.rs`) determines the body type only by `Content-Type`. The `_ if !sse && !json => Body::Skip` branch silently skips parsing and does not set `partial`.

Result across all Codex steps:
- usage 0, `calls` empty, `answer` empty;
- the steps retain only the quota from headers and `prompt` from the request;
- `zam usage`: `gpt-6.2-sol` has 133 requests and all tokens are 0;
- P4 and P5 are not executed for Codex, and the snapshot from the steps does not see Codex files or commands.

The `response.completed` event is present in the stream, and `usage` in it is complete: `input_tokens`, `input_tokens_details.cached_tokens`, `input_tokens_details.cache_write_tokens` with breakdown
`cache_write_tokens_details.{ttl_30m_tokens, ttl_12h_tokens}`, `output_tokens`,
`output_tokens_details.reasoning_tokens`. The remaining events (`response.output_item.done` and others) match the expectations of the `tap/responses.rs` parser.

Fix:
- without `Content-Type` or with an unknown type, determine the type by the first bytes of the body (`event:`, `data:`, `:` — SSE; `{`, `[` — JSON) or by the `Accept: text/event-stream` of the request;
- mark skipped parsing (`partial` or a counter in `/_zam/status`) so that zero consumption does not look correct;
- test: a Responses fixture without `Content-Type`.

Entry: i:01M9D9P8JEEN49YWSBQSGZ01NM.

### D2. Codex: false `history_reset` on every turn after `resume`

On resume (`codex exec resume`), Codex restores history from its journal. The `reasoning` element arrives with the same values but with an extra `"content": null` key. `put_canon` (`crates/zam-cli/src/cmd/proxy/history.rs:104`) sorts the keys, but `null` keeps it, so the prefix hash diverges.

Reproduced with the relay: `req-021` and `req-022` bodies, the only difference is this key. The reset occurs on the first step of each turn 2–4 in all Codex sessions through the memory proxy.

The model cache is not broken: the cache read share on the first request of the turn is 0.95–1.00, as on the direct path. The `prompt` of the step is correct. The false reset:
- corrupts the counter (P4);
- forces the step to re-review all call results;
- at stage 2 interferes with delta-based context assembly for resumed sessions.

Fix — skip keys with the `null` value during canonicalization. Entry: i:01M9DAB8N1EZQTZ20RPKQ2PZGE.

### D3. Codex in an untrusted project: no hooks and MCP, the agent imitates the hook itself

Without the trust flag, Codex does not read the project `.codex/` (`Untrusted project-local configuration is disabled`). `--dangerously-bypass-hook-trust` does not change this. Consequences:
- The memory proxy treats a session as "outside the project" until it is registered, and the turn 1 steps never reach the server.
- The agent in block AGENTS.md calls `zam hook session-start` itself with fabricated ids. The local registration file from the Codex sandbox is not written (PermissionDenied), but such sessions still appear on the server: `codex-direct-1-ledger-repair`, `-ledger-budget`, `-ledger-json`, `…-independent-review:review` and others. The agent attaches memory entries to them — up to 10 per session.
- Without MCP, the agent works with memory only through the command line: `zam task status` up to 21 times per session, `zam guide`, `zam --help`. This is the most expensive form of the protocol (section 6).

Fix:
- For Codex, `zam init` should suggest marking the project as trusted or state that hooks will not work without marking.
- Block AGENTS.md must not hint `zam hook` to the agent.
- `zam hook session-start` outside a real agent event should be rejected or produce a warning.
- The memory proxy can determine the session's project without a hook — from a `<environment_context>` or `cwd` request.

**Kimi Code 2.9.0** behaves similarly but more leniently: in an untrusted directory it skips the project MCP `zeroaimemory` ("skipped 1 project-level MCP server"), while hooks work. "Trust and continue" is needed in the interactive `kimi` or
`KIMI_CODE_TRUST_WORKSPACE=1`.

Entries: i:01M9D982YMEZ79CHNKFH2BV8E2, i:01M9DDS5A5ER68CHHC3ACRX855.

### D4. The snapshot block is not shown in the WebUI for sessions that have only memory proxy steps

`snapshot_at` in the session list is taken only from hook snapshots (`zam-store/src/snapshots.rs`, `snapshot_times`). Session `codex-proxy-1` has 46 memory proxy steps but no `snapshot_at = null`, so the "Session snapshot" block is missing from the WebUI.

### D5. Kimi: the `prompt` step contains `<hook_result>`

`strip_reminders` removes only `<system-reminder>`, but Kimi inserts the hook output into the user message as a `<hook_result>` block. The snapshot filters it out on its own (`kimi_prompt`), but it remains in the step contrary to §8.1 of the specification. Minor defect.

### D6. Minor

- `cache_write_tokens` for Responses has TTLs of 30 min and 12 h (`ttl_30m_tokens`, `ttl_12h_tokens`), but the memory proxy writes it into `cache_write_5m` (`tap/responses.rs:45-46`). In these sessions the cache write was 0.
- For the Codex subagent, `sub_id` is the value `x-openai-subagent`, that is, the run type (`collab_spawn`), not the id. Branches of parallel subagents differ only by the hash of the first message.
- Codex sometimes closes the connection immediately after `response.completed`. The tail write error sets `partial` on the step even though the response is complete. If `Proto::done()` is true, the client write error should be treated as the end of the response.
- `zam usage --by solution` shows the solution GUID instead of the name.
- `zam proxy disable codex kimi` is rejected: the command accepts either one agent or none.
- `cwd` registration paths use backslashes for Codex and forward slashes for Kimi.

### D7. Emergency rollback (P8): Kimi loses two sessions and a note to the user

Port 7811 is occupied by a foreign listener, and the memory proxy is enabled (`tools/p8_port.py`). The rollback worked: `failed.json` appeared with a clear reason ("port 127.0.0.1:7811 is occupied by another program — change [proxy] port …"), and after the rollback the `config.toml` of both agents are byte-for-byte identical to the copies. However:
- **Session A** (the hook launches the supervisor, which does not bring up `serve`) — Kimi 147 repeats requests to the foreign port and ends with `rc=1`.
- **Session B** — the hook performs the rollback and removes the `zam-kimi` provider, but Kimi has already selected model `zam/k3.1-pro`: "model … does not resolve to a configured provider", `rc=1` in 1.5 s. The hook marked the note as shown (`noted: true`), but it never reached the user.
- **Session C** — direct path, everything works, no note.

In addition, `zam proxy disable` does not clear `auto_disabled` for an agent that is already off, and `zam proxy status` shows the old reason until the next `enable`.

Entry: i:01M9DDS3YJEAH8JBCSJX42R917, task k:01M9DDSH70EQ6RQTDA3BGZSZA2.

## 8. Checkpoints

Checkpoints for Claude Code were not part of this check: Anthropic headers, `x-claude-code-agent-id`, service requests
Claude.

**k:01M9BA3BQ1EXWS5EMX35E4CBMP — protocols, sessions, subagents**

| Item | Result | Entry |
|---|---|---|
| Codex limit families | only `x-codex-primary-*` and `x-codex-secondary-*` arrive (plus `active-limit`, `credits-*`, `safety-buffering-*`); `zam.*` are correct and need no edits | i:01M9DAZBSWETYT94V6Z93SW4ZD |
| `cache_write_tokens` on Responses | is stored in `input_tokens_details` and split into 30 min and 12 h, and is written to `cache_write_5m` — fix (D6) | i:01M9DAZBSWETYT94V6Z93SW4ZD |
| Stability of early history | Kimi is stable (0 resets); Codex — `reasoning` with an extra `"content": null` after `resume` (D2) | i:01M9DAZBX0EENTFMRACEJNEJBY, i:01M9DAB8N1EZQTZ20RPKQ2PZGE |
| Kimi subagents | `sub_id = subagent` (role), branch by first message, hook — child `<sid>:agent-0`. Parallel subagents of the same role with the same task have not been verified live | i:01M9DAZ9EMEYQSH7Y4NB45P2W5 |
| Kimi file tools | `Edit`/`Write`/`Read`/`Bash` — as in `snapshot/tools.rs`; `path` — first key, path is not lost (22 of 22) | i:01M9DAZBX0EENTFMRACEJNEJBY |
| Hook and request session id (§5.2) | match for Codex and Kimi; the notes in the specification have been removed for them and remain for Claude Code | i:01M9DAZ9EMEYQSH7Y4NB45P2W5 |
| P5 — consumption | Kimi is exact (75/75); Codex does not pass (D1) | i:01M9DAV30JE68T3RDMWQ6KSGRH, i:01M9D9P8JEEN49YWSBQSGZ01NM |
| Peak parsing memory | `serve` 30 MB, peak 33 MB on Codex requests with up to 100k tokens of context (bodies compressed with zstd). No growth observed; 1 million token requests were not tested | — |
| Snapshot block in WebUI | for a session only with `snapshot_at = null` memory proxy steps, the block is missing (D4) | i:01M9DAY736EXBAKDNK8JR477FQ |
| Subagent Codex session id (I1, O2) | Codex sends the parent id, not its own. The `parent` path from d4eb7f2b is not exercised. The subagent hook spawns a child session. | i:01M9DAZ9EMEYQSH7Y4NB45P2W5 |
| Anthropic headers, `x-claude-code-agent-id` | outside this check (Claude Code) | — |

**k:01M9BA3BK8EF4B00BQ8MQ22QF8 — network, processes, failures**

| Item | Result | Entry |
|---|---|---|
| P1, agent proxy and CONNECT | Agent proxies with the `http://` schema: the CONNECT tunnel to the API works for both ("via agent proxy" on every request). No proxy with the `https://` schema on the machine — not verified. | — |
| Read timeouts with live TLS | SSE streams ran up to 77 s over TLS without interruption. Client-side disconnect (Codex closes the connection) is handled: step `partial`, journal line without addresses. No API-side disconnect was observed. | — |
| Supervisor exit from the agent job object | In the supervisor series, `zam proxy enable` was launched from the command line and it outlived all agent processes (≈3.5 h). Run via hook (P8, cold start) — the supervisor stays alive after the hook exits. Closing the agent window with job object was not checked separately. | i:01M9DDS3YJEAH8JBCSJX42R917 |
| Hidden auto-start window | `Run` value is `conhost.exe --headless … zam.exe proxy run --background`. The post-login check requires a reboot — not performed. | — |
| After `zam update` | No update occurred during the check — not verified. | — |
| P6 — kill `serve` mid-turn | New `serve` within 0.27 s, Kimi repeated the request and completed the turn. | i:01M9DDGNX2E71VK7ZFPAK30PFD |
| P7 — reboot | Not performed: requires a reboot of the owner's machine. | — |
| P8 — port occupied | Rollback and byte-level restore — yes. Two lost Kimi sessions and a lost note — no (D7). | i:01M9DDS3YJEAH8JBCSJX42R917 |
| P9 — `disable` | `config.toml` for Codex and Kimi matches the copies byte for byte, auto-start removed. | i:01M9DDHEW1EN682ND7854P529A |
| Cold start of the hook with supervisor launch | `session-start` in full: 214–284 ms without a supervisor and 210–243 ms with one. A run adds 0–40 ms, and the bulk of the time is the network to the server. | i:01M9DDS3YJEAH8JBCSJX42R917 |

## 9. Recommendations

1. **0.0.36.x, right away:**
   - D1 — determine the response body type without `Content-Type`. Without this, accounting and the Codex snapshot through the memory proxy come out empty.
   - D2 — canonicalization without `null`.
   - D7 — failover without losing the session or notes.

   Then repeat P5 for Codex: one `codex exec` session through the memory proxy and a cross-check by `token_usage_record`.
2. **0.0.36.x, `zam init`:** talk about project trust and offer it. Codex without trust loses hooks and MCP, and the memory protocol costs a quarter of a session. Kimi without trust loses MCP. Remove the hint to call `zam hook` (D3) from the AGENTS.md block.
3. **Make the memory protocol cheaper (without the memory proxy):**
   - `session-start` digest on resume — changes only.
   - Short `zam task status` and `zam guide` replies.
   - Stop-hook hints less often.

   The goal is to shave 3–5 percentage points off Codex with hooks and up to 14 percentage points off Codex without trust.
4. **Stage 2.** "Clean memory" projection on live sessions — ×0.72–0.87 of total cost, and more on long sessions. Measure the quality of stage 2 on tasks that depend on memory: long sessions, a turn that relies on a decision from many turns back. The current stand hits the 11/11 ceiling.
5. **Still to verify live:** `https://` proxy, P7 (reload), autostart without a window after sign-in, `zam update` with a working memory proxy, parallel Kimi subagents of a single role, Claude Code.

## 10. Reproduction

`.tmp/live-m91/` directory (under `.gitignore`):
- `tools/run_session.py` — a 4-turn session, `--agent codex|kimi`, `--arm direct|proxy`, `--variant git|hooks`.
- `tools/analyze.py` — spend and P5, `tools/summarize.py` — A/B tables.
- `tools/forecast.py` — stage 2 projection, `tools/protocol_cost.py` — cost of the memory protocol.
- `tools/p6_kill.py` — P6, `tools/p8_port.py` — P8 and cold hook start.
- `tools/relay.py` — a relay for analyzing network traffic.
- `results/*.json` — per-turn estimates, `summary/` — summaries.

The sessions live in the `zam-live-m91-ledger` (`478dd1e3-a1c7-4bab-a11c-b9bb22678fac`) test solution on server 240. The agents' own journals are in `~/.codex/sessions/2026/12/09/` and `~/.kimi-code/sessions/`, and `analyze.py` and `forecast.py` are recomputed from them.

After the review, the following were deleted:
- sandbox copies (`runs/`);
- agent output streams and relay journals with request bodies (`logs/`);
- agent configuration copies (`backup/`, which contained secrets).

The figures from this report are preserved in `results/` and `summary/`.
