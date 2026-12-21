# Clean memory on Codex and Kimi. Verification of December 15, 2026

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-paired.md)

**The release remains postponed.** Selection became more precise on the annotated fragments. In the paired experiment the total input volume dropped, but the number of new tokens grew. On questions with identical available information both modes answered correctly in every case. The improvement in answer quality in such a comparison is not yet confirmed.

[First series and local model measurement](2026-12-15-dialog-clean.md) · [Paired data](../../../eval/results/2026-12-15-dialog-paired.json) · [Control series and markers](../../../eval/results/2026-12-15-dialog-verify.json) · [Stand](../../../eval/README.md)

## Verification design

The installed Codex CLI 0.177.3 with gpt-6.3-astra and Kimi Code 2.10.0 with k3.1-pro were verified. The dialogues are artificial. Isolated servers and proxies, temporary working directories and a separate authorized Kimi profile were used. Tools in the tasks are prohibited. The client response, the proxy entry, the usage counters and the number of receipts were cross-checked. Each scenario included a separate check of revocation and access restoration.

In the first series (label 6) each scenario has four dialogues in the order Normal, Clean, Clean, Normal. The setup message precedes registration and is excluded from the totals. Eight scenarios on two clients gave 376 counted turns and another 64 setup ones. These are repetitions of the same scenarios. The provider cache was not cleared between repetitions.

Seven scenarios use identical source data. This is a correction with a prohibition, two long dialogues of 800 lines with different constraints, a topic switch, a return after one and four independent turns, and a search by Russian name in an English registry. The eighth scenario checks receiving a new revision of the task. Its results are reported separately. Substantive questions are those that require restoring information. Confirmations and arithmetic count toward the spend and the overall accuracy, but are excluded from the number of such questions.

After the paired series the selection in the common core was changed. In the second series (label 10) a single Clean pass over all eight scenarios was run on the same version of each client. The new version of the stand additionally records program hashes even on a single pass. This series verifies the final build. The conclusions about the difference from Normal refer to the first series.

## Comparison with identical data

The entire input equals the sum of new input, cache read and cache write. In these runs the write counters are zero. The values were taken from the client reports and cross-checked against the proxy entry. Tariffs, the cost of local computation and generation duration were not measured.

| Client | Substantive answers Normal → Clean | Total input Normal → Clean | Change | New input Normal → Clean | Change | Output Normal → Clean |
|---|---:|---:|---:|---:|---:|---:|
| Codex | 22/22 → 22/22 | 1 401 920 → 1 184 576 | −15,50% | 47 100 → 60 556 | +28,57% | 566 → 566 |
| Kimi | 22/22 → 22/22 | 1 439 794 → 1 198 013 | −16,79% | 59 130 → 69 099 | +16,86% | 2 577 → 3 014 |

Across all 84 turns with identical information, in each mode and for each client the accuracy is 84/84. In both series orders the new input spend is higher for Clean. For Codex it changed from 23 523 to 29 188 on the first Normal run and from 23 577 to 31 368 on the first Clean run. For Kimi the corresponding pairs were 29 550 → 34 683 and 29 580 → 34 416. Two repetitions make it possible to see the direction of the effect on this set. The error rate on arbitrary dialogues cannot be estimated from them.

| Scenarios | Codex input | New Codex | Kimi input | New Kimi |
|---|---:|---:|---:|---:|
| Short | 81 224 → 80 976 | 308 → 1 732 | 82 325 → 81 431 | 1 136 → 1 570 |
| Five tables | 342 154 → 236 606 | 21 344 → 22 802 | 350 557 → 237 356 | 23 579 → 24 090 |
| Five "reference only" tables | 342 270 → 237 772 | 21 374 → 23 724 | 350 421 → 244 127 | 23 551 → 26 580 |
| Topic switch | 190 416 → 194 720 | 550 → 3 576 | 197 204 → 195 022 | 2 597 → 3 043 |
| Return after one turn | 81 060 → 80 936 | 212 → 472 | 82 237 → 81 710 | 1 110 → 1 882 |
| Return after four turns | 162 624 → 161 606 | 404 → 1 910 | 167 886 → 162 362 | 2 185 → 4 192 |
| Bilingual registry | 202 172 → 191 960 | 2 908 → 6 340 | 209 164 → 196 005 | 4 972 → 7 742 |

Two long histories contributed most of the reduction in total input. For example, for Codex they account for 210 046 of the 217 344 saved input tokens. On the short topic switch both metrics grew for Codex.

### Why new input grows

Across all 20 independent questions for each client, Clean had neither the extra blocks nor the preserved pairs from previous turns. For Codex, new input on these questions grew from 708 to 10 518, which is 9 810 of the 13 456 additional tokens. For Kimi it grew from 3 606 to 7 644. Eight further substantive questions after the distraction gave 350 → 712 for Codex and 1 456 → 3 168 for Kimi. Repeated history omission on four consecutive sum-calculation requests for Kimi cost 3 056 new tokens instead of 1 427 across the two repeats.

A change in the early part of the message array is consistent with reduced cache reuse. A zero insertion size does not guarantee a cheap request. The client may add its own service data, and the provider determines prefix matching. The exact algorithm and the contribution of each of these factors do not follow from the counters.

In the paired series on equal data, the median size of the JSON messages before the first user turn was 66 650 bytes for Codex and 11 759 for Kimi. The total size of the preceding history inside Clean before filtering and the remaining part after it was 1 078 901 → 157 973 bytes and 1 068 110 → 168 320 bytes respectively. The boundaries of the serialized arrays and the service messages of Kimi affect the size. Tool descriptions and request fields outside the array are not included here. These sizes are suitable for diagnostics and are not converted into billed tokens.

Including the update task, 94/94 Clean deliveries were registered on each client without omissions. The median and 95th percentile of context preparation time per the proxy journal were 20.5 and 50 ms for Codex, 17 and 47 ms for Kimi.

## Update task

With two task revisions on the server and two repeats for each client, Normal correctly returned UNKNOWN four times. Clean extracted the current code four times. Obtaining this information is useful for a future agent, but Normal does not have it in the available context. Including such experience in the quality comparison on identical data would inflate the Clean result.

| Client | Total input Normal → Clean | New input Normal → Clean |
|---|---:|---:|
| Codex | 172 808 → 143 102 | 8 698 → 9 726 |
| Kimi | 175 966 → 143 086 | 10 133 → 12 014 |

## Refinements and diagnostics based on facts

The proxy leaves short pairs in their original positions, including after omissions. For excerpts from tables it cross-checks the lines against the source and stores their positions. The order of service instructions is preserved. When continuing after a tool call, the selected ranges and the content up to the end of the current request are cross-checked. For an unsupported structure the original request is kept. The journal distinguishes the reasons for refusal without recording the text.

The server and the proxy use the same filtering function. It accounts for explicit links through a single identifier, distinguishes adjacent codes and file names, recognizes inflected forms of Russian words, handles restrictions for all responses separately, and ignores the format template when searching for a topic. Cancelled restrictions are excluded before traversing links. Identical adjacent "for reference only" notices are collapsed if they contain no selected lines, exceptions, or substantive answers.

| Set | Required fragments before → after | Unnecessary fragments before → after | Examples without marked errors before → after |
|---|---:|---:|---:|
| The first 19 | 22/22 → 22/22 | 7/26 → 0/26 | 14/19 → 19/19 |
| The additional 12 | 13/15 → 15/15 | 3/10 → 0/10 | 7/12 → 12/12 |

The additional set was created after the first fix. It revealed omissions when declining a name and in a standalone question with a global response rule. Similar files, abbreviations, and a general question about time created noise. After the refinement both sets became regression sets. This is a check of specific fragments in the server blocks. It does not prove absolute completeness of the output and does not replace checking answers on an independent set.

Reproduction with fixed answers and two registration orders showed a change in the return step after one and four turns, turns 3–7 on tables with a restriction, and turns 5 and 7 in the registry. When the first step was present on the server, turn 2 in the registry also changed. In the other four scenarios the hashes of the selected steps were preserved. Reproduction does not substitute an external task entry.

## Final build verification

| Client | Total data, correct | Of which substantive | The entire input | New input | Output | Receipts including the task | Preparation p50 / p95 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex | 42/42 | 11/11 | 591 027 | 34 058 | 283 | 47/47 | 21 / 47 ms |
| Kimi | 42/42 | 11/11 | 596 012 | 33 810 | 1 464 | 47/47 | 18 / 47 ms |

The tokens in the table refer to seven scenarios with identical information. In the separate task experiment, 5/5 correct answers were obtained, including both code revisions, on every client. Codex had 71,533 input tokens, of which 8,685 were new, and Kimi had 71,534 and 5,998 respectively. Each of the two code insertions was 295 bytes. For Codex, these questions required 216 and 3,927 new tokens. On a single independent question with no insertion and no history, 3,847 new tokens were obtained. The spread persists even when the substantive content is comparable.

Of the two tables with the same scope, only one notice remains if the rows themselves are not needed. In the five-table "reference only" scenario, the number of retained pairs before the limit notice dropped from seven to three. Both clients accounted for the correction and the prohibition. After one and four distractions, two related pairs were selected again instead of three, without the final computation.

In the bilingual scenario, the clients found the seal by its Russian name via code CT-063 and answered from the current Cedar gallery with the disclosure ban in effect. The unrelated row CT-036 disappeared from the final excerpt. The heading, row CT-063, and the closing instruction remained. For a question about the gallery, the seal number is already redundant. This example shows the limitation of the metric based on pre-marked fragments. Selection by the requested property of the object is needed.

## Checks and reproduction

On the final build, formatting, Clippy with warnings treated as errors for the three changed crates, and 288 targeted Rust tests passed. Of these, 17 relate to the dialogue core, 233 to the proxy, and 38 to server startup and steps. On intermediate builds, a timeout fired once each in two different send-queue tests. All 24 queue tests passed sequentially. On the last two builds, the proxy suite passed with two threads. The cause of the initial timeouts has not been definitively established.

All 35 `test_dialogue.py` tests passed. The HTTP check confirmed the JSON Schema 2020-12 contract, the lifecycle, recovery, and parallel read with write up to step 510. These are checks of selected components. A full CI run of the entire repository was not part of this series.

The [instructions for creating the source files](../../../eval/README.md) describe all eight scenarios. For local results from the project root, use the following commands with the new output file names.

```text
python -B -X utf8 -S eval/tools/dialogue_paired.py --directory target/final-1215/clean --tag 6 --output target/final-1215/paired-check.json
python -B -X utf8 -S eval/tools/dialogue_paired.py --directory target/final-1215/clean --tag 10 --clean-only --evidence target/final-1215/clean/replayA2.json target/final-1215/clean/base10.json target/final-1215/clean/extra.json target/final-1215/clean/extra10.json --output target/final-1215/verify-check.json
```

The `--evidence` argument order defines the first set before and after the edits, then the additional set before and after. For the initial build, the first set used the corrected limit-cancellation fixture. The `/zam cancel step:N` command cancels the limit while the ordinary fact remains available. Conversation texts, server addresses, journals, and profiles are not included in the published summaries. Hashes tie them to the local source files.

## What to check next

1. Label the "object — property — validity period" relation on a new set before configuring selection. Add queries across multiple columns, relations through an answer, ambiguous references, rule changes, quotes, tool results, and questions without the required fact. Defer some dialogues until the final comparison. Verify that the model request itself retains all active restrictions and contains no revoked information.
2. For your own agent, isolate stable instructions and a minimal set of permitted tools. Measure the length of the common prefix of two adjacent serialized requests and compare it with cache tokens. Check independent turns, topic returns, and repeated corrections separately. Do not add stale messages just to match the prefix.
3. For cross-language references, test background candidate extraction with an available local Qwen. Run it after the response when resources are free, and keep links to the source fragments with their revision. Before reading, check permissions, cancellations, and freshness. Compare with the current selection under the same budget. Measure the local model's cost, latency, and the share of results useful for the next request separately. A synchronous call was not included due to the measured latency.
4. On the frozen build, repeat both orderings with a new set on Codex and Kimi. Make the inclusion decision based on constraint preservation, growth in the number of solved substantive tasks under equal information, and reduction of input. Account for growth in new tokens separately. Evaluate access to an external task separately from reasoning over the shared history.
