# Agent token savings: caveman, pxpipe, LLMLingua, lean-ctx, tokensift — what to adopt

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-01-token-saving-repos.md)

Date: 2026-12-01. Owner request: "Study the following repositories focused on token savings… If you find suitable ideas, take only those that work for all models. Our solution must be universal." Owner clarification on LLMLingua: do not embed a compression model into the server — only a pluggable model (like reflection and request preprocessing). Review algorithms and heuristics (decision i:01M8SBAGTFEAMAJRZ98G48CDVG). Task `k:01M8SB3ETGEYJSW5WF5HYVCQQ7`.

Method: lightweight clones of repositories (code was not run), documentation, author benchmarks, papers, and independent verification. Comparison against our measurements (`2026-11-30-memory-effect-study.md`): long session cost ≈ steps × average step context. In a real Kimi session, 511 of 744 file reads were repeats, 714 of 965 searches were template repeats. On short tasks, memory is currently more expensive than working without it (×1.53). A new session per request costs 0.80 of a long session on a 12-step chain.

## 1. Project overview

| Project | Mechanism | Evidence | Generality |
|---|---|---|---|
| caveman (Apache-2.0) | Concise response style (instruction) + Go proxy: content-type compressors (logs, test reports, grep output), trim-2 line selection (gradient boosting + Viterbi dynamics), inter-turn delta and eviction of old results, lossy source in store with recovery | Style: against "respond concisely" −3…−8.5% output (JetBrains, 82 tasks), reports of losses on short tasks. Proxy: own 32 tasks, n=1, quality "no committed benchmark". Adobe CAVEWOMAN: input compression — loss on cost and accuracy | Instruction — any model. Proxy tied to provider APIs. Dictionaries and regexes — English only |
| pxpipe (MIT) | Context as images (rasterized font): system prompt, old history, large tool outputs → PNG | Own measurements on a single model. Exact reading of 15 hex lines: most models get 0–3 out of 15, errors are silent substitutions | Not universal: requires vision and a specific model |
| LLMLingua / LongLLMLingua / LLMLingua-2 (MIT) | Token removal by perplexity of a small model or classifier. Budget controller, coarse → fine, query-dependent selection, dynamic ratios | Academic benchmarks: main contribution — document selection for the query (without it NQ 77.2 → 42.1). Word removal breaks paths and code. Loses more outside English | Perplexity-based methods require prompt log-probabilities — most APIs do not provide them. Classifier trained on English |
| lean-ctx (Apache-2.0, Rust) | MCP gateway and hooks: command output compression (templates, repeat collapsing, lossless errors), file reading modes (full, signatures, diff) with "unchanged" stub, accounting for "bounces", accounting for constant overhead | Authors retracted their own benchmarks. Independent study (15 products, merlinhu1): on one project −25…−65% across three agents, on the second — nothing proven, one quality failure | Algorithms — model-independent. Output replacement — Claude Code only. Dictionaries — English |
| tokensift (MIT) | Offline prompt linter: expensive identifiers (UUID), block repeats (suffix automaton), "dead" instructions, prefix cache breakers, budgets as CI tests | Static counting only, no agent benchmarks | Structural rules. Claude estimate calibrated without Cyrillic |

## 2. What was rejected

- Context as images (pxpipe) — requires vision and a specific reader. Most models, including Kimi and local ones, read exact lines with silent errors.
- API-level proxy (caveman, lean-ctx, pxpipe) — tied to provider, breaks subscription-based input, contradicts ZeroAIMemory self-sufficiency.
- Word removal (LLMLingua-2, stop words) and methods requiring prompt log-probabilities — break paths, identifiers, code, lose more outside English, not universal.
- The caveman style in our block yields a 3–8.5 % gain over "answer briefly" at a cost of +1–1.5k tokens of rules. On short tasks it is a loss. The rules are in English.
- Compressing the user's request — per Adobe CAVEWOMAN, it loses on both cost and accuracy.
- Rewriting shell commands into a default filter — independent measurement: +13 % cost and −3 solved tasks. 82 % of Bash calls are compound, which rewriting misses.
- Compressed file reading instead of the native Read for editing — confirmed quality failure (lean-ctx
  #2124).
- Preloading and pre-selection at startup — lean-ctx removed it due to zero effect. We should verify it on our own holdout (item 15).
- Deduplication stubs on the MCP path without `agent_id` — in Claude Code, subagents share the `zam mcp` process and the parent session, so the server cannot prove that the text is in the requester's context.
- A compression model built into the server (LLMLingua-2 via ONNX) — pending the owner's decision.

## 3. What to adopt — universal, without a model, unless stated otherwise

Assessment: value / cost / risk. "Exists" means what we have already implemented.

| # | Idea | Source | Assessment | We have it |
|---|---|---|---|---|
| 1 | **Repeated file reads and repeated searches** — a short stub "unchanged since read #k" (key: session, `agent_id`, path, range, mtime+size → hash. Minimum 512 B. Reset on compaction and on a new epoch). Claude — replace output in `PostToolUse` (`updatedToolOutput`). Other agents — a hint before the call | lean-ctx, caveman, CORVUS (−9…−50 %), Ledger (−24…−32 %, +3–8 pp solved) | high / medium / medium | none. "Already returned" applies only to memory entries and only with the full text (owner's decision) |
| 2 | **Fixed overhead** — accounting and "diet": the CLAUDE.md/AGENTS.md block, MCP server instructions, tool schemas, digest. Budgets and duplicate detection as CI tests. One protocol channel per agent (currently the "search → read → cache_put" protocol is duplicated in both the block and the MCP instructions) | tokensift, lean-ctx, caveman shrink | high for short tasks / low / medium | partially: output budgets, block tokens in tests |
| 3 | **A skip marker with facts** ("15 skipped: fulfilled×12, shipped×3. id ord-1000..1024") and a **fact list** of exact values next to the abbreviated form. **Fact-preservation check** (paths, `file:line`, ids, versions, numbers — any loss → a facts line or the original) | caveman invariants, pxpipe factsheet, lean-ctx quality | high / low / low | `[пропущено: адрес]` without facts |
| 4 | **Tracking "bounce-backs"**: after an L0/L1 entry, the agent soon reads L2 → serve L2 immediately for such an entry (by type and agent) | lean-ctx bounce tracker | medium-high / low / low | none |
| 5 | **Row and sentence selection within a sheet without a model** — BM25 over words and identifier fragments plus bge-m3 cosine (vectors already exist), a dynamic "benefit − token cost − marker cost", mandatory rows (headings, errors, ±1 line of code), and no trimming on vague or "whole" queries or when the gain is < 5 % | caveman trim-2 (algorithm), LongLLMLingua coarse-to-fine, Provence | high / medium / medium (Russian stemming and templates) | `focus` — sheet selection, on explicit request only |
| 6 | **Rank-based detail ladder + budget controller** — sensitivity classes (rules and instructions are never compressed), a quota per section, and the remainder returned to the shared budget | LLMLingua budget controller, dynamic ratio | medium-high / low / low | L0/L1/L2 levels and budgets exist, but there is no binding to rank |
| 7 | **Auto-diff** — a changed entry (file) is returned as a diff after delivery if the diff is less than 0.6 of the full version | lean-ctx | medium / low / low | `since_rev` — on request only |
| 8 | **Determinism and a stable prefix** for the provider cache: keep only static content in the block and dynamic content after it, identical input → identical bytes, dates without seconds | pxpipe (a cache error produced "−250 %"), tokensift cache-buster | medium / low / none | not verified |
| 9 | **Short ids** — a unique ULID prefix (like git), the full form is also accepted, dates in cards without seconds — measure tokens first | tokensift uuid-bloat | medium / low / medium | none |
| 10 | **Preserve the critical output of failed commands** (the beginning, end and lines with error markers, including Russian equivalents of “error” and “failed”). Collapse repeated lines in long successful output. Apply this idea to error hints and leave the commands intact. | lean-ctx, caveman log | medium / medium / medium | an error hint exists |
| 11 | **Waste detectors based on journals** — repeated reads, error loops, re-reading after compaction, repeating call sequences → candidates for Rules or scripts, duplicate rules, "baked-in" MUSTs, references to nonexistent paths | caveman learn | high / medium / low | partially: session snapshot, cleanup |
| 12 | **Extractive summarization by a connected model in the background**: the server numbers the fragments, the model returns the numbers, the text is assembled verbatim and verified (subsequence of the input, protected tokens intact), not on the hot path | LLMLingua-2 data collection, ACON, SWE-Pruner | high / medium / low | the agent writes the summary cache |
| 13 | **Protection against summary "collapse"** — build summaries from the originals and store the source revision | ACE | medium / low / low | `stale` by source revision exists |
| 14 | **Measurement methodology**: weighted cost, breakdown of "steps × cost per step", no fewer than 2 repeats, control noise band, 2+ projects, savings only together with quality | merlinhu1, Kapoor | high / low | Partial (our testbed `.tmp/study`) |
| 15 | **Validate proactive insertions with a holdout** (digest, message hints) | lean-ctx (removed preloading) | Medium / low | A holdout exists (M6) |

## 4. Proposal

1. In M8.8 (handoff of tasks from a subagent) — a fact list of the subagent's result (item 3).
2. The next stage after M8.8 is "Context savings": items 1, 2, 3, 4, 6, 7, 8 (heuristics, low cost, they hit our main lever — context size and number of steps), then 5 and 9. Item 11 goes into internal work, and item 12 comes after the measurement of item 5.
3. Each item — with an A/B test following the method of item 14 on three agents (Claude Code, Codex, Kimi Code): session tokens and cost per step, repeated reads, share of solved tasks. The criterion is −15 % session tokens with the share of solved tasks no worse than −2 pp on each agent.

## 5. Sources

- Repositories: github.com/juliusbrussee/caveman, github.com/teamchong/pxpipe,
  github.com/microsoft/LLMLingua, github.com/yvgude/lean-ctx, github.com/ritenv/tokensift.
- LLMLingua (arXiv 2310.05736), LongLLMLingua (2310.06839), LLMLingua-2 (2403.12968), the survey by Jha (2407.08892), JetBrains observation masking (2508.21433), AgentDiet (2509.23586), ACON
  (2510.00615), ACE (2510.04618), CORVUS (2607.22711), Ledger (2608.00808), SWE-Pruner
  (2601.16746), LongCodeZip (2510.00446), XProvence (2601.18886), «Prompt compression in the wild»
  (2604.02985), «Lost in Compression» (2608.26175), CAVEWOMAN (2606.24083).
- Independent comparison of 15 optimizers: github.com/merlinhu1/token-optimization-research;
  Dasein Labs code-compression-bench (FACT-VS-FICTION).
