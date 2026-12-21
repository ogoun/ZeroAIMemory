# Clean memory. Selection accuracy and consumption on topic switch

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-fields.md)

December 15, 2026 · [Previous experiments](2026-12-15-dialog-paired.md) · [Key data](../../../eval/results/2026-12-15-dialog-fields.json) · [Archive repeat](../../../eval/results/2026-12-15-dialog-archive.json) · [Table repeat](../../../eval/results/2026-12-15-dialog-manifest.json)

**The release remains postponed.** Total input decreased for both clients. There is no sustained reduction in new input and quality improvement on both clients. On Kimi, two Normal responses in one pair did not match the reference. In the reverse order there was no accuracy difference. On Codex, the gain in new tokens depends on a single pair with different source request sizes.

## What exactly was compared

Normal preserves the client history. Clean memory (hereafter Clean) in the experimental v2 variant selects information by the current request and preserves part of the history in the original roles. Both modes receive the same tasks. The Clean flag is enabled only in the test proxy. The local model did not participate in the Codex or Kimi responses.

Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi 2.10.0 with `k3.1-pro` were compared. Each client has three artificial scenarios. `manifest` contains two tables of 150 entries, a reference by name, an interruption for arithmetic, a quota correction, and a permission check. `archive` contains two similar entries, several properties, and a question with the correct answer `UNKNOWN`. `bridge` contains a search by Russian name via code, a seals table, an exhibit transfer, an issue prohibition, and a return after a topic switch. The last scenario was also used in the previous series.

On the frozen build 13, each scenario was run in the order Normal, Clean, Clean, Normal in separate sessions. The first turn sets the context before registration. The costs include all seven subsequent turns, and the quality assessment covers questions with fact retrieval, prohibition checks, or absence of an answer. In total there are 168 scored turns and another 24 setup turns. In each mode, each client has nine substantive questions, each asked twice. The repeats are dependent. The provider cache was not cleared between runs.

### Results of the frozen build

| Client and mode | Exact answers to questions | All exact answers | The entire input | New input | From cache | Output |
|---|---:|---:|---:|---:|---:|---:|
| Codex Normal | 18/18 | 42/42 | 648 592 | 13 382 | 635 210 | 262 |
| Codex Clean | 18/18 | 42/42 | 579 348 | 12 556 | 566 792 | 262 |
| Kimi Normal | 16/18 | 40/42 | 644 966 | 16 845 | 628 121 | 2 420 |
| Kimi Clean | 18/18 | 42/42 | 585 601 | 24 549 | 561 052 | 1 526 |

Input equals the sum of new tokens and cache reads and writes. In this series the write equals zero. Total input decreased by 10.68% for Codex and 9.20% for Kimi. Taking output into account, the decrease was 10.67% and 9.31%. This is a volume comparison, the cost depends on the tariff. On both clients Clean received 42 receipts each with no selection refusals. The median and p95 processing time in the proxy were 17 and 28 ms for Codex, 13.5 and 26 ms for Kimi. Generation latency is not included here.

| Client | Scenarios | Input Normal → Clean | New input Normal → Clean | Exact answers to questions Normal → Clean |
|---|---|---:|---:|---:|
| Codex | manifest | 254 384 → 196 492 | 10 036 → 7 240 | 6/6 → 6/6 |
| Codex | archive | 190 916 → 190 154 | 438 → 1 094 | 8/8 → 8/8 |
| Codex | bridge | 203 292 → 192 702 | 2 908 → 4 222 | 4/4 → 4/4 |
| Kimi | manifest | 239 576 → 199 290 | 9 482 → 12 226 | 4/6 → 6/6 |
| Kimi | archive | 196 289 → 192 060 | 2 392 → 4 983 | 8/8 → 8/8 |
| Kimi | bridge | 209 101 → 194 251 | 4 971 → 7 340 | 4/4 → 4/4 |

On Kimi, the first Normal pass did not give an exact answer to the questions about area and quota before the correction. The saved data contains match flags. They do not make it possible to establish whether the model erred in the number or in the format. Both responses are recorded in the statistics as errors.

### Stability check

| Order | Codex, new input Normal → Clean | Change | Kimi, new input Normal → Clean | Change |
|---|---:|---:|---:|---:|
| Normal first | 8 480 → 6 044 | −28,73% | 8 709 → 12 360 | +41,92% |
| Clean first | 4 902 → 6 512 | +32,84% | 8 136 → 12 189 | +49,82% |
| Together | 13 382 → 12 556 | −6,17% | 16 845 → 24 549 | +45,73% |

On Codex, new input decreased in one of the six pairs. In that pair, on the first turn after registration in `manifest`, Normal consumed 5,102 new tokens and Clean consumed 1,524. The total size of the source message arrays over seven turns was 687,855 and 556,059 bytes respectively. In the reverse order the sizes are nearly equal, 556,060 and 556,084 bytes, and new input grew from 3,229 to 3,620 tokens. The difference in the first pair cannot be attributed to a single selection.

On four independent turns the history in Clean was empty. New input on them was 128 → 992 for Codex and 1,693 → 1,534 for Kimi. On the first four questions after returning to the topic, costs grew for both, from 154 to 344 and from 714 to 1,835 respectively.

## Where new tokens come from

Within the same Clean session, message arrays were compared before and after processing. The length of the common prefix with the previous turn is measured in full 128-byte blocks, up to 512 KiB. Hashes are kept only in process memory. Separate instructions and tools outside the array are not included in the count.

| Client | Total size, bytes | Sum of common prefixes, bytes | Remainder, bytes |
|---|---:|---:|---:|
| Codex | 3 129 678 → 2 930 768 | 3 066 624 → 2 841 344 | 63 054 → 89 424 |
| Kimi | 816 380 → 629 780 | 756 608 → 525 696 | 59 772 → 104 084 |

After selection, the entire array shrinks, but when the set of sources changes, the match with the previous request often ends earlier. The remainder can grow. It does not predict the exact charge. For example, on the sixth turn `bridge` with Codex Clean has a common prefix of 67,072 bytes in both repeats, while cache reads were 13,440 and 12,800 tokens. The report preserves the series for each turn.

The [reference agent](../../../eval/tools/dialogue_agent.py) places the constant instruction and the explicit list of allowed tools before the mutable sources and the question. These tasks have no tools. For 21 turns, the entire JSON was measured without generation. On build 13, history took 97,131 bytes, Clean took 24,688. The total remainder after the exact common prefix dropped from 31,094 to 18,640 bytes. A full tool catalog would add 12,537 bytes, all in the common part. This is a measurement of the future agent's format. It does not evaluate the cache of a specific provider.

## Required and extraneous information

The [markup](../../../eval/tools/dialogue_fields.py) was fixed before tuning. Each check requires the presence of the specified lines and the absence of forbidden fragments in the selected blocks. In the deferred part, the first result of the new logic was obtained on build 13. After error analysis, this part became regression.

| Set | Before edits, 10 | Frozen, 13 | After analysis, 15 |
|---|---:|---:|---:|
| Development, 23 required and 23 forbidden fragments | 6/14 | 14/14 | 14/14 |
| Deferred, 22 required and 27 forbidden | 5/15 | 9/15 | 15/15 |
| Gaps and extras in the deferred part | 1 and 15 | 1 and 5 | 0 and 0 |

The first result on deferred queries shows reduced noise with one remaining gap. The sets were compiled as part of this development. To verify transfer to working dialogs, other sessions are needed. Two previous sets of 19 and 12 cases together with the new ones give 60 checks. Exact marker matches do not guarantee the absence of other unnecessary fragments.

The core accounts for the identifier, the requested property, the literal value, and the order of explicit corrections. It preserves active conditions, quoted phrases, and the ability to compare history. For the command "repeat the last answer," extension by the object code from the last question is excluded. In the proxy, a completed exchange with a tool remains in its original roles if the needed fact is found only in the output. Source cancellation, independent arithmetic, and a call with a result outside the turn were checked separately. These are tests on request arrays. In live scenarios, tools are forbidden.

## What was found beyond the markup

After the main runs, for nine questions, 17 primary sources were noted in history with a recorded setup turn. We count "question — source" pairs. A primary source contains the original entry, a name-to-code link, or a required condition. A previous answer that repeats the value counts as supplementary. This is a diagnostic criterion adopted after reviewing the results. It does not mean that any supplementary mention is harmful. Cross-checking [source numbers](../../../eval/tools/dialogue_prefix.py) is performed by the reference agent's blocks against the given answers. For live clients, receipts and the number of saved exchanges are checked separately.

| Build | Fully matched | Primary sources missed | Additional | Agent JSON for turn 21, bytes |
|---|---:|---:|---:|---:|
| 13 and 15 | 5/9 | 0/17 | 11 | 24 688 |
| 16 | 5/9 | 0/17 | 9 | 24 481 |
| 17 | 6/9 | 0/17 | 6 | 24 115 |

Between 13 and 15 all 42 agent request hashes matched across three scenarios in two registration variants. Moving to 16 changed turn 5 in `archive`. Moving to 17 changed turns 5 and 7 in `manifest`. The affected scenarios were therefore rerun. Such reruns do not replace the original comparison and do not constitute a full run of the latest build across all three scenarios.

**Archive.** The `checksum of` line contains the substring `sum of`. Because of this, the whole-set summation mode was triggered. A word-boundary check removed the unrelated entry and shelf. For turn 5 in both clients, three exchanges remain instead of five. The agent request dropped from 779 to 572 bytes. On this turn, across two reruns, the new Clean input changed from 210 to 106 on Codex and from 1,312 to 673 tokens on Kimi. This compares different runs with possible cache effects.

**Tables.** In the final request, after returning to the object, the previous quota entered the context twice — from the table row and from the old numeric answer. Now the current-value request accounts for the phrasing of the request after switching to the topic. Excluding a repeated number requires one object, a match of the question subject, field, and original value, and a later explicit correction. Version comparisons, direct mentions of the number, and active prohibitions are checked separately. On the given history, four sources remain for the last question instead of six. These are the object designation with a prohibition, the area, the previous answer about the area, and the new quota.

### Rerun paired checks

These experiments include 112 counted and 16 setup turns. In both orderings the answers matched the reference. All 56 Clean requests after registration received receipts. The summaries remain separate.

| Scenario and client | Correct in every mode | Input Normal → Clean | Change | New input Normal → Clean | Change |
|---|---:|---:|---:|---:|---:|
| Archive 16, Codex | 8/8 | 194 144 → 190 968 | −1,64% | 1 208 → 1 756 | +45,36% |
| Archive 16, Kimi | 8/8 | 196 304 → 191 150 | −2,63% | 2 426 → 4 245 | +74,98% |
| Tables 17, Codex | 6/6 | 229 898 → 196 311 | −14,61% | 6 458 → 8 305 | +28,60% |
| Tables 17, Kimi | 6/6 | 236 063 → 198 130 | −16,07% | 8 616 → 11 049 | +28,24% |

On the changed turns 5 and 7, the total new Clean input in `manifest` relative to 13 dropped from 582 to 371 on Codex and from 2,840 to 1,515 on Kimi. On the last turn of the first rerun, Codex kept two exchanges and added a 339-byte insertion. In the second rerun it kept four exchanges with no insertion. The composition of the request cannot be reconstructed from the number of remaining exchanges alone.

The increase in new input relative to Normal persisted across the entire scenario. On arithmetic alone across two reruns, Codex on build 17 received 64 new tokens in Normal and 1,452 in Clean. The difference of 1,388 tokens accounts for 75% of the 1,847-token overspend. On Kimi at the same step the difference is 315 out of 2,433. The causes of the discrepancies should be investigated separately for each client.

### What else enters the context

At the end of `manifest` the model receives the already-known area again. In `archive`, when the checksum is requested, owner details and the previous answer about the owner remain. When the shelf and checksum are requested, owner details and two previous answers remain. All six additional sources across nine questions are concentrated here. Discarding any previous answer is risky. It may contain the only link between objects, a computation result, or a user condition.

## Local Qwen

[A separate test bench](../../../eval/tools/dialogue_aliases.py) simulates background index preparation. After each of eight artificial entries, `qwen3.8-flash-next-unsloth-ud-q4_k_xl` receives one fact and returns up to four words. No future questions appear in the request. After a format check, the words may point to the source text. Before use, the presence of the entry in the available snapshot, sequence completeness, pair hash, status, and cancellation list are verified. Generated words do not enter the context or persistent memory. Both selection methods enforce a limit of 1,024 bytes of source fragments per question.

| Check on 12 questions | Exact without Qwen → with Qwen | Gaps | Extra sources | Bytes for the entire set |
|---|---:|---:|---:|---:|
| Build 13 | 3 → 7 | 9 → 1 | 7 → 7 | 536 → 967 |
| Build 15 | 3 → 11 | 9 → 1 | 0 → 0 | 83 → 514 |

The difference between the builds includes a change in regular search. The location verb by itself stopped linking different objects when the subject of the question is explicitly named. Both runs left out the secondary object "pier" in the entry about the lighthouse. In build 15, eight additionally found sources increased the context by 431 bytes. Such growth is useful if the question cannot be answered without this data.

Two runs used 1,404 input tokens of the local model each, with 168 and 183 output tokens respectively. Each run produced eight valid results. The median time per entry is 2,019 and 498.5 ms. Within 1.5 s, 0/8 and 8/8 were ready, and within 5 s, 8/8 in both cases. These are measurements of sequential calls on free slots. The difference in time cannot be explained by a change in selection. A full queue, competing edits, and the cost of the main agent's responses were not tested in this experiment. Background generation for working dialogs is not enabled.

## Next iteration

The results of the next stage and the remaining criteria are given in the [report on primary sources and return to the task](2026-12-15-dialog-provenance.md).

1. Mark when to annotate before a new run, when the old answer is the only evidence, and when it is a repeat of the original field. Add arbitrary names at the beginning of an entry, same-named objects, two consecutive corrections, questions about a previous version, and a correction resulting from a tool. Accept an answer exception only when its source, version, and all active constraints are preserved.
2. Separate the influence of client dynamic instructions from memory itself in tests. Compare the pair before the run by tool set, version, model, and length of the initial part of the request. For analysis, store sizes per turn without text and the reason for saving each entry. Keep all failed attempts. In the analysis, show separately the pairs with changed service context.
3. Check on an agent with a fixed policy and issuance of only permitted tools how new tokens change when returning to the topic. Record the order of unchanged sources, preserving the original roles and the order of edits. Do not return outdated information for the sake of cache.
4. For cross-language queries, check the index at delays under one second, with a busy model, after replacement, cancellation, and access revocation during processing. If an entry is not verified by the start of the query, use regular selection. Measure separately the number of useful responses and the cost of both models.
5. Before the release decision, conduct an independent check on new working dialogs in Codex and Kimi with the same available information and separate evaluation of clients. The criteria are preservation of prohibitions, growth in the share of solved tasks, reduction of total input, and a sustained reduction of new input in both orders. Repeats of the same scenarios do not replace independent tasks.

## Reproduction

The [run procedure](../../../eval/README.md#свойства-объектов-общий-префикс-и-поиск-между-языками) describes preparing local files. The [builder](../../../eval/tools/dialogue_field_report.py) reads them without provider calls. Each repeat requires a separate output file. Public summaries retain counters, source numbers, and hashes. Addresses, authorization, and response texts are not published.

Build 17 verification covers 23 dialog tests in `zam-core`, 235 proxy tests, and 38 `boot` and `proxy_steps` tests. In the HTTP check, after 490 initial steps, 20 writes were performed in parallel with 20 v1 reads and 20 v2 reads. Step 510 was reached. Five observations were restored. Additionally, 42 Python tests in `test_dialogue.py` were performed. These checks relate to the changed components. The full release cycle was not run.
