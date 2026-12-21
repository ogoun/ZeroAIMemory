# Clean memory. Primary sources and return to the task

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-provenance.md)

December 15, 2026. Continuation of the [property and common-prefix check](2026-12-15-dialog-fields.md).

**Release postponed.** The selection has become more precise and shorter. The full input in the main series decreased on two clients. The new input grew on both in every ordering. The quality improvement on independent working tasks is not yet proven.

## How we tested

We compare the Normal and experimental Clean modes. Normal preserves the client's standard history. Comparing with the previous Clean memory v1 requires the [earlier experiments](2026-12-15-dialog-clean.md#how-the-result-changed-relative-to-v1). No new direct comparison with v1 on identical sessions was conducted here. Numbers 17–21 denote local builds for research.

We distinguish three questions.

1. Are exactly the required sources selected when the history is known? We compare step identifiers. We count omissions and extra entries separately. We measure text size in UTF-8 bytes without wrappers.
2. Did the client answer the control question correctly? We check for an exact match with the specified answer. We separately check the history-replacement receipt. Preserving the standard input can lead to a correct answer even when the replacement itself fails.
3. What is the client's actual cost? The full input equals the sum of the new input, cache read, and cache write. We take the new input from the provider's counters. We exclude the setup symmetrically. We count output tokens separately. These numbers do not express price.

## Source selection

Before the edits, [18 synthetic cases](../../../eval/tools/dialogue_provenance.py) were recorded. The queries cover an answer without a source, same-named objects, identical values in different fields, quotes, cancellation, conflict, computation, a reference to another object, and a chain of corrections.

| Check | Build 17 | Build 18 and later |
|---|---:|---:|
| Full set match | 14/18 | 18/18 |
| Required steps issued | 38/38 | 38/38 |
| Extra steps | 7 | 0 |
| Text volume | 1,725 B | 1,375 B |
| Retrospective primary-source annotation | 6/9 | 9/9 |

The volume decreased by 20.3%. All 60 previous selection checks are preserved. Nine retrospective questions were composed after studying the old run and relate to the full registry. These sets should not be combined into the overall accuracy metric.

- A short heading before the object code is allowed. When only the field name matches, priority goes to the explicit link between the name and the code of the same family. Separate checks apply for reverse lookup by value and for multiple objects.
- A simple repeat of an answer can be omitted when an object's identity with an earlier value from the user message is proven. Context is preserved for history queries, quotes, inconsistent answers, and constraints. In a new-value query, an intermediate explicitly replaced edit is also cut.
- The tool could return a newer number without the field name. The associated closed chain is preserved in the original roles. Tool content is not transferred into user instructions.

## Main series on clients

[Series 18 summary](../../../eval/results/2026-12-15-dialog-provenance.json) contains three scenarios. `archive` and `manifest` check object properties and tables. The new `handover` has two similar codes, a named job, a manual restart prohibition, two fixes, arithmetic, a return to the job, a previous version request, and an unknown property.

For each client and scenario pair, two orders were run, Normal → Clean and Clean → Normal. There are 192 scored turns and 24 setup turns in total. 22 control answers per mode for each client were obtained by repeating 11 different questions. The clients are Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi 2.10.0 with `k3.1-pro`. The working profiles were not changed.

| Metric over 48 turns of each mode | Codex Normal | Codex Clean | Kimi Normal | Kimi Clean |
|---|---:|---:|---:|---:|
| Correct control answers | 22/22 | 22/22 | 20/22 | 22/22 |
| Full input | 696 598 | 659 410 | 720 224 | 666 693 |
| New input | 8 214 | 10 544 | 14 851 | 23 336 |
| Output | 304 | 332 | 2 287 | 2 183 |
| New input on independent questions | 128 | 1 000 | 942 | 1 524 |
| New input when returning to the topic | 182 | 476 | 769 | 2 531 |

Full input dropped by 5.34% for Codex and 7.43% for Kimi. New input grew by 28.37% and 57.13%. Under Normal, the first growth was 29.63% and 52.10%, and under Clean it was 27.27% and 62.44%. For Kimi, two Normal misses fell on turns 3 and 5 of a single `manifest` run. In the second pair, both sides coped. 96/96 substitutions were delivered. Context preparation time p50/p95 in ms was 15/26 for Codex and 11/22 for Kimi.

### Where new input comes from

`ZAM_MEASURE_PREFIX=1` is enabled in the test proxy. Within a dialogue, fingerprints of the service portion before the first human reply, and of individual instruction and tool fields, are compared. Only sizes, tool count, and change indicators are kept for publication. The text and hashes of service input do not enter the report.

No changes in these fields were observed between adjacent requests in the main series. The sizes matched between the two modes for Kimi in 6 of 6 pairs and for Codex in 1 of 6. In one Codex pair, the initial part occupied 65 892 and 67 077 bytes, and in the remaining differing pairs the difference was 1–3 bytes. Even in the Codex pair with identical sizes, new input grew from 362 to 740. For Kimi, the initial part occupied 11 759 bytes, and 26 tool descriptions occupied 47 783 bytes. A zero in an individual Codex tool field characterizes only the observed request structure.

Matching lengths between sessions does not guarantee equal content. A change in the set of sources reduces the common prefix of two adjacent requests. When returning to the topic, a source removed earlier may again require processing. The observations are consistent with this explanation. They do not reveal the provider's internal cache policy.

## Identical future agent history

[Tokenization check](../../../eval/tools/dialogue_stable.py) uses 31 turns of four scenarios, given answers, a full setup write, and a fixed JSON with an empty tool list. A local Qwen tokenizer file with SHA-256 `0997f410c57a1f4e53b09e4be8f4a172d90edd9564368fb0847030937229b9f3` is used. Counted are all JSON tokens, the remainder after the common prefix with the previous turn, and the minimal remainder among all past turns of the same scenario. The last estimate is optimistic.

| Presentation | The entire input | Remainder relative to the previous turn | Best remainder |
|---|---:|---:|---:|
| Full history | 49 119 | 15 679 | 15 679 |
| Clean 18 | 11 572 | 9 184 | 8 778 |
| Clean 19–21 | 11 363 | 8 984 | 8 574 |
| Clean with the turn number at the beginning | 11 489 | 11 395 | 11 394 |
| Clean with the turn number at the end | 11 458 | 9 079 | 8 669 |

In this representation, total input relative to history dropped by 76.9%, and the remainder relative to the previous turn by 42.7%. The difference between the last two lines shows the cost of mutable fields at the beginning of the request. For your own agent, it is better to keep service identifiers out of the model input. Control without a number is already implemented. This is a calculation without generation and without provider rates.

On a single `handover`, the remainder relative to the previous turn is 787 for the full history, 1 074 for Clean 18, and 874 for Clean 19–21. Even the reference serialization loses to the full history here. In build 19, only two of the 31 inputs changed. At turn 8, steps 1, 4, and 7 remained, with the job binding, the prohibition, the region, and the last value. At turn 10, only step 1 remained. The sizes of these requests dropped from 350 to 227 and from 215 to 129 tokens.

## Late registration and retries

Registration by identifier is possible after the initial reply. If the server has no record of that first exchange, it cannot associate the name “Kontur” with JB-208. In a separate replay, the server selected turns 3–7 at turn 8. Combining this selection with the full local conversation added an extra block. In [series 19](../../../eval/results/2026-12-15-dialog-handover.json), one Codex turn at an instruction boundary kept the original input. Its usage is included. The block breakdown for the full conversation is omitted in this case to avoid attributing an earlier block to a different turn.

[Series 20](../../../eval/results/2026-12-15-dialog-handover-20.json) checked reconciliation under numbering that starts at one. In the active proxy the number is assigned before registration, so the first saved entry may have number 2. Build 21 checks both numbering schemes. [History reconciliation](../api-compat.md#context-blocks-context_blocks_v2) is limited to one additional initial pair, an exact match of all remaining pairs, and reproducibility of every step the server selected. If there is any discrepancy, the usual merge is used. The ban on moving history through a developer instruction remains in force.

| Build | Client | Receipts | Total input Normal → Clean | New input Normal → Clean |
|---|---|---:|---:|---:|
| 19 | Codex | 19/20 | 274 576 → 277 760 | 724 → 5 919 |
| 19 | Kimi | 20/20 | 288 163 → 277 585 | 3 746 → 6 462 |
| 20 | Codex | 20/20 | 274 456 → 272 774 | 724 → 1 376 |
| 20 | Kimi | 20/20 | 287 490 → 276 678 | 3 669 → 5 997 |
| 21 | Codex | 20/20 | 274 576 → 272 754 | 724 → 1 248 |
| 21 | Kimi | 20/20 | 288 193 → 277 304 | 3 724 → 6 496 |

In all three repetitions each client answered 8/8 control questions in every mode. These are four different questions in two orders. [Series 21](../../../eval/results/2026-12-15-dialog-handover-21.json) checks only `handover`. There are no new client runs of `archive` and `manifest` for it. The builder confirmed the equality of 42 reference representations of the remaining scenarios for full and delayed registration. These representations check the server's answers before merging with the local history. They do not prove the equality of client behavior.

On the latest build the full input on `handover` relative to Normal is lower by 0.66% for Codex and 3.78% for Kimi. The new input is higher by 72.38% and 74.44%. For Codex the number of new tokens is the same in both orders. For Kimi the growth was 92.52% and 57.89%.

On turn 8 in series 18 six pairs remained. In series 20 one pair was preserved and a 487-byte insertion was formed. In series 21 all four cases preserved three pairs in their original roles with no insertion. According to the proxy diagnostics, reconciliation passed on turns 2–10 in all four Clean dialogues. Only the setup is available on the first turn.

An improved context composition does not guarantee a smaller client message. On turn 8, between series 20 and 21, the JSON of messages passed by Codex grew from 69 226 to 70 275 and 70 278 bytes, while the new input dropped from 191 to 121 tokens in both repetitions. For Kimi the message input grew from 14 321 and 14 640 to 15 543 and 15 220 bytes, and the new input grew from 366 and 439 to 640 and 572 tokens. A separate analysis of the cost of source messages with metadata is required for Kimi. Different sessions and cache state make it impossible to attribute the entire difference to the rebuild alone.

The build 21 checks covered 26 dialogue tests in `zam-core`, 237 proxy tests, 39 run and HTTP API tests in `zam-server`, and 46 checks of Python, formatting, and clippy across the three changed crates. A separate HTTP check passed JSON Schema validation, independent fingerprint reconciliation on both clients, rejection on an internal gap, 20 entries in parallel with reads up to step 510, and recovery of five observations.

## Cross-lingual search with a local model

The [background handler](../../../eval/tools/dialogue_alias_worker.py) works only on eight fixed synthetic sources. Qwen Flash Next receives one entry and suggests up to four nouns in two languages. Verification queries and reference answers are not available to it. Only the source message can become an output candidate. The index exists in the process memory. A single executor does not accept the next assignment until the previous one is finished. It is not connected to the production proxy.

The [two runs](../../../eval/results/2026-12-15-dialog-worker.json) use 12 identical questions, including a missing answer, two objects, and arithmetic. The interval is measured from the moment each entry is created to the re-check before publication. The readiness windows are reproduced from these measurements. Between entries the stand waited for the task to complete, so the experiment does not measure the queue under a message stream.

| Entry availability | Ready I | Selected exactly I | Ready II | Selected exactly II |
|---|---:|---:|---:|---:|
| Without an index or up to 500 ms | 0/8 | 3/12 | 0/8 | 3/12 |
| 750 ms | 0/8 | 3/12 | 4/8 | 7/12 |
| 1 000 ms | 0/8 | 3/12 | 7/8 | 9/12 |
| 1 500 ms | 0/8 | 3/12 | 8/8 | 10/12 |
| After completion | 6/8 | 8/12 | 8/8 | 10/12 |

No extra sources were found. Under full wait the output volume grew from 83 to 391 and 474 bytes due to the entries found. Both repeats missed the questions about the bakery and the pier. In the first repeat, two attempts ended without a result and without information about model usage. The cause of these two failures is unknown. Measured 1,048 input and 176 output tokens across six calls. In the second repeat, all eight calls were measured, 1,396 input and 257 output. These costs belong to the auxiliary model.

Tests with controlled termination covered a busy executor, a corrupted response, a scope change, an access denial, cancellation, editing, and history break. Generation wait must not be folded into user request latency. A practical solution requires measuring total utility over the real interval between write and read.

## Next checks and release conditions

1. Split new tokens by purpose on fresh Codex and Kimi tasks. Compare independent computation, return to topic, continuation of the same task, and read after a fix. In each pair, keep equal permissions, one client version, and identical available tools. Supplement the source counts with a check of constraint preservation and correctness of factual actions.
2. For a future agent, compare a constant policy with selective issuance of permitted tools on the same tasks. Measure real cost together with additional requests. Keep session, time, and delivery identifiers outside the text. Do not add history just to hit the cache.
3. For cross-language tasks, measure performance under sequential writes, index aging, and frequent access changes. Until this check, keep the background dictionary in the test environment. Compare the gain by resolved tasks against the cost of both models.
4. Before release, run a separate acceptance test on independent working dialogs. Required are preservation of constraints and evidence, growth in resolvability, and a sustained reduction in both total and new input for each client under both orderings. Repeats of the same questions do not replace this acceptance test.

The [reproduction order](../../../eval/README.md#первоисточники-и-возврат-к-заданию) describes how to prepare the inputs. The checks cover the modified components. A full release cycle was not performed.

In the [next study](2026-12-15-dialog-cost.md), cost is broken down by turn purpose. A warehouse request was used to check selection of the source row for calculation, correction history, and preservation of the prohibition.
