# Whether note chunking is semantic; comparison with ZeroTranslator

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-21-chunking-semantic.md)

- Date: 2026-10-21. Branch `m3-journals`, commit `c908977`.
- Method: read-only review of code, specification, journals, and eval results. The code was not run. Claims about code behavior that were not verified by a test are marked "by code reading".
- ZeroTranslator (`C:\projects\translator\ZeroTranslator`) was read only. It is not a git repository, so references to it are paths and line numbers.

## 1. Conclusion

Chunking in ZeroAIMemory is **structural-semantic, but not embedding-semantic**.

- **Where meaning defines the boundaries.** Large boundaries are set by the document structure: H1–H3 sections, AST blocks (paragraph, code, table, list, quote/callout), and sentences. These are semantic boundaries marked by the author themselves.
- **Where the token counter decides.** Within a section, the counter decides at which of the allowed boundaries to close the sheet. All boundaries between blocks are equivalent for the packer.
- **What is missing.** Similarity between neighboring fragments (embedding cosine, lexical cohesion) is not taken into account anywhere.
- **A long paragraph without structure.** It is split by sentences, and the sentences are packed greedily by tokens. The boundary falls on a sentence, but the position is chosen by the counter.

There is no need to switch the approach to embedding-based semantic chunking. This follows from the literature, from the cost of inference on CPU, and from the M2 results. However, there are cheap improvements that require no inference: boundary strength during packing and accounting for H4–H6. In addition, the current eval is almost insensitive to chunking and needs to be improved. Both items are proposed as task M3 (§5).

## 2. ZeroAIMemory: how it chunks now

Code: `crates/zam-markdown/src/chunk.rs` (`chunk_note`), `sentences.rs` (`split_sentences`), `levels.rs` (L1), `doc.rs` (sections). Store wiring: `crates/zam-store/src/nodes/chunks.rs` (`note_chunks`, `context_prefix`, `rebuild_chunks`). Thresholds: `[index] chunk_*` in `crates/zam-server/src/config.rs:312–396`. Defaults: `ChunkParams` = 300/500/800/100/1 (`chunk.rs:80–90`).

| Stage | Where | Boundary | How it is determined |
|---|---|---|---|
| Sections | `doc.rs:225` (`level <= 3` only) | H1–H3. H4–H6 stay inside the section | structure |
| Merging short sections | `Chunker::groups`, `chunk.rs:376–438` | a section < `merge_below` (100) is merged with the next sibling of the same parent while the sum is ≤ `target_max`. If there is no sibling, it is merged with the previous one | structure (kinship) + tokens |
| Blocks | `top_blocks`, `chunk.rs:249–304` | Top-level comrak blocks: paragraph (`prose`), fenced code (the fence line is repeated), table (the header is repeated), list/quote (split by items), callout/alert (the marker is repeated) | structure |
| Splitting large blocks | `atom_units` / `refine`, `chunk.rs:460–553` | Paragraph > `target_max` — by sentences, then by words and characters. Block > `hard_max` — by elements, lines, words, characters. | Structure → tokens (fallback) |
| Sentences | `sentences.rs:1–75` | UAX #29 plus rules: abbreviations, initials, versions, URLs/paths, inline code. A soft line break is not a boundary. | Linguistics |
| Packing into sheets | `pack`, `chunk.rs:587–647` | Greedy: target `ceil(T / ceil(T/target_max))` within [min, max]. A sheet is closed when the next unit would overshoot the target by more than half. A short tail is appended to the previous sheet. | **Tokens only** |
| Overlap | `add_overlap`, `chunk.rs:674–704` | The last `overlap_sentences` (1) sentences of the previous sheet, only if it ends with a paragraph, and only within a group. | Tokens + sentences |
| L1 section / note | `chunk.rs:183–216`, `levels.rs` | Table of contents + first sentence of the section, ≤ 300 tokens. `section` — for H1–H2 with ≥ 2 sheets. | Structure (hierarchical "virtual chunks") |
| `context_prefix` | `zam-store/src/nodes/chunks.rs:159–176` | `[space/path] имя > H1 > H2 > H3 \| теги`, included in the embedding and FTS. | Deterministic analogue of Contextual Retrieval (specification §8.2 item 6) |

What follows from the table:

- **Resolved by tokens only:**
  - When to close a sheet within a section or group.
  - Where to split a long paragraph (between which sentences).
  - Where to split a long block (between which lines or items).
  - Fallback by words and characters for a "wall" without punctuation.
- **Semantic proximity is not used anywhere.** The embedding model is not used during splitting (specification §8.3 applies embeddings only for selecting L0 by centroid). There is no lexical cohesion either (TextTiling and similar methods).
- A **long unstructured paragraph** is split into sentences (`Gran::Sentences`). Any sentence longer than `hard_max` is split further by words. Sentences are then packed greedily into 300–500 tokens. The boundary can fall mid-thought if sentences about two different topics follow each other. An overlap of 1 sentence partially smooths the break.
- **Defect found by code review (not reproduced by a test): dangling H4–H6 heading.**
  - Line `#### Подзаголовок` is a separate top-level block, not `prose` (`chunk.rs:299`, branch `_ => {}`).
  - Scenario: P1 = 310 tokens, then H4, then P2 = 300, target around 450. The sheet closes after H4 (`est ≥ target_min`, while P2 overflows `target_max`). Result: the first sheet ends with a heading, and its content goes into the next sheet without that heading.
  - `heading_path` and `context_prefix` only recognize H1–H3. The last sheet does not end with a paragraph, so there is no overlap either.
  - The same problem threatens a lead-in phrase like "Example:" or "Do the following:" before a code block or list.
  - There are no tests with H4 in `crates/zam-markdown/tests/chunk.rs`. The eval corpus contains no `####` at all.

### What the M2 eval showed (`eval/results/2026-10-19-grid-bge-m3-fp16.md`, journal `docs/plans/2026-10-19-m2-index-ml-log.md:89–127`)

| Configuration | Δ nDCG@10 [95 % paired bootstrap] | Δ recall@5 |
|---|---|---|
| chunks 150–300 | +0.007 [+0.001…+0.015] (over `w_fts=0.25` — +0.004 [−0.004…+0.012]) | +0,010 |
| chunks 500–800 | +0,002 | +0,005 |
| overlap 0 / 2 | +0,002 / 0,000 | **+0,000 / +0,000** |

Zero difference in recall@5 when changing the overlap indicates that **the eval is almost insensitive to chunking**:

- relevance is annotated at the note level (`expect = [note]`), and search groups hits by note;
- the median note is 324 words (per `eval/corpus`: minimum 120, maximum 1146), and most notes fit into 1–2 sheets;
- only 32 out of 160 notes exceed 600 words;
- the corpus contains no H4+ headings or long unstructured paragraphs.

Therefore the M2 conclusion that "thresholds are confirmed" is valid for this corpus. It does not verify the quality of boundaries within long notes.

## 3. ZeroTranslator: how it chunks

There are two independent chunking mechanisms there.

### 3.1. Translation fragments — `translator/core/chunker.py`

- **`segment()` (pp. 91–134), paragraphs are indivisible units.**
  - Budget in words: target 1200, minimum 800, maximum 1700. Default values are set in the CLI, `translator/translate.py:150–155`.
  - When the buffer reaches the target, the cut is placed at the nearest "strong" scene boundary (score ≥ 2). When the maximum is exceeded, a cut is mandatory.
- **`_scene_break_score()` (pp. 65–88), boundary strength heuristic:**
  - separator `***`, `---`, or `[break]` — 3;
  - The paragraph starts with a shift in time or location (“Later,”, “Meanwhile”, “Тем временем”, “На следующ…”, “Через”, “Вечером”) — 2 points.
  - dialogue ↔ narration switch — 1 (does not affect the cut, threshold is 2).
- **What is missing:** embeddings and overlap. Languages — ru/en (dialogue and pronoun regexes). `detect_tags` tags POV and dialogue share.
- **Side observations (for the owner, outside our task):**
  - A chapter tail shorter than `min_words // 2` (400 words) is discarded (pp. 128–133). A chapter shorter than 400 words yields no fragments at all. Judging by the translation loop (`translate.py:369`, `567`), such text is not translated. This needs to be checked.
  - The docstring references `corpus_builder/core/fragments.py`, which does not exist.
  - A paragraph longer than `max_words` is not split.

### 3.2. Chunks for search (glossary) — `glossary_builder/glossary/chunking.py` and `segmentation.py`

- **L0 segments (`segmentation.py:40–227`).** Chapters come from the loader, scenes are detected via `CorpusProfile.scene_break_patterns` regexes.
  - If the regexes find nothing and `enable_scene_cpd` is enabled, `scene_detect.py:51–126` runs. Paragraphs are embedded (`paraphrase-multilingual-mpnet-base-v2` or bge-m3, `embeddings.py:27–33`). The vector series is tagged with change-point detection: `ruptures.KernelCPD(kernel="rbf")`, `pen=8.0`, ≥ 3 paragraphs between boundaries.
  - Boundary candidates are verified by an LLM: "new scene?" — the paragraph before and after are compared.
  - Disabled by default: `config.py:79` (`enable_scene_cpd = False`), with a comment about GPU cost and latency.
- **L1, semantic (`chunking.py:71–124`).** `chonkie.SemanticChunker` on a local embedder: `threshold = 0.68` (`L1_THRESHOLD`, p. 39), `chunk_size = 900`. Adjacent sentences are merged until similarity drops below the threshold.
  - Enabled only for segments longer than `L1_MAX_CHARS = 2400` characters (≈ 600 tokens). The glossary specification states "> 8K tokens" (`docs/glossary_builder/TZ_glossary.md:396`) — a discrepancy between the code and the specification.
  - An oversized L1 is split by `\n\n`.
  - If no embedder is available, fall back to `SentenceChunker`. On error, split by paragraphs.
- **L2, search chunks (`chunking.py:127–145`).** `chonkie.TokenChunker` on the `gpt2` tokenizer (fallback `cl100k_base` or characters): 400 tokens, overlap 48.
  - This is **pure token-level slicing** with cuts in the middle of a sentence and even a word. L2 chunks are what enter the vector index.
  - The tokenizer is foreign (not bge-m3), so the budget is calculated inaccurately.
- **L3, Contextual Retrieval (`chunking.py:149–168`, `226–231`).** The LLM writes one sentence (≤ 30 words) about who, where, and what is being done. Context — ±2400 characters around. The sentence is prepended to L2 at embedding time (`iter_l2_chunks`, pp. 257–277). Limit — `MAX_CONTEXT_CHUNKS = 2500` calls.
- **No quality measurements of the chunking were found** (search by `docs/`, `glossary_builder/docs/`). The "+35–50 % recall" figure cited in the glossary specification is Anthropic's number, not an in-house measurement.

### 3.3. Comparison

| Aspect | ZeroAIMemory | ZeroTranslator (search) | ZeroTranslator (translation) |
|---|---|---|---|
| Structural boundaries | H1–H3, AST blocks, sentences | chapters, scenes (regular expressions) | paragraphs, scenes (heuristic) |
| Embeddings during chunking | none | yes: SemanticChunker (L1), KernelCPD (scenes, disabled) | none |
| Final indexable chunk | along block and sentence boundaries | **by gpt2 tokens, in the middle of a sentence** | — |
| Boundary strength | none (all boundaries are equal) | none at L2 | **present** (`_scene_break_score`) |
| Code, tables, lists | indivisible, header repeated | not distinguished | not distinguished |
| Overlap | 1 sentence, within a section | 48 tokens | none |
| Chunk context | Deterministic prefix path | LLM suggestion (L3) | — |
| Hierarchy | leaf / section L1 / note L1 / folder | L0 / L1 / L2 (+L3) | — |
| Measurement on eval | Yes (M2 grid, bootstrap) | none | none |

Comparison summary:

- The built-in "semantics" of ZeroTranslator is focused on L1, while L2 is what gets indexed, split by tokens. At the level of the indexed chunk, ZeroAIMemory's splitting is more careful. It respects block and sentence boundaries, keeps code and tables intact, and uses the model's exact tokenizer.
- Two ideas are worth adopting. The first is **boundary strength ranking** from `translator/core/chunker.py` ("after the target, cut at the nearest strong boundary"). The second is **CPD over a vector series** from `scene_detect.py`, as an optional path for long unstructured texts. These include embeddings, transcripts, and long journal entries.

## 4. Modern approaches and applicability

- **Semantic chunking by cosine drop between adjacent sentences** (Kamradt, LangChain `SemanticChunker`, chonkie).
  - NAACL Findings 2025 "Is Semantic Chunking Worth the Computational Cost?" ([arXiv:2410.13070](https://arxiv.org/abs/2410.13070), [Vectara blog](https://vectara.com/blog/is-semantic-chunking-worth-the-computational-cost)). On realistic data, fixed splitting is no worse or better. The semantic advantage appeared mainly on artificially stitched documents.
  - Chroma report "Evaluating Chunking Strategies for Retrieval" (Smith, Troynikov, 2024. Figures from secondary retellings). Recall of ClusterSemanticChunker at around 200 tokens is ~89%, Recursive splitter is 88.5%, and the Kamradt chunker has the worst accuracy.
  - This requires an embedding for every sentence, adding another ~1× pass over the corpus. At 700 tokens/s on CPU this doubles indexing time, which already fails the §17 target on CPU. As a permanent path, it is **not justified**.
- **Late chunking** ([arXiv:2409.04701](https://arxiv.org/abs/2409.04701)). The entire note is run through the model, and token vectors are pooled by chunk boundaries. It gave about +3% on BEIR for models with mean-pooling.
  - The bge-m3 dense vector is trained on CLS. Pooling over a fragment is a mode the model was not trained on. This is already noted in research 03 (`docs/research/2026-10-17-03-stack-rag-language.md:33`).
  - Attention at length 8192 is quadratic, making it more expensive in memory and time than our short passes.
  - The `embeddings` cache over `embed_key` breaks. The chunk vector depends on the entire note, so editing one paragraph invalidates all chunks.
  - **Do not adopt.**
- **Contextual Retrieval** ([Anthropic, 2024](https://www.anthropic.com/news/contextual-retrieval)). −35% retrieval failures with context, −49% with BM25.
  - Our deterministic analogue is `context_prefix`. There is no LLM on the server, so the ZeroTranslator variant (LLM suggestion) is not applicable.
  - A cheap extension is to add **L0 of the note** to the prefix, that is, one sentence (agent, manual, or auto). This is "document context" without an LLM, roughly +20–50 tokens per chunk (+5–15% to inference). Verify on eval.
- **Hierarchical chunks** (RAPTOR, [arXiv:2401.18059](https://arxiv.org/abs/2401.18059). small-to-big) already exist. L1 `section` and `note`, `folder`, grouping by note.
- **Model-free lexical segmentation** (TextTiling, Hearst 1997. C99) provides coherence between adjacent windows through stem overlap.
  - `rust-stemmers` is already in the dependencies (eval), and the bge-m3 tokenizer is too. We can use cosine similarity of sparse stem bags or token-ids without inference. This is cheap, in Rust, and requires no new heavy dependencies.
  - Apply only as a tiebreaker within a long paragraph or a series of paragraphs without structure.

## 5. Proposal for the M3 plan

**Task "Chunk boundaries: boundary strength, H4–H6, slicing eval"** (one task, three steps; no new inference and no new heavy dependencies).

### Step 1. Slicing-sensitive eval (measurement first)

1. Add 20–30 long notes (2–5 thousand words, ru and en) to the corpus with H4–H6, long unstructured paragraphs, introductory phrases before code and lists, and topic shifts within a section.
2. Add 40–60 fact queries from the middle of these notes, with a `evidence = "<дословная подстрока>"` field.
3. New chunk-level metrics: **chunk-recall@5** — the share of queries where among the top-5 leaves there is a leaf that fully contains `evidence` (ignoring overlap), and **chunk-nDCG@10**. Plus the existing recall@5 and nDCG@10 per note.
4. `eval --check` check: `evidence` is present verbatim in the note.
5. Run the baseline and verify that the overlap grid 0/1/2 now yields non-zero differences. If it does not, the set is still too weak.

### Step 2. Packing with boundary strength (`chunk.rs::pack`)

1. Each unit gets a boundary strength score **before** it:
   - before H4–H6 — 4;
   - `---` or thematic break — 4;
   - between paragraphs — 2;
   - before or after code, a table, or a list — 2;
   - between sentences — 1;
   - **after** an H4–H6 heading or after a paragraph ending with ":" — a penalty of −5 (must not split here);
   - inside a word — fallback, as it is now.
2. Instead of greedy closing, choose the cut via dynamic programming over the group's candidate points, analogous to Knuth–Plass line breaking: minimize Σ((len − goal)/goal)² − λ·strength. Hard constraints: `hard_max`, `target_min` (except the tail). Complexity is O(n·k), where k is the number of units in the `hard_max` window, which is cheap. λ is tuned by grid search (0 = current behavior).
3. H4–H6 are included in the leaf's `heading_path` (`H1 > H2 > H3 > H4`) and thus in `context_prefix`. Sections remain by H1–H3, specification §8.2 item 2 is not violated, only a wording clarification is needed.
4. Optionally, behind the `[index] chunk_cohesion = false` flag: in a long paragraph or a series of paragraphs without structure, add lexical cohesion to the boundary strength (TextTiling over `rust-stemmers` stems or over a sparse bag of bge-m3 tokens; no inference).
5. Tests (TDD):
   - `h4_heading_never_ends_leaf`;
   - `colon_intro_stays_with_block`;
   - `dp_matches_greedy_when_lambda_zero`;
   - `src[range] == text` property;
   - `chunk_note` fuzzing (already exists) — no panics and within `hard_max`.

### Step 3. Prefix with L0 (experiment, config-gated)

`context_prefix` + `" — " + L0` (≤ 50 tokens) per `[index] chunk_prefix_l0` key. `embed_key` and the FTS text change, so a `reindex --full` is required. Report the token cost of indexing.

### How to measure and what to accept

- Grid configurations (`eval/grid-chunking.toml`):
  - database;
  - λ ∈ {0,5; 1; 2};
  - H4 path on/off
  - cohesion on;
  - prefix-L0 on;
  - 150–300 on top of the best one.
- Paired bootstrap over queries, 95 %, difference against the baseline. As in M2, run on fp16 CUDA, final check on int8 CPU.
- **Acceptance criteria:**
  - the lower bound of the 95 % interval for Δ chunk-recall@5 > 0 on the new subset of long notes;
  - on the full set, the lower bounds for Δ nDCG@10 and Δ recall@5 by notes ≥ −0.01 (the same threshold as the int8 gate, §18.2);
  - the number of chunks and indexing tokens within ±5 % of the baseline (prefix-L0 as a separate line).
- Fresh-index noise is ±0.003 (M2 journal). If the effect is within the noise, keep λ = 0 and close the task with the conclusion that "structure-based splitting is sufficient" — but with a fix for the dangling H4, which is accepted by a test rather than by eval.
- Do **not enable** embedding-based semantic chunking or late chunking in M3. Rationale in §4.
- If splitting of attachments or transcripts without structure (TXT, PDF without headings) is needed later, CPD over paragraph vectors in the spirit of ZeroTranslator `scene_detect.py` can be done as a second GPU pass behind a flag and measured with the same eval.

## Sources

- Qu, Bao, Tu. Is Semantic Chunking Worth the Computational Cost? NAACL Findings 2025 — https://arxiv.org/abs/2410.13070; https://vectara.com/blog/is-semantic-chunking-worth-the-computational-cost
- Smith, Troynikov. Evaluating Chunking Strategies for Retrieval. Chroma, 2024 — https://research.trychroma.com/evaluating-chunking (figures from secondary retellings)
- Günther et al. Late Chunking — https://arxiv.org/abs/2409.04701
- Anthropic. Contextual Retrieval — https://www.anthropic.com/news/contextual-retrieval
- Sarthi et al. RAPTOR — https://arxiv.org/abs/2401.18059
- Hearst. TextTiling, Computational Linguistics 23(1), 1997
- chonkie SemanticChunker — https://docs.chonkie.ai/oss/chunkers/semantic-chunker
