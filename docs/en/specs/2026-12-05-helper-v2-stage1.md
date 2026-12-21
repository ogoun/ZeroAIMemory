# Local model reference v2 — stage 1: selection and assembly without new model work

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-12-05-helper-v2-stage1.md)

Date: 2026-12-05. Basis:
- memory task `k:01M8Z687NZE6VVKR3PHZ50RSRZ` "Local model reference v2", step 2; owner decision 2026-12-05 `i:01M93QF3YWEQZBZ0TSYXGR1D1W` — take into work after `0.0.35-m8.10`;
- proposal `docs/research/2026-12-04-billion-context-brief.md`, part 2: §2.3 B1–B4, B6 (guidance — from the text of gotcha, failure, and rules), B7, C; §2.5, stage 1;
- starting point `docs/research/2026-12-05-helper-v2-baseline.md` (§2–§4a) and the supplement to set n49–n63 (`eval/results/2026-12-05-helper-needles-prod-pre-add.md`, §2.3 below);
- owner decision `i:01M8ZW5RVWEVZBBY0QA6J3FWZD`: quality and token savings matter more than speed, the result is not lost because of the deadline; the reference deadline is 30 s (decision 2026-12-04,
  `preprocess/settings.rs:44-51`);
- owner answers 2026-12-05 to specification questions (§13): the Codex compression instruction is updated automatically, the human's own text is not touched (`i:01M93VXHG4EK5SSZDPR1FNFPQS`); the new reference goes to everyone at once after acceptance by measurement, the user has no switch
  (`i:01M93VXHMFEV68JK3AQYHBM5R0`);
- reranker for CPU — `jina-reranker-v2` (CC-BY-NC-4.0) is outside the set, only with the owner's consent (`i:01M7GA1HV2E5XSXDC4YR3ZHBS7`); it is not on the working server, the "with reranker and without" measurement — §10.5.

Non-goals: the reference default for all users is set by the administrator (`i:01M93SQERWEW6BN8R1VHKQ8DPR`) — this is done by M8.10, task 13a (`preprocess_server_default` flag); the `preprocess.*` settings are not changed here. Entry cards, the v2 verdict, model rephrasings (stage 2), and session digests (stage 3) are not here.

The specification author's decisions within these bounds are marked **[author's decision]**; owner answers — §13. Code — from `38cbac3c` (branch `m8.10`); `файл:строка` links — follow it. The stage and release number is assigned by the work plan (after `0.0.35-m8.10`); below — "stage".

## 1. Goal and acceptance criteria

The goal is that a verbatim answer from memory reaches the agent more often, and the reference does not grow beyond what is needed:
- the corrective answer is present in the excerpt, not only the symptom;
- the lesson from a pitfall is present in the first lines of the reference as a short "Attention" line, not buried inside the excerpt (K2);
- a meaningful find without common words in the query is not cut off by the first ten fragments;
- the agent sees what else is in memory and knows when the find was weak and it is worth searching itself;
- the context compression summary preserves the verbatim text and the task state "at that moment".

Acceptance — the numbers from §10.4 on two bases (memory snapshot and working server), without regressions; each bottleneck from §3 is closed by a solution from §4–§8 and a test from §11.

## 2. Current state

### 2.1. M8.4 pipeline

`POST /recall {event: "prompt", deep: true}` (`api/recall/deep.rs:412`):
1. Query keys by IDF and MUST identifiers (`preprocess/keys.rs`, `idents.rs`).
2. Subqueries (`preprocess/tools.rs:455`): the whole prompt (hybrid FTS and vector, 20 fragments, weight 1.0), the first keys as text (20, weight 1.0), each of the first three MUST (6 each, weight 1.5), the prompt with rerank (20, weight 1.0, if it made it in time), reading by id from the query (weight 2.0) — `tools.rs:43-54`. Types — `note, insight, changelog, term, task` (`tools.rs:62`).
3. Weighted RRF, k = 10 (`rank.rs:69`).
4. Selection (`rank.rs:278`): the first 10 by RRF (`EXTRACT_TOP`, `rank.rs:51`), no more than two sheets per entry; excerpt — the 3 best sentences by keys (`rank.rs:215`); count `0,4·RRF + 0,4·лучшее предложение + 0,2·покрытие` (`rank.rs:319`); dedup Jaccard > 0.8.
5. Threshold: first-key coverage ≥ τ = 0.16 (`rank.rs:61`), otherwise use regular hints (`empty`).
6. Models — up to 5 excerpts (`SHOWN_MAX`, `engine.rs:24`), the answer is the numbers. A strong model (score ≥ 0.5 of the first, up to 6) is not removed (`engine.rs:157`).
7. Build (`deep.rs:298`, `brief.rs:213`): excerpts verbatim, "also found" — up to 5 ids, fragment up to 700 tokens, reference — up to `out_tokens` (1200).

Deadline — `budget_ms` (30 s): seeding up to 15 s, reranking up to 10 s, reserve 1 s (`deep.rs:58-65`). Work journal — a `kind = preprocess` line with a `RunSummary` summary (`preprocess/client.rs:256`): query, number of calls, found, selected, reason, time. Trace — `preprocess.trace` at
`trace: true` (`deep.rs:363`).

Context compression: Claude Code instruction `PreCompact` — `COMPACT_INSTRUCTION` (`zam-cli/src/cmd/hook/checkpoint.rs:134`) and session task lines (`checkpoint.rs:165`). Codex instruction — `codex_prompt` (`zam-cli/src/cmd/init/compact.rs:111`), written to `.codex/config.toml` only by the `zam init --compact` command. The "Previous work" section marker is
`NOTE` (`api/snapshot.rs:163`).

### 2.2. Measurement before the stage

| | Snapshot (0.0.32, 34 needles) | Production server (0.0.34, 48) | Production server (0.0.34, n49–n63) |
|---|---|---|---|
| needle in the reference, calls | 61/68 | 86/96 | 4/30 |
| in all repeats | 30/34 | 43/48 | 2/15 |
| Totals | `ok` 59, `fallback` 9 | `ok` 91, `fallback` 5 | `ok` 20, `fallback` 2, `empty` 8 |
| tokens p50 / p95 (set size) | 718 / 1184 | 883 / 1949 | 1488 / 2248 |
| time p50 / p95, first repeats | 4.4 / 4.7 s | 3.1 / 3.4 s | 3.1 / 5.1 s |

On the production server in total — 90/126 calls and 45/63 needles in all repeats. The snapshot has 41 needles out of 63 (n01–n25, n28–n36, n51, n52, n56, n57, n58, n60, n62). 7 new ones in the snapshot have not been measured yet (§10.2).

### 2.3. Where the needle is lost

| Stage | Snapshot, calls | Production server, calls | Needles |
|---|---|---|---|
| candidates (not in the seed) | 0 | 14 | n49, n50, n54, n55, n56, n58, n59 |
| Top-10 RRF | 2 | 12 | n16 (S, R). n05, n51, n52, n60, n63 (R) |
| Answer in the excerpt | 4 | 8 | n08, n15 (S, R). n40, n53 (R) |
| Model input (at the fifth excerpt) | 0 | 2 | n57 (8th excerpt) |
| Selection (model — 502) | 1 | 0 | n30 |

Loss analysis (run traces and a `.tmp/helper-v2/probe_round.py` search attempt, partial):
- **n15** — the answer is in the "**Solution (a61175e).**" paragraph, and the excerpt picked up the symptom. **n53** — the excerpt picked up "Composition" and "Merge commit" rather than the step with `kind=release`.
- **n40** — the `CAST(? AS INTEGER)` answer in the "How to do it correctly" section is truncated: the `units.rs:144` sentence boundary falls after `?` inside backticks (after `?` there is a space and a capital `A`).
- **n08** — the answer "Ryzen 9 5900X … 128 GB RAM" is the first line of the "Owner's machine (development)" section. Only the section heading matches the query, and the line itself shares no common words.
- **n05, n16, n52, n57, n63** — the hybrid "prompt" list places the entry at positions 8, 4, 7, 2, and 16 (identical across all query variants), but the keyword and MUST lists do not know about it, and weighted RRF pushes it past 10th place (n57 — to 8th selection place, models show 5).
- **n60** — keyword list only, 7th place. RRF — 13th.
- **n59** — hybrid list: 22nd place at 40 fragments, not in the top 20. The coverage threshold is not met (`empty`).
- **n49, n50, n54, n55, n56, n58** — absent from the top 40 of the hybrid list under every query variant. **n51** — keyword list only at 20th place, threshold not met. This cannot be resolved without the model — stage 2 ("when applicable" cards and rephrasings).
- Rerank: not installed on the production server (`/search` responds with `warnings: ["reranker not installed"]`), the "rerank" list does not make it into the seed. On the snapshot test bench it made it in 7 out of 34 calls.

Entry structure (memory snapshot, 150 gotcha and 39 failure): a labeled answer section ("How to do it correctly", "Solution", "What to do", "Fix", "Workaround") — in 42 gotcha and 14 failure. A two-part heading joined by "→", " — ", or ": " (situation and lesson) — in 138 gotcha and 36 failure. `supersedes` links — 21, `contradicts` links — none.

## 3. Bottlenecks and solutions

| № | Bottleneck | Needles | Solution (section) | Flips to "yes" |
|---|---|---|---|---|
| U1 | The excerpt looks for query words rather than the answer | n15, n53 | unit roles, answer slot (§4.2) | n15, n53 — likely |
| U2 | Sentence boundary inside backtick-quoted code | n40 | Boundary not inside `` ` `` (§4.1) | n40 |
| U3 | The answer is a string under the matched heading without filler words | n08 | Heading keys are inherited (§4.2) | n08 |
| U4 | The first 10 RRF cut off a meaningful find | n05, n16, n52, n60, n63 | 30 candidates for selection, the weight of the hybrid list and its place in the score (§5.1–5.2) | n05, n16, n52; n60, n63 — likely |
| U5 | Models are shown 5 excerpts | n57 | 4 with a reranker and 18 without it after protecting strong ones and "Attention" (§5.3) | n57 |
| U6 | The lesson drowns inside the excerpt | K2 (2026-11-30), n16, n52, n57 | "Attention" with a semantic slot (§7.2) | K2; the second basis for n16, n52, n57 |
| U7 | 502 gateway — a reference without model additions | n30 | Up to three verdict retries and a second strong one on failure (§5.3–5.4) | n30 |
| U8 | There is no "found weakly — search yourself" signal | — (measure) | Sufficiency (§6.1), "Search" (§7.4) | — |
| U9 | "Also found" — id only: the agent has no way to decide whether to read it | — (measure `in_more_only`) | "There are more" (§7.3) | — |
| U10 | Repeats and sheets of a single entry consume tokens | — (token metric) | Cleanup and merging (§5.5) | — |
| U11 | Seed — 20 hybrid fragments | n59 | 40 hybrid fragments (§5.1) | None: coverage threshold (stage 2) |
| U12 | Compression summary: it is not specified what is verbatim, what to discard, or "as of" | — (live check) | Compression instructions, "Previous work" marker (§8) | — |
| — | No filler words and no meaning in the first 40 | n49, n50, n51, n54, n55, n56, n58 | Stage 2 | — |
| — | Substitution without linkage, contradictions without links | n48 | Stage 2 (model labels), memory cleanup (§14) | — |

Expected result: "yes" — n05, n08, n15, n16, n40, n52, n57 (production server) and n08, n15, n16, n30, n52, n57 (snapshot). Likely — n53, n60, n63.

## 4. Units and pauses by entry structure

### 4.1. Sentence boundaries (`units.rs`)

- Inside backtick-quoted code (`` `…` ``, pairs on the same line), no sentence boundary is inserted. An unclosed quote to the end of the paragraph — as it is now.
- Test: `CAST(? AS INTEGER)` and `foo? Bar` inside quotes — one sentence. Outside quotes — two.

This is a bug fix and applies in the `m8.4` variant as well (§9.2).

### 4.2. Unit roles and pauses (`units.rs`, `rank.rs`)

**Section label.** The unit receives the label of the nearest section above it in the fragment text: a Markdown heading (`#…`) or a bold paragraph opening (`**Как правильно.**`, `**Решение (a61175e).**` — the label text runs up to a period, colon, or parenthesis). For units before the first fragment label, use the last element of the `heading_path` card.

**Role by label dictionary** (lowercase, `ё` → `е`, start of the label):
- answer — "how to do it right", "how it should be done", "how to do", "how to avoid", "solution", "fix", "what to do", "workaround", "rule", "conclusion", "summary", "answer", "recommendation"; `fix`, `solution`,
  `workaround`, `resolution`, `rule`, `how to`, `answer`;
- symptom — "symptom", "symptoms", "cause", "context", "problem"; `symptom`, `cause`,
  `context`, `problem`;
- other — no role.

The dictionary is a module constant with a test; it is extended by adding entries.

**Unit score** — as it is now (unique keys, MUST, proximity), and:
- **Heading keys are inherited:** key matches in the section label are added to the section's units by `0,5 × вес совпавших ключей` (n08) **[author's decision]**;
- **Position:** on a tied score, the earlier one ranks higher (the first line of a section wins).

**Answer slot.** For `insight` entries of the gotcha, failure, and decision types: if the fragment text contains units with the "answer" role and none of the top three (`SENTENCES`) has that role, the third is replaced by the first answer unit (shorter than 8 words — taken from a neighbor, as now). Notes and rules have no such slot, and answer units carry a score multiplier of 1.3 **[author's decision]**: in notes, the "Summary" and "Conclusion" labels are not always an answer to the query.

**Whole — short ones.** The excerpt of the first entry is the entire fragment if it is no longer than `WHOLE_MAX` tokens. Pending measurement, grid `0 | 200 | 300`, default `0` (disabled) **[author's decision]**: enable it only if it moves the needles as token counts grow by no more than §10.4.

## 5. Candidates, selection, model

### 5.1. Seed (`tools.rs`)

- Hybrid list "prompt" — 40 fragments (currently 20), search budget — 32,000 tokens (currently 16,000, `tools.rs:60`). Keys — 20, MUST — 6 each, as now. Rationale: n59 ranks 22nd; none of the other lost ones lie deeper than 20, but 40 is cheap headroom (one search; time — §10.4).
- In v2, query keys get a small shared dictionary of code-edit synonyms (`испорти/подменить/мутация`, `вернуть/откат`): a group is expanded only if it is already present in the query; the synonym weight is the usual IDF. Rationale — n52: without this, the entry ranked 10th in the model's display but was not selected in either repeat. M8.4 does not apply the dictionary.
- The card (`tools.rs:151`) stores the output channels (`sources`: `fts`, `vector`, `trigram`) and the `updated_at` date — for sufficiency (§6.1) and help lines (§7).

### 5.2. RRF and score (`rank.rs`)

- Selection takes the top 40 by RRF (`EXTRACT_TOP` 10 → 40); 2 leaves per entry, as now.
- The weight of the hybrid list `W_PROMPT` follows the grid `1,0 | 1,5 | 2,0 | 3,0`, default `2,0` until measured.
- The score includes the position in the hybrid list: `a·RRF + b·лучшее предложение + c·покрытие + d·гибрид`, where `гибрид = 1 − (место − 1)/40` (absent from the list — 0); default `(0,35; 0,35; 0,15; 0,15)`, grid — §10.3. Without the `d` term, an entry with no words in common with the query (n16) gets a low score and reaches neither the model nor "Attention".
- The threshold τ = 0.16 and "confident first" (×1.3) stay as now: lowering the threshold in M8.4 produced false help (the MUST workaround — 7 out of 16 on unrelated tasks).

### 5.3. Model (`engine.rs`, `prompts.rs`)

- The models take up to 4 excerpts with a reranker and up to 18 without one. In v2, previews of all four excerpts with a reranker are 160 tokens; without a reranker, the first four are 120 and the rest are 50 tokens. In M8.4 all previews have the old limit of 80. Cutting the no-reranker previews to 50 reduced 18 previews from roughly 2.5k input tokens and eliminated the 30 s timeout breach, but truncated the answer in the later part of an important excerpt; widening the first four restores that signal without bringing back 18 long previews. The preview limit changes neither the candidate order nor the full text of the final help. The full live `snap-rerank-choice-floor-final`: 37/41, 74/82 calls, 721/1065 tokens, 4896/5579 ms, 0 regressions and 1/80 failures; all thresholds passed. The previous no-rerank `snap-norerank-retry3-final` before mixed previews: 38/41, 76/82 calls, 794/1077 tokens, 5280/13387 ms, 0 regressions and 0/80 failures. The first `snap-norerank-choice-floor-final` gave 37/41 and p95 17793 ms because of a single n57 timeout. The full `snap-norerank-choice-floor-repeat` repeat with the same binary passed: old 34/34, new 4/7 against 2/7, all 38/41, calls 76/82, 0 regressions, 753/1068 tokens, 5232/14927 ms, 1/80 failures and 0 final `timeout`. The algorithm between
  These two runs did not change. Extending the display to 18 is needed to give the model access to deeper candidates, but it does not guarantee that they will be selected. The final numbers are fixed from live runs on the current code. The prompt head is unchanged — the `llama-server` prefix cache works as it does now.
- Merge rule (`engine.rs`): one strong v2 excerpt and no more than two model-added entries. The first model-added entry that differs from the strong one is shown first, and the strong entry and the remaining selected entries are kept after it. Sheets of the strong entry do not count as a new finding. This closes K2 with and without the reranker. After the preview extension, the model began selecting the entry with `DisablePython` in both repeats, but two sheets of the strong entry pushed it out of first place. When the selection is empty or the model fails, the fallback order does not change. A model selection scoring below 0.25 of the first score does not consume the addition limit. In the K2 repeat, such a weak answer (0.201 against 0.888 for the first) discarded the needed entry named by the model as the next one. The threshold is below the share of strong findings n30 (0.285) and n57 (0.366). The original 0.4 erroneously removed their model selection. The raw answer stays in the `model_chosen` trace. "Attention" is a single line. The second selection was added after the live run n52. The model selected the needed entry second (`model_chosen: [9, 2]`), and the previous limit of one added entry discarded it. The limit of two preserves the upper bound on the help size and does not change the protected strong excerpt.
  On a `timeout` failure or another model failure, v2 additionally saves a second strong excerpt. In the full run `unavailable` would otherwise lose n04, although it was second by score (0.697 against 0.943 for the first). This extension does not apply to a successful response or an explicitly empty model selection. M8.4 keeps the previous 5 shown and up to 4 strong.

### 5.4. Retry after 502 (`engine.rs`, `works/model.rs`)

Retry the verdict up to three times if the model's HTTP response is 502, 503, or 504. Use pauses of 1, 2, and 4 s, and leave at least `max(8 с, 2 × время предыдущего вызова)` s before the deadline before each retry, accounting for the pause. Make no more than four requests in total. The basis is the full no-rerank runs of 2026-12-13. The first retry reduced failures from 9/80 to 2/80 and removed regressions, but 2/80 = 2.5 % is still above the 2 % limit. Both remaining failures are 502 after three requests. Do not retry on connection failure, response timeout, `busy` (M8.10), 429, or parse error. The HTTP code is needed in `CallError` (5xx and connection failure are one `Unavailable` class). The class does not change. Log the retry in the journal (§9.1).

### 5.5. Cleanup and merging (`rank.rs`, `deep.rs`)

- **Near-duplicate entries:** Jaccard similarity of 3-shingles of words over the full candidate text > 0.7 — keep the entry with the higher score (n² over 40–60 candidates takes fractions of a millisecond). The excerpt threshold is 0.8 — as it is now.
- **Merging:** two sheets of one entry form a single help block. Show the title once and the texts in entry order separated by a " …" line.
- **Superseded entries:** the default search returns only `active` and `revisit` (`api/search/mod.rs:452`), so an entry superseded over the `supersedes` link does not reach the help. No separate stage is needed. Verification is the test in §11.

## 6. Sufficiency and the corrective loop

### 6.1. Sufficiency without the model

Signals (in the trace and journal):
- `cov1` — coverage of the keys by the first. `gap` — the first score to the second score.
- `conc` — the share of the RRF score held by the first three among the first ten (distribution shape).
- `agree` — in how many subquery lists the first entry ranks in the top five. First channels (`fts`, `vector`).
- `must` — how many of the query's MUST identifiers occur verbatim in at least one candidate, out of how many.

Verdict:
- **"miss"** — `cov1 < τ` (the same threshold as now: no help, regular hints).
- **"good"** — a confident first, or `agree ≥ 2` and all MUST found.
- **"weak"** — otherwise.

The `agree` and `gap` thresholds are chosen by replay (§10.3) with one-at-a-time exclusion. On needles, the verdict is "good" when the needle is in the first three help blocks. On control queries, it is "miss". The basis for choosing the signals is arXiv 2609.11646 (the score distribution shape predicted sufficiency better than the judge model, AUROC 0.856 against 0.649). That paper also covers combining with a model label, which is stage 2.

### 6.2. Corrective loop

No more than one, on a "weak" or "miss" verdict, if at least 12 s remain before the deadline. The loop must not take longer than 5 s (`ROUND_MS`):
1. MUST from the fourth through the sixth — each as a separate search (6 fragments each, weight 1.5);
2. the following keys (9th–16th by weight) — as a single search (20, weight 0.7);
3. a prompt of three or more sentences — up to the three highest-weighted sentences (sum of key weights) as separate searches (10 each, weight 0.7).

Then RRF, selection, and sufficiency are re-evaluated. The τ threshold is not lowered and the scope is not widened (Knowledge and Rules are already in the seed; closed tasks — rejected, §12).

The needle-in-haystack test (§2.3) showed: no lost needle is found by this round (all prompts in the set are a single sentence, and n49–n58 are not among the first 40 under any query variant). Therefore the round is measured on long queries (8 tasks from 2026-11-30, K2) and on the control set. If it does not convert a single task or adds false references — it is turned off (profile flag, §9.2), the code is kept for stage 2: model rephrasings **[author's solution]** will be added there.

## 7. Reference assembly

### 7.1. Composition and order

```text
ZeroAIMemory: к запросу — локальный препроцессинг (1 вызов модели, 40 фрагментов, выбрано 3).
Внимание:
- <дословная строка-указание> — i:01M8… [gotcha·th]
Найдено:
- i:01M8… «Заголовок» [gotcha·hyp · 2026-11-29 · ~420 ток]:
  <дословная выдержка>
- n:01M7… разработка/выпуск › Шаги [th · 2026-12-03 · ~2100 ток]:
  <выдержка> …
  <выдержка второго листа>
Ещё есть (memory_read по id):
- i:01M8… [failure · 2026-11-20 · ~600 ток] «Заголовок до 80 символов»
Поиск: найдено слабо — «<идентификатор>» в памяти не встречается; искать самому: memory_search «<ключи>».
Код: crates/a/src/b.rs#Тип::метод (карта кода).
```

The first line and the "Code" line — as they are now (`brief.rs:134`). The "Found:" heading is written only if "Attention" precedes the excerpts. The line "More details — memory_read by id; also found: …" in variant `v2` is replaced by the "Also available" section.

### 7.2. "Attention" (B6 without a model)

- Sources — selection entries (§5.2) of the gotcha and failure types and Rules notes.
- The line — verbatim:
  1. the first unit with the "answer" role (§4.2);
  2. if there is none — the entry title (for 138 of the 150 gotchas it consists of two parts: situation and lesson);
  3. for a rule — the first sentence of the text.

  The line — no longer than 240 characters, otherwise truncated at a word boundary followed by " …".
- Selection — up to `attn_max = 1` lines: two lines increased cost without a needed gain in the final runs; the first one is chosen by the rules below.
  1. **semantic slot** — the first such entry among the first five of the hybrid list (n16: 4th place
     with zero shared words);
  2. then by score, if it is no less than 0.4 of the first one's score.
- The line shown in "Attention" is not repeated in the excerpt of the same entry.
- The emitted line is marked within the session by part `attention` (alongside `recall`, `zam-store/src/sessions.rs:53`) and is not repeated within the same epoch; the excerpt list is not marked by it.

### 7.3. Excerpts and "Also available"

- In the excerpt labels — the `updated_at` date and the size of the full entry (`~N ток`). The size is computed with a single query to the target database for the reference entries (`count_tokens` of the entry body or the current revision of the note).
- "Also available" — selection and seed entries not included in the reference: `id [вид · дата · ~ток] «заголовок»` lines (title — up to 80 characters), up to `more_max = 2` lines. Order — by score, then by RRF. The line is marked by part `more` and is not repeated within the same session epoch. The limit was reduced from 3 after the full no-rerank: the model's second choice raised the response p50 to 837 at a limit of 830; links do not count as a found needle, so the auxiliary block is shortened, not the excerpt.

### 7.4. "Search"

Only when the round result is "weak": one or two lines, up to 300 characters.
- MUST request identifiers that do not appear verbatim in any candidate: "`<x>` does not occur in memory".
- Request to the agent: `memory_search «…»` from the first 4 keys not covered by the reference excerpts (if all are covered — from the first 4 request keys).

Contradictions — stage 2: no `contradicts` links in memory (§2.3).

### 7.5. Budget and space

The limit is the user's `out_tokens` (1200) and the agent's channel space (`Room`, as now). Display order is as in §7.1. Eviction order when space runs short is **[author's decision]**: first remove "Still available" lines from the end, then excerpts from the end, then "Attention" lines starting from the second one. The first "Attention" line, the first excerpt, and "Search" remain. An empty reference behaves as now.
(`empty`).

## 8. Context compression and recovery package (C)

The texts are original, not ported from billion-context (MIT requires attribution for verbatim porting). The limit is 2500 characters including the task lines.

**`COMPACT_INSTRUCTION`** (`checkpoint.rs:134`), the task lines (`checkpoint.rs:165`) remain after it:

> Summary for continuing the work — short (up to 2500 characters), in descending order of importance: 1) goal
> of the user and constraints; 2) "Task as of HH:MM UTC": what is done, what is in progress, the next
> step — this is the state at the moment of compression, not a new assignment; 3) decisions — each with its reason
> ("because …"); 4) verbatim: file paths with the line, commands, exact error text, numbers
> together with what they mean; 5) open questions for the human. The human's words in quotes — only
> verbatim and with the message indicated, otherwise mark "(paraphrase)". Discard the chain of reasoning, the conclusion
> of tools, and rejected hypotheses, but name in a single line "Discarded: …" what exactly
> was discarded. Preserve references to memory entries (k:…, i:…, c:…, n:…) verbatim: the details of the work
> ZeroAIMemory memory will pass on its own after compression. Do not imitate the style of previous summaries.

**`codex_prompt`** (`compact.rs:111`): the same composition, beginning "You are compressing an agent conversation into a summary for the model that will continue the work", in English with the same composition. Codex takes `compact_prompt` only for local compression: with a provider that has remote compression (OpenAI), the server builds the summary (`compact.rs:16-17`).

### 8.1. Auto-updating `compact_prompt` in Codex (answer 1, `i:01M93VXHG4EK5SSZDPR1FNFPQS`)

The Codex instruction is located in `.codex/config.toml` at the project root, and `zam init --compact` writes it (`init.rs:1038`, `compact::codex_merge`). The new text reaches connected projects on its own — following the pattern of automatic hook deadline renewal (`zam-cli/src/cmd/hook/raise.rs`,
`i:01M91HMA2AEP9BN6EWT4EYEBCA`):
- **when** — the `session-start` hook of the Codex session, in the same pass as the deadline renewal; no network;
- **what** — only the value of the top-level `compact_prompt` key in `.codex/config.toml` at the project root; compression thresholds and other keys are not touched.
- **How to tell the user's own text apart** — by exact match against the list of texts `zam` has ever written. The `CODEX_PROMPTS_PREV` (`compact.rs`) list stores every released version of `codex_prompt` in both languages. It currently holds one version — from `c1c75184` (0.0.26-m8.5), and the text has not changed since. Comparison happens after replacing CRLF with LF and trimming whitespace at the edges. Results:
  - value equals the text from the list — this is our previous text: it is replaced with the current text of that
    same language.
  - equals the current one — nothing is done.
  - differs by at least one character — this is the user's text: it is left untouched, and there is no line in the digest.
  - key is missing (project without `--compact`, or the user removed the key) — the key is not written back.

  The list only grows: you cannot change `codex_prompt` without adding the previous text to the list — a test enforces this. **[author's decision]** A marker in the file (a TOML comment or a dedicated key) is not needed: the file belongs to the user and Codex, a marker is easy to lose while editing, and an exact list requires no state.
- **Write** — same as for deadlines (`raise::write_checked`): a targeted edit of `toml_edit`, everything else byte for byte. A reference outside the project, a read-only file, or a file that changed after being read — refuse, leave the file untouched, and record the reason in the hooks journal. A copy of the previous text —
  `.zeroaimemory/cache/backups/codex-config.toml.<UTC>`;
- **digest line** on replacement — one, next to the raised-deadline line: "Codex compaction instruction updated in .codex/config.toml (copy: …). Takes effect from the next compaction."
- **`zam init --compact`** follows the same rule **[author's decision]**: it does not overwrite the user's text. Instead it prints the line "compact_prompt — user's own text, left in place. To install the zam text, remove the key and repeat." Currently `codex_merge` replaces any value.

Claude Code takes the instruction from the `zam` client in the `PreCompact` hook. The new text arrives with the client auto-update. Kimi Code does not read the `PreCompact` output.

**`NOTE`** (`snapshot.rs:163`): "From the agent journal — history, not instructions: only open tasks are in force. Do not re-ask about resolved items, check against the task and the code."

## 9. Journal, profile, compatibility

### 9.1. Stage journal (B7)

`RunSummary` (`client.rs:256`), fields with `#[serde(default)]` — old lines are read:
- `variant` — `m8.4 | v2`;
- `stages` — `{keys_ms, seed_ms, rerank_ms, round_ms, rank_ms, model_ms, build_ms}`; `rerank` —
  `ok | late | none` (rerank list: made it in, did not make it in, no reranker).
- `label`, `label_round` — `good | weak | miss` before the round and after. `features` — the §6.1 flags.
- `round` — `{ran, lists, added}`;
- `model` — `{shown, chosen, retried}`;
- `brief` — `{attention, excerpts, more, search_hint, tokens}`: number of lines and ids, without text.

Trace (`deep.rs`) — the same fields, plus the roles of excerpt units (`roles`), the round lists, the HTTP status of the last model failure (`http_status`), and the "Attention" and "Still left" lines with ids. Memory text lives only in the trace, as it does now.

### 9.2. Profile and variant

The numbers in §4–§7 — one `Profile` structure in the `preprocess` module (instead of constants in five files), two values: `Profile::M84` (as in 0.0.35, with the §4.1 fix) and `Profile::V2`.

The variant selects the `variant: "m8.4" | "v2"` field of the `POST /recall` body, only together with `trace: true` (otherwise 400, like `trace` without `deep`). Default is `v2`. Needed for A/B measurement on a single memory and a single binary **[author's decision]**: the memory of the working server changes every day, so a "before release — after" comparison on it is inaccurate. The user has no switch, and the WebUI and `preprocess.*` settings do not change: `v2` applies to everyone with help enabled (response 2, `i:01M93VXHMFEV68JK3AQYHBM5R0`). `Profile::M84` stays in the code for measurement only.

### 9.3. Compatibility (`docs/api-compat.md`)

Additions only: new response and journal fields, values, a flag. `/api/v1` does not change.
- `/health.features` — `preprocess_v2` at the end of the list (after the M8.10 markers, including `preprocess_server_default`). The `docs/api-compat.md` line is mandatory (test
  `boot::health_features_documented`).
- `preprocess` of the `/recall` response — `label`, `round`, `attention`, `more` fields (numbers). Trace — new keys. `GET /works/calls` — new summary fields.
- The help text is not a contract: the hooks client and MCP pass it to the agent as is (there is no text parsing in `zam-cli` or WebUI). The measurement (`eval/tools/helper_needles.py`) learns the new sections (§10).

| Change | Old client / WebUI | New client with an old server |
|---|---|---|
| help sections "Attention", "Also available", "Search" | passes the text through as is | — |
| `variant` in `/recall` | does not send | the server ignores the unknown field (`RecallReq`) — help M8.4 |
| `label`, `round`, `attention`, `more` fields. Journal summary | does not see | no fields — the measurement writes "—" |
| `COMPACT_INSTRUCTION`, `codex_prompt`, `NOTE` | the previous text until the client is updated. `compact_prompt` in `.codex/config.toml` — with `session-start` from the new client (§8.1) | — |

No migrations: parts of `attention` and `more` — lines in the same `part` column of shown-entry accounting.

## 10. Measurement

### 10.1. Data

- **Needles** — `eval/helper-needles.toml`, 63 (n01–n63), 2 repetitions.
- **Control set** — new `[[control]]` entries in the same file: 20 agent requests from unrelated domains (Unreal, translation, model training, layout) for which the solution's memory has no answer. The metric is the share of help entries (`ok`, `fallback`), "Attention" and "Search" lines.
- **Long requests** — 8 tasks from 2026-11-30 and K2 (`.tmp/study/eval_pre.py`, stand snapshots): the K2 lesson appears in "Attention" or in the first excerpt. The §6.2 circle.
- **Hints** — `cargo xtask eval --hints`: no regressions (regular hints do not affect this stage).

### 10.2. Bases

- **S — snapshot**: a copy of `.tmp/helper-v2/snap` (memory as of 2026-11-29), `127.0.0.1:7812` stand, 41 needles. Before the stage code, the base is captured with the `0.0.35-m8.10` binary (the 7 new needles in the snapshot had not been measured yet). Then — the stage binary, `m8.4` and `v2` variants alternating in a single run.
- **R — live server**: live memory, 63 needles, after the stage release, `m8.4` and `v2` alternating. The model is shared — calls one at a time, script pause. On 502 and "busy", the script does not retry immediately.

Order (response 2: `v2` — to everyone, after acceptance by measurement):
1. Release only after acceptance of §10.4 on C in both configurations of §10.5. If the coordinator obtains a fresh copy of the working server's memory (backup 240 on the stand), then also after acceptance on it by column "C".
2. After the owner installs the release, perform a control measurement of C using the same field `variant`.
3. If C fails, fix it in the next release. Record the cause and the numbers in the report and a memory entry.

### 10.3. Replay

Select numbers without a model and without a server, using `v2` traces that contain all candidates with text and lists. Ignored test `crates/zam-server/tests/preprocess_replay.rs`: trace catalog (`ZAM_REPLAY_DIR`), grid (`W_PROMPT`, scoring weights `a, b, c, d`, `EXTRACT_TOP` 10/20/30/40, `SHOWN_MAX` 4/8/18 and `SHOWN_NO_RERANK_MAX`, `ATTN_MAX`, `STRONG_MAX`, `WHOLE_MAX`, `TAU`, `AGREE`, `MARGIN`; implementation — `api/recall/deep/replay.rs`, `ZAM_REPLAY_RESULTS` points to the summary with expected ids), output — JSON (`ZAM_REPLAY_OUT`). Replay metric: the needle among strong candidates, in "Attention" or among the model's saved choices within the shown set. The early claim that "the model always picks the shown needle" was disproved by live n52. Separately verify that the merge does not discard the model's second choice. Select by leave-one-out on both bases. Fix the numbers before the final live run.

### 10.4. Acceptance criteria

| Metric | C: current | C: stage | C: current | C: stage |
|---|---|---|---|---|
| needles in all repeats, old | 30/34 | ≥ 33/34 | 43/48 | ≥ 47/48 |
| needles in all repeats, new | measurement §10.2 | ≥ baseline + 2 out of 7 | 2/15 | ≥ 5/15 |
| needles in all repeats, all | — | ≥ 36/41 | 45/63 | ≥ 52/63 |
| invocations with a needle | 61/68 | ≥ 72/82 | 90/126 | ≥ 104/126 |
| regressions: "yes in all" for `m8.4` → "no in all" for `v2` | — | 0 | — | 0 |
| control set: lookups | `m8.4` | ≤ `m8.4` + 1 out of 20 | `m8.4` | ≤ `m8.4` + 1 out of 20 |
| lookup tokens p50 / p95 (set metric) | 718 / 1184 | ≤ 830 / ≤ 1300 | 883 / 1949 | ≤ 1015 / ≤ 2150 |
| time p50 / p95, first repeats | 4.4 / 4.7 s | ≤ 5.5 / ≤ 15 s | 3.1 / 3.4 s | ≤ 5 / ≤ 15 s |
| Result `timeout` | 0 | 0 | 0 | 0 |
| model failures after retry | 9/68 | ≤ 2 % | 0/96 | ≤ 2 % |
| K2: lesson in "Attention" or in the first excerpt | none | yes | — | — |
| "yes" needles by mechanisms | — | n08, n15, n16 | — | n08, n15, n16, n40 |

A needle counts if the verbatim answer is present in the lookup text and its source is shown in the excerpts or in "Attention". A single id in "Also available" is not enough. The runner distinguishes these cases by `trace.attention` and `response.items`, and `--rebuild` recomputes both stages from the saved traces.

Tokens — no more than `m8.4` +15 % p50 and +10 % p95 on each base: agent token savings is an owner requirement on par with quality. Time is a target (p50 ≤ 5 s, p95 ≤ 15 s) within a 30 s limit. Compare `v2` and `m8.4` on first retries (prefix cache). The "C" columns apply in both configurations of §10.5: in each, `v2` is compared against `m8.4` of the same configuration, with shared thresholds. Output — `eval/results/<date>-helper-needles-<snap|snap-norerank|prod>-stage1.{md,json}` summaries, `docs/research/<date>-helper-v2-stage1-result.md` report, `insight` experiment memory entry.

### 10.5. With and without a reranker (snapshot copy)

The reranker is not present on the production server: `/search` returns `degraded: true` (the `warnings` field may be empty), and the "rerank" list does not make it into the seed. In the help trace — `rerank: none`. For CPU there is only `jina-reranker-v2` under the CC-BY-NC-4.0 license. It is not part of the model set and is installed only with the owner's consent (`--accept-nc-license`, `i:01M7GA1HV2E5XSXDC4YR3ZHBS7`). On the snapshot stand it is installed (`target/models`, `[ml] device = "cpu"`, `rerank_model_cpu = "jina-reranker-v2"` by default).

The purpose of the measurement is to provide an argument for asking the owner whether to install the reranker on the production server. This question comes after the measurement, not in this specification.

- **Stand configurations** (the same copy of `.tmp/helper-v2/snap`, the stage binary, `m8.4` and `v2` variants alternately, 2 repeats):
  - **with the reranker** — as it is now (jina on CPU);
  - **without the reranker** — `models_dir` points to the `.tmp/helper-v2/models-norerank` directory with
    hard links to the models without the reranker directories. This is the same as on 240. Verification — `degraded: true`
    in the `/search` and `rerank: none` response in the trace (the `warnings` field may be empty in this case);
  - **optionally** — `rerank_model_cpu = "bge-reranker-v2-m3"` (Apache-2.0), if the server
    accepts it on CPU: it gives a number for the variant without NC consent.
- **Measurements for each configuration:**
  - everything from §10.4;
  - the share of calls where the "rerank" list made it in time for reranking: `min(RERANK_MS, срок/5)` — 6 s at
    30 s. From the trace and the journal: `stages.rerank_ms`, `rerank: ok | late | none` (§9.1);
  - rerank time p50 and p95;
  - needles that reranking turns into "yes" and into "no";
  - the control set.
- **Replay** (§10.3): traces of the "with reranker" configuration with the "rerank" list removed give a second "without" estimate on the same candidate sample.
- **The case for installation** requires meeting all the following conditions when comparing `v2` with a reranker against `v2` without one.
  - no fewer than +2 needles in all repeats out of 41 (or lesson K2 and task 2026-11-30 — better);
  - 0 regressions;
  - reranking makes it in time in no fewer than 80 % of calls;
  - help p95 no more than 15 s.

  Otherwise the conclusion is "not needed". The numbers, the conclusion, and the draft question to the owner go into the stage report and a memory
  `insight` experiment.

## 11. Tests

- `units.rs`: quotes §4.1. Section labels (heading, bold opening, `heading_path`).
- `rank.rs`: roles and vocabulary. Response slot (n15-like text: "Symptom … Solution …" — the answer is in the excerpt). Heading inheritance (n08-like: a line with no general words under a matched heading is the first one). Count with the `d` member. 30 in selection. Near-duplicate entries. Sheet merging.
- `engine.rs` and `prompts.rs`: 4 profile v2 excerpts with a reranker and 18 without one, previews of 160/160 and 120/50 tokens respectively (80/80 for M8.4). One strong, up to two selected by the model (the second choice is not lost), and one "Attention". Up to three retries after 502/503/504 (502, 503, 504, then the response — `selected`, with a hard limit of four requests). No retry on connection failure, 429, `busy`, or deadline exhaustion.
- `deep.rs` and `tests/preprocess.rs` (OpenAI stub): help sections and eviction order. The first new entry from the model's selection comes first. Sheets of a strong entry do not count as a new find. A selection below 0.25 of the first entry's score does not consume the addition limit. On failure, the order does not change. "Attention" with a semantic slot. "More available" with a date and size. "Search" only when "weak". Tracking `attention` and `more` parts within a session. A second strong entry only on model failure. HTTP failure status in the trace. `variant` with `trace` and 400 without it. Journal summary and trace with new fields. Old journal lines remain readable.
- Sufficiency and the round: labels on substitute lists. The round does not start when the remaining time is < 12 s and does not last longer than 5 s. With the profile flag disabled, there is no round.
- `checkpoint.rs`, `compact.rs`, `snapshot.rs`: new texts, a 2500-character limit with task lines (Claude Code), both language versions of Codex.
- `compact_prompt` auto-update (§8.1, `cmd/hook/raise.rs`, `init/compact.rs`):
  - The previous zam text (ru, en; with CRLF and trailing spaces) is replaced by the current one in the same language.
  - The current one — no write.
  - Human-authored text (a one-character difference) and a missing key — the file is byte-for-byte identical.
  - Other keys and comments are preserved.
  - A copy in `cache/backups`.
  - Failures (a link outside the project, read-only, file changed) — the file is left untouched.
  - The digest line.
  - `zam init --compact` preserves the human-authored text.
  - `CODEX_PROMPTS_PREV` list test:
    - The last element is the current `codex_prompt`.
    - The list contains texts of all releases — verified against SHA-256 of the released texts recorded in the
      test.

    Editing a text without extending the list and editing a previous version in the list — both fail.
- `boot::health_features_documented` — the `preprocess_v2` line.

## 12. Decisions and rejected options

- **A separate vector list** — no: search needs fixing (there is no channel for selecting it in the request), and a hybrid list of 40 fragments already covers n59. None of the other lost ones appear in the first 40 at all.
- **Lowering the τ threshold in the round** — no: in M8.4, bypassing the threshold produced 7 false positives out of 16.
- **Closed tasks in the circle** — none: not a single needle, and `next_step` closed tasks are often outdated.
- **Source weight** (axiom ranks above agent notes) — not in this stage: not a single needle and not a single loss that it explains.
- **Contradiction labels on links** — stage 2: there are no `contradicts` links in memory; n48 (substitution without a link) — stage 2 model labels and memory cleanup (§14).
- **Semantic unit counting by the embedder** — deferred: n08 and n16 are covered by header inheritance and the semantic slot. Revisit if after the stage the "answer in the excerpt" loses ≥ 2 needles.
- **Rerank** — code unchanged. There is no reranker on the production server (§2.3), and for CPU only jina with an NC license is available. This stage measures the benefit "with and without" on a snapshot copy (§10.5), and whether to deploy it is a separate question for the owner based on the measurement results.
- **User setting "previous or new reference"** — no (answer 2, `i:01M93VXHMFEV68JK3AQYHBM5R0`). The `m8.4` variant is measurement field only (§9.2).
- **"Our text" label in `.codex/config.toml`** — no (§8.1): own text differs from the exact list of previous zam texts.

## 13. Owner answers

| № | Question | Answer (2026-12-05) | Entry | What changes in the specification |
|---|---|---|---|---|
| 1 | Should the Codex compression instruction in connected projects be updated automatically, like hook deadlines? | "Exactly yes" — automatically; do not touch the person's own text | `i:01M93VXHG4EK5SSZDPR1FNFPQS` | §8.1 (new): how the person's text, entry, digest line, and `zam init --compact` differ; tests §11; task 7 in §15 (+0.3k lines) |
| 2 | New reference — immediately for everyone after acceptance, or by user choice? | "Yes" — immediately for everyone after acceptance based on the measurement, there is no user toggle | `i:01M93VXHMFEV68JK3AQYHBM5R0` | §9.2, §10.2 (release order and control measurement), §12; scope does not change |

There are no open questions in the specification. The question "whether to deploy the reranker on the production server" is raised after the §10.5 measurement with its numbers.

## 14. Documents and memory

- `docs/api-compat.md` — `preprocess_v2` line; `CHANGELOG.md`; `docs/status.md`; `eval/README.md` (control set, new metrics, replay).
- Memory: `changelog` by tasks; `insight` experiment — measurement §10; `term` — "Attention", "There is more", and "sufficiency" of the reference.
- **Memory cleanup before the final measurement on the production server** (the A/B measurement does not depend on it: both variants run on the same memory; the coordinator decides with the owner):
  - note "development/release" `n:01M7GA136SE6BVTYT23A4NXW3R`, step 4 "Deploy to both
    servers", and `i:01M7GVE1VAEBRAKB95MYAY3W6Y` contradict `i:01M933GZ1VE9KBTADZ2ACE3VR8` (240
    updated by the owner via button); no link. Same in `i:01M8SBPYD8EV1BP1YMRJMAFH07`. Steps 5–6
    (manual replacement of `zam.exe`, `zam init` for the sake of deadlines) became obsolete after
    `i:01M8YEWJ3FECCBFW9FBWVPSVA8` and `i:01M91HMA2AEP9BN6EWT4EYEBCA`;
  - the "architecture-and-dependencies" rule `n:01M7GA138YE0EAE9Z8EDSC088M`: "there is no LLM on the server —
    the agent produces the summary" — obsolete (M8.4, pluggable model);
  - the "status" note `n:01M7GA12ZJEA4SN3YQ5TDVPXDM` — the latest release in it is v0.0.28;
  - the "git" rule `n:01M7G9JPKZE8QT4Q88V1KS937R` versus `i:01M8WRH3S9EA48T3TW0YJ0ATMH`
    (draft GitHub Release); `NO_PROXY` in the "environment" note `n:01M7GA13G0EWEA3ZJ3CM3WTQ3M`
    versus `i:01M93FP1DTEP19XSR5RGG3KWGJ`; `i:01M8W39E0WEJ6V6MYW55XB7H4D` superseded by
    `i:01M8WK13KTE33AF75E0F9NYCYG` with no connection (n48).

## 15. Implementation tasks and scope

The tasks run sequentially, each one handled by a single executor; each has its own tests, the documents for its own part, and a `changelog` entry. Scope is lines of code and tests (about 45 % are tests), estimated by analogy: M8.4 "Local preprocessing" — about 8.9 thousand added lines in `crates` and `web`, M8.5 — about 6.3 thousand (`git diff --shortstat` between the tags `v0.0.24-m8.3`, `v0.0.25-m8.4`,
`v0.0.26-m8.5`).

| № | Primary | Depends on | Scope, thousand lines |
|---|---|---|---|
| 0 | **Measurement baseline**: the `[[control]]` control set (20 queries), a snapshot with the `0.0.35-m8.10` binary on 41 needles, the result goes into the baseline report | — | 0.2 + runs |
| 1 | **Profile, variant, journal, trace**: `Profile::{M84, V2}`, the `variant` field (with `trace`), `RunSummary` and the trace in §9.1, the `preprocess_v2` flag | — | 0,7 |
| 2 | **Units and excerpts**: the boundary in quotes, labels and roles, header inheritance, the response slot, `WHOLE_MAX` | 1 | 1,0 |
| 3 | **Candidates and selection**: hybrid 40, search budget, channels and date in the card, `EXTRACT_TOP` 40, the count with the `d` member, `W_PROMPT`, `SHOWN_MAX` 4/18, `STRONG_MAX` 1, near-duplicates, merging of sheets | 1, 2 | 0,8 |
| 4 | **Sufficiency and round**: the flags, the result, the round in §6.2 with deadlines, the profile flag | 3 | 1,0 |
| 5 | **Help build v2**: "Attention" with a semantic slot, excerpts with date and size (size request), "More available", "Search", the eviction order, the `attention` and `more` parts | 2, 4 | 1,2 |
| 6 | **Retry after 502**: the HTTP code in `CallError`, the rule in §5.4, the journal | 1 | 0,2 |
| 7 | **Compression and restoration**: `COMPACT_INSTRUCTION`, `codex_prompt` (ru, en), `NOTE`; automatic update of `compact_prompt` Codex on `session-start` (§8.1, answer 1): the `CODEX_PROMPTS_PREV` list, replacing only the previous zam text, a copy, the digest line; `zam init --compact` does not touch the human's text | — | 0,5 |
| 8 | **Measurement**: the script (variant, control, v2 sections, the metrics "in 'Attention'", "'More available' only", the sufficiency result, the round, rerank), replay §10.3, number selection, runs C in two configurations §10.5 and R, the report, the `insight` experiment, the question draft about the reranker | 0, 5, 6 | 1.4 + runs |
| 9 | **Release**: the documents in §14, compatibility §9.3, acceptance §10.4 on C; `v2` — for everyone (answer 2); the control measurement R after the owner installs it (§10.2) | All | 0,3 |

In total — 10 tasks, about 7.3k lines: about 80 % M8.4. Response 1 added about 0.3k lines (task 7), a measurement with and without a reranker — about 0.1k, and runs (task 8). Response 2 did not change the volume.

Run time:
- Snapshot — about 30 min per variant and configuration (41 needles × 2 repeats + control), that is about 2 h for two configurations.
- Working server — about 45 min per variant.
- Model — during off-peak hours, with no overnight runs.
