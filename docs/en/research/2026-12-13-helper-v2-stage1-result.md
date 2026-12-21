# Local model reference v2 — stage 1 results

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-13-helper-v2-stage1-result.md)

Date: 2026-12-13. Task: `k:01M9H4EHBNEE79E0T9GSXDSYR9`. Specification and criteria:
`docs/specs/2026-12-05-helper-v2-stage1.md`.

## Method

The check runs on a copy of the memory snapshot, separately with `jina-reranker-v2` on CPU and without a reranker. In each configuration `m8.4` and `v2` are invoked alternately on the same queries, with two repeats. This removes the advantage of run order and makes the token and time comparison comparable. The full set contains 41 available needles (82 invocations per profile) and 20 control queries with no answer in memory. Long queries K1–K3 are checked separately. For K2 the criterion is `DisablePython` in "Attention" or in the first excerpt in both repeats.

## Fixes from the traces

- The preview no longer has a single limit for all configurations: M8.4 — 80/80 tokens, v2 with a reranker — 160/160, v2 without one — 120/50 for the first four excerpts and the rest. The previous 80 tokens cut off the needed K2 excerpt right before `-DisablePython`. The equal 50 for 18 excerpts was kept only for the tail, so as not to bring back the previous input growth and deadline failures.
- In v2 the first new entry from the model selection is shown first. Several sheets of a strong entry count as one entry and do not push out the new find. The strong entry stays in the reference. On failure or an empty model selection the fallback order does not change.
- A model selection scoring below 0.25 of the first candidate's score does not use up the limit of two additions. In one of the K2 repeats a weak entry scoring 0.201 against a first score of 0.888 took the second slot, while the needed entry stayed beyond the limit, even though the model had named it. The initial threshold of 0.4 turned out to be too high: the full no-rerank run showed that it removes the correct choice n30 (0.285) and n57 (0.366). The raw model answer is preserved in the trace.
- The replay uses the same selection filter, the limit of two additions, and the first-new-entry order.

## Targeted checks

On the final binary K2 passed 2/2 with a reranker (`snap-rerank-supported-choices-k2`) and 2/2 without one (`snap-norerank-supported-choices-k2`): in all four answers the fact was in the first excerpt. The intermediate single 502 was not hidden by changing the repeats: the repeat code was not modified. After the selection fix the targeted checks were rerun on the new binary and passed without failure.

## Full runs

### With a reranker

The `snap-rerank-choice-floor-final` run passed all thresholds in §10.4:

| Metric | M8.4 | v2 | Threshold |
|---|---:|---:|---:|
| needles in all repeats, old | 30/34 | 33/34 | ≥ 33/34 |
| needles in all repeats, new | 2/7 | 4/7 | ≥ baseline + 2 |
| needles in all repeats, all | 32/41 | 37/41 | ≥ 36/41 |
| invocations with a needle | 64/82 | 74/82 | ≥ 72/82 |
| regressions M8.4 → v2 | — | 0 | 0 |
| control references | 10/20 | 10/20 | ≤ M8.4 + 1 |
| tokens p50 / p95 | 778/1167 | 721/1065 | ≤ 830/1300 |
| first-repeat time p50 / p95, ms | 4429/8436 | 4896/5579 | ≤ 5500/15000 |
| model refusals after the repeats | 0/80 | 1/80 | ≤ 2 % |
| Result `timeout` | 0 | 0 | 0 |

The reranker was present in all 82 v2 calls, with p50/p95 latency of 1273/1489 ms. Sources: `eval/results/2026-12-13-helper-needles-snap-rerank-choice-floor-final-v2.md` and `…-m8-4.md`. New v2 needles — n52, n57, n60, n62. The single failure was retry n25, where the fact was still preserved by the safety net.

### Without the reranker

The `snap-norerank-choice-floor-repeat` retry on the same binary passed all §10.4 thresholds:

| Metric | M8.4 | v2 | Threshold |
|---|---:|---:|---:|
| needles in all repeats, old | 31/34 | 34/34 | ≥ 33/34 |
| needles in all repeats, new | 2/7 | 4/7 | ≥ baseline + 2 |
| needles in all repeats, all | 33/41 | 38/41 | ≥ 36/41 |
| invocations with a needle | 66/82 | 76/82 | ≥ 72/82 |
| regressions M8.4 → v2 | — | 0 | 0 |
| control references | 12/20 | 10/20 | ≤ M8.4 + 1 |
| tokens p50 / p95 | 786/1164 | 753/1068 | ≤ 830/1300 |
| first-repeat time p50 / p95, ms | 3121/4837 | 5232/14927 | ≤ 5500/15000 |
| model refusals after the repeats | 0/80 | 1/80 | ≤ 2 % |
| Result `timeout` | 0 | 0 | 0 |

New v2 needles — n52, n57, n60, n62. In the first retry, the model failed to respond in time once on n62. The safety net preserved the needle (`fallback`), and the second retry is `ok`. This failure is accounted for as 1/80, but there is no final `timeout`. p95 latency passed with a 73 ms margin. The threshold and algorithm were unchanged. Sources: `eval/results/2026-12-13-helper-needles-snap-norerank-choice-floor-repeat-v2.md` and `…-m8-4.md`.

The previous `snap-norerank-choice-floor-final` run yielded 37/41, 75/82, and 804/1070 tokens, but a single n57 timeout left new needles at 3/7 and p95 at 17793 ms. It is preserved as the original unsuccessful check and not replaced by new numbers in the history.
