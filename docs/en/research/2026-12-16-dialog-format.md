# Clean memory. Verification across seven dialogues and experience with a custom agent

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-format.md)

December 16, 2026. [Previous series](2026-12-16-dialog-budget.md) · [Summary and checksums](../../../eval/results/2026-12-16-dialog-matrix-42.json) · [Methodology and commands](../../../eval/README.md)

## Results on a single build

**The release remains postponed.** On build 42, both clients with Clean memory answered all 78 control questions correctly. On new dialogues, both modes reached the ceiling. The one-answer gain for Kimi belongs to the already familiar Roster dialogue and appeared in only one order. Total input decreased, and the volume outside the cache grew in every order for every client.

| Client and mode | Verifications | All turns | Input | Uncached | Output |
|---|---:|---:|---:|---:|---:|
| Codex standard | 78/78 | 172/172 | 2 660 895 | 32 517 | 1 177 |
| Codex Clean memory | 78/78 | 172/172 | 2 410 843 | 75 527 | 1 140 |
| Kimi standard | 77/78 | 170/172 | 2 813 030 | 58 955 | 7 832 |
| Kimi Clean memory | 78/78 | 172/172 | 2 424 504 | 97 304 | 9 152 |

Across 688 measured turns, 312 control-question answers were obtained. Input decreased by 9.40% for Codex and 13.81% for Kimi. The difference outside the cache was +43 010 (+132.27%) and +38 349 (+65.05%) tokens. Taking output into account, total volumes decreased by 9.39% and 13.73%. Cache writes for both clients are zero.

The combined figures for both clients on this matrix totalled 5 473 925 → 4 835 347 input tokens (−638 578, or −11.67%). Outside the cache, the result was 91 472 → 172 831 (+81 359, or +88.94%). With output included, the result was 5 482 934 → 4 845 639 (−11.62%). This is an accounting sum over this distribution of runs. Models may differ in tokenizers, pricing, and caching rules. For decisions about each client, use its own figures.

In 341 of 344 memory requests, the request composition could be matched against the source data. No changes to proxy instructions were found among the checked requests. On 98 labelled and confirmed Codex turns and 96 Kimi turns, all required sources are present. Each client has 280 additional source occurrences. This number is relative to the minimal labelling and includes repeated appearances on subsequent turns. Some additional information may be needed to resolve ambiguity. Zero losses on the checked portion do not prove completeness on the three remaining turns.

## Conditions

Numbers 33, 39, 42, 43, and 44 denote local builds. In the main series, build 42 uses a single pair of executables for all seven dialogues. Codex CLI 0.177.3 with gpt-6.3-astra and Kimi Code 2.10.0 with k3.1-pro worked with synthetic tasks, in separate sessions, without tool calls by the model. In the first pass of each dialogue, the mode order is standard → Clean memory, and in the second it is reversed. Comparison is character-by-character after stripping trailing whitespace.

Cost includes all turns after the initial one, including diversions, confirmations, and incorrect answers. The first turn opens the session before registration and is excluded in both modes. We sum input figures from client data, then compute the percentage change. Input consists of cache reads, cache writes, and the remaining input. The last component is labelled "outside the cache". Output is accounted for separately. A reduction in token count does not give a direct estimate of price.

We compare paired answers on substantive questions, including transitions from incorrect to correct and back. Two orders on the same questions show repeatability. The ability to transfer selection rules to new tasks is verified on two histories recorded before the changes were made. We separately verify the presence of required sources and the integrity of instructions. Absence of proof is reported regardless of answer correctness.

## Changes in selection

- [Format description](../../../crates/zam-core/src/dialogue/clean/format.rs) preserves column names and value types from the most recent numeric answer to a question about the same object. This requires direct comparison and explicitly specified columns in the new request. A sample is added when the original step is skipped. Old numbers do not enter it. The order is set by the current question. Verified cases include an explicit request to return labels, delimiter replacement, rejection of the previous format, and a change of object.
- [Schedule handling](../../../crates/zam-core/src/dialogue/clean/timetable.rs) protects the chain of short user replies linking an object to reschedules and resolution. If the request concerns the current state after a correction, a previous brief assistant answer may be excluded over time. A question containing the condition remains available.
- [Check of the submitted body](../../../crates/zam-cli/src/cmd/proxy/state/evidence.rs) distinguishes actual data from the form sample. In Migration, at turn 12, the facts come from steps 0, 1, and 8. Label `11~72` marks another 72 bytes of the form description from step 11. There is no need to return this step in full in order to reproduce the form.

## Four development histories

[Comparison with 33 and 39](../../../eval/results/2026-12-16-dialog-budget-42.json) · [Series summary](../../../eval/results/2026-12-16-dialog-series-42.json) · [Migration](../../../eval/results/2026-12-16-dialog-migration-seq-42.json) · [Festival](../../../eval/results/2026-12-16-dialog-festival-seq-42.json) · [Transfer](../../../eval/results/2026-12-16-dialog-transfer-seq-42.json) · [Detour4](../../../eval/results/2026-12-16-dialog-detour4-seq-42.json)

The comparable portion across all three series covers 424 turns. The figures in the mode columns show accuracy, and the input change is calculated relative to the normal mode of the same build.

| Client | Build | Normal | Clean memory | Memory input | Input change | Memory off-cache | Off-cache change |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex | 33 | 50/50 | 50/50 | 1 485 463 | −9,27% | 44 424 | +159,44% |
| Codex | 39 | 50/50 | 50/50 | 1 482 337 | −9,46% | 38 550 | +111,49% |
| Codex | 42 | 50/50 | 50/50 | 1 468 565 | −9,96% | 33 161 | +98,27% |
| Kimi | 33 | 50/50 | 48/50 | 1 494 029 | −13,80% | 61 506 | +89,80% |
| Kimi | 39 | 50/50 | 48/50 | 1 483 232 | −14,36% | 50 502 | +57,00% |
| Kimi | 42 | 50/50 | 50/50 | 1 480 834 | −14,57% | 48 958 | +51,19% |

Compared with 33, pure memory alone reduced the off-cache volume by 25.35% in Codex and 20.40% in Kimi. The cumulative gain in full-input savings over the paired normal mode is 0.686 and 0.772 percentage points respectively. Compared with 39, the gain was 0.495 and 0.213 points. These percentages describe the same budget at different stages of development. Do not add them together.

In Kimi, both repeats corrected the answer at turn 12 of Migration. In series 42, both clients matched the reference on every answer across the four dialogues, including the distractors. The match itself does not prove the causal role of the hints. In the first pair, Codex Festival differed at turns 4–14 in the original service fields that the client generates. There were no confirmed changes to the instructions inside the proxied request.

| Scenarios | Codex off-cache, normal → memory | Kimi off-cache, normal → memory |
|---|---:|---:|
| Festival | 6 174 → 11 087 | 10 533 → 17 898 |
| Transfer | 4 842 → 6 652 | 9 584 → 13 971 |
| Migration | 5 305 → 10 866 | 10 150 → 13 074 |
| Detour4 | 404 → 4 556 | 2 114 → 4 015 |
| All four | 16 725 → 33 161 | 32 381 → 48 958 |

The off-cache overspend persists in both orders. For Codex, the difference was +8,983 and +7,453 tokens, and for Kimi, +7,806 and +8,771. On the short Detour4, the reduction in total input in Codex was only 0.66%. A small history can greatly increase the share of reprocessing when the beginning of the request changes.

In Migration, Codex is missing the line checking the submitted request at turn 2 of the second repeat. The journal shows a response-sending error at this boundary. The answer accuracy and the spend are known. We cannot reconstruct the full byte-level breakdown of Codex request bodies from incomplete diagnostics. In Kimi, at turn 12 of both repeats, a service notice separated the sample from the question. Build 42 marked both lines as unverified. On Festival, the counter of adjacent lines relative to line 47 flagged line 74 at turn 2. This turn explicitly names FS-074 and does not belong to the marked questions about FS-047.

### Why the token savings are limited

The [breakdown of the request body](../../../eval/results/2026-12-16-dialog-budget-42.json) shows what share can be removed at all by dialogue selection alone. To reproduce, apply `dialogue_budget.pooled_layout` to the `scenes` elements with `layout` filled in for each client, then take the `clean` mode. The comparison covers the bytes of the same request at the proxy input and at the proxy output. A separately run normal mode may receive different source data.

| Client, coverage | Before selection, bytes | Of which history | History after selection | Removed from history | Removed from the entire body |
|---|---:|---:|---:|---:|---:|
| Codex, three dialogues without Migration | 6 088 400 | 793 129 | 306 585 | 61,34% | 7,99% |
| Kimi, four dialogues | 7 552 674 | 1 027 936 | 159 381 | 84,50% | 11,50% |

History accounts for 13.03% and 13.61% of the original body, respectively. In Codex, the initial portion of the messages takes up 5,097,722 bytes. In Kimi, tool definitions take up 5,064,998 bytes (67.06%). Tools are declared by the client even when there are no calls. This limits the gain in body size while preserving the original set of permissions and system instructions. The distribution of tokens across these bytes is unknown.

A short request may have less in common with the previous one. For example, across 46 checks in Kimi outside the distraction and return phases, the non-matching portion of messages before proxy processing totaled 42,788 bytes, and after processing 65,567 bytes. On those same turns, the client counted 9,406 tokens outside the cache in normal mode and 17,056 with memory. Prefix proximity is useful for diagnostics, but actual cache reads need to be measured at the provider.

## Regressions and new histories

[Roster regression](../../../eval/results/2026-12-16-dialog-roster-42.json) · [New Freight](../../../eval/results/2026-12-16-dialog-freight-42.json) and [Venue](../../../eval/results/2026-12-16-dialog-venue-42.json) tasks · [Pinned markup](../../../eval/tools/dialogue_holdout.py)

| Dialogue | Client | Correct, normal → memory | Input change | Off-cache change |
|---|---|---:|---:|---:|
| Roster | Codex | 10 → 10 out of 10 | −10,45% | +122,67% |
| Roster | Kimi | 9 → 10 out of 10 | −15,58% | +53,68% |
| Freight | Codex | 10 → 10 out of 10 | −6,60% | +285,17% |
| Freight | Kimi | 10 → 10 out of 10 | −9,88% | +104,37% |
| Venue | Codex | 8 → 8 out of 8 | −8,00% | +129,64% |
| Venue | Kimi | 8 → 8 out of 8 | −11,58% | +101,02% |

In the first normal Kimi run on Roster, the confirmation on turn 9 and the answer on turn 10 are incorrect. Only the second of these two turns counts toward the substantive checks counter. In the second pair, both versions answered accurately. Roster preserves the flag of the original deferred set in its own archive format. In the overall matrix this is a regression.

In two new histories, 18 out of 18 in both modes. In Codex, input decreased by 7.33% and outside-cache grew by 204.05%. In Kimi, the changes were −10.78% and +102.58%. The control portion includes exact signatures, delimiter change, time boundary, and permission revocation. After analysis of selection errors, these histories become regression tasks.

In Freight, turns 7 and 9 required comparing one entry across two tables of 80 rows. Both times both tables were passed in full. Across two repetitions, each client accumulated 79 × 2 × 2 × 2 = 632 adjacent rows. On turn 9, Venue also received full schedules. In the summary, the number of adjacent rows is counted on marked turns, so the turn with permission revocation is not included in this total.

## Repetitions after review of the main series

The results below do not participate in the totals for build 42. The tasks have already been studied. The indicated build numbers are tied to the control totals in the summaries.

### Kimi service notification

[Migration on build 43](../../../eval/results/2026-12-16-dialog-migration-seq-43.json). Fixed the format source check. It now parses a single recognized service notification before the Kimi response. The selection rules are preserved. On turn 12, in both Kimi pairs, sources 0, 1, 8 and the form description from step 11 sized 72 bytes were confirmed. In Kimi, normal mode gave 15/16, memory 16/16. The only difference is on turn 10 in the first order. An empty Kimi attempt with a step registration error was interrupted before the first series write. The repetition was started from new sessions.

In Codex, both modes gave 16/16. In the first pair, the form is confirmed. In the second, on turn 12, due to the instruction boundary, protection `history_across_directive` triggered. This response does not confirm that selection works. A total of 59 out of 60 memory requests were checked, so diagnostics ended with code 1. Input and part outside cache changed by −7.77% and +239.47% in Codex, −16.53% and +25.95% in Kimi.

### Selecting a row from each table

On build 44, comparing a field of one entry across two explicitly named areas allows preposition `at` alongside `on`. A separate proposal to cancel the previous format with an explicit identifier in the question is no longer considered a request to return the entire history. At the same time, references to data before and after the proposal are checked. Without an identifier, the previous cautious handling is preserved. The text of the current instruction is passed through unchanged.

[Server comparison of builds 42 and 44](../../../eval/results/2026-12-16-dialog-parity-42-44.json) via the [reference consumer](../../../eval/tools/dialogue_parity.py) covers 93 requests with initial turns. The history is populated with reference responses. For each marked turn, required sources, table headers, and target rows were checked. In two repetitions, the summary control totals matched. Between the builds, two requests out of 93 changed.

| Freight turn | Build 42, JSON with an extended budget | Build 44, JSON with the standard budget | Number of rows in each table block |
|---|---:|---:|---:|
| 7 | 5,686 bytes | 891 bytes | 82 → 4 |
| 9 | 6,039 bytes | 1,471 bytes | 82 → 4 |

On build 42, neither request passed with an insertion budget of 4096. A separate request with a budget of 16384 was used for diagnostics. The shortened block contains the header, the target row, the closing instruction, and the skip flag. On turn 9 of Venue, revoking permission and canceling previous transfers still cause overflow at 4096. This check measures the readiness of the agent's own request, and the model is not called.

[Repeat of Freight on build 44](../../../eval/results/2026-12-16-dialog-freight-44.json) with real clients confirmed the result. Each client gets 10 out of 10 control answers correct and 20 out of 20 answers correct on all measured turns in both modes. All 40 memory requests confirm the content, and the required sources are preserved on 24 marked turns. In both comparisons, both tables are represented by rows 0, 53, and 81. Adjacent rows dropped from 632 to zero for every client. 52 additional source occurrences remain instead of 56. The `held_out` flag in the archive indicates the origin of the set. The build 44 check is a regression check.

| Client, build 44 | Input, standard → memory | Change | Outside cache, standard → memory | Change |
|---|---:|---:|---:|---:|
| Codex | 307 288 → 276 996 | −9,86% | 5 004 → 7 592 | +51,72% |
| Kimi | 316 208 → 278 643 | −11,88% | 7 089 → 10 723 | +51,26% |

If you compare only Clean memory on this dialogue between 42 and 44, the outside-cache volume changed from 16,308 to 7,592 in Codex (−53.45%) and from 14,588 to 10,723 in Kimi (−26.49%). The baseline costs of the standard mode also changed. In both orderings, the outside-cache memory cost is still higher than the paired standard mode. The percentages from this dialogue cannot be transferred to the entire matrix.

## The agent's own agent with networked Qwen

[Summary of 24 series](../../../eval/results/2026-12-16-dialog-cache-42.json) · [Source data check](../../../eval/tools/dialogue_cache_report.py) · [Stand](../../../eval/tools/dialogue_agent_cache.py)

Model `qwen3.8-flash-next-unsloth-ud-q4_k_xl` received four development dialogues. Each variant has 106 measured requests, of which 50 are control requests. The order of variants in the repeat is reversed. The system instruction is constant, and the tool list is empty. Permissions are checked before each request. After the answer is evaluated, the reference is written to the history. This rules out the accumulation of errors from previous answers and limits conclusions about the agent's autonomous operation.

| Option | Correct on checks | Correct on all turns | Input | Uncached | Output | Total call time |
|---|---:|---:|---:|---:|---:|---:|
| Full history | 38/50 | 94/106 | 283 052 | 283 052 | 446 | 466.462 s |
| Clean memory | 46/50 | 102/106 | 50 988 | 47 608 | 452 | 263.752 s |
| The same entries in the table | 42/50 | 97/106 | 48 980 | 48 980 | 496 | 270.280 s |

In both orderings, the result was 19, 23, and 21 out of 25 respectively. Standard packing fixed the full-history errors on steps 4, 6, and 10 of Migration and 8 of Transfer. Both still have errors on 12 and 16 of Festival. The table format added errors on 12 of Migration and 14 of Festival. With a 3.94% input gain over standard packing, such a loss of accuracy is unacceptable.

Entry with clean memory decreased by 81.99%. Cache reads were registered only on steps 1–4 of the first Festival pass in this mode, 3 380 tokens in total. Before that, the series was launched again after a busy slot was detected. In the reverse order, none of the variants has cache reads, and the consumption was 141 526, 25 494, and 24 490 tokens. There is no evidence of a sustained improvement in cache reuse. Only complete series were taken into account. The costs of interrupted attempts, waiting for a free server, registration, and the cost of building the request locally are not included in these amounts.

[Autonomous measurement JSON](../../../eval/results/2026-12-16-dialog-layout-42.json) gives 140 731 tokens of full history in a single pass. Selection changed from 24 664 in 39 to 24 699 in 42. All 35 added tokens fell on Migration. The previous check of the exact list of steps considers step 11 redundant on turn 12, since the format description has its own source. There are no missing required sources. Counting JSON with a separate tokenizer does not include the model framing and does not replace the call counters.

## Checks and next step

- Build 44 passed 46 core dialogue tests, 249 proxy tests, and a separate check of all 136 Festival instruction items. The server-side suites passed 16 run checks and 23 API checks. `cargo fmt --all -- --check` and Clippy were run with warnings forbidden for the core, server, and client.
- 91 Python tests passed. Build 44 performed autonomous checks of selection (85), calculations (22), variations (25), and binding (28), as well as an HTTP check. The results contain no raw journals, configurations, or texts of user dialogues. Recalculating the summary is not considered another model measurement.
- The seven summaries of 42 reproduce the published matrix. Additional repeats on 43 and 44 account for specific changes. There is no full client matrix on 44.

### Pre-release priorities

1. **Separate the correction write from the history request.** On turn 9, Venue sent both tables to process a permission revocation. In two orders, the total excess tokens outside the cache on this turn was 4 108 for Codex and 4 375 for Kimi. Check explicit revocation, negation of revocation, part of the conditions, a same-named object, and a request for the old state. Preserve the source of authority, time, version, and scope of effect. Check the response on the next turn and compare it with the original state.
2. **Measure the cost of rebuilding the request.** Analyze a topic change and a transition through a service instruction separately. Check the common prefix among variants with the same set of required facts. Preserve the active restrictions and the exact list of rights. Compare cache hits on repeated and cold runs. Include retries, recovery, and any calls to an auxiliary model in the cost.
3. **Define new tasks in advance.** Consider all seven stories of this series regression tests. The new set needs tasks with version and condition conflicts, where the full history allows measurable errors. Fix the assignments and criteria before comparison and leave all questions in the results. Run both orders on a single build in Codex and Kimi. Compare correctness and source coverage, total input, and input outside the cache. A reduction in insertion size by itself is not grounds for a release.
