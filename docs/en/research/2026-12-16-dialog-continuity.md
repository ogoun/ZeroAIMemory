# Clean memory. Full session check

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-continuity.md)

## What can be concluded

In an offline calculation across nine scenarios with fixed answers, build 49 cut the reference agent's input from 317,845 to 60,917 tokens. That is 80.83% on a serialized request with history. The standard limit is met on every turn, and the marked required sources are in place. The calculation does not include model responses or provider counters.

In a separate experiment with local Qwen4 on these histories, Clean memory cut new input by 44.69%. The total of exact control answers stayed at 50 out of 98, but 12 previously correct answers were lost. On two histories where selection changed, build 49 lost to build 48. On six new deadline tasks the result is reversed, 8/12 versus 4/12. Release quality is not confirmed.

Clients are measured separately. On the builds tested, full input savings coexist with growth in off-cache volume. Selection changes the beginning of the request, which the provider could have reused. A claim of savings requires more than a single context length.

## How the comparison was done

* For each pair, one client makes two passes. In the first, normal mode runs before Clean memory, and in the second the order is reversed. Spending is counted across all turns, including failed attempts. Correctness is checked against pre-set questions.
* The mode comparison excludes the first turn, which precedes proxy registration. The [session check](../../../eval/tools/dialogue_episode.py) also returns the full cost with registration. The price of a successful session divides total spending by the number of sessions with all control answers correct. If there are none, the price is undefined.
* Input equals the sum of new input, cache read, and cache write in the client counters. This is not a monetary price. The shares are computed from sums within a single series. The percentages of adjacent stages do not add up. Dialogues from another client are not added to the denominator.
* Two [recorded histories](../../../eval/results/2026-12-16-dialog-matrix-42.json) have been added to the seven histories from [build 42](../../../eval/tools/dialogue_authority.py). Edition checks the priority of edits arriving out of order. Permits checks partial permission revocation when names coincide. The SHA-256 `357359bc5f9cffcf7f16860df437938cb86a80a8d383137a059420c2e0adbc23` was recorded before the results were opened. Since 46, both tasks have been used for regression. This series cannot prove a statistical advantage on the new tasks.

## Unchanged inputs and coverage of changes

| Build pair | Turns with registration reconciled | Differences |
|---|---:|---|
| [44 → 45](../../../eval/results/2026-12-16-dialog-parity-44-45.json) | 93 | Venue 9. After an explicit time reset, both tables are trimmed to the needed rows. Overflow is fixed. |
| [45 → 46](../../../eval/results/2026-12-16-dialog-parity-45-46.json) | 120 | Edition 8–12 and Permits 9. Tables with an unambiguous key do not need adjacent rows. The composition and order of sources are preserved. |
| [46 → 47](../../../eval/results/2026-12-16-dialog-parity-46-47.json) | 120 | Edition 3. For a standalone arithmetic question, the local note about the reference point was removed. 541 → 246 bytes. |
| [47 → 48](../../../eval/results/2026-12-16-dialog-parity-47-48.json) | 120 | Edition 10. The answer with a single number was removed before the explicit cancellation. The question text, source numbers, and rows are preserved. 1,883 → 1,875 bytes. |
| [48 → 49](../../../eval/results/2026-12-16-dialog-parity-48-49.json) | 120 | Festival 4, 6, 9, 16 and Roster 4, 5, 10. Only the computation from turn 3 was removed. Each of the seven requests is 146 bytes shorter. The table rows are preserved. |

Besides selection, diagnostics were fixed. If one question is asked several times, some repeats may remain in the original history and some may end up in the package. Now the proxy matches all representations in order of appearance. Ambiguous excerpts and an incomplete repeat count remain unconfirmed. Reconciling the finished request confirms the composition of the sent data. Whether the model itself used a source cannot be determined from it.

### Modeling reuse by a future agent

The [calculation](../../../eval/tools/dialogue_prefix_window.py) uses the same nine scenarios, semantically unchanged instructions, an empty tool list, and one tokenizer. Comparison is within a session, in tokens. On overflow, the cost of the original history is taken into account. The columns show the total length and the remainder after removing the matched prefix. The last column counts only blocks of 128 tokens.

| Request | The entire input | Previous | Best of the last two | Two with pinning | Two as blocks |
|---|---:|---:|---:|---:|---:|
| Full history | 317 845 | 57 053 | 57 053 | 57 053 | 64 533 |
| [45](../../../eval/results/2026-12-16-dialog-window-45.json) | 77 483 | 48 010 | 44 898 | 47 339 | 52 139 |
| [46](../../../eval/results/2026-12-16-dialog-window-46.json) | 61 235 | 39 932 | 37 005 | 39 261 | 44 339 |
| [47](../../../eval/results/2026-12-16-dialog-window-47.json) | 61 162 | 40 005 | 37 009 | 39 212 | 44 266 |
| [48](../../../eval/results/2026-12-16-dialog-window-48.json) | 61 155 | 40 246 | 37 126 | 39 453 | 44 387 |
| [49](../../../eval/results/2026-12-16-dialog-window-49.json) | 60 917 | 38 716 | 35 691 | 37 923 | 42 869 |

From 46 to 47 the total input became 73 tokens shorter, and the remainder for one previous request grew by the same 73. From 47 to 48 a reduction of 7 tokens was accompanied by a growth of the remainder by 241 tokens. An earlier change to the history shrinks the matching part of the next request. For an agent of its own, keeping the two most recent states per session is useful on this sample. KV memory consumption, time, and the engine's actual support for such reuse were not verified here.

### A one-time format request in build 49

In Festival and Roster, the independent on-the-fly computation of 3 ended with the request "Just the number, no tools." After the numeric answer, at the next topic change, this phrase was still treated as an active constraint. The request included the earlier question without an answer. The proxy moved it and the following selected messages into a separate insertion, which shortened the matching prefix.

In 49, when determining constraints, the last phrase about the format can be skipped if the original computation is independent, the question text is complete, and the answer consists of digits. The history remains available for direct reference to the answer, the operand, or the previous turn. On the reference agent's requests, the remainder after comparison with the previous turn dropped by 1,530 tokens (3.80%).

[Autonomous proxy comparison](../../../eval/results/2026-12-16-dialog-proxy-48-49.json) uses the same tokenizer and the same nine histories. The test passes plain text messages to a local handler. Each format accounts for 111 turns, excluding setup ones. The measurement includes the original roles and separate insertions. There are no client service messages, remote server blocks, or provider calls here. The commands are given in the [guide](../../../eval/README.md#сравнение-двух-версий-локального-прокси).

| Format and history | The entire input | Remainder by the previous one | By the better of the two | Turns with a separate insertion |
|---|---:|---:|---:|---:|
| `input`, full | 314 536 | 29 714 | 29 714 | 0 |
| `input`, 48 | 59 614 | 40 961 | 36 669 | 18 |
| `input`, 49 | 59 657 | 39 684 | 35 381 | 13 |
| `messages`, full | 307 400 | 28 826 | 28 826 | 0 |
| `messages`, 48 | 54 996 | 38 897 | 35 169 | 18 |
| `messages`, 49 | 54 876 | 37 635 | 33 896 | 13 |

With `input` the entire input grew by 43 tokens, and the remainder by the previous request decreased by 3.12%. With `messages` the entire input shrank by 120 tokens, and the remainder decreased by 3.24%. In both formats the remainder is higher than when passing the full history. Most of the improvement came from 47 control questions outside of returns (1,080 and 1,066 tokens). On the nine returns the difference was 114 and 112 tokens. On all 12 independent questions the insertion remained empty.

Two additional histories, Catalog and Note, check source selection separately from consumption. The labeling was fixed before their first run. In each format, 48 passed 3 of 7 checks, and the other four returned extra computations. 49 passed all 7, including repeating the answer, references to the result and the operand, preserving prohibitions, and the permanent format requirement. This is a check of a specific error. Separate runs with models are needed to assess answer quality. On the repeat, all three result files of 49 matched byte for byte.

### Where else the matching prefix is lost

In 49 the sum of the remainders by the previous request exceeds the full history by 9,970 tokens for `input` and by 8,809 for `messages`. Ordinary control questions account for 5,656 and 5,049, writes for 3,462 and 3,026, and returns for 1,025 and 883. On independent questions the remainder, on the contrary, is smaller by 173 and 149. Section `peaks` of the report preserves the source positions on two adjacent turns with the largest excess within each history.

| Transition | `input` excess | `messages` excess | What changed |
|---|---:|---:|---|
| Transfer 12 → 13 | 536 | 450 | After the question about consent to deletion, the ownership change returned two copying tables to the beginning. |
| Festival 13 → 14 | 424 | 370 | The replies starting from turn 7 returned from the insertion into the original roles. |
| Permits 7 → 8 | 344 | 298 | Row 36 disappeared from each table. Row 63 remained for the requested display. |

The first candidate for the next check is the dependence of consent and ownership change on the numeric tables in Transfer. Check separately the subsequent quantity request for both sites on the fly at turn 16, the consent withdrawal, and the ownership change history. In Permits, similar names require an ambiguity check before narrowing the sources. The excesses on adjacent turns depend on each other, and peak values cannot predict the gain of the whole series.

## Reference agent with local Qwen4

### Nine stories on build 49

[Results verification](../../../eval/results/2026-12-16-dialog-cache-qwen4-49.json) covers 720 requests to Qwen4-35B-A3B UD-Q4_K_XL. The llama.cpp b13368 server ran with a single slot and a 16 384 token window. Temperature 0, maximum 96 response tokens, `enable_thinking=false` passed in the request. After each response, the reference was written into the history. This makes it possible to compare the same questions even after model errors. In free dialogue, errors can affect subsequent turns.

First we checked the full history, Clean memory, and the same selected entries as a table. The second pass used the reverse order. The 54 setup requests are excluded from the totals. For each of the 720 requests, the number of tokens read from cache matched `cache_n`, and the difference between full input and cache read matched `prompt_n`. [Per-turn counters](../../../eval/results/2026-12-16-dialog-cache-rows-qwen4-49.json) include flags for exact match and completion without response text. [Recalculation](../../../eval/tools/dialogue_cache_report.py) from this file without calling the model produced a byte-for-byte match of the report.

| History delivery | The entire input | From cache | New input | Output | Exact answers on all turns | Exact on control | Incomplete on control |
|---|---:|---:|---:|---:|---:|---:|---:|
| Full | 641 418 | 438 212 | 203 206 | 3 620 | 168/222 | 50/98 | 16/98 |
| Clean memory | 127 562 | 15 172 | 112 390 | 5 072 | 144/222 | 50/98 | 18/98 |
| Table | 122 650 | 13 012 | 109 638 | 5 650 | 124/222 | 36/98 | 24/98 |

In each order, 25, 25, and 18 exact answers were obtained on the 49 control questions. The error numbers also matched for each mode. The repeated 49 questions are not an independent sample. Only an answer with no differences from the reference and with completion reason `stop` counted as exact. All incomplete responses reached the 96 limit and were counted as errors.

Clean memory reduced the new input in all nine stories. Full input dropped by 80.11%, output grew by 40.11%. With the same total on control, in each order six answers improved and six worsened. In Festival, Freight, and Permits, one exact answer was added, in Transfer, Roster, and Venue, one was lost. The table variant gave the smallest input with the worst result on control.

### What the last edit changed

[Paired comparison of 48 and 49](../../../eval/results/2026-12-16-dialog-cache-pair-48-49.json) covers only Festival and Roster. In the other seven stories, the comparison found no changes in selection. Both builds delivered Clean memory. Each accounts for 56 measured turns, including 26 control ones. Eight setup requests are excluded from the 120 requests.

| Procedure | New input 48 | New input 49 | Exact on control 48 | Exact on control 49 | Losses on 49 |
|---|---:|---:|---:|---:|---|
| 48, then 49 | 17 605 | 11 394 | 8/13 | 7/13 | Roster 10 |
| 49, then 48 | 6 870 | 7 943 | 9/13 | 7/13 | Roster 10 and Festival 9 |

Full input dropped from 40 192 to 39 716 tokens. The new input difference changed sign when the order was reversed. In the large series, build 49 in Festival gave 6/8 in each order, in the paired series 5/8. Identical input length and zero temperature did not guarantee reproducibility of the result. It is not valid to combine the costs of the two series or to attribute the entire difference to the last edit.

### Verification without cache read

In the [control repeat](../../../eval/results/2026-12-16-dialog-cache-control-48-49.json), `cache_prompt=false` was passed separately for each request on the same two histories. For all 120 requests, both read counters are zero and the number of processed tokens equals the input. In the control, build 48 gave 14/26 and build 49 gave 12/26. Both orders produced the same differences. All answers on these three questions are complete.

To investigate the causes, each of the three questions was additionally repeated once on each build without reading the cache. In each pair, after removing the entry about independent on-the-fly computation from the request, the body of request 48 matched 49. Trimming whitespace does not eliminate the differences.

| Question | Verify response fields |
|---|---|
| Festival 9 | Build 48 was missing the Pine time. In build 49 both times are correct. |
| Festival 16 | In build 48 the name and original time are correct. In build 49 the response contains neither the name nor the original time. |
| Roster 10 | In both versions, booking is prohibited. In build 48 the time 19:10 is correct, while build 49 produced 19:05. The schedule shows 18:30, and the last adjustment is 40 minutes. |

The required sources and the necessary schedule lines were verified before the model request. This is not enough for accurate application of adjustments. The loss of Roster 10 reproduces both with and without the cache. The conclusion is limited to these histories and this model. A control without reading does not measure the savings under normal cache usage.

### New questions at the deadline boundary

After reviewing the Roster and before running the model, [six new histories](../../../eval/tools/dialogue_deadline.py) about ferries were recorded. Departure after the delay correction falls one minute before the deadline, exactly at the deadline, or one minute after it. For each case, two boarding admission rules were checked, "strictly earlier" and "no later than." The reference answers were verified independently by date-based calculation. The question in each history is posed in Russian and English with the same underlying history. These are six different tasks, each with two formulations.

Only the last request was passed to the model. The variants of full history and two builds went through all six permutations, each appearing twice. In all 12 pairs, only the presence of the old computation differs between builds. Entries about the original time, the boarding rule, and both adjustments are preserved in all modes. In English, both builds also selected an entry about a different ferry with a similar name. Cache reads are zero in all requests.

| Option | Exact in Russian | Exact in English | Total exact under both limits | Incomplete at [96 tokens](../../../eval/results/2026-12-16-dialog-deadline-96-48-49.json) | Incomplete at [384 tokens](../../../eval/results/2026-12-16-dialog-deadline-384-48-49.json) |
|---|---:|---:|---:|---:|---:|
| Full history | 0/6 | 0/6 | 0/12 | 10/12 | 0/12 |
| Build 48 | 4/6 | 0/6 | 4/12 | 7/12 | 0/12 |
| Build 49 | 4/6 | 4/6 | 8/12 | 4/12 | 0/12 |

The repeat with a larger limit was added after the first run. Sources, input tokens, and the result of strict verification of all 36 responses matched pairwise. In build 49, the answer about Clover was corrected in Russian and the answer about Fern was lost. In English, four answers were corrected with no losses. When departure is exactly at the deadline, build 49 has 2 of 4 answers correct. The result depends on both the language of the question and the composition of the history. Zero in the exact-match column does not mean that time is miscalculated in all long answers. The substance of answers with extra text was not evaluated separately.

## Observed client requests

[Diagnostics of seven histories on 42](../../../eval/results/2026-12-16-dialog-prefix-cost-42.json) links counters and request structure by turn number. 172 turns of each mode of each client were accounted for. All of them included cache reads. Message boundaries were observed on 171 of 172 turns of each mode for Codex and on all turns for Kimi. The gaps did not shift the numbering. In the proxy diagnostics, the length of the common prefix is rounded down to 128 **bytes** and capped at 512 KiB. These values are not converted to tokens.

| Client | Input Normal → Clean | Outside cache, Normal → Clean | Remaining messages, bytes |
|---|---:|---:|---:|
| Codex | 2 660 895 → 2 410 843 | 32 517 → 75 527 | 240 886 → 485 620 |
| Kimi | 2 813 030 → 2 424 504 | 58 955 → 97 304 | 222 706 → 372 002 |

### Build 45

Five scenarios are comparable across both clients. In [Festival](../../../eval/results/2026-12-16-dialog-festival-seq-45.json), [Transfer](../../../eval/results/2026-12-16-dialog-transfer-seq-45.json), [Venue](../../../eval/results/2026-12-16-dialog-venue-45.json), and [Permits](../../../eval/results/2026-12-16-dialog-permits-45.json), all control answers are correct. In [Edition](../../../eval/results/2026-12-16-dialog-edition-45.json), Kimi has one error out of ten in Clean. Both clients have four turns without source confirmation.

| Five dialogues | Answers | Input | Outside the cache |
|---|---:|---:|---:|
| Codex | 60 → 60 out of 60 | 2 126 698 → 1 918 625 | 26 878 → 64 981 |
| Kimi | 60 → 59 out of 60 | 2 274 634 → 1 947 759 | 48 817 → 84 537 |

[Nine Codex dialogues](../../../eval/results/2026-12-16-dialog-episode-codex-45.json) produced 97 → 98 out of 98 answers and 17 → 18 out of 18 fully resolved sessions. With registration, consumption came to 3 682 326 → 3 351 857 input tokens, of which 100 104 → 161 877 fell outside the cache. An HTTP 429 error interrupted the Kimi series when the Migration run started. The four histories missing from the five-dialogue comparison were not counted.

### Builds 46 and 47

Codex client, nine dialogues in two orders. The table shows consumption after registration. Each mode was checked on 98 answers across 18 sessions. The last column accounts for all 222 Clean turns, including intermediate replies.

| Build | Correct answers | Fully correct sessions | Input | Outside the cache | Without source confirmation |
|---|---:|---:|---:|---:|---:|
| [46](../../../eval/results/2026-12-16-dialog-episode-codex-46.json) | 98 → 98 | 18 → 18 | 3 432 050 → 3 087 525 | 41 620 → 73 748 | 2 |
| [47](../../../eval/results/2026-12-16-dialog-episode-codex-47.json) | 98 → 97 | 18 → 17 | 3 431 600 → 3 086 446 | 41 592 → 71 652 | 0 |

In build 47, input on the measured turns dropped by 10.06% and the volume outside the cache grew by 72.27%. With registration this is 3 675 546 → 3 330 392 and 107 362 → 134 350 respectively. Of the 30 060-token increase outside the cache after registration, 7 880 came from Detour4. Even eliminating that gap in Detour4 entirely would still leave 22 180 tokens of difference across the eight other scenarios.

In build 47 all required sources reached the model, current requests were unchanged, and the insertion is empty in independent questions. In the 122 annotated checks, 382 source occurrences remain beyond the minimum set, along with four adjacent lines. Exceeding the minimum does not by itself prove a source is useless. In particular, instructions about authorities and earlier revisions may be needed to resolve a conflict.

On turn Edition 10 in reverse order, Clean erred after the earlier amendments were retracted. The source composition in the two passes matched. The request still contained the previous single calculation and the text of the question about two numbers. The answer to that second question had already been hidden. Testing the hypothesis that the old calculation had an effect requires a separate build with control over historical questions.

Kimi did not complete acceptance on builds 46 and 47. After the HTTP 429, the standard counter confirmed that the monthly quota was exhausted. Resume both orders on the same version as Codex once access is restored. The build 45 results are not included in the build 47 totals. There are no grounds for a release yet.

### Verifying the fix on build 48

On [one Edition history in Codex](../../../eval/results/2026-12-16-dialog-edition-codex-48.json), in two orders, both modes gave 10 correct answers out of 10, including the question after the retraction. All 24 Clean turns out of 24 were confirmed, with no missing required sources. Across all 24 turns, excluding registration, input came to 383 812 → 342 599 tokens (−10.74%) and outside the cache 7 300 → 9 867 (+35.16%). By individual order, the volume outside the cache came to 2 495 → 6 031 and 4 805 → 3 836. Choosing the better order would have changed the conclusion.

A repeat does not prove a causal link to the edit. This history was already known during setup and was solved twice on build 46 without error. The nine dialogues above from build 47 were not recalculated with one history replaced by the build 48 variant.

### Why shortening the history does not produce the same reduction in the request

Across [all 222 measured Codex 47 requests](../../../eval/results/2026-12-16-dialog-episode-prefix-codex-47.json), Clean received 17 868 579 bytes before processing. Of these, 2 386 584 bytes, or 13.36%, belonged to the modifiable history. The remaining 15 481 995 bytes stay regardless of any history selection. They include both the current reply and the service part of the request.

After processing, 867 183 bytes of history remained. Cutting the history by 63.66% reduced the request body by 8.50%, to 16 349 178 bytes. This comparison matches each submission against its own original request. Normal had separate sessions totaling 17 843 617 bytes. Byte shares do not set a limit on token savings. For a future agent, generating instructions and the tool list independently changes the original composition of the request.

### Where the new input grows

[The breakdown of build 47 by turns](../../../eval/results/2026-12-16-dialog-episode-prefix-codex-47.json) compares 222 requests from each mode. When switching between topics, classification by the transition takes priority over the control-question marker. Each row shows tokens outside the cache.

| Turn | Pairs | Normal | Clean | Difference |
|---|---:|---:|---:|---:|
| Writing and refining data | 86 | 21 918 | 27 106 | +5 188 |
| Switching to a separate question | 18 | 552 | 10 298 | +9 746 |
| Continuing the distraction | 6 | 192 | 4 246 | +4 054 |
| Returning to the task | 18 | 14 514 | 15 338 | +824 |
| Other control questions | 94 | 4 416 | 14 664 | +10 248 |
| **Total** | **222** | **41 592** | **71 652** | **+30 060** |

Another breakdown of the same runs compares `cache_read` against each session's own registration turn. In only three pairs did Clean's read stay at or below the registration level. In those, 95 → 11 404 new tokens were consumed. In the remaining 219 pairs, the read was above registration in both modes, with consumption of 41 497 → 60 248. The cause of the change in reads on the provider side is unknown. This breakdown overlaps with the table, so the two must not be summed.

In the next experiment, first check the stability of the transmitted prefix on ordinary control questions, then separately evaluate transitions to another topic. On returns, the gap is smaller. Accept an improvement based on the total of the whole series on a single build, while preserving the required sources, accuracy, and an empty insertion on independent turns.

## Build verification

Windows on 46 revealed an unregistered diagnostic variable `ZAM_MEASURE_PREFIX`. It has been added to the shared list of client variables. On 47, test `env_literals` passed. Formatting, Clippy, and documentation builds under Windows passed, along with checks of 136 history slice positions, 250 memory proxy tests, and 39 server tests. In an isolated WebUI copy bound to loopback, all five `web/e2e/proxy.spec.ts` scenarios passed in Edge.

In the full Windows run on 47, test `proxy_ensure_race_single_supervisor` recorded a maximum of 105.562 ms with four concurrent hooks against a 50 ms limit. Three repeats of this test during indexing gave maxima of 180.5, 717.8, and 84.6 ms. The timing condition is checked before the process uniqueness check. This failure cannot be taken as evidence that two processes are running.

In the same two full runs, 46 and 47, the `index_worker` tests took 8.18 and 264.52 s, and `hybrid` took 6.55 and 182.15 s. The slowdown affected several sets. To separate the effect of load, a `proxy_supervise` run is needed without parallel indexing and building, with the same threshold and all four concurrent hooks.

The full Windows run started on 47 produced 5 901 passing tests, three errors, and 71 skips. Besides the hooks, `apply_updates_files_and_reports_done` and `apply_rolls_back_when_new_version_unhealthy` did not pass. During the test installation and rollback check, the `/health` wait timed out. Four more targets with documentation tests failed to compile due to incompatible library versions in the Cargo directory (`E0460`).

Build 48 was being compiled into that directory in parallel, and the executables in `debug` changed before the integration tests of 47 finished. This run does not confirm the behavior of a single fixed version. For repeats, all build and test processes must be finished before the next build in the same directory. The client and HTTP measurements used separate fixed copies verified by SHA-256. The cross-check Clippy under `x86_64-unknown-linux-gnu` passed after the sources were changed to 48 in a separate directory. No test runs were launched inside Linux.

On 48, test `proxy_supervise` in a separate file passed 23 of 24 tests. The maximum with the same four hooks reached 215.608 ms. Run 47 was still executing at that point. Build 48 passed formatting, Clippy for the three affected packages, 51 dialog core tests, 250 memory proxy tests, 136 system instruction positions, 39 server tests, and 102 Python tests.

Builds 47 and 48 repeated six sets out of 85 checks, plus three more sets of 22, 25, and 28 cases. The HTTP lifecycle, updates during reads, and recovery were verified. Detailed commands are given in the [guide](../../../eval/README.md). Other tasks were running on the server during the checks, so individual request durations are not used as release thresholds.

### Sequential repeat on 48

After the background run finished, six commands were executed in the same directory. All completed with exit code 0. The internal contention of four hooks was preserved. The timing threshold and update timeouts were left unchanged.

| Check | Result |
|---|---|
| `cargo test --locked --offline --workspace --test proxy_supervise -- --test-threads=1 --nocapture` | 24/24. The four hooks took from 7.8 to 12.1 ms. The process uniqueness check passed. |
| `cargo test --locked --offline --workspace --test update_apply -- --test-threads=1` | 27/27, including update and rollback when the new version is unavailable. |
| `cargo test --locked --offline --workspace --doc --no-fail-fast` | All 12 targets processed without compilation errors. There are no executable examples. |
| `cargo clippy --locked --offline --workspace --all-targets -- -D warnings` | Passed. |
| `cargo doc --locked --offline --workspace --no-deps` | Passed with `RUSTDOCFLAGS=-D warnings`. |
| `cargo fmt --all -- --check` | Passed. |

The retry closes the verification of the six failed targets in a separate run. Hook latency under load remains a risk. Before release, a full run on the unchanged build is required, including a load check, along with both client series on its fixed binaries. This holds until quality exceeds the usual mode and the new input has grown.

### Build verification 49

On Windows, command `cargo test --locked --offline --workspace --no-fail-fast` took about 139 minutes, including 14 min 15 s of build time. No other Cargo builds ran in this directory during the run. The checksum of 909 Rust source files, manifests, and the dependency file matched before and after. Of 282 groups, all passed except `hooks_m810`. In total, 5 906 tests passed, one ended in error, and 72 were ignored. `proxy_supervise` (24/24), `update_apply` (27/27), and all 12 documentation test targets passed.

In `session_start_sends_local_live_and_gone`, an external Codex process at the fourth level of the ancestor chain substituted for the parent role to which the test assigned a live session. When running a single executable at depths 4, 5, 5, and 4, the results were consistently error, success, success, and error. Debug modes `ZAM_TEST_BINDING_AGENT=parent` and `none` now isolate both situations. A check of the PID of the process owning the test session has been added. The release build ignores this variable.

After the fix, all 23 `hooks_m810` tests, 21 binding module tests, and four runs at the same depths passed. 111 Python tests, formatting, and Clippy for all workspace targets with `-D warnings` passed. The full Windows run after the fix was not repeated. It remains mandatory before release, as does a separate check of client requests.
