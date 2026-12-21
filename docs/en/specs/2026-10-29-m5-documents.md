# M5 "Documents" — stage specification

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-10-29-m5-documents.md)

Version 1.0, 2026-10-29. Status: **moved to specification v1.19** (2026-11-02, task 12; stage result — `0.0.7-m5`); the document remains a historical record of the solution. Work was carried out against it (owner 2026-10-28: "bring the project to the final without stopping"); mid-stage edits are noted in the text, executor decisions — in the stage journal `docs/plans/2026-10-29-m5-documents-log.md`; open questions — §11 and the journal ("Clarify with the owner"). Deviations moved to the specification: migrations 0019 `attachments_index` and 0020 (not one `0019_blob_extract`, §8); fuzz targets §9 replaced by proptest tests `zam-docs` (`ooxml`, `sheets`, `images`) and a corpus of adversarial files (`eval/docs/hostile/`, `m5_acceptance.rs`).

**Basis.** Specification `docs/specs/2026-10-17-zeroaimemory-tz.md` (v1.17 after M4.5): §5 ("Documents" stack), §6.2 (`chunks.locator`, `level=attachment`), §8.1 item 8 (attachment slicing), §9.1 (`filters.kinds` — `attachment` with M5), §9.3 (`/read` — `locator`), §12 (`GET /blobs/{sha256}/preview`), §15.3 (viewers), §17 (XLSX preview ≤ 1 s), §18 (document test set). Research — `docs/research/2026-10-29-m5-document-extraction.md` (library selection, limits, isolation). Anything not stated here follows the specification; after the stage the content is transferred to the specification.

**Release version** — `0.0.7-m5`, tag `v0.0.7-m5`.

## 1. Crate `zam-docs`

New workspace crate (specification §20 "next stage: zam-docs"): document structure extraction without network access, without writing to disk, with limits. Interface:

```rust
pub enum DocKind { Pdf, Docx, Pptx, Xlsx, Xls, Ods, Csv, Text }
pub struct Extracted { pub kind: DocKind, pub units: Vec<Unit>, pub warnings: Vec<String>, pub ocr_needed: bool }
pub struct Unit { pub locator: Locator, pub heading_path: Vec<String>, pub text: String }
pub enum Locator { Page(u32), Slide(u32), Sheet { name: String, range: String /*A1:F40*/ }, Para(u32) }
pub fn sniff(bytes: &[u8], name: &str) -> Option<DocKind>;           // по сигнатуре, затем расширению
pub fn extract(kind: DocKind, bytes: &[u8], limits: &Limits, deadline: Instant) -> Result<Extracted, DocError>;
```

- **DOCX, PPTX** — custom parser `zip` + `quick-xml` (≥ 0.41): paragraphs with heading styles (`Heading1..6`, `Title`) → `heading_path`; tables → `| a | b |` rows; footnotes and headers/footers — as separate units at the end; PPTX — slide shape text in order, speaker notes — as a separate slide unit. `Locator::Para(n)` for DOCX — paragraph number (for viewer navigation — §4).
- **XLSX/ODS** — custom streaming parser on `zip` + `quick-xml` (same part limits as DOCX); **XLS** — custom BIFF5/BIFF8 parser in an OLE compound file; **CSV** — custom parser (RFC 4180, delimiter inferred from `,;\t`, encoding UTF-8/UTF-16/Windows-1251). Unit — a block of rows with a header (first non-empty row of the sheet), up to `chunk_target_max` tokens; `Locator::Sheet`. Preview — `sheet_page` (sheet row window). `calamine` 0.36 from the research was rejected per task 2 measurement: it copies the shared string into every cell, builds a grid by sheet boundaries, expands ODS repeats (peak 0.6–2.1 GiB on 1–340 KiB files), and opens zip itself — bypassing `max_unpacked` and `max_ratio` (edit 2026-11-01; stage journal, "Decisions").
- **PDF** — `pdfium-render` 0.9 with bundled pdfium (specification §16.3) **in a worker process** (§2): text layer page by page, column order by character coordinates (XY-cut), lines repeated on ≥ 60 % of pages in the top/bottom 8 % of the page — headers/footers, discarded; a page with no text but with an image — `ocr_needed = true` (OCR — out of stage scope, §10).
- **Limits** (`[docs]` configuration, enforced across all formats): file size `max_bytes` (100 MiB), decompressed zip volume `max_unpacked` (500 MiB) and entry compression ratio ≤ 100, zip entries ≤ 10,000, XML depth ≤ 256, non-empty sheet cells `max_cells` (2 million), output volume `max_chars` (20 million characters — unit text together with heading paths and 64 service characters per unit), PDF pages `max_pages` (5000), parsing timeout `timeout_ms` (60,000). Exceeding a limit — partial result with `warnings` (`truncated: <limit>`), not an error, except for file size (rejection).
- **XML:** `DocType` — parse error; no external entities and no custom resolver.
- Unpacking only by reading entries into memory via `take(лимит)`, without `extract()` to disk.

## 2. PDF parsing isolation

Pdfium (C++) cannot be interrupted and regularly receives heap overflow CVEs, so PDF is parsed in a **worker process of the same binary** — `zam-server doc-worker` (not an external service: same file as the server, "thing in itself" is preserved; mechanism — like the Qdrant supervisor, specification §4.3):
- launch on demand, pool of `docs.workers` (2) processes, reuse up to `docs.worker_jobs` (200) jobs, then restart;
- exchange — stdin/stdout, length-prefixed frames + bincode/JSON (executor decision), file is transferred as bytes;
- memory limit — Job Object (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`) on Windows, `RLIMIT_AS` on Linux, `docs.worker_memory_mb` (2048); timeout — `docs.timeout_ms`, on expiry the process is killed;
- process crash or kill — the attachment receives `index_state = failed` with a reason (`parse_crash | parse_timeout | parse_oom`), the server continues running; retry — `reindex`;
- Processes terminate together with the server (Job Object `KILL_ON_JOB_CLOSE` / `PDEATHSIG`, like Qdrant). ~~OOXML and tables are parsed inside the server process with a deadline and `catch_unwind` (pure Rust).~~ Task 5 revision (solution implementer, stage journal): all document types are parsed in a worker process — parsing memory peak, panics, and timeouts are isolated from the server.

## 3. Attachment indexing

- When writing an attachment of a supported type (`blob` with an owner node, specification §6), an indexing task is queued. The server document pipeline (`DocIndexer`, and without a model — FTS) parses the file in a worker process (all types, §2), splits it with `units` according to the rules in §8.1 (a unit longer than `chunk_hard_max` — split by sentences; `locator` is inherited), and writes `level=attachment` chunks with `locator`, `blob_sha256`, `heading_path`. `context_prefix` — `[<space>/<путь заметки>] <имя файла> > <heading_path>`.
- The extraction cache keyed by `blob_sha256` (`blob_extract(sha256, extractor_version, units JSON zstd, ocr_needed, warnings)`) — the same file in different notes is not parsed again. Changing the extraction version — re-splitting attachments (fingerprint, same as for notes, specification §8.1).
- The secrets scanner (specification §7.6) is applied to attachment text, same as to notes.
- Human attachments — FTS only, not Qdrant (invariant).
- `filters.kinds` defaults to += `attachment`. The result card is `a:<chunk>` with the file name and `locator` (`стр. 12`, `лист «Итоги» A1:F40`, `слайд 3`).
- Task 6 clarification (stage journal): an attachment fragment is its own search target (document, `attachment_id`), not the owner note. The `search.max_per_attachment` quota (2) is separate from `max_per_node`. `scope.area`, `filters.certainty`, `filters.file`, `path_prefix` — the owner notes at the time of the search (SQL); for `attachment` points these conditions are not checked in Qdrant. The vector channel is a leaf prefetch of `chunk` and `attachment` levels. The internal form of a document target is `d:<id>`; externally the document is the `attachment_id` field.

## 4. `/read` and `locator`

- The `POST /read` element `{id: "n:<node>"|"a:<chunk>"|"b:<sha256>", locator?: "page:12"|"slide:3"| "sheet:Итоги!A1:F40"|"para:40"}` is the document unit text by `locator` (or the whole document within the `max_tokens` budget). Without `locator`, an attachment gets a table of contents (pages/sheets/slides with L0) and a `locator` hint. The 422 `locator-unsupported` is removed. An invalid `locator` — 422 `locator-invalid`.
- MCP `memory_read` accepts `locator`. Tool description ≤ 300 characters (tool count — 10).

## 5. WebUI previews and viewers

- `GET /api/v1/previews/{sha256}?kind=sheet&sheet=&from=&rows=` (task 8 revision: the `/blobs/{sha256}/preview` path would collide with `/blobs/{sha256}/{filename}`) — sheet JSON (row page, header, dimensions) for XLSX/XLS/ODS/CSV. A sheet is its number in book order, the name through the secrets scanner, and the `sheet:#N` number (`ref_no`). Cache in `previews/<владелец>/<sha256>/`. First screen of a 10k-row XLSX ≤ 1 s (specification §17).
- `kind=thumb&page=&px=` — PNG thumbnail (`px` ≤ 1024) of a PDF page (pdfium) or an image in PNG, JPEG, GIF, WebP (`image` + `fast_image_resize`; dimensions are checked before decoding), cache
  `previews/`.
- `kind=text` — PPTX: slide text. TXT/JSON/YAML/code — HTML via syntect (specification §15.3).
- All preview types are built in the `doc-worker` worker process (its own `docs.preview_workers` pool). Permissions are the same as for blob download. Unavailable — 404 as if nonexistent (stage journal, task 8).
- **PDF** — `pdf.js` 6.x (Apache-2.0), lazy. `isEvalSupported: false`, PDF scripts are disabled. CSP receives `'wasm-unsafe-eval'` only for the PDF viewer route (controller decision — §11). Navigation to a page from search results by `locator`. Text search — via pdf.js.
- **DOCX** — `docx-preview` 0.4 + DOMPurify, output into a sandbox-iframe (without `allow-scripts`). `jszip` is under the MIT license (dual MIT/GPL).
- **XLSX/ODS/CSV** — a custom table with virtual scrolling, a pinned header, sheet switching, and navigation to a `locator` range.
- **PPTX** — v1: slide text with slide-by-slide navigation (visual viewing — v2, specification §19).
- `size-limit` budget: the main chunk does not grow by more than 10 KB. Viewers are separate lazy chunks with their own limits.

## 6. `eval/docs/` test set

Custom synthetic documents (generated by the `xtask docs-corpus` script — no third-party files of unclear license): DOCX with headings/tables/footnotes, XLSX with 10k rows and 3 sheets, PPTX with 20 slides, PDF — single-column, two-column, with Cyrillic and CJK, 500 pages, a "scan" without text, adversarial — zip bomb, XML with DTD/XXE, deep nesting, broken PDF, PDF with JS. Markup queries (`eval/docs-queries.toml`, ≥ 30) — recall@5 on attachments, `locator` accuracy. A/B `pdfium-render` against `pdf_oxide` on the corpus — by quality (share of correct ordering, recall@5) and speed. The choice is recorded in the journal. `pdf_oxide` is enabled only on a clear win.

## 7. Readiness criteria (M5 acceptance)

e2e (`crates/zam-server/tests/m5_acceptance.rs`): note with DOCX/XLSX/PDF/PPTX attachments → indexing → search finds a fragment of each format with the correct `locator` → `/read` by `locator` returns the page/sheet/slide text; hostile files from the corpus do not crash the server and do not exceed limits (attachment `failed` with reason); killing the workflow mid-parse — attachment `failed`, server keeps running; XLSX sheet preview of 10k rows ≤ 1 s; Human attachments do not reach Qdrant. WebUI e2e: PDF viewing with navigation to the page from search, DOCX, XLSX with sheet switching, PPTX. Bundle smoke tests: a PDF attachment is searchable in the built bundle (pdfium from the bundle).

## 8. Migrations

User `0019_blob_extract.sql` (extraction cache, attachment indexing state); no system ones. The number is fixed by the plan.

## 9. Security

Untrusted files — from agents and people: the §1 limits are mandatory, PDF parsing only in a workflow process, DOCX preview in a sandbox-iframe, PDF without script execution. The pdfium update procedure is a question for the owner (§11). Fuzz targets `cargo fuzz` for `zam-docs` (DOCX/PPTX/CSV) — a short run in the task, following the pattern of `fuzz-check` of the project.

## 10. Out of scope for this stage

OCR of scans (candidate — PaddleOCR on `ort`), visual PPTX, DOC/PPT of legacy formats, document editing, code map (proposal — a separate stage M5.5, §11).

## 11. Clarify with the owner

1. The `zam-server doc-worker` workflow (the same binary) under the "no external processes" rule — accepted by the controller as permissible (the same mechanism as Qdrant).
2. pdfium update procedure: once every 2–4 weeks and out of band for a critical CVE.
3. `'wasm-unsafe-eval'` in CSP only for the PDF viewer.
4. ~~Temporary duplicate `zip 8` and `zip 9` until the `calamine` update.~~ Removed (task 2): `calamine` is not used, the graph has a single `zip` 9.
5. Code map (built-in, owner decision 2026-10-28) — as a separate stage M5.5 after M5 (controller proposal), so that M5 does not grow out of proportion.
6. OCR — as a separate stage or in M6.
