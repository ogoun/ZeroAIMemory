# Local model reference v2: baseline on the needle set (2026-12-05)

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-05-helper-v2-baseline.md)

Memory task: `k:01M8Z687NZE6VVKR3PHZ50RSRZ` "Local model reference v2", step 1 (baseline measurement before changes). Proposal — `docs/research/2026-12-04-billion-context-brief.md`, part 2, §2.4 "Baseline measurement before enablement". Set — `eval/helper-needles.toml`, command — `eval/tools/helper_needles.py`, format and metrics — `eval/README.md`, section "Reference needles (v2)". Run summaries (numbers and ids only) — `eval/results/2026-12-05-helper-needles-{prod,snap-m883}.{md,json}`. No agents were launched. In memory: baseline — `i:01M93S0C9BEARVT3PJDBM68ZSB`, traps — `i:01M93RMKYGEQ39PBNPWTXRA2MZ` (reference at 240 disabled) and `i:01M93S10K7EYE9X6SAQ0FQY3QJ` (prefix cache on repeats).

## Summary

- **The reference is not present on the production server.** The owner has preprocessing disabled: `/recall deep` at 240 (0.0.34-m8.9.1) responds with `preprocess.outcome = off` (`preprocess off: off`). Agents receive ordinary hints for the query. The answer entry appears in 79 % of cases, and the answer verbatim — only in 48 %. For task queries where the lesson applies implicitly (like K2), it is 29 % (5 of 17). Solution notes never reach the hints (0 of 5).
- **The preprocessing reference (M8.4) on the memory snapshot** carries the answer verbatim in 90 % of calls (61 of 68). On all repeats — 30 of 34 needles, while ordinary hints on the same needles — 17 of 34. The reference is no worse than hints on any needle and better on 14. Reference time is 4.4 s p50 and 4.7 s p95, size is 718 tokens p50 and 1184 p95 (hints — 310).
- **Reference bottlenecks:**
  1. The excerpt takes sentences that match query words rather than the answer: when the query is text
     errors go to the reference as a symptom description, not a fix. 4 of 7 losses.
  2. Weighted RRF subqueries rank keyword matches on top. Semantic match
     (task with no words in common with the lesson) falls past the first 10 fragments, although ordinary search ranks it
     second. 2 losses. This is the K2 mechanism.
  3. The LAN model gateway returned 502 on 18 % of new calls. The reference fallback saves everything except
     excerpts that the model would have added. 1 loss.
  4. A stale entry without a supersede link: ordinary search ranks it above the active one, and
     hints show only it (n48).
- **For stage 1:** the comparison baseline is 61/68 calls and 30/34 needles on the same snapshot and with the same binary. Target needles that must flip to "yes": n08, n15, n16, n30. The set is close to the retrieval ceiling (hit@5 on the snapshot is 100 %), so task needles with no words in common with the lesson are needed.

## 1. What was measured and how

**Set** (`eval/helper-needles.toml`): 48 needles — agent queries to the memory of the "ZeroAIMemory" solution, the answer to each lies verbatim in a specific entry:

| Entry type | Needles | Query form | Needles |
|---|---|---|---|
| solution notes and Rules | 8 | `question` — direct question | 21 |
| `gotcha` | 28 | `task` — task, lesson applies implicitly | 17 |
| `failure` | 3 | `identifier` — error text, flag, test name | 10 |
| `decision` | 6 | | |
| `discovery`, `experiment` | 3 | | |

Each needle has `expect` (entries with an answer), `also` (also contain an answer), `stale` (outdated or contradictory entries on the same topic, at n46–n48), and `evidence` — a regular expression for the verbatim answer: commands, flags, numbers, paths, names. A needle "exists" on the server if a `expect` entry is found and `evidence` appears in its full text.

**Arms:**

| | (A) live server | (B) memory snapshot |
|---|---|---|
| Server | 240, `0.0.34-m8.9.1` | local, `0.0.32-m8.8.3` (research-stand binary) |
| Memory | current, 48 of 48 needles | research-stand snapshot (latest entry — 2026-11-29 01:52 UTC), 34 of 48 |
| `deep` reference | disabled by the owner (`off`) | enabled: owner model `qwen3.8-flash-next` Q4, `llama-server` on LAN, reasoning disabled, 2 retries |
| Preprocessing deadlines | — | M8.4: budget 12 s, selection ≤ 3 s, rerank ≤ 1.5 s (in 0.0.34 — 30, 15, 10 s) |

The selection and reference-assembly logic (keys, subqueries, weighted RRF, excerpts, threshold, verdict, assembly) in 0.0.32 is the same as in 0.0.34. Only the deadlines changed with M8.4 (M8.9 T11).

**Calls** are read-only, without `session_id` and with `record: false`. There is neither `session_seen` nor `usage` nor an A/B control group: each needle runs as the first query of a new session.

1. `POST /search` (top_k 20, no excerpt cache) — the position of the `expect` entry in the results.
2. `POST /recall {event: prompt}` — regular hints for the query.
3. `POST /recall {event: prompt, deep: true, trace: true}` — reference and selection trace. The trace shows where the needle was lost: candidates → top-10 RRF → excerpts → answer in an excerpt → model input → choice → reference.

The reference model is shared (GPU on LAN): calls run one at a time with a 0.5 s pause, and the measurement stops after three consecutive responses take longer than 15 s. The occupancy of the `llama-server` slots could not be checked: `/slots` returns 401 without a key. The model responded in 2.7–3.0 s with no growth — no signs of a queue.

## 2. Results

### 2.1. Summary table

| Metric | (A) live server, 48 | (B) snapshot, 34 |
|---|---|---|
| Search: hit@1 / hit@5 / hit@10 | 71 % / 96 % / 100 % | 65 % / 100 % / 100 % |
| Search: MRR@20 | 0,814 | 0,788 |
| Hints: answer entry in hints | 38/48 (79 %) | 27/34 (79 %) |
| Hints: verbatim answer | 23/48 (48 %) | 17/34 (50 %) |
| Hints: silence | 0 | 0 |
| Hints: tokens p50 / p95 | 321 / 408 | 310 / 404 |
| Hints: collection, ms p50 / p95 | 87 / 118 | 72 / 146 |
| **Reference: needle in reference (calls)** | — (`off`) | **61/68 (90 %)** |
| Reference: in all repeats / in at least one | — | 30/34 (88 %) / 31/34 (91 %) |
| Reference: entry id in reference | — | 66/68 (97 %) |
| Reference: entry present, answer cut out | — | 5 |
| Reference: totals | — | `ok` 59, `fallback` 9; `empty` 0 |
| Reference: location of the needle excerpt | — | 1st — 55 of 61, average 1.18 |
| Reference: position of the answer in the text (fraction) | — | p25 0.08 · p50 0.17 · p75 0.24; beyond the midpoint — 4 |
| Reference: excerpts p50 (max) | — | 3 (6) |
| Reference: tokens p50 / p95 | — | 718 / 1184 |
| Reference: total, ms p50 / p95 ¹ | — | 4414 / 4739 |
| Reference: selection without model, ms p50 / p95 ¹ | — | 1512 / 1520 |
| Reference: model, ms p50 / p95 ¹ (with prefix cache) | — | 2796 / 2897 (314) |
| Reference: model failures — all / first calls | — | 9/68 (13 %) / 6/34 (18 %), all — 502 gateway errors |
| Reference: model selected the needle when it answered | — | 57/57 |

¹ Based on the first repeats: a repeat with the same input `llama-server` answers from the prefix cache (≈0.3 s instead of ≈2.8 s), so the time of the second repeat is not representative.

The snapshot is representative of the production server. Across the 34 needles, hit@1 is identical (22 and 22), hit@5 is 33 and 34, hints find the entry in 26 and 28 cases, verbatim answer in 17 and 17, hint tokens are 322 and 311.

### 2.2. Slices (snapshot, 34 needles)

| Slice | n | Hints: verbatim | Reference: needle (calls) |
|---|---|---|---|
| `question` | 16 | 10 | 30/32 |
| `task` | 12 | 4 | 22/24 |
| `identifier` | 6 | 3 | 9/12 |
| Solution notes | 5 | 1 | 8/10 |
| Rules | 3 | 0 | 6/6 |
| `gotcha` | 18 | 10 | 32/36 |
| `decision` | 5 | 5 | 10/10 |
| `failure` | 3 | 1 | 5/6 |

On the production server (48 needles): for the `task` form, the verbatim answer is in hints in 5 of 17 cases, for solution notes 0 of 5 (hints for the query pull only insight and Rules), for Rules 0 of 3.

### 2.3. Where the needle is lost (snapshot, 7 calls out of 68)

| Loss stage | Calls | Needles | Mechanism |
|---|---|---|---|
| Answer in the excerpt | 4 | n08 ×2, n15 ×2 | The entry is first in the reference, but the excerpt of the three best passages by query keys did not pick the passage with the answer: for n15 the query is an error message text, the excerpt is the symptom, and `/STACK:8388608` is in the "Solution" paragraph |
| Top-10 RRF | 2 | n16 ×2 | Regular search ranks the lesson "Python `open(…,'w')` writes CRLF" second, the "full prompt" list is also second, but it is absent from the key and MUST lists (`Cargo.toml`, "script", "version"). Weighted RRF promoted key matches, the lesson dropped to 15th place, and excerpts are taken from the first 10 |
| choice | 1 | n30 (retry 1) | The model returned 502, the fallback took only the strong excerpt. The answer (`NuGet`) was in the second excerpt, which the model added on the second retry |

## 3. Bottlenecks of the current reference

1. **Reference is disabled where agents run.** Everything below is a property of M8.4 that the owner's agents do not currently receive. Today they get regular hints: a heading and a fragment "…snippet…" per entry. The verbatim answer reaches them in 48 % of cases, for tasks in 29 %, for notes never. The reference on the same needles gives 90 %. Enabling the reference is the owner's decision (a WebUI setting), and for stage 1 it matters more than any refinement of selection.
2. **The excerpt searches for the query, not the answer.** The sentence score is coverage of query keys. For traps and failures the query usually resembles the symptom, while the answer is in the "How to do it correctly", "Solution", "What to do" sections. This is the main loss on the set (4 of 7). The same is visible from the metric "entry present, answer cut out" — 5 calls.
3. **The keyword voice in RRF outweighs meaning.** Key lists (weight 1) and MUST (weight 1.5) consistently promote lexical matches. A semantic find present in only one list ("full prompt") loses and is cut off by the first 10 fragments. This is exactly class K2: a task that shares no words with the lesson. The reranker that could have lifted it managed to run in only 14 of 68 calls in 0.0.32 (1.5 s timeout on CPU). In 0.0.34 the timeout is 10 s — this needs to be re-measured.
4. **Model failures are not rare.** A 502 from the model gateway on the LAN arrived on 6 of 34 new calls after ≈2.7 s. Currently a retry exists only for a response that does not match the schema. The fallback from strong excerpts maintains quality (one needle lost), but stage 2 with the v2 verdict and reformulations needs a retry after 502 and accounting for it in the timeout.
5. **The model barely changes the reference on this set.** "Confident first" was present in 44 of 68 calls. The model always chose the needle when it answered (57/57). Its contribution is adding adjacent excerpts (n30). Model time is 2.8 s for ≈800 input tokens. On 2026-11-30 at the same volumes it was 0.3–0.5 s, so the model host was probably busy or the prefix cache was cold. Before stage 2 the model time needs to be re-measured in a quiet window.
6. **Size and position.** The reference is 2.3 times larger than hints (718 tokens versus 310), three excerpts at p50. The needle is the first excerpt in 90 % of hits, the answer is at 17 % of the text length (median), beyond the midpoint in 4 hits out of 61. "Mid-list losses" are not caught by this set, because the answer here is the best query match. The K2 case (a lesson inside a long excerpt among other facts) is reproduced only by the `task` form needles.
7. **Supersession without a link and contradictions in memory.** n48: the entry "subagent result — 2000 characters" (`i:01M8W39E0WEJ6V6MYW55XB7H4D`) is ranked second by regular search, while the active "up to 8000" (`i:01M8WK13KTE33AF75E0F9NYCYG`) is seventh. Hints show only the old one. There is no supersede link between them, so the "newer replaces older" rule from stage 1 will not work here. Two more contradictions were found during set assembly:
   - The "git" Rules rule (`n:01M7G9JPKZE8QT4Q88V1KS937R`) says "Draft GitHub Release
     is published by the owner," while the owner's decision of 2026-12-03 (`i:01M8WRH3S9EA48T3TW0YJ0ATMH`) says the
     opposite;
   - The "environment" note (`n:01M7GA13G0EWEA3ZJ3CM3WTQ3M`) requires `NO_PROXY`, although since
     0.0.34-m8.9.1 the proxy client does not read it (`i:01M93FP1DTEP19XSR5RGG3KWGJ`).

   No memory entries were modified in this step.

## 4. What this means for stage 1

- **Baseline:** memory snapshot (copy — `.tmp/helper-v2/snap`), `0.0.32-m8.8.3` binary, same set and command. On this baseline: needle in the help — 61/68 calls, 30/34 across all repeats, `task` — 22/24; p50 and p95 — 4.4 and 4.7 s; tokens — 718 p50. Enablement threshold from the proposal: no fewer than 61/68 needles (and no fewer than 30/34 across all repeats), p95 within 15 s. Measure the stage 1 build on the same snapshot copy. If the help format changes, the `evidence` measurement and the excerpt location remain in effect.
- **Needles that stage 1 must turn into "yes":**
  - n15, n08 — truncated answer. An excerpt is needed that accounts for entry structure: for gotcha, failure and
    decision, take part of "How to do it right / Solution / What to do" or the directive line in
    "Attention" (B6).
  - n16 — RRF. Need 20–40 candidates instead of the first 10 (B1), "Attention" from gotcha by text (B6)
    and, optionally for measurement, a separate "regular search" list or a higher weight for the semantic list on
    queries without MUST.
  - n30 — retry after 502.
- **"Also found" and "Search".** Currently "also found" shows only the id. In the set there has never been a case where a needle appeared only there. The `in_more_only` measurement in the summary will catch when the "Also found" lines start working.
- **Supersede (B2).** The "newer replaces older" rule works only with supersession links. For n48, either a link in memory is needed, or a "same topic name — newer" signal (hypothesis for measurement). The n47 and n48 contradictions are material for the stage 2 "contradiction" label.
- **The set must be expanded before stage 1 starts.** Output is already at the ceiling (hit@5 = 100 % on the snapshot): most needles carry a rare identifier. So that stage 1 has something to compare against, 10–15 needles of the `task` form are needed without common words from the lesson (like K2 and n16), plus several answers from the middle of long notes (`разработка/сборка-и-тесты`, `разработка/выпуск`). Add them with new ids, without changing n01–n48.
- **The remaining measurement parts from the task plan** — 8 tasks of 2026-11-30 and K2 (`.tmp/study/eval_pre.py`, same bench snapshots) and `cargo xtask eval --hints` — were not part of this step. Measure them together with stage 1 on the same baseline binary.

## 4a. Working server with help (supplement, 2026-12-05 19:07 UTC)

The owner enabled preprocessing on the "Agent connection" page: this is a user setting, off by default, and it is not in "Administration → Settings" (i:01M93SJK3ZEH7T0CJ8QASBCSA4). Same set and same command, server 0.0.34-m8.9.1, live memory, 2 repeats — result in
`eval/results/2026-12-05-helper-needles-prod-pre.md`.

| | search hit@5 | hints: entry · verbatim | Reference: calls · all retries | Time p50/p95 | Tokens p50/p95 |
|---|---|---|---|---|---|
| Working server, reference on. | 46/48 (96 %) | 40/48 (83 %) · 24/48 (50 %) | 86/96 (90 %) · 43/48 (90 %) | 3.1/3.4 s ¹ | 883/1949 |

¹ Based on the first retries.

- Call totals: `ok` 91, `fallback` 5 (`unavailable` — in 1 of 48 first retries).
- Losses: "answer in excerpt" — 6 calls, "top-10 RRF" — 4.
- In the `task` breakdown — 30/34, notes — 8/10, rules — 4/6.
- **The baseline for stage 1 is now dual.** The snapshot copy is kept for reproducibility on a single binary. The working server with reference provides a live data point: 86/96 and 43/48. Stage 1 must not fall below either of them.

## 4b. Supplement to the set n49–n63 (step 2, 2026-12-05 19:19 UTC)

15 new needles (n01–n48 unchanged), all verified against live memory: 11 tasks with no shared words with the lesson (n49–n59) and 4 answers from the middle of long notes "development/build-and-tests" and "development/release" (n60–n63, answer at 0.41–0.63 of the text length). The snapshot contains 7 of them (n51, n52, n56, n57, n58, n60, n62). Working server 0.0.34-m8.9.1, reference enabled, 2 retries — results in
`eval/results/2026-12-05-helper-needles-prod-pre-add.md`.

| Search hit@5 · hit@20 | Hints: verbatim | Reference: calls · all retries | Totals | Tokens p50/p95 | Time p50/p95 ¹ |
|---|---|---|---|---|---|
| 3/15 · 5/15 | 1/15 | 4/30 · 2/15 (n61, n62) | `ok` 20, `fallback` 2, `empty` 8 | 1488/2248 | 3.1/5.1 s |

¹ Based on the first retries.

- Losses by stage (calls): candidates 14 (n49, n50, n54, n55, n56, n58, n59), top-10 RRF 8 (n51, n52, n60, n63), answer in excerpt 2 (n53), model input 2 (n57 — 8th excerpt, models show 5). Coverage threshold not met for n51, n54, n56, n59.
- The hybrid "prompt" list places n52, n57, n63 at positions 7, 2 and 16, n59 at position 22 with 40 fragments. n49, n50, n54, n55, n56, n58 are not in the first 40 under any query variant (with rerank, by sentences). The reranker is not installed on the working server.
  (`warnings: ["reranker not installed"]`).
- On the old set, the n40 `CAST(? AS INTEGER)` answer is truncated at a sentence boundary after `?` inside backticks. The n08 answer is a line under a heading that matched the query, with no shared words of its own.
- Total on the working server: 90/126 calls, 45/63 needles across all retries. Conclusions and decisions — stage 1 specification `docs/specs/2026-12-05-helper-v2-stage1.md`.

## 5. Limitations and concerns

- The reference on the working server cannot be measured until the owner enables preprocessing. Reference (B) was taken on the snapshot from 2026-11-29 and binary 0.0.32: it has M8.4 timings and rerank in 14 of 68 calls. On 0.0.34 (rerank up to 10 s) RRF and the n16 loss may differ. A re-measurement is possible on the release 0.0.34 build, but cargo is currently occupied by task 4 M8.10.
- Needles n26, n27 and n37–n48 exist only on the working server, so the reference was not measured for them.
- The model gateway returned 502, and model latency was 5–9 times higher than 2026-11-30. Model latency and failure metrics for this window must be re-measured before stage 2.
- Repeats with the same input are not independent: the second repeat has a prefix cache `llama-server`. The model verdict is stochastic, but the latency and failure class of the second repeat differ. The latency in the summary is based on the first repeats.
- The needles were composed by the agent from memory entries. The wording is closer to the entry text than to a live agent's queries, so the results are at the ceiling.

## 6. Reproduction

```powershell
# (A) рабочий сервер из CLAUDE.md, токен из ~/.zeroaimemory/config.toml
py -I -X utf8 eval/tools/helper_needles.py --label prod
# (B) снимок: копия .tmp/study/server/snapshots/zeroaimemory-pre → .tmp/helper-v2/snap,
#     сервер стенда на 127.0.0.1:7812 (.tmp/helper-v2/snap_server.py start | stop)
py -I -X utf8 eval/tools/helper_needles.py --url http://127.0.0.1:7812 `
   --token-file .tmp/study/server/study-token.txt --label snap-m883 --modes search,prompt,deep --reps 2
# пересборка сводки без сервера (стадии — заново по частным трассам прогона)
py -I -X utf8 eval/tools/helper_needles.py --rebuild eval/results/2026-12-05-helper-needles-snap-m883.json `
   --run-dir .tmp/helper-v2/runs/snap-m883-20261205-184611
```

The texts of reference documents, hints, and traces (with memory text) are stored in a private directory `.tmp/helper-v2/runs/` and are not included in git.
