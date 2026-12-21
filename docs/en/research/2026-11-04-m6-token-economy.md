# M6. Token savings — research

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-04-m6-token-economy.md)

Date: 2026-11-04. Branch `m6-token-economy` (from `main` v0.0.9-m5.6, specification v1.22). Stage specification —
`docs/specs/2026-11-04-m6-token-economy.md`.

> **After M5.7 (specification revision 4, 2026-11-04).** Branch rebased onto `main`
> v0.0.10-m5.7 (specification v1.23). Numbers shifted: `0.0.11-m6` version, instruction block v7, migration
> `0025`, moved into specification v1.24. The `### Идеи` section is included in the TS-2 measurements (owner response "Ideas"-5,
> specification §3.3). Added a session snapshot (decision baton-1, specification §8a). Below "block v6"
> is read as "new block M6", that is v7.

> **Revision 2 (2026-11-04)** — based on the owner's decisions and the specification review. Changed:
> - **Owner's principle — "quality matters more than tokens."** Completeness takes priority, savings come
>   second. If the 30 % target cannot be achieved without loss of quality, the output is not trimmed, and the actual result is
>   reported instead.
> - **Rejected by the owner:**
>   - Short links — full ids remain everywhere;
>   - Focused reading by default — only on the agent's explicit request, L2 as the default;
>   - `(seen)` without text on repeated reads — text is always returned, with a marker.
> - **Date in the card** — `yyyy-MM-dd HH:mm:ss` strictly in UTC.
> - **Recalculated** the database figures and the expected effect (§2.2, §5). The goal is 30 % on TS-1 under these decisions.
>   **Most likely will not be reached**: the estimate is −9…−19 %.
>
> The original text of the variants is kept for history, the decisions are marked in §5.

M6 goal per specification §19: "tune budgets and card format based on M4 measurements, build an eval set with queries to `gotcha`/`failure` beyond the ceiling and compare view-boost variants, build a set with domains and select `boost_area` (owner's answers to M3 items 16–17)". Criterion: "token spend on a typical scenario reduced relative to M4 (goal ≥ 30 %) at the same answer completeness".

Source reliability markers: **[P]** — verified against the primary source in this work, **[S]** — from secondary sources or an abstract, **[U]** — from memory, unverified. Original measurements are marked **[measurement]** and are reproduced by the `.tmp/m6/tok_probe*.py` script. The `.tmp/` catalog is not in git, the methodology is described in §2.3.

---

## 1. What was deferred to M6 by earlier stages

Sources: `docs/plans/*-log.md` journals, specification, specs and research. Items are grouped by topic.

| # | What | Source | Status |
|---|---|---|---|
| 1 | Build a `gotcha`/`failure` set beyond the ceiling, compare view boost 1.05 against the "view boost only without contradicting a more reliable entry" variant. | M3, item 16, owner's response 2026-10-26 | Required (line §19) |
| 2 | Set with scopes: entries with scopes, queries with the current scope, including "answer in a different scope". Tune `boost_area` by measurement. 1.10 remains before this | M3, item 17, owner's response 2026-10-26 | Required (line §19) |
| 3 | M6 baseline: from the naive path on first access or per session with repeats | M4, "Clarify with the owner", item 12 | **No response** |
| 4 | `post_tool` coverage threshold: `⌈n/2⌉` instead of `⌈n/3⌉`. Precision +0.145, quiet +0.250, but the lower bounds of the intervals equal 0. Decide in M6 on the extended set | M4, items 11 and 21 | No response |
| 5 | The `brief` response takes 962–1159 tokens against `budget_tokens` 800, a difference of about 40%. "Examine in M6" | `eval/results/2026-10-28-m4-summary.md`, §6 | Examined in §2.2 |
| 6 | M6 reserve: read L1 or sections instead of L2, smaller cards | M4 summaries, analog overview | — |
| 7 | `recall.prompt_min_score` (0.6) is not comparable with a server without a model: with FTS-only, `brief` is almost always empty. A separate threshold is needed for `degraded` | M4.5, final review, M-9. M5 journal | No response |
| 8 | Accounting for issued tokens (`session_tokens`) starts from M4.5. Analysis of "value by task outcome" and agent A/B "with memory / without" | Specification §10.8. M4.5 specification §9.5. memory-gaps item 11 (owner's decision 2026-10-28) | Build exists, analysis does not |
| 9 | Digest: only a pointer line to the code map (≤ 80 tokens). Expand based on agent A/B | M5.6, §15 item 4, question 4 | Awaiting confirmation |
| 10 | "Diff impact" in the `checkpoint` hook: changed nodes → neighbors at 1 step → knowledge | M5.6, research and "Deferred" journal item 10 | — |
| 11 | Agent-driven A/B comparison of "with vs. without". Vector search over code only if the A/B test demonstrates the need. | M5.6, specification §14 | — |
| 12 | Attachments lose to notes on merge: recall@5 is 0.733 versus 0.978 among attachments alone. Tune the attachment channel weight in RRF and the fragment size. | M5, question 7 | No response |
| 13 | Normalize date formats in FTS queries. | M5, question 10 ("in M6?") | No answer. Not related to tokens. |
| 14 | OCR as a separate stage or in M6. | M5, question 6 | No answer. Not related to tokens. |
| 15 | Digest as an index of "id · type · title · ~N tok" with expansion by id. Deterministic digest for hint caching. Holdout control group. | Analog overview 2026-10-28, items 8, 11, 25 | Proposals |
| 16 | Agent-suggested Rules candidates. | M4.5 specification, line 420. memory-gaps item 7. | Not related to tokens. |
| 17 | Compatibility with rtk (command output compression — external tool). | Analog overview, item 15 | Verify |
| 18 | Write timeline (temporal and session neighbors), trigrams, and typo tolerance in FTS for `post_tool`. | Analog overview, items 18 and 26 | "Eval only" |

Items 13, 14, and 16 are not related to token savings. In the specification they are listed as questions for the owner with a recommendation to move them to M7.

---

## 2. Where tokens are currently spent

### 2.1. Mechanism map

In the table, "budget" means the limit that the server or client observes when issuing. "Counter" is what measures that limit. `count_tokens` from `zam_store` is the chunker counter: with a loaded model it is the exact bge-m3 tokenizer (`zam_ml::BgeTokenCounter`), without a model it is `ApproxCounter` ⌈2·characters/7⌉ (`crates/zam-markdown/src/chunk.rs:65`).

| Mechanism | Where it is set | Default | Counter and what is included | Note |
|---|---|---|---|---|
| `POST /search` `mode=brief` | `DEFAULT_BUDGET_TOKENS` constant (`crates/zam-server/src/api/search/mod.rs:254`). Not configurable in the config | 800, `top_k` 10 | `pack_items` (`mod.rs:1362`) counts only `path + имя файла + heading_path + фрагмент`. The `n:<id>` link, score, `rev`, date, age and `~N tok` are **not included** in the budget | Reason for the overrun of about 35–40 %, §2.2 |
| Card fragment | `zam-store/src/search.rs:84–86` | FTS `snippet(…, 16 токенов)`, otherwise 160 characters | — | 1–2 lines, about 40 bge-m3 tokens [measured] |
| `mode=chunks` | the same request budget | 800, on the naive eval path it is 4000 | sheet text is in the budget, marks `session_seen` | — |
| `skip_seen` | §9.3 | `true` | for a goal issued in the same revision, `(seen)` is written instead of a fragment | is not reset after compact, §2.4 |
| `POST /read` | `[read] budget_tokens` (`config.rs:1128`), `max_items` | 1500, 20 items | server counter. `### n:<id> … rev<N> · ~<T> tok` header per item, `~N tok` summary line | levels L0/L1/L2/`section`/`outline`/`since_rev`/`if_rev` already exist |
| L0 / L1 | Specification §8.3, `PREFIX_L0_MAX_TOKENS` | L0 ≤ 50, L1 ≤ 300 | — | L1 is the table of contents and the key sentence of each section |
| `POST /cache` (digest) | `[cache] summary_tokens` | 600 (more is 413) | — | Echo of the REST JSON response (request fields, sources, `ref` of the form `c_<id>`) is **804 tokens** on average across 19 eval M4 calls. The `memory_cache_put` MCP response is a single line, about 50–60 tokens |
| Digest cache (step 0) | `[cache]` | No more than 2 digests as the first elements, thresholds 0.92 and 0.80, TTL 30 days, LRU 2000 | — | A repeated question costs about 1020 tokens: the digest and the remaining cards |
| Digest `session_start` | `[recall] digest_tokens` (`config.rs:1139`) | 1500 | `pack_sections` (`zam-search/src/recall.rs`). Sections by priority: notifications, tasks, answers, questions, environment, Rules (L1 of each, up to 20 notes of ≤ 200 tokens — `RULES_MAX`, `RULE_L1_TOKENS`), glossary, verified commands, code map line, solution L1 (up to 10 roots), gotcha/failure, revisit, changelog (5 each — `DIGEST_ENTRIES_MAX`) | `session_seen` is not filtered: after `/compact` it is needed in full |
| Recovery package (`recovery`, `compact\|resume`) | `[recall] recovery_tokens` | 2000 | Tasks, answers, solutions from `RECOVERY_DECISIONS_DAYS`, then the digest | — |
| `prompt` (hook `UserPromptSubmit`) | `PROMPT_MAX` 3, `TERM_HINTS_MAX` 2, `SNIPPET_TOKENS` 60, `recall.prompt_min_score` 0,6 | 0–3 hints and up to 2 terms | `ZeroAIMemory: <title> [<kind>, <certainty>] — i:<id>` line and a fragment of up to 60 tokens | Once per session (`session_seen`) |
| `post_tool` (error) | `POST_TOOL_MAX` 3 | 0–3 | — | Repeats on every error (by design) |
| `pre_tool` (locally) | `zam-cli/src/cmd/hook/pre_tool.rs` | Once per session per write | Tokens accumulate in `cache/tokens-<session>.jsonl` (⌈2·characters/7⌉) | — |
| Knowledge about a file (`post_tool` Read, locally) | `FILE_ITEMS_MAX` 3, `TITLE_MAX` 120 | Once per session per file | Same. | — |
| Error repeat, session journal | `LOOP_AT` 3 | Once per fingerprint | — | — |
| `checkpoint` (Stop) | `REMINDER` (`checkpoint.rs`) | One reminder per session | About 80–110 tokens | — |
| Package for subagent `brief` | `[recall] brief_tokens` | 800 | Sections: L0 rules, solutions, terms, pitfalls, files, `### Код` (`code.brief_tokens` 150) | Duplicates are not filtered out: the subagent has its own context |
| Code map line in the digest | M5.6 §10 | ≤ 80 | — | `code.map_tokens` 1000 — only on request |
| Hook output limit | `zam-cli/src/cmd/hook/output.rs` | Claude Code 9000 characters, Codex 7500 bytes | — | Claude Code truncates output at 10,000 characters and saves the rest to a file that the model does not read [P] |
| MCP responses | `mcp/tools.rs`: Markdown by default, `with_tokens` appends `~N tok` | — | Server counter | — |
| MCP tool descriptions and `initialize` | `mcp/tools.rs` (11 tools), `mcp/mod.rs:87` | About 5.7 thousand characters of descriptions and 14 thousand characters of schemas (by source, Russian text) | — | Recurring cost per session, although Claude Code loads MCP tools on demand (tool search) [S] |
| Instruction block v5 | `agent_setup/templates.rs`, test ≤ 500 tokens | 431–478 tokens with bge-m3 | — | It lives in CLAUDE.md, that is, in the system prefix, and is cached by the provider |
| `zam guide` protocol | `agent_setup/guide.{ru,en}.md` | 27.7 and 19.7 thousand bytes | — | on demand |

**Delivery accounting** (specification §10.8). `/recall` adds the number of non-empty `text` from `tokens` to `session_tokens(session_id, event)`. Local hooks send their count in a batch in `POST /sessions`. `GET /sessions/{id}` returns `tokens: {event: {calls, tokens}}`. Delivery via `/search`, `/read`, and MCP **is not included in `session_tokens`**: the table counts only hooks and `/recall`. This is not enough for a session report (see specification §8).

### 2.2. M4 baseline step by step and the distortions found [measurement based on M4 JSON]

The source is `eval/results/2026-10-28-bge-m3-int8-tokens.json`: 20 scenarios, bge-m3 tokenizer.

| Path, step | calls | mean | min | max |
|---|---|---|---|---|
| (a) `search brief` | 20 | 1083 | 962 | 1159 |
| (a) `read` (L2, budget 4000, 2.1 sources on average) | 19 | 1977 | 112 | 3843 |
| (a) `cache put` (REST JSON response) | 19 | **804** | 432 | 954 |
| (b) `search brief` with cache digest | 20 | 1020 | 928 | 1165 |
| (c) `search chunks 4000` | 20 | 3090 | 2052 | 4006 |

M4 summary: (a) — 3725 per scenario, which is 120.6 % of (c) [100.4…143.3 %], (b) — 33.0 % of (c).

Three distortions were found. All of them matter for a fair M6 criterion.

1. **Path (a) measured something other than what the agent sees.** `xtask/src/eval/tokens.rs` calls REST, and `POST /cache` echoes the JSON response — 804 tokens on average across 19 calls. The agent works through MCP, and `memory_cache_put` returns a single line "Digest c_… saved: "…" · N tok · k sources · fresh" — about 50–60 tokens (`mcp/tools.rs:820`, length depends on the request).

   The means must be divided by 20 scenarios, since there was no `cache put` read in s-10. Per scenario: `brief` 1083, `read` 1977·19/20 ≈ 1878, `cache put` 804·19/20 ≈ 764. The sum 3725 matches the M4 total. In the agent view, the base is ≈ 1083 + 1878 + 52 ≈ **3000 tokens per scenario**, about 97 % of the naive path. The echo the agent never sees is about 710–730 tokens per scenario (726 with a 40-token MCP line).

   Simply correcting the methodology gives about −19 %, but this is **not a saving**. M6 must be compared against the base remeasured with the same methodology (specification §3.3).
2. **`brief` budget overrun** — 1083 against a budget of 800, about +35 %. `pack_items` counts the card cost without the link, score, revision, date, age, and `~N tok`, and these make up most of the header (§2.3). The server budget turns out to be a "limit on fragments" rather than a "limit on output".
3. **Completeness of (a) is indirect.** It currently means "the expected sources were found in the cards and read without truncation", not "the facts of the answer were delivered". This means M4 cannot verify "the same completeness" under partial reads (L1, section, focus), since a partial read is by definition "incomplete". Factual completeness (snippets) is needed, see §4.7 and specification §3.2.

### 2.3. Card field cost [measurement]

Methodology. Python 3, `tokenizers` 0.22.2, `target/models/tokenizers/bge-m3-int8` tokenizer. `tiktoken` 0.12.0 `o200k_base` is used as a proxy for the LLM tokenizer, since the Claude tokenizer is closed and can only be measured through the `count_tokens` API. The corpus is `eval/corpus`: 93 ru notes and 89 en.

**Corpus.** The "bge-m3 / ApproxCounter" ratio by median: ru — 1.076 (0.83–1.29), en — 1.038 (0.78–1.36). The "o200k / ApproxCounter" ratio: ru — 1.044, en — 0.870. One bge-m3 token corresponds to 3.24 characters in ru and 3.37 in en. Consequences:
- for text, the approximate counter is off by ±25 %,
- for identifiers and numbers it underestimates by 2–2.5× (table below). Hooks and the server without a model count their own output as noticeably less than it actually is.

| Fragment | bge-m3 | o200k | ApproxCounter | characters |
|---|---|---|---|---|
| `1. n:<id> Knowledge/ru/… › Причина › Как проверить  [0.82] rev7 · 2026-10-10 · 3 дн. назад · ~340 tok` note card header | **60** | 65 | 43 | 148 |
| `2. i:<id> insight/gotcha «…»  [0.77] active · hypothesis · 3 дн. назад · ~120 tok` insight card header | 54 | 57 | 38 | 131 |
| Link `n:01M5ZW9X5TEXXA5Z35ZWAXPHBK` (UUIDv7 in Crockford base32, 26 characters) | **19** | 19 | 8 | 28 |
| 8-character tail `n:ZWAXPHBK` | 7 | 6 | 3 | 10 |
| 6-character tail `n:AXPHBK` | 5 | 5 | 3 | 8 |
| Tail `  [0.82] rev7 · 2026-10-10 · 3 дн. назад · ~340 tok` | 20 | 27 | 15 | 51 |
| Same, compressed: `[.82] r7 · 3d · 340t` | ≈ 9 | ≈ 9 | — | — |
| Path `Knowledge/ru/windows/crlf-bash-scripts` | 13 | 10 | — | — |
| Fragment (1 line, ru) | 41 | 37 | 31 | 108 |
| Solution GUID | 28 | 32 | 11 | 36 |
| JSON of a single card without text (5 fields) | 68 | 47 | — | — |
| Date `2026-10-10 14:03:22` (owner's format, UTC) | 7 | 12 | — | 19 |
| `2026-10-10T14:03:22Z` / with microseconds | 9 / 12 | 13 / 16 | — | — |
| v2 tail `  [.82] r7 · 2026-10-10 14:03:22 · 340t` | 17 | 24 | — | — |
| Entire v2 card header (full id, owner's date) | 57 | 62 | — | — |
| Note ` (уже выдавалось в этой сессии)` | 11 | 12 | — | — |

Conclusions:
- **The service portion takes up about 60 % of a note card** (60 out of roughly 100 tokens). The link (UUIDv7 id) costs 19 tokens, a third of the header. The tail with score, revision, date, and age adds another 20.
- An 8-character id tail would save **12 tokens per link**. A compressed tail saves about 11 more. In total, about 23 out of 60 header tokens, roughly −40 % of the service portion.
- The date `2026-10-10` and "3 d ago" repeat the same thing (4–6 and 5 tokens).
- Russian interface labels (“days ago”, “children”) cost more tokens than compact Latin forms (“3d”). Titles and snippets are user data and must stay in the original language. Interface labels can be translated.
- **After the owner's decisions** (full ids, date with time), the v2 card header compresses only from 60 to 57 tokens (−5 %). The format itself yields almost nothing. The `brief` lever is the honest budget and the number of cards (§5).
- `ApproxCounter` (hooks, server without a model) underestimates identifiers, numbers, and dates by 2–2.5 times. Local hook counters (`tokens-<session>.jsonl`) and `~N tok` without a model are a lower-bound estimate.

### 2.4. Deduplication between session events — what exists and what does not

What exists:
- `prompt` does not repeat what has already been shown (`session_seen`, part of `RECALL_PART`) and does not repeat what has been shown in the digest
- The search `brief` marks `(seen)` and frees up budget.
- The `/read` solution with `if_rev` responds to `unchanged`.
- `since_rev` returns a diff.

What is missing:
- **`/read` of an already issued target** returns the full text again. The mark is set but not used.
- **There is no `session_seen` reset after context compression.** The code has neither an epoch nor a cleanup (search by `crates/zam-server/src/api/{sessions,recall}.rs` and `zam-store`). After `/compact` and `resume`, Claude Code sends the same `session_id`. Then `brief` will show `(seen)` without a fragment for text that the agent no longer has in context. The digest is protected from this (it is not filtered), but search and `prompt` are not. This is a correctness bug, and it prevents strengthening deduplication: the more we rely on `seen`, the more expensive the error becomes after compact.

### 2.5. Hint cache at the provider and our output

Claude Code mechanics [P, hooks documentation]:
- The `additionalContext` of hooks is wrapped in `<system-reminder>`.
- The output of `SessionStart` and `SubagentStart` is inserted at the beginning of the conversation.
- The output of `UserPromptSubmit` is placed next to the prompt.
- The output of `Pre/PostToolUse` is placed next to the tool result.

The prefix order at Anthropic is tools → system → messages. A cache hit requires a byte-for-byte match [P]. Hence:
- The instruction block (CLAUDE.md) and MCP descriptions reside in the stable prefix. After the first request of a session, they are read from cache at 0.1× or 0.05× the input price [P]. Cutting them by 100 tokens saves almost nothing in cost, but frees space in the window.
- The digest is the first message after the system portion. Within a session it is stable: it is inserted once, and the history is only appended to. Between sessions, a prefix match is possible only if the digest is byte-for-byte identical. The relative age ("3 days ago") changes over time, and the card order, which depends on freshness and `usage`, breaks the match sooner. The gain is small: TTL is 5 min or 1 h, and sessions are usually less frequent. A deterministic order and the absence of "now" in the text without need are sufficient.
- **Every issued token** (hint, tool result) remains in the history until compression. It is billed at the cache read price on every subsequent turn and occupies the window. This amplifies context rot (Chroma, 2025 [B]) and brings auto-compact closer. Therefore the main lever is **the size of each output**, not the order.

---

## 3. Baseline: what to consider a "typical scenario"

The M4 question item 12 is open. There are three candidates.

| Option | What it measures | Pros | Cons |
|---|---|---|---|
| A. First access (path (a)) in agent form | search → read → summary on a single question | This is how M4 measured ("M4 Results"). It directly answers "card format and budgets" | does not see the digest, hints, or the package for the subagent. |
| B. Session with retries (replay of hook and MCP events). | All tokens issued by memory during a typical session. | Closer to real consumption. Covers the digest — the largest fixed item. | There is no M4 baseline for this methodology. It must be measured on the M4 binary. Synthetic. |
| C. Naive path `chunks` 4000. | — | — | This is a control, not "memory consumption." |

Recommendation (specification §3):
- **§19 criterion — variant A**: the same methodology as in M4, corrected to the agent view, ≥ 30 %.
- **Variant B — second mandatory metric**: significant reduction, target 30 % — for reference.
- The naive path (c) remains a control, as in M4.

---

## 4. Literature and practice 2024–2026.

### 4.1. Context engineering

- **Anthropic, “Effective context engineering for AI agents” (2025)** [P] —
  https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents
  - Context is a finite "attention budget." The goal is "the smallest set of high-signal tokens."
  - Techniques:
    - **just-in-time** — lightweight references in context, data on demand.
    - Claude Code hybrid — CLAUDE.md immediately, the rest via glob/grep.
    - compaction;
    - **Clearing old tool results** — identified by Anthropic as the safest form of compression.
    - External structured notes.
    - Subagents that return a 1–2 thousand token summary.
  - Tip: tune compression for recall first, then for precision.
  - This directly supports our protocol §9.3 (cards → targeted reading).
- **Manus, “Context Engineering for AI Agents: Lessons from Building Manus” (Ji, 2025-07)** [S] —
  https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus
  - The primary metric is the KV-cache hit rate. Input-to-output ratio is approximately 100:1.
  - Stable prefix (no timestamps), append-only, deterministic serialization.
  - Reversible compression: large output goes to a file, only the path remains in context.
- **Chroma, “Context Rot” (2025-07)** [S] — https://research.trychroma.com/context-rot
  - 18 models. Quality degrades with input length for a fixed task.
  - Even a single distracting sentence worsens the result.
  - Our takeaway: extra cards are harmful, not merely costly.
- **Liu et al., “Lost in the Middle”, TACL 2024 (arXiv 2307.03172)** [S] — Accuracy follows a U-shaped curve by answer position. Put the most important material first and the next most important material last.

### 4.2. Hint compression and context trimming

| Work | Summary | Numbers | Applicability to us |
|---|---|---|---|
| LLMLingua (EMNLP 2023, arXiv 2310.05736) | Removing tokens by perplexity of a small LM | Up to 20× [U] | No: it breaks code and identifiers, and the text becomes unstable for caching |
| LongLLMLingua (ACL 2024, arXiv 2310.06839) | Question-aware compression, reordering | 21.4% higher accuracy with ¼ of the tokens [S] | The "question-aware" idea — yes, the mechanism — no |
| LLMLingua-2 (ACL Findings 2024, arXiv 2403.12968) | Token classification (XLM-R 355M, mBERT) | 2–5× compression, 1.6–2.9× lower latency [P, abstract] | Model is about 0.5–1.4 GB with CPU latency. Multilingual but poor for code. Do not deploy on the server without a separate solution |
| Selective Context (arXiv 2310.06201) | Filtering by self-information | About 50% less [U] | none |
| RECOMP (ICLR 2024, arXiv 2310.04408) | Extractive and abstractive compressors | Down to about 6% of the original size [U] | The extractive branch matches our "focus" |
| xRAG (NeurIPS 2024, arXiv 2405.13792) | Document as a single embedding token | — | No: access to the agent's model is required |
| **Provence (ICLR 2025, arXiv 2501.16214)** | Context trimming as sentence segmentation, combined with a reranker (DeBERTa) | “Negligible or zero” loss [S] | **Candidate for later**: a reranker that also splits sentences. In M6 — extractive focus without a new model |
| LongCodeZip (ASE 2025, arXiv 2510.00446) | Selection of functions, then blocks by conditional perplexity | Up to 5.6× on code without loss [S]. LLMLingua breaks code structure | For code, the granularity is "function". Our code map is already at the character level |
| ACON (arXiv 2510.00615) | Optimization of instructions for compressing agent history | 26–54% fewer tokens at peak [S] | History compression is the agent's concern, not ours |
| SWE-Pruner (arXiv 2601.16746, 2026-01) | A 0.6B model trims file operation output line by line, taking the goal into account | 23–54% fewer tokens on SWE-Bench Verified and other benchmarks [S] | Confirms that goal-aware trimming works on code as well |

**Conclusion.** For notes and code, **structural extractive methods with query awareness** work best: selection of sections, sheets, sentences, or functions. Generative or token-level compression on the server contradicts specification §4.1 (there is no generative model on the search path) and §9.5. It also breaks text stability, and therefore the hint cache and link verifiability.

### 4.3. Progressive disclosure and tool responses

- **Anthropic, “Writing effective tools for agents” (2025)** [P] —
  https://www.anthropic.com/engineering/writing-tools-for-agents
  - Claude Code limits tool responses to 25,000 tokens by default.
  - `response_format` concise/detailed: 72 versus 206 tokens, about ⅓.
  - Pagination, filters, truncation with a "narrow your query" hint.
  - **Semantic identifiers instead of UUIDs** reduce hallucinations.
  - For us this is an argument to keep the short link stable and verifiable (initially — the id tail plus the path in the
    card), rather than introducing sequential numbers within a session.
- **Agent Skills (Anthropic, 2025-10)** [P for the principle, S for the figures] — Three levels of detail, from metadata (about 100 tokens per skill) to the body and then files. Our protocol follows the same progression, from a card to L1 or a focused excerpt, then L2.
- **Tool Search / deferred tools (Anthropic, 2025-11)** [S] — 85% fewer tokens for tool definitions. Claude Code loads MCP tools on demand, as observed in this session. Descriptions of our 11 tools therefore add no fixed cost to every session.
- **“Code execution with MCP” (Anthropic, 2025-11)** [S] — One demonstration went from 150,000 to 2,000 tokens. We already filter data before it reaches the model. The server handles search and truncation.

### 4.4. Efficient search for code agents

- **Aider repo map** [S] — PageRank on the reference graph, `--map-tokens` defaults to 1k, with binary search to fit the budget. M5.6 uses the same approach (`code.map_tokens` 1000).
- **Cursor, “Improving agent with semantic search” (2025-11)** [S] — https://cursor.com/blog/semsearch
  - +12.5 % answer accuracy offline, +0.3 % code retention in online A/B (+2.6 % on large
    repositories).
  - Semantics works best combined with grep.
  - Methodological benchmark: offline set plus online A/B.
- **Anthropic, context editing and memory tool (2025-09)** [S] — https://www.anthropic.com/news/context-management
  - Context editing alone gives +29 %, together with the memory tool +39 %.
  - −84 % tokens in a 100-turn evaluation.
- **“The Complexity Trap” (Lindenbauer et al., arXiv 2508.21433)** [P, abstract]
  - Simple masking of old observations is roughly half the cost and no worse than LLM summarization
    (Qwen3-Coder 480B: 53.8 → 54.8 % solved).
  - For us: don't build "smart" compression, it is enough not to emit extra content and not to repeat what has already been emitted.
- **OpenHands condenser (2025-04)** [S] — Up to a twofold reduction in cost per turn.
- **SWE-agent ACI (arXiv 2405.15793)** [U] — A file window of about 100 lines and capped search output. The interface matters to the agent as much as the model.

### 4.5. Agent memory

| System | Key | Numbers | What we take |
|---|---|---|---|
| MemGPT/Letta (arXiv 2310.08560) | "primary and archival context" hierarchy | — [U] | already in place: digest and search |
| Mem0 (arXiv 2504.19413) | fact extraction, Mem0g graph | LoCoMo J 66.9 (+26% over OpenAI Memory), about 7,000 tokens versus about 26,000 for the full history (−90% as reported), p95 of 1.44 versus 17.12 seconds [P, abstract] | The benchmark database is the full history. Our database is more honest (naive RAG). |
| Zep/Graphiti (arXiv 2501.13956) | Temporal graph, windows of validity. | LongMemEval up to +18.5%, latency down 90% [S] | `supersede`/`retract` and the `contradicts` link already exist. |
| A-MEM (arXiv 2502.12110) | Zettelkasten, automatic links. | 1,200–2,500 versus about 16,900 tokens per operation [S] | — |
| LightMem (arXiv 2510.18866) | Prefilter, topical short-term memory, offline consolidation. | 106–117× fewer online tokens, 22–38× fewer including offline processing [S] | Lesson from the methodology: calculate the full cost. |
| ReasoningBank (arXiv 2509.25140) | Strategies from successes and failures. | SWE-Bench Verified 34.2% → 38.8%, steps 30.3 → 27.5 [S] | Confirms the value of `gotcha`/`failure`. |
| MemoryAgentBench (arXiv 2507.05257) | 4 competencies. | Conflict resolution reaches about 60% for single-hop and up to 7% for multi-hop [S] | Resolve fact conflicts on the server (`contradicts_order`) rather than passing them to the agent. |

Our difference from Mem0, A-MEM and LightMem: the server does not generate, the agent writes the summaries (specification §9.5). That is why our savings come from **selection and format**, not from rewriting content.

### 4.6. Prompt caching at providers.

- **Anthropic** [P, prompt caching documentation, 2026-11]
  - Minimum cacheable block length is 512–4096 tokens, depending on the model.
  - TTL is 5 min (extended on a hit) or 1 h.
  - Price: write 1.25× or 2×, read 0.1× (0.05× for the 5.5 models).
  - Up to 4 cache breakpoints. Order: tools → system → messages. Matching is byte-exact.
  - Changing tool definitions invalidates everything.
- **OpenAI** [P] — Automatic caching starts at 1,024 tokens. The documentation recommends placing stable content at the start, putting timestamps and dynamic content at the end and only appending new material.
- **Gemini** [V] — implicit cache with a 75 % discount for 2.5+.

For us:
1. The MCP tool list and its descriptions must not depend on server state. The list is currently static for a version — this is done.
2. The digest must be deterministic for unchanged data: stable order, no "now". The cross-session cache gain is small, but the test is cheap.
3. The main savings come from the size of each insertion (§2.5).

### 4.7. How to measure completeness with a smaller context

- **Nuggets (TREC 2024 RAG, AutoNuggetizer, arXiv 2411.09607, "The Great Nugget Recall", arXiv 2504.15068)** [V] — answer completeness as the share of required facts.
  - Automatic evaluation is reliable when comparing systems (Kendall τ around 0.89–0.90).
  - It cannot be trusted on individual queries (τ 0.30–0.44).
  - Automating matching is safer than creating nuggets.
- **RAGAS (arXiv 2309.15217)** [NP] — context recall: the share of reference statements confirmed by the retrieval.
- **ARES (arXiv 2311.09476)** [NP] — judges and prediction-powered inference for intervals.
- **LLM judge** [NP] — biases by position, length, and style. Blind evaluation and calibration are needed.
- **IR statistics** [NP]
  - Smucker, Allan, Carterette (CIKM 2007): a permutation test and bootstrap are preferable to a sign test.
    Sign test.
  - Sakai: bootstrap and statistical power.
  - For "less but no worse" — a **non-inferiority test** with a pre-set margin δ: the lower bound of the one-sided 95 % interval for the paired difference must be greater than −δ.
    The lower bound of the one-sided 95 % interval for the paired difference must be greater than −δ.

**Our solution without an LLM.** Each scenario has **nuggets** — short verbatim fragments of the source without which the answer is impossible. This is the analogue of `evidence` for queries `chunk` in `queries.toml`. Answer completeness = the share of nuggets that appear in full in the text delivered to the agent (whitespace is normalized). Matching is deterministic and requires no judge. Creating nuggets is manual annotation of the dataset, like the rest of the eval annotation. Limitation: a nugget verifies the **availability** of a fact, not whether the agent uses it. This closes the agent A/B for the owner (§5, option 10).

### 4.8. Formats and density

- **TOON (2025)** [V] — −42.6 % tokens versus JSON on homogeneous tables. There is no gain on nested and heterogeneous data, and accuracy drops for some models. In independent comparisons TOON ranks mid-list, and for Claude Haiku YAML was best. For cards with free text the gain is small. Our MCP already responds in Markdown, and JSON with the same 5 fields costs about a third more than a Markdown line [measurement §2.3].
- **Cyrillic** [V, weak sources, measurement §2.3]
  - Tokenizer inequality across languages — Petrov et al., NeurIPS 2023 (arXiv 2305.15425).
  - On bge-m3 and o200k, Russian corpus text runs about 3.2–3.3 characters per token, roughly the same as
    English: both tokenizers are multilingual.
  - For Claude there are reports of substantially higher cost for Russian text (Donseo, 2026-10, without
    methodology) — **could not be verified**.
  - Consequence: service labels in Latin script and short, data as is. Absolute budget figures
    for Claude may differ from bge-m3, but the relative savings carry over if the format
    changes the same way for both languages. An owner measurement via `count_tokens` is optional
    (specification §15).

---

## 5. Options

The baseline for estimates is path (a) in agent form: about 3000 tokens per scenario. Of these, `brief` is about 1083, `read` about 1878, and `cache put` about 52 (averaged over 20 scenarios). The estimates are preliminary and are verified by the eval in specification §3. The "Solution" column is the initial recommendation; the owner's decisions of 2026-11-04 are in the table after the list.

| # | Option | Expected effect | Risk | Decision |
|---|---|---|---|---|
| 1 | **Honest card budget**: count the full line (link, tail, fragment) | `brief` ≤ budget; at 800, −280 tokens (−9 % of the path) | with the same budget, fewer cards → lower share of expected sources in the cards | **yes** |
| 2 | **Compact header** (card format v2): 8-character id tail (rejected by the owner), `[.82] r7 · 3d · 340t`, no ISO date, Latin labels, Knowledge namespace without prefix | −20…25 tokens per card (−35…40 % of the header) | the agent and clients parse Markdown; ambiguity of the short link (§6 of the specification) | **yes**: in Markdown; in JSON — a new `ref` field |
| 3 | **Smaller budget and `brief` cutoff by relative score** (score ≥ r × best) | together with 1–2: `brief` about 550–650 (−40…50 % of the step) | loss of sources at the tail of the results; the agent will repeat the search | **yes**: grid {400, 600, 800} × r {0; 0.4; 0.5}, selection rule defined in advance |
| 4 | **Focused reading** of `tier=focus` (note sheets with the best scores for the query, in document order, with a table of contents and skip markers) and `tier=auto` in MCP | `read` −30…50 % on long notes, 0 on short ones (they are returned in full) | Target loss outside the selected sheets. Additional call with L2 | **Yes**: by targets. "Short — in full" rule |
| 5 | "L1 first" policy | L1 ≤ 300 tokens, but targets in L1 are rare → second call | The result may be **more expensive** than L2 | Measurement only as a control, not to be used as a default |
| 6 | `POST /cache` response without repeating the digest (REST). MCP is already compact | REST clients −760 tokens. For the agent, 0 | JSON compatibility | **Yes**: echo only with `echo: true` |
| 7 | **Read deduplication** and **`session_seen` epochs**: reading an already-issued target in the same revision and epoch → `(seen rev7 · 340t — уже выдано; force)` line. `compact`/`resume`/`recovery` open a new epoch | Repeated reads in a session −95 %. Fixes the error in §2.4 | Agent without context (subagent, compact without a hook) — mitigated by epochs and `force` | **yes** |
| 8 | **More compact digest**: index sections (`id · заголовок · ~N tok`) for changelog, revisit, and solution roots. Rules — L1 (these are rules, they cannot be trimmed to L0). Deterministic order. Budget by grid {800, 1000, 1500} | Digest −20…40 % (estimate. Baseline not measured) | Agent learns about gotchas less often without a query. Rules unchanged | **Yes**, by session set |
| 9 | Compact `prompt`/`post_tool`/`brief` lines (short reference, without repeating type and reliability if they are in the header) | −5…10 tokens per hint | — | **Yes**, together with 2 |
| 10 | **Agent A/B at the owner's side**: ready-made stand, report on Claude Code transcripts (`usage` by messages) and `session_tokens` | Real tokens and the original task | Requires a live agent and the owner's time. Few tasks → wide intervals | **yes**: the stand is in M6, the run is owned by the owner, it does not block acceptance |
| 11 | Control group `hooks.holdout` (share of "silent" sessions) | Benefit of hints in real work | The owner loses hints in some sessions | Implement it, default 0 |
| 12 | Truncating sentences with a reranker (Provence) | −30…60 % of text with a small loss of [B] | New model, GPU only, licenses | **not in M6**, a candidate afterwards |
| 13 | LLMLingua-2 on the server | 2–5× | Breaks code and identifiers; model on the server; unstable text | **no** |
| 14 | TOON or CSV for cards | Little benefit on heterogeneous cards | Accuracy on some models | **no**; for homogeneous lists (code map) it is not needed, they are already lines |
| 15 | "Diff impact" in `checkpoint` | +tokens on Stop, benefit unknown | Noise on Stop | Implement it disabled, decision based on the owner's A/B |
| 16 | Code map in the digest is wider than a line | +200…1000 tokens per session | Anti-goal of M5.6 "the map crowds out memory" | **no** without A/B |
| 17 | Short Latin service labels in hook output (`ZeroAIMemory:` → `ZAM:`) | about −3 tokens per line | the agent has a harder time identifying the source | **no**: the name is visible to both the agent and the human, and the savings are small |

**Initial estimate** (variants 1–4 and 7): about 1650–1950 tokens per scenario, −37…47 %. It is **superseded by the owner's decisions** (table below).

**Owner decisions of 2026-11-04 on the variants:**

| # | Decision | Token impact |
|---|---|---|
| 1 | yes, honest budget | `brief` ≤ budget |
| 2 | only the line tail; **full ids**; `yyyy-MM-dd HH:mm:ss` date in UTC | −3 tokens per card (§2.3) |
| 3 | budget grid and cutoffs — **completeness first, larger budget on a tie** | `brief` 600–800 |
| 4 | focus **only on the agent's explicit request**, default is L2 | not accounted for in the TS-1 criteria |
| 5 | — | — |
| 6 | yes | the agent sees no change: MCP already returns the line |
| 7 | epochs — yes; re-read — **in full, with a marker** | 0, plus about 11 tokens for the repeat marker |
| 8 | yes; Rules — L1, **reserve on top of** `digest_tokens` | the digest is no smaller: it can grow with many Rules |
| 10 | test bench — yes, owner's run | — |

**Recalculation of the expected effect on TS-1** (baseline B4 ≈ 3000):
- `brief` 800 (honest budget 800) … 500 (budget 600 and cutoff — if completeness holds);
- `read` ≈ 1878 unchanged (L2 in full);
- `cache put` ≈ 52.

Total **2430–2730 tokens, R ≈ 0.81–0.91 (−9…−19 %)**. **The 30 % goal on TS-1 will most likely not be met under the owner's decisions.** Reaching it would require partial reads by default, which the owner rejected on the principle that "quality matters more than tokens." Following that principle, the result is recorded as is.

For reference, the specification measures the policy "the agent explicitly requests focus for long entries," as recommended by block M6 (v7). This shows how much an agent that follows the recommendation saves: estimated at up to −35…45 %.

**TS-2** (session against B5.6). The savings come from the honest `brief` budget in queries, compact digest sections, and hint lines. The Rules reserve can **increase** the digest in a profile with many rules: in B5.6, Rules are limited to a total of 1500 tokens. Therefore, the "heavy" profile is reported separately (specification §3.1).

## 6. View boost and `boost_area` variants

View boost (owner response M3 item 16). Currently, 10 of 11 queries to `gotcha`/`failure` in the set hit the ceiling, and the benefit of the boost is nearly impossible to measure. A set is needed where the answer is an insight of type `gotcha`/`failure`, with "difficult neighbors" nearby:
- notes on the same topic;
- insights of other types (`discovery`, `experiment`) with similar text;
- a `gotcha` hypothesis against a `theorem` on the same topic (a contradiction pair).

Variants for comparison:
- 1,0;
- 1.05 (current);
- 1,10;
- **1.05 or 1.10 "without a contradicting more reliable one"**: the boost is not applied if the results contain an active entry with a greater `certainty` linked to this `contradicts` entry;
- boost only for `theorem`/`axiom`.

Metrics:
- nDCG@10 on the new set;
- `reliable_first` on the `certainty` set;
- no regression on the main set.

The `contradicts_order` mechanism (M4.5) already orders such pairs. Therefore, it is expected that the "without contradicting" variant will allow raising the boost to 1.10 without losing `reliable_first`.

`boost_area` (owner response M3 item 17). Currently, the set has no areas, and `X-Zam-Area` is not passed in queries. Entries with areas are needed (monorepository: `backend`, `frontend`, `infra`) and three query types:
- answer within the current area;
- **answer in a different area**: the boost must not bury it;
- query without an area.

`boost_area` grid ∈ {1.0; 1.05; 1.10; 1.20; 1.30}. The selection rule is the best average nDCG@10, provided that "answer in a different area" queries do not lose more than δ = 0.01 (lower bound).

## 7. Recommendation

First-draft recommendation. The owner's current decisions are in specification §15.

1. Calculate the §19 criterion via path (a) in **agent form** (MCP responses) and with **factual completeness** on nuggets. Re-measure the M4 baseline on the `v0.0.5-m4` binary using the same methodology. Report the historical 3725 only for reference: a methodology correction is not a saving.
2. The session set (hook and MCP replay) is the second mandatory metric. It covers the digest, hints, and the subagent package.
3. Output changes:
   - v2 card format with an honest budget.
   - Focused reading with `tier=auto` in MCP.
   - Read deduplication with `session_seen` epochs.
   - A compact and deterministic digest.
   - Grid-based budgets with rules recorded before the run.
4. Eval sets and boosts:
   - View boost and `boost_area` — based on the M3 owner's answers.
   - `post_tool` coverage threshold and a separate FTS-only threshold — on the extended `hints.toml`.
5. Agent A/B "with memory / without", "with map / without", `checkpoint` with diff impact: the stand and report are in M6, the run is the owner's responsibility. This does not block M6 acceptance.
6. Do not implement generative or token-level compression on the server. Reranker-based provenance-like trimming is a candidate for the next stage.

## 8. Sources

- Anthropic. Effective context engineering for AI agents (2025). https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents
- Anthropic. Writing effective tools for agents (2025). https://www.anthropic.com/engineering/writing-tools-for-agents
- Anthropic. Equipping agents for the real world with Agent Skills (2025). https://www.anthropic.com/engineering/equipping-agents-for-the-real-world-with-agent-skills
- Anthropic. Code execution with MCP (2025). https://www.anthropic.com/engineering/code-execution-with-mcp
- Anthropic. Managing context on the Claude Developer Platform (2025). https://www.anthropic.com/news/context-management
- Anthropic. Prompt caching (documentation). https://platform.claude.com/docs/en/docs/build-with-claude/prompt-caching
- Claude Code. Hooks reference. https://code.claude.com/docs/en/hooks
- OpenAI. Prompt caching guide. https://developers.openai.com/api/docs/guides/prompt-caching
- Google. Gemini 2.5 implicit caching (2025). https://developers.googleblog.com/en/gemini-2-5-models-now-support-implicit-caching/
- Ji Y. (Manus). Context Engineering for AI Agents: Lessons from Building Manus (2025). https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus
- Hong, Troynikov, Huber (Chroma). Context Rot (2025). https://research.trychroma.com/context-rot
- Liu et al. Lost in the Middle. TACL 2024, arXiv:2307.03172.
- Jiang et al. LLMLingua, arXiv:2310.05736; LongLLMLingua, arXiv:2310.06839; Pan et al. LLMLingua-2, arXiv:2403.12968.
- Li et al. Selective Context, arXiv:2310.06201. Xu et al. RECOMP, arXiv:2310.04408. Cheng et al. xRAG, arXiv:2405.13792.
- Chirkova et al. Provence. ICLR 2025, arXiv:2501.16214.
- Shi et al. LongCodeZip. ASE 2025, arXiv:2510.00446.
- Kang et al. ACON, arXiv:2510.00615. Wang et al. SWE-Pruner, arXiv:2601.16746.
- Lindenbauer et al. The Complexity Trap, arXiv:2508.21433. OpenHands context condensation (2025). https://openhands.dev/blog/openhands-context-condensensation-for-more-efficient-ai-agents
- Yang et al. SWE-agent, arXiv:2405.15793. Xia et al. Agentless, arXiv:2407.01489.
- Aider. Repository map. https://aider.chat/docs/repomap.html. Cursor. Improving agent with semantic search (2025). https://cursor.com/blog/semsearch
- Packer et al. MemGPT, arXiv:2310.08560. Chhikara et al. Mem0, arXiv:2504.19413. Rasmussen et al. Zep, arXiv:2501.13956. Xu et al. A-MEM, arXiv:2502.12110. LightMem, arXiv:2510.18866. ReasoningBank, arXiv:2509.25140. MemoryAgentBench, arXiv:2507.05257. LongMemEval, arXiv:2410.10813. LoCoMo, arXiv:2402.17753.
- Pradeep et al. AutoNuggetizer (TREC 2024 RAG), arXiv:2411.09607; The Great Nugget Recall, arXiv:2504.15068. Es et al. RAGAS, arXiv:2309.15217. Saad-Falcon et al. ARES, arXiv:2311.09476.
- Smucker, Allan, Carterette. A comparison of statistical significance tests for IR evaluation. CIKM 2007.
- TOON. https://github.com/toon-format/toon. Petrov et al. Language Model Tokenizers Introduce Unfairness Between Languages. NeurIPS 2023, arXiv:2305.15425.
