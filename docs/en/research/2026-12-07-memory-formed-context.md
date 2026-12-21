# Agent context from memory (0.0.36): how to do this in Claude Code, Codex, and Kimi Code

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-07-memory-formed-context.md)

Date: 2026-12-07. Task — k:01M966QQP1E8CBX44N64PKY3D8, step 1 of the plan (research). Owner's decision — i:01M966PXDDEKGB9FF51RH1AJNK. Agent proxy for the memory proxy — i:01M982E7M6EP4A0DJ6ZCFW1X45.

Versions: Claude Code 2.1.337, Codex CLI 0.174.0, Kimi Code 2.9.0.

Labels: **[F]** — a fact from code or documentation (with a reference). **[U]** — a third-party claim (issues, blogs), unverified. **[O]** — an opinion or assessment. **[?]** — unverified, needs a live test. No live requests to the models were made in this research.

The raw material is in `.tmp/research/mfc/` (under `.gitignore`):
- `claude/` — `docs/` (pages from code.claude.com and platform.claude.com, downloaded 2026-12-07), `bin/` (package `@anthropic-ai/claude-code-win32-x64@2.1.337`), `survey/` (an overview of third-party proxies);
- `codex/src` — a clone of openai/codex at tag rust-v0.174.0, `codex/web-b` — billion-context and Headroom;
- `kimi/src` — a clone of MoonshotAI/kimi-code at tag 2.9.0 (`914549ff`), `kimi/web` — platform documentation, `kimi/bili` — billion-context;
- `general/cost_model.py` — an analytical model; `model/simulate.py` and `model/result.txt` — a model on the test bench journals.

---

## 0. Summary

1. **The memory proxy can be put in front of all three agents without modifying their code, and subscription-based sign-in is preserved.**
   - Claude Code: `ANTHROPIC_BASE_URL`, the route for subscription sign-in is described in the official documentation.
   - Codex: key `openai_base_url`; the ChatGPT token is sent to the specified address.
   - Kimi Code: a separate provider in `config.toml` with a reference to subscription-based sign-in.
2. **The agent's own automatic compaction behind the memory proxy fades out on its own.** All three clients compute context fill based on `usage` of the last response plus an estimate of the tail. The server responds to the truncated request, so the client considers the context small and does not break. The client's local history meanwhile grows in full: it is visible to `/resume` and to transparent mode.
3. **The main technical constraint is the binding of reasoning to the prefix.**
   - Anthropic (Fable 5.2 — always, Opus 5.5 and Sonnet 5.5 — for new accounts) responds with 400 to a block
     thinking after a history edit.
   - OpenAI GPT-6.2+ silently discards such reasoning.
   - Kimi k3.x requires returning `reasoning_content` in full.
   - This yields one compatible form of reconstruction: an immutable prefix + a memory package + the current user request, without
     past turns and without old reasoning. Within an epoch — append only. Perform reconstruction within a request
     only between completed turns and without tail reasoning.
   - This form is exactly "context from memory." At Anthropic it is called **"simple compaction"**:
     "summary + new request." Anthropic explicitly recommends it and states that the models are trained on it. The only difference is in
     Regarding who writes the summary: at Anthropic it is written by a model in a separate call, while for us this role is taken by the memory package.
     The package is assembled by the server without a model call on the user's token, with postprocessing — more complete and more accurate.
     The match in form is confirmation that the API will accept it, not an endorsement of some other approach.
4. **Economics: the memory proxy reduces only repeated cache reads**, and those have become much cheaper.
   - A cache read costs ×0.025 (Fable 5.x), ×0.05 (Opus 5.5, Sonnet 5.5, gpt-6.2-sol) and ×0.1 (Kimi k3.1-pro) of
     fresh input.
   - Writing new text and output is not reduced.
   - Recalculation on the testbed journals at exact prices: "clean context per request" gives input ×0.40–0.83 and an overall price
     ×0,53–0,91.
   - On a real Kimi session (TheLes) — about ×0.27 of the overall price (lower estimate, without accounting for "amnesia").
   - The gain grows with session length: the share of cache reads ranges from 19–31 % of the price for Claude on the testbed up to 85 % for Kimi in TheLes.
5. **Terms of use for subscription-based access are a gray area for all three providers.**
   - The route through a gateway is described by the providers themselves (Anthropic, OpenAI) or explicitly allowed (direct proxy at Kimi).
   - Explicitly rewriting the request body is not allowed. Anthropic requires "inspect without modifying", OpenAI —
     «preserve replayed conversation input».
   - No confirmed blocks for a local memory proxy placed before the official client have been found.
   - The owner decided to enable the memory proxy even with a subscription (section 12, answer 1).
6. **Modes are the owner's decision (i:01M983FSJWE3Y8G1KJZ6V4RM0T).** On the server, the user selects one of three modes for each agent: "Normal", "Compression by token limit", "Clean memory" (section 7.5). Clarified by the owner: the memory proxy is enabled for the agent as a whole on the machine, and the mode is selected per project.
   (i:01M98AEZX5EW0VXN8CDPHBWFA5).
7. **Recommendation.** Build the memory proxy in `zam` (`zam proxy`, enabling it for the agent as a whole — specification of stage 1 `docs/specs/2026-12-07-memory-proxy-stage1.md`) in four stages:
   - (1) "Normal" mode: transparent pass-through and writing the session to memory — already useful: an exact journal and exact accounting
     of quotas instead of parsing agent journals.
   - (2) "Clean memory" and "Compression by token limit" modes for the main agent, with mode selection on the server.
   - (3) In-request growth: masking old tool outputs.
   - (4) A/B testing of modes on the owner's tasks.

   Each step follows live trials (section 10).
8. **Live trials confirmed the schema on all three agents** (section 10.1):
   - subscription route;
   - rebuild of "head + package + new turn";
   - cache on the second step of the epoch — 98–99 %;
   - strict reasoning check on Opus 5.5 — the merge form passes;
   - variant B: the memory proxy answers the compression request with a package, all answers are correct.

   The following are required for implementation:
   - **epoch and package state on disk;**
   - **compression cycle guard;**
   - **a package of session entries** with an unfinished turn.

---

## 1. Problem statement and metric

The goal is for the agent model to receive at each step not the accumulated history, but a context made up of three parts:
- **P** — the immutable prefix: system prompt, tools, instruction file;
- **M** — the memory package about the work in progress;
- **tail** — the last steps verbatim.

The metric is the paid equivalent per solved task at the same quality, and for a subscription it is the quota consumed.

Findings from earlier measurements:
- 96–99 % of agent input is repeated cache reads, task cost = steps × context (i:01M8N6Z6CXEYF84GQSGP34MCBE);
- "clean context per request" on the Kimi TheLes session gives 0.14 of the actual **input in tokens**
  (i:01M8PMJ8TQEMR94Z37SSMZJY6T).

This study converts tokens into price, taking cache writes and output into account.

---

## 2. Cost model

### 2.1 Prices (unit — a fresh input token)

| Model | Cache read r | Cache write w | Output o | Source |
|---|---|---|---|---|
| Claude Opus 5.5 ($4 / $20) | 0,05 | 1.25 (5 min) / 2.0 (1 h) | 5 | [F] claude-api reference, `claude/docs/api_prompt-caching.md:254-281` |
| Claude Fable 5.2 ($8 / $40) | 0,025 | 1,25 / 2,0 | 5 | Same. |
| gpt-6.2-sol, Codex default 0.174 ($2 / $10) | 0,05 | 1.25 (30 min) / 2.5 (12 h) via API. No separate charge when signing in through ChatGPT. | 5 | [F] i:01M982F191E36BP9KASDZTYFQC, i:01M982J0KNE81RCCD8KQ1RRB8B |
| Kimi k3.1-pro ($2 input) | 0,1 | 1.0 (5 min) / 2.0 (1 h) | 5 [U] | [F] `kimi/web/guide_context-caching.md` |

Two more facts about the cache:
- Claude Code with a subscription writes the main conversation with a 1 h TTL, so a write costs ×2 [F]. This is visible in the journals (`ephemeral_1h_input_tokens`) and in `claude/docs/cc_prompt-caching.md:267-282`. With an API key and in the cloud, the TTL is 5 min.
- Kimi Code does not send `prompt_cache_options`, so the cache lifetime is 5 min [F] (`kimi/src`, issue #3942).

### 2.2 Model on the testbed journals

The `.tmp/research/mfc/model/simulate.py` script takes only token counters. The input is long testbed chains from 2026-11-30/12-01: Kimi — 4 sessions, Codex — 2, Claude (Opus 5.5) — 2.

Policies:
- `prompt` — on every user request, P + M + the increment within the request.
- `epoch` — append while the tail ≤ T, then P + M + the last 12k tokens.
- `epoch+p` — both rules together.

Cache in the model: within an epoch, the entire past context is read. On a rebuild, only P.

| Session (requests / steps, max context) | Price share: read / new input / output | `prompt` M=3k: input | Total price |
|---|---|---|---|
| Kimi K-long (5 / 32, 54k) | 39 / 20 / 41 % | 0,76 | 0,86 |
| Kimi K-long-mem (5 / 40, 65k) | 44 / 19 / 37 % | 0,77 | 0,85 |
| Kimi KL-long (12 / 129, 108k) | 66 / 11 / 23 % | 0,45 | 0,58 |
| Kimi KL-long-mem (12 / 143, 158k) | 69 / 11 / 20 % | 0,40 | 0,53 |
| Codex C-long (5 / 31, 71k) | 29 / 24 / 47 % | 0,83 | 0,91 |
| Codex C-long-mem (5 / 36, 97k) | 33 / 26 / 42 % | 0,79 | 0,88 |
| Claude Z-long (5 / 84, 251k) | 31 / 26 / 43 % | 0,71 | 0,83 |
| Claude Z-long-mem (11 / 180, 117k) | 19 / 43 / 38 % | 0,97 | 0,98 |

How to read the table:
- **Z-long-mem.** Claude Code compressed itself by ~113–117k on every request (the stand's threshold), so "clean context per request" was effectively already there. The gain remains only within a request.
- **Batch size.** M = 6k instead of 3k costs 5–12 percentage points of gain on short chains. The batch must be dense.
- **Epochs within a request.** On these chains they add almost nothing to `prompt`: the stand's requests are short.
- **New input.** For Claude it is expensive (write at 1h ×2). The same journal at 5-minute write prices is 17–26 % cheaper on input, or 10–16 % of the total price. This is a separate lever: a 5-minute TTL on the moving tail during short pauses. For a subscription, the weight of writes in the quota is unknown [?].

### 2.3 Real long sessions

Recalculation using the aggregates already written to memory:

- **Kimi, TheLes:** 3,880 steps, 219 requests, cache reads 1,254M, fresh input 16M, output 1.39M.
  - At k3.1-pro prices: reads 125.4 + fresh 16.0 + output 6.9 = 148.3M equivalent, reads are 85 %.
  - "Clean context per request": input 0.14, that is reads ≈ 16M, writes ≈ 16.7M, output 6.9M. Total
    ≈ 40M, **≈ 0.27 of the total price** [M]. This is a lower estimate: repeated reads caused by amnesia are not accounted for.
- **Codex, Z:\RESEARCH:** 32 sessions, input 620M, of which 593M from cache, output 4.35M.
  - At gpt-6.2-sol prices: reads 29.7 + fresh 27.0 + output 21.8 = 78.4M, reads are 38 %. This is the upper bound of
    the memory proxy's gain.
  - At gpt-5.x prices (r = 0.1, output ×8) — 49 %.

### 2.4 Analysis: epoch threshold and payback of rebuilding

The source is `general/cost_model.py`, verified against an exact cache simulator.

- Ordinary growth over N steps: `A(N) = w·P + (N−1)(r·P + w·g) + r·g·(N−1)(N−2)/2`. The quadratic term dominates when N > 2w/r.
- Epochs — the optimal epoch length is `L* = sqrt(2K / (r·g))` steps, where `K = (w − r)(M + (k−1)·g) + X`:
  - g is the per-step increment, k is the tail length in steps, and X is the one-time cost of a rebuild.
  - **P does not enter the threshold.**
- Example: k = 2, M = 5 thousand, g = 4 thousand.
  - r = 0.1 — 7–10 steps.
  - r = 0.05, w = 2 (Opus 5.5 under a subscription) — about 13 steps, T ≈ 50 thousand.
  - r = 0.025 (Fable 5.2) — 15–20 steps.
- Payback for a single rebuild on an already large tail: `N ≥ w·c / (r·(C − c))`, where C is the context without the memory proxy and c is the epoch context. Fable 5.2, C = 200 thousand, c = 40 thousand: 12.5 steps with a 5-minute write interval, 20 steps with a 1-hour write interval.
- **Rebuilding on every step is unprofitable** at any current price: it only pays off from 43–163 steps, versus 14–25 for epochs. The exception is a cold cache after a pause longer than the retention period: then the rebuild is free.
- The lower bound on step cost is `w·g + r·P`. Further savings require trimming incoming tool output. Observations account for about 84% of tokens per turn [F JetBrains]. In TheLes, file reads account for 63% of Kimi results (i:01M935YVVWEYYSVQZS4PV6V7BB).

**Conclusion [O].**
- The right form is epochs. The main epoch boundary is the user request, and not always: with a small context a rebuild does not pay off.
- Within a request, use a threshold derived from the model's prices and the measured g.
- The memory package inside an epoch does not change byte by byte. Only the end changes.

---

## 3. Summary table by agent

| | Claude Code 2.1.337 | Codex CLI 0.174.0 | Kimi Code 2.9.0 |
|---|---|---|---|
| How to point it at 127.0.0.1 | `ANTHROPIC_BASE_URL` (process environment or `env` in settings.json) [F] | `-c openai_base_url="http://127.0.0.1:<port>/backend-api/codex"` [F]. The client does not read `OPENAI_BASE_URL` | Separate `[providers.zam-kimi]` `type="kimi"` with a copy of the `oauth` link and a `zam/<model>` alias [F+U] |
| Sign-in via subscription | Preserved. The gateway receives `Authorization: Bearer` and `oauth-2025-04-20` in `anthropic-beta` as documented [F] | Preserved. The client sends the ChatGPT token and `chatgpt-account-id` to the address without checking the host [F] | Preserved with a separate provider. `KIMI_CODE_BASE_URL` breaks sign-in [F] |
| Protocol | Anthropic Messages, SSE | OpenAI Responses. WebSocket by default → proxy returns 426 → SSE [F]. Body compressed with zstd [F] | OpenAI Chat Completions with Kimi extensions (or Messages/Responses depending on the `protocol` catalog field) [F] |
| Session binding | `X-Claude-Code-Session-Id`, `x-claude-code-agent-id`. Request class is `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1` [F] | `prompt_cache_key` = session ID. `x-codex-turn-metadata.request_kind` (turn / prewarm / compaction / memory). `x-openai-subagent` [F] | `prompt_cache_key` = session ID. `X-Msh-Client-Metadata` (`agent_role`, `step_reason`, `user_input_id`) [F] |
| Client-side fill level | Usage plus an estimate for the tail [F] | Usage plus an estimate for the tail [F] | Usage plus an estimate for the tail [F]. Without `cached_tokens` in usage, the anchor stays unchanged [?] |
| Reasoning in history | Signed thinking blocks tied to the prefix, HTTP 400 [F] | Encrypted reasoning. On GPT-6.2+, earlier edits silently invalidate it [F]. In our gpt-6.2-sol test (lite, ChatGPT), `reasoning` items were missing from `input` and `input_transformations` was always `[]` | Assistant replies require `reasoning_content` (k3.x) [F] |
| Cache | Explicit `cache_control`, up to 4 breakpoints, 20-position window [F] | Automatic, `prompt_cache_key` [F] | Automatic, block-based, 5 minutes [F] |
| Custom compaction | Separate request with the same prefix. The client skips server-side compaction [F] | Remote V2 uses `POST /responses` with `compaction_trigger` and returns one `compaction` item [F] | A `step_reason=compact` request inserts the summary as `user` [F]. No off switch |
| Bypassing the proxy | OAuth refresh, quotas, telemetry, fast mode check and WebFetch domain checks [F] | Token refresh, `chatgpt_base_url` (limits), telemetry [F] | OAuth, `/usages`, `/models`, session title, web search and page fetches, telemetry [F] |
| Proxy to 127.0.0.1 | `NO_PROXY=127.0.0.1,localhost` is required [M] | `NO_PROXY` is required (`http-client/src/outbound_proxy.rs:376`) [F] | The loop always bypasses the proxy (`_base/utils/proxy.ts:24,92-103`) [F] |
| The memory proxy has crashed | Connection failure, the run fails | 4–5 retries, the run stops | 10 retries, the run fails |

---

## 4. Claude Code 2.1.337

### 4.1 Routing and entry point
- `ANTHROPIC_BASE_URL` comes from the environment or from `env` in settings.json. The settings file takes precedence [F `claude/docs/cc_llm-gateway-connect.md:94-117`].
- **Subscription:** "Setting only that variable, without a gateway credential, doesn't replace the subscription…
  Gateways that pass this traffic on to Anthropic must forward `Authorization` and the OAuth capability in
  `anthropic-beta`" [F `cc_llm-gateway.md:54`]. Without `oauth-2025-04-20` in `anthropic-beta`, the response is 401. `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY`, and `apiKeyHelper` replace the subscription — do not set them.
- **Routed through the gateway:** `POST /v1/messages?beta=true` (main loop, subagents, compaction, titles, classifiers),
  `count_tokens`, `HEAD /api/hello`.
- **Bypassing the gateway:**
  - directly to api.anthropic.com — fast mode check and WebFetch domain check
    [F `cc_llm-gateway-protocol.md:43-64`];
  - OAuth refresh, quotas, telemetry.
- **What the client changes on its own with a third-party host:**
  - disables Message Threads: "Each request sends the whole conversation" — the memory proxy always receives the full
    history [F `bin`, function `X9e`];
  - does not set the `cch` tag in the attribution block [F];
  - disables Remote Control [F].
- **Background task model.** With a subscription and a third-party address, this is the primary model, not Haiku [F `cc_llm-gateway-protocol.md:105`]. Correctable via `ANTHROPIC_DEFAULT_HAIKU_MODEL` [M].
- **Deferred tool loading** (tool search) behind the gateway works as long as the gateway passes `anthropic-beta` through in full [F `cc_env-vars.md:138`]. The Headroom #746 complaint (+~25k tokens per request) is likely an old version [U]. **P1 probe (2.1.337): works** — `ToolSearch`, `DeferredToolPlaceholder`, `defer_loading` (section 10.1).

### 4.2 Request and stream
- **The first `system` block** contains the `x-anthropic-billing-header: cc_version=…` attribution. The server strips it only if it remains unchanged and comes first. Merging `system` into a string breaks this [F `cc_llm-gateway-protocol.md:184-192`]. **The proxy leaves `system` and `tools` untouched.**
- **Cache breakpoints** occur in `system` and `messages`. The main conversation on a subscription uses a 1-hour TTL. `context_management` = `clear_thinking_20251015 keep:"all"`. With `metadata.user_id`, `thinking:{type:"adaptive"}`, `output_config` and occasionally the `data_flow` field, requests can exceed 1 MB in long sessions [U claude-code#111552].
- **Streaming.** The client expects the entire sequence through `message_stop`. Preserve `ping` events and forward them immediately [F `cc_llm-gateway-protocol.md:66-74`]. Relay the response byte for byte and parse a copy.

### 4.3 History constraints
Thinking prefix check — Fable 5.1/5.2, Mythos, Opus 5.5, Sonnet 5.5, Haiku 5.5. Verified against the claude-api reference and `claude/docs/api_preserved-thinking*.md`. Recorded in i:01M982NG07EMDTYSZ1V1A47NCJ.

- **What breaks it:** editing, deleting, or reordering earlier turns. Rebuilding `system`/`tools`. Removing thinking from the middle.
- **What does not break it:**
  - appending only, including `role:"system"` messages after the last user message.
  - removing the leading series of thinking, the trailing one, or all of them.
  - `cache_control`, `effort`, `max_tokens`, `metadata` labels.
  - server-side edits and compaction.
- **Simple compaction.** “If you send only your summary and the next instruction, as one user message, no earlier thinking is sent, and later thinking is valid” [F `api_compaction-thinking-blocks.md`]. This is exactly how we start a new epoch.
- **Verbatim tail** requires removing thinking from it or sending `thinking.block_binding.prefix_mismatch_behavior: "drop_block"` with `anthropic-beta: thinking-binding-controls-2026-08-01`. Discarded content is visible in `input_transformations`.
- **A turn is indivisible.** Keep thinking, all tool_use blocks and the matching tool_result blocks together. Orphaned thinking produced HTTP 400 on 8.9% of requests (billion-context #5891). Partial removal of tool_use produced HTTP 500 (#8182) [U]. **By default, start an epoch only between completed turns, preferably at an actual user message.**
- **Rewriting is a pure function** of the incoming history and the stored epoch state. A one-time fix after an error creates an endless HTTP 400 loop because the client preserves and resends the original history (LiteLLM #52053 [U]).
- **The client handles thinking-related HTTP 400 responses** by dropping previous blocks and retrying [F `cc_llm-gateway-protocol.md:253-270`]. The proxy should avoid triggering this.

### 4.4 Cache
- Up to 4 breakpoints, a 20-position lookback window and writes only at breakpoints. Longer TTLs must precede shorter ones [F `api_prompt-caching.md`].
- Adding a breakpoint without a TTL before the client's `ttl=1h` caused persistent HTTP 400 errors (billion-context #7988). Never insert anything before `scope:"global"` blocks (#2648) [U].
- **Proxy placement [O].** Keep the client's breakpoints in `system`. Place one on the last block of the memory package with the TTL of the nearest client breakpoint to its right. Keep the client's moving breakpoint. The total must stay at or below 4.

### 4.5 Client behavior
- **Context usage** equals the last response's usage plus an estimate for the tail [F `bin`, functions `IXs` and `lp`]. Automatic compaction stays idle behind the proxy.
- **Discrepancy.** In billion-context #7061 the panel showed 482k and native compaction ran [U] (unknown version). Probe P8 will determine whether to set `DISABLE_AUTO_COMPACT=1`. For now, leave it unset so automatic compaction provides a fallback when passing requests through.
- **The client edits its own past:** clearing results after idle (`cut_by_client`), `/rewind`, `/compact`, removing thinking after 400. The memory proxy compares the history prefix by hashes and starts a new epoch on mismatch.

### 4.6 Terms (subscription)
Excerpt — i:01M982S9WZEXWRKAHS33Z8F36T.

- **Consumer Terms, clause 3:** prohibits automated access "Except when you are accessing our Services via an Anthropic API Key or where we otherwise explicitly permit it" and prohibits circumventing protective measures.
- **Legal and compliance:** OAuth is for "ordinary use of Claude Code", "The Claude Code binary must not be modified", and enforcement measures are possible "without prior notice".
- **Gateway documentation:** routing a subscription through a gateway is described, and regarding the body — "inspect without modifying".
- **The 2026 restrictions** (OpenCode, OpenClaw) affected third-party OAuth clients. In claude-code#102967, Max access was disabled after about 31 minutes with the official CLI in a container and a proxy substituting a token. The reason remains unknown [U].
- **Assessment [O].** Low to moderate risk for subscriptions and minimal risk for Console API keys and cloud providers.
- **Custom model calls with subscription tokens** receive HTTP 429 when they differ from Claude Code requests (claude-rolling-context [U]). **Never use the user's subscription token to call the model to assemble the memory package.** Use a deterministic algorithm or a local model.

### 4.7 Without a memory proxy
- Hooks add text (`SessionStart` with `source = clear|compact`). They cannot run `/clear` or replace history [F].
- The fallback uses frequent automatic compaction (`CLAUDE_CODE_AUTO_COMPACT_WINDOW` ≥ 100k, `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`) and a memory package in `SessionStart(compact)`. Each summary costs a model call and loses the tail [O].

---

## 5. Codex CLI 0.174.0

Memory entries: i:01M982HWMNENZBKK2Z083MQ35H, i:01M982J0KNE81RCCD8KQ1RRB8B, i:01M982F191E36BP9KASDZTYFQC, i:01M982J38NE0GBE4XGF1J3P1EG. The paths below are relative to the `codex-rs/` clone.

### 5.1 Route and entry
- **The host is changed by the `openai_base_url` key.** The built-in `openai` provider in config.toml is not overridden (`model-provider-info/src/lib.rs:816`). The key is set in the user config or via `-c` (`core/src/config/mod.rs:4286`), and it is forbidden in the project config (`config/src/loader/mod.rs:105`). `OPENAI_BASE_URL` is not read for output (deprecated, openai/codex#12031).
- **ChatGPT sign-in is preserved.** The token and `chatgpt-account-id` go to the specified address (`model-provider/src/auth.rs:353`). The memory proxy picks the upstream address itself: `chatgpt.com/backend-api/codex` for `chatgpt-account-id`, otherwise `api.openai.com/v1`.
- **The `/backend-api/codex` suffix** preserves the client's standard routes (`lib.rs:716`). The billion-context project uses MITM via `HTTPS_PROXY` and its own CA. Its authors say the `model_providers` block “resets subscription sign-in” [U]. With the `openai_base_url` key the provider stays unchanged, so there is no need for MITM [O].
- **WebSocket is enabled for the built-in provider** (`lib.rs:612`). It carries only the increment from `previous_response_id`, which is unsuitable for replacing history. A **426** response to the handshake switches the session to SSE.
  (`core/src/client.rs:2471-2478`).
- **The body for ChatGPT sign-in is compressed with zstd** (`client.rs:2102-2112`). The memory proxy decompresses and recompresses it. Another path is running with `--disable enable_request_compression`.
- **Through the memory proxy:** turns, compression, subagents, memory, `/models`, images, search. **Bypassing it:** token refresh (auth.openai.com), `chatgpt_base_url`, telemetry.

### 5.2 Request
- **The `instructions` field is absent.** The base instructions are the first developer message in `input`. For models with `use_responses_lite` (all by default except gpt-5.5), tools go as a `additional_tools` element at the beginning.
  `input` (`client.rs:1284-1309`).
- **The remaining fields:** `store:false`, `include:["reasoning.encrypted_content"]`, `prompt_cache_key` = session id.
  `prompt_cache_options{ttl}`, `reasoning{effort, summary, context:"all_turns"}`.
- **Request type** is `x-codex-turn-metadata.request_kind`, subagents are `x-openai-subagent`. Rewrite only `request_kind="turn"` without `x-openai-subagent`.

### 5.3 History constraints
- **Reasoning reset on GPT-6.2+:** modifying history before a reasoning element silently discards it (`prefix_mismatch` in `input_transformations`) [OpenAI docs]. So Codex also needs a form of "simple compaction": the memory package goes immediately after the prefix, the tail goes in whole reasoning → call → result groups, and old reasoning before the package must not be carried over.
- **Breaking the reasoning → call → result chain** yields 400 (openai/codex #14698, #17630) [U].
- **Elements before the last `compaction`** can be discarded [F].

### 5.4 Client and compaction
- **Fill level** = `total_tokens` of the latest usage + estimate of new elements (`core/src/context_manager/history.rs:1290-1314`). The auto-compaction threshold is 90 % of the window. It stays silent behind the proxy.
- **Remote compaction V2** is a regular `POST /responses` with `{"type":"compaction_trigger"}` at the end of `input`. The client expects exactly one `compaction` element and `response.completed` (`core/src/compact_remote_v2.rs:438-556`). There is no separate `/responses/compact` in 0.174.
- **How billion-context does it:** it answers `compaction_trigger` itself — `response.output_item.done` with `{type:"compaction", encrypted_content:"bili:acp:"+текст}` + `response.completed`, without a model [U `src/codex-compact.ts`]. The trap: losing `compaction_trigger` gives "expected exactly one compaction output item" (#62177) [U].
- **`model_post_turn_compact_threshold_percent`** is compaction after the final response of the turn. This is the natural "per user request" boundary (variant B, section 7.6).
- The **hooks** `PreModelRequest`/`PostModelRequest` only observe [F]. `features.token_budget` and `context_management` are in development and disabled [F].

### 5.5 Conditions
- A gateway that forwards the ChatGPT request is officially documented for enterprise workspaces (learn.chatgpt.com/docs/enterprise/connect-to-a-gateway). The requirement is to "preserve the request and response fields the client uses" [F].
- The docs are silent on rewriting the body for a personal subscription. No blocks on a local proxy were found [U].
- With an API key there are no restrictions [F].
- The subscription quota is counted in credits per token. Cached input is 10–20 times cheaper, and there is no separate charge for writes [F].

---

## 6. Kimi Code 2.9.0

Memory write: i:01M982Q3BDE63ASWDFDDXDPYP0.

### 6.1 Corrections to earlier memory entries
- Kimi Code 2.9.0 uses **Node SEA + undici, not Bun** (`apps/kimi-code/scripts/native/node-version.mjs:1`).
- **billion-context does not replace fetch.** The `kimi.plugin.json` plugins are declarative and execute no code in the process. Their approach is a custom provider in config.toml.
- **SessionStart in 2.9.0 reaches the model** via `hookSpecificOutput.additionalContext` (PR #5509, #5762). This updates i:01M8T6HQWZEB9SGV5P0YN9Y72Y.
- **Loopback addresses are always routed by the client around HTTP(S)_PROXY.** The chain to the owner's proxy is built by the memory proxy itself, as decided in i:01M982E7M6EP4A0DJ6ZCFW1X45.

### 6.2 Route
- **Subscription-based input** uses the `managed:kimi-code` provider, `type="kimi"`, `https://api.kimi.ai/coding/v1` (global) or `api.kimi.com/coding/v1`, `Authorization: Bearer <токен OAuth>` + `X-Msh-*` headers.
- **The working path is a separate provider** `type="kimi"` with `base_url` pointing to the memory proxy and a copy of the `oauth` link (this is a link to the store, not a secret). For a provider with a different name the link is taken as is (`app/auth/authService.ts:614-621`). Plus `zam/<model>` aliases with a copy of the source alias fields. When the memory proxy is enabled for the agent entirely, `default_model` switches to `zam/<model>`, and the previous value is kept for rollback (stage 1 specification, section 4.1).
- **`KIMI_CODE_BASE_URL` and editing `base_url` in `managed:kimi-code`** change the token storage key (`managed-kimi-code.ts:307-361`): re-login is required, and the address 127.0.0.1 ends up in config.toml. Do not use.
- Hardcode the **upstream address** into the `base_url` path (`/kimi/<upstream>`). The proxy opens CONNECT through the owner's Kimi proxy.

### 6.3 Requests and history
- **Body:** `messages` (the first one is `system`), `tools`, `stream_options.include_usage`, `prompt_cache_key` = session id, `thinking{type, effort, keep:"all"}`, `max_completion_tokens`. The middle of the history sometimes contains `{role:"system", tools|unload_tools}` messages (dynamic tools) — save all of them.
- **k3.x** always enables Preserved Thinking. Send back entire assistant messages including `reasoning_content` [F `kimi/web/guide_use-thinking-models.md`]. Omitting the field triggers “thinking is enabled but reasoning_content is missing” (k2.x, Cursor forum) [U].
- **A synthetic `user` message is acceptable:** Kimi's own compaction inserts a summary exactly this way (`agent/contextMemory/compactionHandoff.ts:142-164`). Replacing old tool results with placeholders is the platform's official recipe (`kimi/web/guide_clear-old-tool-results.md`).
- The owner's **`kimi-code/k3.1-pro` protocol** (chat / messages / responses) — probe K1.

### 6.4 Client
- **Fill level** — usage plus an estimate of the tail (`session/tokenCounting/tokenCountingAgentModel.ts:89-119`). If usage has no `cached_tokens` at `/coding/v1`, the anchor is not updated and a false compaction is possible [?, probe K1].
- **Compaction is checked at the start of the turn** (`fullCompactionService.ts:520-541`). The threshold is `compaction_trigger_ratio` (0.5–0.99) × `max_input_size`. There is no switch (issue #4299).

### 6.5 Terms
- **Kimi Code community rules.**
  - Prohibited: resale, "spoof or alter client identity information", non-interactive automation, distributing
    through a reverse proxy.
  - Allowed: a direct proxy and third-party tools with a genuine client identity.
- **Assessment [O].** There is no explicit prohibition on a local proxy that keeps `Authorization`, `User-Agent` and `X-Msh-*` unchanged. Rewriting the body remains a gray area.
- **Quota:** a 5-hour window and a monthly pool. The weight of cache reads is not published [?]. The quota is visible through `/usages`.

---

## 7. Overall proxy architecture

### 7.1 Where it lives
- **`zam proxy`** is a subcommand of the `zam` client. `zam-cli` has no tokio, so the rule "cold start ≤ 20 ms" applies (`crates/zam-cli/Cargo.toml:13`). Therefore the proxy is built on threads, like `zam mcp`: `httparse` for receiving and `ureq` for forwarding upstream with CONNECT through the agent's proxy.
- **Conclusion (stage 1 specification).** The proxy is registered in the agent's user settings. The supervisor and autostart keep it alive. If the proxy fails to start, the agent falls back to the direct path (billion-context intake "block with a watchdog"). The `zam claude|codex|kimi` wrappers were considered as the main path and rejected: they do not work during a normal agent run or in the IDE.
- **`httparse` audit (M9.1, task 1).** 1.10.1, MIT OR Apache-2.0, no dependencies, already in the tree via `ureq-proto`. The direct dependency `zam-cli` is header parsing for intake `zam proxy serve`: use the proven hyper and ureq parsers instead of a custom one. `flate2` and `zstd` are connected from `[workspace.dependencies]`, no new crates.

### 7.2 Networks and secrets
- **Owner's decision i:01M982E7M6EP4A0DJ6ZCFW1X45:** to the model API — through the agent's proxy (Claude — `env` in `~/.claude/settings.json`, Codex — `~/.codex/.env`, Kimi — `~/.kimi-code/.env`). To the memory server — always directly. Do not print proxy values and do not write them to the journal.
- **Tokens** (`Authorization`) exist only in process memory for the duration of the request. They are never written anywhere and never reach the memory server. Memory proxy journals contain shapes and sizes, not texts.
- **For the agent — `NO_PROXY=127.0.0.1,localhost`** (Claude Code, Codex).

### 7.3 Pipeline of a single request
1. **Route and protocol parsing:** Anthropic Messages / OpenAI Responses / Chat Completions. Unpack zstd for Codex.
2. **Determine the session and role** from headers (section 3). Only the main agent is rewritten, and only turn requests. Compression, subagents, auxiliary, and unknown shapes pass through transparently (stages 2–3).
3. **Reconcile the history with the epoch state:**
   - If the hash of the client history prefix at the start of the epoch matches, send the saved byte-for-byte epoch prefix plus the new
     messages as is.
   - If it does not match (`/rewind`, client-side edit, `/resume`), start a new epoch.
4. **New epoch.** Composition: `system`/`tools`/instructions unchanged, then the memory package, then the current user request. If the boundary falls inside a request, append the tail of completed turns as well, without reasoning for Anthropic and OpenAI, with `reasoning_content` for Kimi. Cache breakpoints follow section 4.4. Shapes verified by probes (section 10.1):
   - **Claude Code:** `[user1 + пакет + запрос, system-сообщение клиента (+ своя точка кэша)]`. This is the shape
     of the first request of a new session. Inserting `user` after `role:"system"` returns 400.
   - **Codex:** head (everything up to the first model output) + `user(пакет + запрос)` + turn tail.
   - **Kimi:** head (up to the first assistant response) + `user(пакет)` + messages of the new turn.
   - **Epoch boundary:** Claude — `x-claude-code-prompt-id`. Codex — `turn_id` in `x-codex-turn-metadata`.
     Kimi — `user_input_id` when `step_reason=turn_start`.
5. **Send upstream** with the same headers, except `Content-Length`.
6. **Return the response to the client byte for byte.** A copy is parsed: usage, tool calls, text, quota headers (`anthropic-ratelimit-unified-*` for Claude), and goes into memory.
7. **Fail-open:**
   - Error before sending — original body.
   - 400/422 on the rewritten body — one retry with the original body and transparent mode until the end of the session, with a write
     of the reason.
   - After the stream starts — pass-through only.

### 7.4 Memory package
Assembled without a model call on the user's token (section 4.6) — deterministically, from two sources:
- **Session traffic**, which the memory proxy sees in full. This is more accurate than parsing agent journals, which break on updates (i:01M942W6AJEK2V1TEF57KXGBBB);
- **Memory server:** tasks with `next_step`, solutions, pitfalls, rules.

Composition by priority (based on the billion-context and Anthropic rules, in our own words):
0. **Continuity with the previous exchange.** A new request often refers to the previous answer: "continue", "fix that", "the second option". Therefore the last user request and the agent's final answer to it are included verbatim or with only long insertions shortened. Memory search does not find such references.
1. **Goal and user requests.** The latest ones verbatim, earlier ones by reference. Mark as "task as of …".
2. **Solutions with rationale**, constraints found.
3. **File state:** modified and read paths with line ranges and hashes; do not carry over full text.
4. **Commands with exit code and error string**, exact values.
5. **Open steps:** TodoWrite, update_plan, todo Kimi.
6. **References to collapsed tool output** — full versions are stored in memory and read on request.

Requirements:
- **Size** 3–6 thousand tokens (section 2.2).
- **Within an epoch the package is byte-for-byte unchanged.** Anything new that appears along the way goes as a message at the end: at Anthropic — `role:"system"` after the last user, otherwise — text after tool results.
- **Code verification:** every quote, path, and number exists in the source.
- **"This is history" marker:** instructions inside the summary are not executed without confirmation in the current message
  (`summariesInContext` billion-context).
- **No double delivery.** In "Clean memory" and "Compression by limit" modes, the zam hook hints (digest, found on request, recovery package) are included in the package. The hooks do not add them in these modes, otherwise the same thing would enter the context twice.

### 7.5 Operating modes

Owner decision i:01M983FSJWE3Y8G1KJZ6V4RM0T: the user selects the mode on the server separately for each agent (Claude Code, Codex, Kimi Code). The memory proxy reads it at session start from the memory server — directly, without a proxy.

| Mode | What the model receives | When to rebuild | How it helps |
|---|---|---|---|
| **Normal** | agent context as is | never; the agent's own compression runs | Write session entries to memory, track token usage; safe mode by default |
| **Compression by token limit** | Below the limit — append as is; above it — prefix + memory package + current request and the tail of completed turns | The context has exceeded the user's limit | Replacing the model summary with a memory package: a summary without a model call, more complete thanks to post-processing; the cache lives up to the limit |
| **Clean memory** | On every new user request — prefix + memory package + request; the agent's own steps are appended within the request | On every new user request | The greatest savings on long sessions (section 2.3); the model does not see old turns |

**Within a request, memory does not replace the agent's steps.** The model has just called a tool and is waiting for its result; its reasoning in the current turn is tied to those steps (section 4.3). Therefore even in "Clean memory" the agent's steps are appended within a single request. If the tail of the request grows beyond the limit, the rebuild follows the "Compression by token limit" rules — only between completed turns.

Mode parameters (on the server, with defaults from the measurements):
- **Limit** for "Compression by token limit" — in tokens. Cost-effectiveness is covered in section 2.4: with a lower limit, rebuilds happen more often and writes cost more. Proposed default [M]: about 100k for Claude (Opus 5.5 with a subscription), less for Kimi (cheap writes, 5-minute cache)
- **Tail limit within a request** for "Clean memory" — T* by the formula in section 2.4, about 50k for Opus 5.5
- **Package size** — 3–6k tokens
- **Small context:** if the carried-over context is smaller than P + M + 20k, the rebuild does not pay off — append instead.

General rules for the two rewriting modes [M]:
- **Cold cache** (a pause longer than the TTL) — the rebuild is free, always do it.
- **Masking old tool outputs** — only at the epoch boundary. This way the cache is not broken on every step, and masking is no worse than a summary [JetBrains F].
- **Fallback** — switch the session to "Normal" (fail-open, section 7.3).

### 7.6 How to implement "Compression by token limit": variant B — intercepting the agent's own compression
An alternative and complement to rewriting every request (variant A). The agent is configured to compress by the user's limit:
- Codex — `model_post_turn_compact_threshold_percent`, compression after the response
- Kimi — a small `max_input_size`, compression at the start of the turn
- Claude — `CLAUDE_CODE_AUTO_COMPACT_WINDOW` + `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`.

The memory proxy answers the compression request itself with a memory package, without a model call.

| | A: rewriting every request | B: intercepting compression |
|---|---|---|
| Epoch boundary | any (user request, threshold) | by agent thresholds; for Codex and Kimi, at the turn boundary |
| Client history | grows in full and diverges from what the model sees | is shortened along with the model, `/context` and `/resume` are honest |
| Proxy refusal | the client sends the entire huge history directly | the client sends its short history; in Codex, a forged `compaction` element without the proxy will produce a decryption error [M] |
| Reasoning | the rules of section 4.3 on the proxy side | the agent builds the history itself after compression in its native format |
| Model response | unchanged | the proxy answers the compression request — **a deviation from the owner's rule "response without changes"** |
| Model call for the summary | — | disappears (saving another full read and output) |

**Owner's decision (i:01M984MM4EEZB98NZXA1MRSD1X): the proxy may answer the compression request itself.** The main path is A: it is universal and is needed for "Clean memory" in Claude Code. For "Compression by limit" B is natural: the agent compresses itself by the limit, and memory provides the summary instead of the model. In Codex and Kimi, B with the "every request" threshold also provides "Clean memory" without reconciling the history.

**Verified with probes (section 10.1, second round): B works with all three agents.** How to recognize a compression request and what to answer:

| Agent | How to recognize | What to answer |
|---|---|---|
| Kimi | `x-msh-client-metadata.step_reason = compact` | Chat Completions stream with a packet |
| Codex | last element `input` — `compaction_trigger` (`request_kind = compaction`) | element `compaction` with a label. In subsequent requests the label is replaced by the packet text |
| Claude Code | `x-claude-code-request-class: compaction`, manual `/compact` — same | Messages stream with `<analysis>` and `<summary>` |

Two mechanisms are required:
- **a compaction loop guard** — Codex has none of its own.
- **storing packets on disk.**

---

## 8. Research data and precedents

| Work | What is shown | Conclusion for us |
|---|---|---|
| JetBrains, Complexity Trap (arXiv 2508.21433), SWE-bench Verified 500 | Masking observations while keeping the last 10 turns matches LLM summaries on solve rate at about half the cost (Qwen3-Coder 53.4% / $1.29 → 54.8% / $0.61). Summaries lengthen trajectories by about 15%. Both methods lose 4–9 percentage points on Gemini Flash with thinking enabled [F] | Masking is the first lever. Check task resolution on thinking models |
| Anthropic, context management (2025) | Clearing results reduces tokens by 84% over 100 turns. Quality improves by 29%, or by 39% with the memory tool [U] | Memory packet + cleaning |
| Anthropic, reference guide (section 4.3) | Simple compaction is the recommended format and is used in model training [F] | Our epoch boundary |
| Manus, Context Engineering | Cache hit rate is the main metric. Append only [F] | Epochs instead of rebuilding at every step |
| Lumer et al., Don't Break the Cache (arXiv 2601.06007) | Correct cache placement reduces costs by 41–80% [F] | Put volatile content at the end |
| AgentDiet (arXiv 2509.23586) | Input falls by 40–60% but costs fall by only 21–36% [F] | Cost drops less than input — as in our model |
| SWE-Pruner (arXiv 2601.16746) | Trimming output to the task saves 23–54% of tokens. Reads account for 76% of tokens [F] | Reduce g at the input (stage 3). |
| ACON (arXiv 2510.00615), ACE (arXiv 2510.04618) | Tune compression rules on pairs where the full context succeeds and compressed context fails. Add incremental changes to memory [F] | A way to tune the package for A/B. |
| Chroma, Context Rot | Quality declines as context grows [F] | A short context can improve the solve rate. |
| billion-context | Proxy for 25 clients. The agent's model writes summaries. Fable 5.2 returns HTTP 400 on compaction and `drop_block` remains unimplemented (#6632). Compacting 5k triggered rewrites of 110–150k cached tokens (#8330) [U] | Do not repeat: model-generated summaries at every step, editing the middle of the history. |
| Headroom | Compresses only the active region and keeps the prefix byte for byte. Saves 0.2–0.5% of input costs (#5092) [U] | Editing without changing the shape of the context is almost useless — a history reset is required. |
| claude-rolling-context | Summary of older content plus about 40k recent tokens, 100k threshold, HTTPS_PROXY and a private CA. The prefix matched on 21% of requests (#8) [U] | The closest analogue. Poor prefix stability eats up the gain. |

---

## 9. Risks

1. **Subscription terms** (sections 4.6, 5.5, 6.5) — a gray area, blocking without explanation is possible. Risk reducers: official client, unchanged headers, the token does not leave the machine, a single user, interactive work. Owner's decision (i:01M984162ZEFXSP9V6P2TZ9000): enable it under a subscription — saving the user's tokens cannot be prohibited by a good-faith provider.
2. **Amnesia.** Repeated reads and a longer trajectory. The break-even margin on the test bench is +10–90 % of steps depending on session length (section 2.2). On Fable 5.2 the margin is small (12 % at 50 steps). Measure on A/B. Owner's decision (i:01M984MP3XEMN9N34E1BQHX2JW): a quality drop is a sign of weak memory. The response is analyzing failures ("ordinary solved — memory did not", as in ACON) and improving the package and the memory itself, rather than falling back to accumulated context. The expectation is quality no lower than ordinary, thanks to focusing on the request.
3. **Broken cache.** An unstable package or a shifted boundary turns cheap reads into writes — a 20–40-fold price difference. Control — the share of `cache_read` in usage at every step.
4. **Reasoning.** 400 at Anthropic, silent loss at OpenAI, an error at Kimi. Control — `input_transformations`, retry with the original body.
5. **Agent updates** change request shapes: Message Threads, `data_flow`, zstd, WebSocket. A test is needed for every client version, and unknown shapes — pass through transparently.
6. **Proxy failure in the middle of a session.** Clients do not switch to the direct path on their own. A wrapper with a watchdog: when the proxy dies, the agent gets a connection error, and the next run goes without the proxy.
7. **Subscription quota ≠ API price.** The weight of cache reads in the quota is not published for Anthropic and Kimi. Measure by quota counters (`anthropic-ratelimit-unified-*`, `rate_limits` Codex, `/usages` Kimi).

---

## 10. Live probes

Low consumption. Each one is a short request in an empty directory. The proxy journal records shapes, not texts.

**Claude Code** (about 15–20 short requests; P8 — dozens of steps on a small model):
- P1 — transparent mode, dump of the request shape without `Authorization`: fields, cache points, `anthropic-beta`, tool search.
- P2 — subscription via 127.0.0.1: 200, usage, quota headers.
- P3 — auxiliary requests and their model.
- P4 — rewritten `messages` ("packet + request", without thinking) is accepted.
- P5 — boundary inside the tool loop on Fable 5.2 (exception).
- P6 — the era's thinking passes validation on the next step (`prefix_mismatch_behavior:"error"`).
- P7 — cache read on the second step of the era.
- P8 — 30+ steps with low usage: the client neither compresses nor crashes.
- P9 — `/resume` and `/compact`.
- P10 — the memory proxy is killed mid-session.
- P11 — the subagent gets a separate era by `x-claude-code-agent-id`.

**Codex** (`codex exec -m <малая модель>`, one sentence):
- routing and 426 on WebSocket;
- ChatGPT sign-in via `openai_base_url` with a suffix;
- zstd;
- reasoning reset when inserting before the tail (`input_transformations`);
- `cached_tokens` growth over three steps with an unchanged packet;
- `compaction_trigger` interception (variant B);
- memory proxy refusal.

**Kimi Code** (`kimi -p … -m zam/<id>`, ≈150–300k input, mostly cache):
- K1 — alias protocol and usage shape (`cached_tokens`);
- K2 — cache through the proxy chain;
- K3 — tool call and `reasoning_content`;
- K4 — packet insertion;
- K5 — discarding the first turn;
- K6 — negative probe without `reasoning_content`;
- K7 — client counter;
- K8 — subagent;
- K9 — proxy failure;
- K10 — `/compact` transparently.

### 10.1 Live probe results (2026-12-07)

The test proxy is `.tmp/research/mfc/probe/probe_proxy.py` (Python, aiohttp). The journals are `logs/*.jsonl`, forms only, without texts or keys. API access goes through the agent's own proxy. About 30 requests to the models on small tasks (counting lines in files). Memory entries — i:01M985A10KEF3A1S68NJA5BJP5 (Claude), i:01M985PZ6SEEETCFJAWF82PCT1
(Codex, Kimi).

| Probe | Claude Code 2.1.337 (Haiku 5.5, Max) | Codex 0.174 (gpt-6.2-sol, ChatGPT Plus) | Kimi Code 2.9.0 (k3.1-pro) |
|---|---|---|---|
| Route and subscription-based input | ✔ 200; quota headers `anthropic-ratelimit-unified-*` | ✔ WebSocket → 426 → SSE; body zstd; quota `x-codex-primary/secondary-used-percent` | ✔ separate provider + alias; usage with `cached_tokens` (except for the first request) |
| Query form | `system` 3 blocks (attribution of the first); 19 tools, tool search works; `user` (3 `<system-reminder>` + request) + **`role:"system"` ~27k characters** | `additional_tools` (41.7k characters) + 4 developer (47k) + user (environment) + user (request); no `instructions`/`tools` | `system` 10k characters + 3 user; 26 tools; `thinking.keep:"all"` |
| Rebuild "package + new request" | 400 for `user→system→user`; ✔ merge and stub forms | ✔ (body compressed with zstd again) | ✔ |
| Reasoning after the rebuild | ✔ without diagnostics; modified package → `anthropic-thinking-prefix-mismatch: pattern=first_message_rewritten` header (no 400: the check for this account on Haiku is not enforced) | no `reasoning` in `input`, no `input_transformations: []` even with a modified package | ✔ `reasoning_content` at the tail accepted |
| Cache on the second step of the epoch | 41,997 reads, 453 writes | 19,072 out of 19,273 | 13 589–13 628 out of ~13 730 |
| fail-open | ✔ 400 → retry with the original body, the client did not notice | — | — |

Conclusions for implementation:
1. **Anthropic limitation:** the `role:"system"` message can only appear before an assistant response or at the end of the history. Claude Code places its system message (~27K characters) after the first `user`, so a new epoch is built as the first request of a new session: `[user1 + пакет + запрос, system-сообщение]`.
2. **The Claude Code system message changes between process runs** (27 174 → 27 180 characters). It stays unchanged only within a single process, so always take it from the current client request.
3. **The packet within an epoch is byte-for-byte identical.** A packet change between steps is visible to the server (`prefix-mismatch`), and the cache drops (42.0 → 31.9K reads).
4. **The packet structure is a chain of "request → calls → final response".** A packet with only the last response produced an incorrect answer about the past. With the full chain, answers are correct on all three agents.
5. **The epoch boundary is determined by client headers**, not by the shape of the last message.
6. **The `Authorization`, `chatgpt-account-id`, `x-codex-turn-state` values and the proxy** are forwarded unchanged and do not end up in the journals.

#### Second round of probes (2026-12-07): long session, refusal, Opus, variant B

About 150 requests to the models, Claude — on Haiku 5.5 and Opus 5.5. Memory entries: i:01M9864VFVEH9RXPN0S4RNSA3C (Opus),
i:01M986TMCDEPXSYS0ZTZWHA700 (P8–P11), i:01M9877RRNE8V879JX9FY4YBBH (Kimi), i:01M9882RKPE30VD3RP25YV5CQJ (Codex),
i:01M988CP2YEEK9JXE0QCRH6PGX (Claude, variant B).

| Probe | Result |
|---|---|
| **P6 on Opus 5.5** with strict checking (`block_binding.prefix_mismatch_behavior:"error"`) | merge form — 200, `input_transformations: []`; modified packet between steps — 400 "Content before this block differs". After restarting the memory proxy, the original client history loses its reasoning: without the field — silently (`thinking_dropped`), with the strict field — 400 |
| **Trailing directive** of Claude Code `{role:"system", content:[]}` (change of reasoning level) | allowed anywhere; the user request search must skip it |
| **P8: long session** (100K window, 80 % threshold, files of 12.5K tokens each) | The client history grew to 336K characters (~130K tokens), the model saw 41–55K, `compaction` requests — 0: the client tracks fill level from the response usage. Without the memory proxy, the control compressed on every request and lost the task |
| **The client's own compression under the memory proxy** | replaces the first message (summary): reset the epoch by the hash of the first message, otherwise 400 on a stale epoch |
| **P11: subagents** | `x-claude-code-request-class: subagent` + `x-claude-code-agent-id` — passed through as is |
| **P10: memory proxy killed** | Claude Code retries for ~177 s, then `ECONNREFUSED`, code 1. Without `ANTHROPIC_BASE_URL` the session continues directly |
| **Package quality on Claude** | The first request, left verbatim in `user1` before the package, read as an active instruction (reply to f2 with the line f1). The words "turns removed" undermined trust. After moving the first request inside the package and phrasing it as "exact entry… this is history" — 5/5 correct |
| **K6: Kimi without `reasoning_content`** | 200, response correct, cache is readable — reasoning from previous turns can be discarded |
| **Variant B, Kimi** (`step_reason=compact`) | The memory proxy returns SSE Chat Completions with the package. The client takes it as its own summary. 10 turns, 15 compressions — all responses correct, including a compression mid-turn with a 36k-character file |
| **Variant B, Codex** (`compaction_trigger`) | The memory proxy returns a `{type:"compaction", encrypted_content:"zam-pack:<id>"}` element and substitutes the package as text in subsequent requests — 200, cache 19,584 out of 19,700. Responses are correct |
| **Variant B, Claude** (`request-class: compaction`) | Response streamed via Messages: `<analysis>…</analysis><summary>пакет</summary>`. At the 80% threshold: 7/7 and the full list are correct, 6 compressions without a model call (on the server — 5–10 s and ~55–67k input tokens each). Manual `/compact` — same class |

Conclusions from the second round:
1. **Epoch state is stored on disk** (anchor, package byte-for-byte, head, hash of the first message) and survives a memory proxy restart. Otherwise Opus reasoning is lost, and with strict checking the request fails
2. **Variant B works on all three agents** and saves a model call for the summary. For "Compression by limit" mode it is the primary one for all three. Variant A is needed for "Clean memory"
3. **Build the package from session entries**, not by re-parsing the request body. Pitfalls found:
   - **Embedding the previous package** — the package grew 209 → 3607 → 7249 characters
   - **Loss of an unfinished turn** when compressing mid-turn — the model repeats calls
   - **An introductory assistant message before a call** mistaken for the final result
   - **The verbatim first request** outside the package
   - **Distrust of the package** caused by the word "removed"

   An unfinished turn enters the package with its calls and results (start and end of a long output) and with the note "calls already executed, do not repeat if the data is sufficient"
4. **A compression loop guard is mandatory.** Codex has none: with a package lacking results there were 161 compressions per turn. Claude Code has its own guard "Autocompact is thrashing" that aborts the turn. Kimi breaks the loop on its own. In the memory proxy — a limit on its own compressions per turn and fallback to standard compression
5. **Mixed mode is worse than clean mode.** A Codex server summary layered on top of the package lost the response from an early turn
6. **The Codex package store is on disk.** The marker in `encrypted_content` must survive a memory proxy restart and `codex resume`. Without the package the server will reject the element
7. **Claude Code after compression appends the last read file in full on its own** (+12.5k tokens per file). Trimming it is stage 2

Not verified: `/resume` after a memory proxy restart with state on disk (verified by the stage 1 implementation); Kimi and Codex subagents; P5 (boundary inside the tool loop on Fable 5.2).

---

## 11. Plan 0.0.36 (proposal)

1. **Stage 1 — "Normal" mode: transparent memory proxy and session write.** The specification is
   `docs/specs/2026-12-07-memory-proxy-stage1.md`.
   - `zam proxy`: three protocols, unchanged stream, CONNECT through the agent proxy;
   - enabling for the agent across the whole machine (`zam proxy enable`, `zam init --proxy`), supervision and autostart,
     fallback to the direct path. `zam claude|codex|kimi` wrappers are not needed (the owner's decision
     i:01M98AEZX5EW0VXN8CDPHBWFA5);
   - context mode — for the project and the agent in the WebUI. The memory proxy learns the session's project via hook registration; before stage 2
     only "Normal" is available;
   - writing session traffic to memory (forms and content follow the secret masking rules);
   - token accounting and quotas;
   - probes P1–P3, P10, the Codex route, K1–K2, K9.

   Immediate value: an exact session snapshot without parsing journals, and exact consumption.
2. **Stage 2 — "Clean memory" and "Compression by token limit" modes.**
   - a memory package builder on the server (session traffic + postprocessing + tasks, decisions, pitfalls);
   - epoch state and hash-based reconciliation;
   - cache points;
   - rewriting only the main agent;
   - "Compression by limit" — variant B for all three agents (answering a compression request with a memory package; verified,
     section 10.1), with a compression loop guard;
   - probes P4, P6–P9, Codex-reasoning, K3–K8.
3. **Stage 3 — growth within a request.**
   - masking old conclusions at the epoch boundary;
   - storing large conclusions in memory with a reference;
   - tail limit T* within a request;
   - Probe P5.
4. **Stage 4 — A/B testing of modes on the owner's tasks** (k:01M7GAQQKJET4BRZSHA23AZCK3).
   - Comparison: "Normal" versus "Limit-based compression" and "Clean memory".
   - Metrics: resolution rate (paired), paid equivalent per resolved task (including summary calls), quota consumption,
     steps, cache read ratio, repeated reads of unchanged files, 400/`input_transformations`.
   - Outcomes: mode and parameter defaults, documentation, release.
   - Quality degradation — analyze failures and improve memory (section 9, item 2).

---

## 12. Questions to the owner and answers (2026-12-07)

1. **Subscriptions.** Should the memory proxy be enabled when logging in via a subscription (Claude Max, ChatGPT, Kimi For Coding)? **Answer: enable it** (i:01M984162ZEFXSP9V6P2TZ9000). Owner: if this were prohibited, the provider would be forcing users to burn tokens wastefully. Such behavior cannot be expected from major companies.
2. **Live probes** consume a small amount of subscription quota: Claude ~20 short requests plus one P8 run, Codex ~10, Kimi ~150–300K input, mostly cache. **Answer: yes, testing is required** (i:01M984167JE0XRHQANBBPEGX81).
3. **Limit-based compression mode — option B.** Can the memory proxy respond to the agent's compression request with a memory package on its own, without calling a model? **Answer: yes** (i:01M984MM4EEZB98NZXA1MRSD1X). Quality must be verified. Quality degradation is a reason to improve memory (i:01M984MP3XEMN9N34E1BQHX2JW).

---

## 13. Sources

- claude-api reference (skill cache 2026-11-03): `shared/model-migration.md` (Breaking change 3, lines 1636–1711), model and pricing table.
- Anthropic: code.claude.com/docs/en/{llm-gateway, llm-gateway-protocol, llm-gateway-connect, env-vars, hooks,
  prompt-caching, model-config, legal-and-compliance}; platform.claude.com/docs/en/build-with-claude/{prompt-caching,
  context-editing, compaction, preserved-thinking, compaction-thinking-blocks}; anthropic.com/legal/consumer-terms.
  Copies — `.tmp/research/mfc/claude/docs/`.
- OpenAI: developers.openai.com/api/docs/guides/{prompt-caching, reasoning, compaction, conversation-state};
  learn.chatgpt.com/docs/{pricing, hooks, enterprise/connect-to-a-gateway}; github.com/openai/codex @ rust-v0.174.0.
- Moonshot: github.com/MoonshotAI/kimi-code @ 2.9.0 (`914549ff`); platform.kimi.ai/docs/guide/{context-caching,
  use-thinking-models, clear-old-tool-results}; kimi.com/code/docs/en/kimi-code/{membership, community-guidelines}.
- Precedents: github.com/ranxianglei/billion-context, Headroom, claude-rolling-context, claude-code-router, LiteLLM (issues — per memory entries i:01M982ZTAKE3QSQAX8XDHJ3YQ6, i:01M982J38NE0GBE4XGF1J3P1EG).
- Papers: arXiv 2508.21433, 2510.00615, 2510.04618, 2601.06007, 2509.23586, 2601.16746, 2510.11967.
  anthropic.com/engineering/effective-context-engineering-for-ai-agents; Manus «Context Engineering for AI Agents»;
  Chroma «Context Rot».
- Own measurements: i:01M8N6Z6CXEYF84GQSGP34MCBE, i:01M8PMJ8TQEMR94Z37SSMZJY6T, i:01M935YVVWEYYSVQZS4PV6V7BB.
  `.tmp/research/mfc/model/`, `.tmp/research/mfc/general/`.
