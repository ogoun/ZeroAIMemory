# M5. Documents — implementation plan

[Documentation](../../README.md) · **English** · [Русский](../../plans/2026-10-29-m5-documents.md)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal.** DOCX/XLSX/ODS/CSV/PPTX/PDF attachments to notes are extracted into a structure with a reference to the location (`locator`: page, sheet and range, slide, paragraph), indexed in FTS and Qdrant as level `attachment`, searched, read via `locator` through `/read` and MCP, and previewed in WebUI (pdf.js, docx-preview, custom table, slide text). Untrusted files are parsed with limits, PDF in a subprocess of the same binary.

**Architecture.**
- **Crate `zam-docs`** — pure functions `sniff`/`extract` over bytes with limits and a deadline; PDF is module `pdf` with `pdfium-render`, called only from the subprocess.
- **Subprocess** `zam-server doc-worker` (hidden subcommand, no tokio): frames over stdin/stdout, pool on the server (`zam-server/src/docs/pool.rs`), Job Object with memory limit / `RLIMIT_AS` + `PDEATHSIG`, launched from a dedicated thread (like the Qdrant supervisor).
- **An attachment is a separate indexing target.** Table `attachment_docs(id, node_id, blob_sha256, filename, …)`. `TargetKind::Attachment` in jobs, the worker, and Qdrant points. Attachment chunks carry `attachment_id` (and the owner's `node_id` for permissions and the FTS scope). All chunk paths for notes (`replace_chunks`, node deletion and move, `delete_targets` in Qdrant) exclude `attachment_id IS NOT NULL`. This way editing a note does not touch attachments, and moving/deleting a node explicitly cascades to its attachments.
- **Extraction is a separate stage before chunking:** the result is cached by `blob_sha256` in `blob_extract`. The indexing worker receives ready units.

**Tech Stack.** New dependencies (audit — `docs/research/2026-10-29-m5-document-extraction.md`. Version no newer than one released two weeks before the task started, exact pinning `=x.y.z`, record in the journal): `quick-xml` ≥ 0.41, `calamine` 0.36.x, `pdfium-render` 0.9.x (`dynamic`, no `bundled`), `image` 0.25 (`png`, `jpeg`, `gif`, `webp` — no C), `fast_image_resize`. WebUI — `pdfjs-dist` 6.x, `docx-preview` 0.4. `zip` 9 is already in the workspace. Exchange frames — `serde_json` (already present).

**Spec:** `docs/specs/2026-10-29-m5-documents.md` (hereafter "the specification"), based on specification v1.17 (§5, §6.2, §8.1 item 8, §9.1, §9.3, §12, §15.3, §17, §18). Code map — `.tmp/m5/codemap-key.md` (key places and pitfalls). Stage journal —
`docs/plans/2026-10-29-m5-documents-log.md`.

## Global Constraints

- **Temp files**, logs, test data — only in `.tmp/` or `target/` (in tests `env!("CARGO_TARGET_TMPDIR")`). `/tmp` is forbidden (in Git Bash — `AppData\Local\Temp`), as are `%TEMP%`, scratchpad, and `std::env::temp_dir()`. State this explicitly to subagents.
- **Environment:** run `. scripts/dev-env.ps1` before cargo/npm. If linking runs out of memory — `-j 2`. If space on H: is under 100 GB — delete `target/debug/incremental` and `target/tmp`. A full run takes about 2 hours and is only for tasks 1, 5, and 12.
- **Tests with processes** — no `ZAM_*` or `AGENT_ENV_VARS`. CLI tests go through `crates/zam-cli/tests/common::zam_cmd`, and the `repo_clean` watchdog stays green.
- **Rust literals with `\`** — use Edit, not shell heredoc.
- **Platforms:** Windows x64 and Linux x64 (server uses glibc). GPU is CUDA only. No Docker. No external office suites (LibreOffice is forbidden, specification §15.3).
- **Task checks:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and the affected test suites. WebUI — `npm run check|build|size|e2e`, `npm run test:build` (license policy).
- **Consistency:** Russian text and comments (doc comments ≤ 100 characters), English identifiers, `thiserror`/`anyhow`, `ApiError` (RFC 9457), `tracing` without document content.
- **Migrations:** user-facing `0019_attachments_index.sql` (task 4). No system migrations.
- **MCP:** 10 tools, descriptions ≤ 300 characters.
- **Invariants:** Human attachments are FTS only, not Qdrant, and are not returned by token. A member of a shared solution sees only the attachments of the solution space. Vault values and secrets from documents are not in the index (secret scanner). History is append-only. Parsing an untrusted file does not crash the server.
- **Commits** — after each task, branch `m5-documents` from main after the M4.5 merge, Conventional Commits in Russian, trailer by actual model, only your own paths.

## Review Focus

1. **Hostile file** (zip bomb, XML with DTD/XXE, deep nesting, PDF with an infinite page loop, corrupted file, wrong extension). Expected: partial result with `warnings`, or `failed` with a reason, memory and time limits respected, server stays up. Tests are in tasks 1–3.
2. **Editing, moving, and deleting a note with attachments.** Expected: editing the note text does not reindex attachments or lose their points. A move recalculates the `context_prefix` of attachments by their formula. Deletion hides them from results, and restore brings them back. Test is in task 4.
3. **One file across multiple notes and across different users.** Expected: extraction happens once per `blob_sha256` (cache), while chunks and permissions are handled separately for each attachment. A shared file must not leak between users. Test — task 4/5.
4. **A workflow crash or hang in the middle of parsing.** Expected: the `failed` attachment (`parse_crash|parse_timeout|parse_oom`) is restarted, the queue continues, and on both Windows and Linux the process does not take the server down with it. Test — task 3.
5. **Viewing an untrusted DOCX/PDF in the WebUI.** Expected: document scripts do not execute, and there is no access to cookies or the API from the document (sandboxed iframe). The main page CSP is not weakened. Test — task 9.

---

## File map

```
crates/zam-docs/{Cargo.toml,src/{lib,sniff,limits,ooxml,docx,pptx,sheet,csv,pdf}.rs,tests/*}
crates/zam-docs/fuzz/ (nightly, вне CI) или proptest в tests/
crates/zam-server/src/{main.rs,docs/{mod,pool,protocol,worker}.rs,config.rs}
crates/zam-store/migrations/user/0019_attachments_index.sql
crates/zam-store/src/{attachments.rs (новый),blobs.rs,jobs.rs,nodes/{chunks,tree_ops}.rs,search.rs,user_db.rs}
crates/zam-core/src/target.rs
crates/zam-index/src/{worker.rs,qdrant.rs,edge.rs,vector.rs}
crates/zam-search/src/hybrid.rs
crates/zam-server/src/api/{blobs,read,search/mod,previews (новый)}.rs, mcp/tools.rs, web.rs
crates/zam-cli/src/cmd/{read,attach,search}.rs
web/src/components/viewers/{PdfViewer,DocxViewer,SheetViewer,SlidesViewer}.svelte, web/viewer-pdf.html
xtask/src/{docs_corpus.rs,eval/docs.rs,smoke.rs}, eval/{docs/,docs-queries.toml}
crates/zam-server/tests/m5_acceptance.rs
```

---

### Task 1: `zam-docs` crate — skeleton, `sniff`, limits, DOCX and PPTX

**Files:** Create `crates/zam-docs/**`. Modify the root `Cargo.toml` (workspace deps `quick-xml`).

**Interfaces — Produces:**
```rust
pub enum DocKind { Pdf, Docx, Pptx, Xlsx, Xls, Ods, Csv, Text }
pub struct Limits { pub max_bytes: u64, pub max_unpacked: u64, pub max_ratio: u32, pub max_entries: u32,
                    pub max_xml_depth: u32, pub max_cells: u64, pub max_chars: u64, pub max_pages: u32 }
impl Default for Limits { /* 100 МиБ, 500 МиБ, 100, 10_000, 256, 2_000_000, 20_000_000, 5000 */ }
pub enum Locator { Page(u32), Slide(u32), Sheet { name: String, range: String }, Para(u32) }
impl Locator { pub fn render(&self) -> String; pub fn parse(s: &str) -> Result<Self, DocError>; } // "page:12" | "slide:3" | "sheet:Итоги!A1:F40" | "para:40"
pub struct Unit { pub locator: Locator, pub heading_path: Vec<String>, pub text: String }
pub struct Extracted { pub kind: DocKind, pub units: Vec<Unit>, pub warnings: Vec<String>, pub ocr_needed: bool }
pub enum DocError { TooLarge, Unsupported, Malformed(String), Timeout, Internal(String) }
pub const EXTRACTOR_VERSION: u32 = 1;
pub fn sniff(bytes: &[u8], name: &str) -> Option<DocKind>;   // сигнатура (PK + [Content_Types].xml, %PDF-, OLE для XLS) → расширение
pub fn extract(kind: DocKind, bytes: &[u8], limits: &Limits, deadline: Instant) -> Result<Extracted, DocError>; // PDF → Unsupported (только в рабочем процессе)
```
- Shared `ooxml` module: read zip entries into memory only for `take(лимит)`, count actual bytes, reject on `max_entries`, `max_unpacked`, and compression ratio. XML reader with `DocType` → error, a depth counter, and no entity resolver.
- DOCX: `word/document.xml` + `styles.xml` (heading styles by `w:styleId`/`w:name` Heading1..6, Title, and `outlineLvl`). Tables → `| a | b |`. Footnotes and headers/footers become separate units at the end. `Locator::Para(n)` is the sequential paragraph number of the body.
- PPTX: `ppt/slides/slideN.xml` in the order given by `presentation.xml`, plus shape text. `notesSlideN.xml` is a separate slide unit with the `heading_path` "Speaker notes".
- When limits are exceeded other than `max_bytes`, return a partial result and `warnings: ["truncated: <limit>"]`.

- [ ] **Step 1: Tests** (`crates/zam-docs/tests/ooxml.rs`, fixtures are generated inside the test via `zip` — no binary files in the repository): `docx_headings_tables_footnotes`, `docx_para_locator`, `pptx_slides_and_notes_order`, `sniff_by_signature_not_extension`, `zip_bomb_ratio_truncates`, `zip_too_many_entries`, `xml_doctype_rejected`, `xml_deep_nesting_truncates`, `deadline_partial_result`, `locator_render_parse_roundtrip`.
- [ ] **Step 2: proptest** for `extract_never_panics` (random bytes and random zip files with XML) — without nightly.
- [ ] **Step 3:** Implementation. Create a stage journal (header, links, "Decisions", "Clarify with the owner" — §11 of the specification). Run the full workspace. Commit `feat(docs): крейт zam-docs — DOCX и PPTX с лимитами`.

### Task 2: Spreadsheets — XLSX/XLS/ODS (`calamine`) and CSV

**Files:** `crates/zam-docs/src/{sheet,csv}.rs`, tests.

**Interfaces:** `extract` for `Xlsx|Xls|Ods|Csv`. `pub fn sheet_page(kind, bytes, sheet: &str, from: u32, rows: u32, limits) -> Result<SheetPage, DocError>` (for previews, task 8): `SheetPage { sheets: Vec<String>, sheet, header: Vec<String>, rows: Vec<Vec<String>>, total_rows: u32, cols: u32 }`.
- A unit is a block of rows under the header (the first non-empty row of the sheet), up to about `chunk_target_max` tokens (estimated as characters/3.5, since the crate has no tokenizer; chunking refinement is in task 5), `Locator::Sheet { name, range: "A<from>:<col><to>" }`. `max_cells` is the per-sheet cap. Shared XLSX rows beyond `max_chars` are truncated with `warnings`.
- CSV: RFC 4180, encoding UTF-8 (BOM stripped) or Windows-1251 by heuristic (`encoding_rs`, already transitive — add it explicitly), delimiter detected from `, ; \t` based on the first rows.
- If `calamine` pulls in `zip` 8, that is acceptable (controller decision, specification §11 item 4). Record it.

- [ ] **Step 1: Tests:** `xlsx_sheets_blocks_with_header`, `xlsx_10k_rows_sheet_page_fast` (≤ 200 ms in a release test on a generated file; no threshold in debug), `ods_basic`, `csv_semicolon_cp1251`, `csv_quotes_newlines`, `max_cells_truncates`, `shared_string_bomb_truncates`.
- [ ] **Step 2:** Implementation and journal. Commit `feat(docs): таблицы XLSX/XLS/ODS и CSV`.

### Task 3: PDF in the `zam-server doc-worker` workflow

**Files:** `crates/zam-docs/src/pdf.rs`. `crates/zam-server/src/{main.rs,docs/{mod,pool,protocol,worker}.rs,config.rs}`. `crates/zam-index` — extract the shared child-process launch functions (`scrubbed_env`, PDEATHSIG, process group) into the `pub` module, without changing Qdrant behavior. `deploy/config.example.toml`.

**Interfaces:**
```rust
// zam-docs::pdf (feature "pdfium")
pub fn extract_pdf(lib: &Pdfium, bytes: &[u8], limits: &Limits, deadline: Instant) -> Result<Extracted, DocError>;
pub fn render_thumb(lib: &Pdfium, bytes: &[u8], page: u32, max_px: u32) -> Result<Vec<u8> /*PNG*/, DocError>;
// zam-server::docs
pub struct DocPool; impl DocPool {
  pub fn new(cfg: &DocsConfig) -> Self;
  pub async fn extract(&self, kind: DocKind, bytes: Bytes) -> Result<Extracted, ParseFailure>;
  pub async fn thumb(&self, bytes: Bytes, page: u32, max_px: u32) -> Result<Vec<u8>, ParseFailure>;
}
pub enum ParseFailure { Crash, Timeout, Oom, Doc(DocError) }   // строки причин: parse_crash|parse_timeout|parse_oom
```
- `[docs]` configuration: `pdfium_dylib` (default `<exe_dir>/pdfium.dll|libpdfium.so`, same as ORT), `workers` 2, `worker_jobs` 200, `worker_memory_mb` 2048, `timeout_ms` 60000, `Limits` limits.
- PDF: extract text page by page (`PdfPageText`). Column order via XY-cut over character rectangles. Headers and footers are lines that repeat on ≥ 60 % of pages within the top/bottom 8 % of the height. A page with no text but with images → `ocr_needed`. PDF JavaScript and attachments are neither executed nor extracted.
- Workflow: hidden subcommand `doc-worker` in `main.rs` before creating tokio (as a service); its own `tracing` initialization to stderr; frame = u32 BE length + JSON (`Request {Extract{kind, bytes: base64}|Thumb{…}|Ping}`, `Response`); stderr is consumed by the parent into the journal (`forward`).
- Pool: a dedicated long-lived spawner thread (PDEATHSIG bound to the parent thread); Windows — its own Job Object with `JOB_OBJECT_LIMIT_PROCESS_MEMORY` + `KILL_ON_JOB_CLOSE` (`xtask/src/procjob.rs:41-60` sample, `Win32_System_JobObjects` feature); Linux — `setrlimit(RLIMIT_AS)` in `pre_exec`; environment without secrets (`SECRET_ENV`); timeout — kill the process; after `worker_jobs` or a crash — spawn a new process; pdfium load error — `Doc(Unsupported)` with a clear reason in `/index/status`.

- [ ] **Step 1: Tests** (PDF fixtures are generated in the test by a simple PDF writer in `zam-docs` dev — a minimal valid PDF with text, a two-column one, and one without text): `pdf_pages_text`, `pdf_two_columns_order`, `pdf_headers_footers_removed`, `pdf_scan_ocr_needed`, `worker_roundtrip_extract`, `worker_crash_is_parse_crash_and_restarts` (`Crash` request under `cfg(test)`/the test-hooks feature), `worker_timeout_killed`, `worker_memory_limit_oom` (allocation over the limit in a test request), `worker_dies_with_server` (Windows and Linux), `missing_pdfium_unsupported`.
- [ ] **Step 2:** The PDF tests require pdfium: `cargo xtask fetch-deps` places it in `target/deps/<platform>/pdfium/`; without the library, skip with `eprintln!`, as with the model tests.
- [ ] **Step 3:** Implementation, journal (the frame protocol is the implementer's decision). Commit `feat(docs): PDF в рабочем процессе doc-worker с лимитами памяти и времени`.

### Task 4: Store — attachments as indexing targets (migration 0019)

**Files:** `crates/zam-store/migrations/user/0019_attachments_index.sql`, `crates/zam-store/src/{attachments.rs,blobs.rs,jobs.rs,nodes/{chunks,tree_ops}.rs,search.rs,user_db.rs}`, `crates/zam-core/src/target.rs`, `crates/zam-server/src/api/blobs.rs`.

**Interfaces:**
```rust
// миграция 0019: attachment_docs(id TEXT PK, node_id, blob_sha256, filename, mime, extract_state CHECK
//   (pending|done|failed|unsupported), extract_error, ocr_needed, created_at, deleted_at), UNIQUE(node_id, blob_sha256, filename);
//   blob_extract(blob_sha256, extractor_version, units BLOB /*JSON*/, warnings, ocr_needed, created_at, PK(blob_sha256, extractor_version));
//   ALTER TABLE chunks ADD COLUMN attachment_id TEXT; индекс chunks(attachment_id); дозаполнение attachment_docs из attachments.
// zam-core
TargetKind::Attachment   // префикс "a"; во всех match — явная ветка (компилятор укажет места)
// zam-store::attachments
pub async fn list_attachments(db: &Db, node: Id) -> Result<Vec<AttachmentDoc>, StoreError>;
pub async fn detach(db: &Db, node: Id, sha: &str, filename: &str, attrib: &Attribution) -> Result<(), StoreError>;
pub async fn extract_cached(db: &Db, sha: &str) -> Result<Option<Extracted>, StoreError>;
pub async fn put_extract(db: &Db, sha: &str, e: &Extracted) -> Result<(), StoreError>;
pub async fn set_extract_state(db: &Db, att: Id, state: ExtractState, err: Option<&str>) -> Result<(), StoreError>;
pub async fn replace_attachment_chunks(db: &Db, att: Id, units: &[Unit]) -> Result<(), StoreError>; // ставит задание Attachment
```
- `attach` creates a `Attachment` task for the supported kind (`sniff`); the rest get no task.
- **Chunk isolation** (Review Focus 2): `replace_chunks`/comparison of note chunking, node deletion (`tree_ops.rs:47`), prefix recalculation on move (`tree_ops.rs:358-365`) — only `attachment_id IS NULL`; moving/deleting/restoring a node cascades to `attachment_docs` and their tasks (`Attachment`: prefix recalculation — `upsert`, deletion — `delete`).
- `chunk_id` attachment — UUIDv5(`attachment_id ‖ ordinal ‖ blake3(text)`), with no collisions against the note.
- REST: `GET /nodes/{id}/attachments` (list with `extract_state`, `ocr_needed`), `DELETE /nodes/{id}/attachments/{sha}/{filename}` (detach: `refcount−1`, chunks and points — `delete`; the blob remains at `refcount = 0` — GC in M7).

- [ ] **Step 1: Tests:** `migration_0019_backfills_attachment_docs`, `attach_enqueues_attachment_job`, `note_edit_keeps_attachment_chunks` (Review Focus 2), `node_move_recomputes_attachment_prefix`, `node_delete_hides_attachments_restore_returns`, `detach_removes_chunks`, `same_blob_two_notes_two_docs`, `attachment_chunk_ids_unique`.
- [ ] **Step 2:** Implementation (all `match TargetKind` — explicit branches), journal. Commit `feat(store): вложения как цель индексации, изоляция чанков, миграция 0019`.

### Task 5: Attachment indexing pipeline

**Files:** `crates/zam-index/src/{worker.rs,qdrant.rs,edge.rs,vector.rs}`, `crates/zam-store/src/{jobs.rs,user_db.rs,attachments.rs}`, `crates/zam-server/src/{app.rs,docs/mod.rs}`.

**Interfaces:**
- Extraction stage: the worker takes a `Attachment` task → `blob_extract` cache by (`sha`, `EXTRACTOR_VERSION`) → otherwise `zam-docs::extract` (in `spawn_blocking` with a deadline) or `DocPool::extract` (PDF) → `put_extract` → `Unit` chunking → `replace_attachment_chunks` → embeddings → points. On failure — `extract_state = failed` + reason, `index_state` the attachment in `/index/status` (`failed_items` with `reason`).
- Chunking: a unit longer than `chunk_hard_max` — split by sentences (shared note-chunking function, `zam-markdown`), `locator` and `heading_path` are inherited; `context_prefix` — `[<space>/<путь заметки>] <имя файла> > <heading_path>`; secret scanner (as in `note_chunks`).
- Qdrant points: `kind: "attachment"`, payload `node_id` (owner, for scoping), `attachment_id`, `blob_sha256`, `locator`; `delete_targets` by `attachment_id`; deleting a node's points does not affect its attachments' points (`must_not attachment_id exists`).
- Human — FTS only (chunks are written, points are not), as with Human notes.
- Attachment chunking fingerprint `chunker_attachments` (includes `EXTRACTOR_VERSION`) → branch in `RechunkPlan`/`rechunk_pending`; invalidate the digest cache when attachment text appears
  (`cache::invalidate_target`).
- `parse_level`/`ChunkLevel` and `Level::parse` (`zam-search/src/hybrid.rs:69`) know `attachment`.

- [ ] **Step 1: Tests:** `attachment_indexed_fts_and_vector`, `pdf_attachment_via_worker` (with pdfium), `extract_cache_shared_by_sha` (Review Focus 3), `human_attachment_fts_only`, `secrets_masked_in_attachment_chunks`, `node_upsert_keeps_attachment_points`, `extractor_version_bump_rechunks`, `failed_extract_reported_in_index_status`.
- [ ] **Step 2:** Implementation; full workspace run. Commit `feat(index): индексация вложений — извлечение, нарезка, точки`.

### Task 6: Attachment search

**Files:** `crates/zam-server/src/api/search/mod.rs`, `crates/zam-store/src/search.rs`, `crates/zam-search/src/{hybrid,adjust}.rs`, `crates/zam-server/src/mcp/tools.rs`, `crates/zam-cli/src/cmd/search.rs`.

**Interfaces:**
- `DEFAULT_KINDS` += `attachment`; `scope_sql`: note branch — `c.attachment_id IS NULL`, attachment branch — `kinds ∋ attachment`, live owner node, live `attachment_docs`.
- `FtsHit`/`ChunkMeta` — `attachment_id`, `blob_sha256`, `locator`, `filename`.
- Card: JSON `{kind: "attachment", id: "a:<chunk>", node, file, locator, locator_text, …}`; Markdown `a:<chunk> <space>/<путь заметки> › <файл> · стр. 12` (`лист «Итоги» A1:F40`, `слайд 3`, `абз. 40`).
- `max_per_node`: attachments are counted separately from the owning note (its own quota
  `search.max_per_attachment` 2).
- Extract cache: `kinds` in `scope_hash` — changes to defaults are recorded in CHANGELOG (extracts with the old defaults are recreated, as in M4.5).

- [ ] **Step 1: Tests:** `search_finds_docx_pdf_xlsx_pptx_with_locator`, `attachment_not_listed_as_note`, `attachment_quota_separate`, `kinds_note_only_excludes_attachments`, `participant_sees_only_solution_attachments`, `md_card_locator_text`.
- [ ] **Step 2:** Implementation and journal. Commit `feat(search): поиск по вложениям с locator`.

### Task 7: `/read` via `locator`, MCP, and CLI

**Files:** `crates/zam-server/src/api/read.rs`, `crates/zam-server/src/error.rs`, `crates/zam-server/src/mcp/tools.rs`, `crates/zam-cli/src/cmd/read.rs`.

**Interfaces:**
- `split_ref`: `a:<chunk>` (attachment chunk → its document and the default `locator` chunk), `b:<sha256>` (attachment by blob in the available spaces; if several — the first by date and
  `warnings`); `Located::Attachment`.
- `locator` of the attachment: text of units with this `locator` (sheet range — intersection of blocks); without `locator` — table of contents (pages/sheets/slides with the first line) and a hint; for `n:`/`locator` entries — 422 `/problems/locator-invalid`; invalid format — 422 `locator-invalid`. `locator-unsupported` is removed.
- `session_seen` — `target_kind = 'blob'`, `part` = rendered `locator` (`WHOLE_TARGET` — the whole document).
- MCP `memory_read`: `locator` in the item schema. Description ≤ 300 characters. CLI: `zam read <ref> --locator <loc>`.

- [ ] **Step 1: Tests:** `read_attachment_by_locator_page_sheet_slide_para`, `read_attachment_toc_without_locator`, `read_note_with_locator_422`, `read_bad_locator_422`, `read_b_sha_ref`, `read_seen_parts_per_locator`, `mcp_read_locator`, `cli_read_locator`.
- [ ] **Step 2:** Implementation and journal. Commit `feat(read): чтение вложений по locator`.

### Task 8: Previews — sheets, thumbnails, text

**Files:** `crates/zam-server/src/api/previews.rs` (new), `crates/zam-store/src/datadir.rs` (`previews_dir()`), `crates/zam-server/src/api/mod.rs`, `crates/zam-docs` (image thumbnails — `image` + `fast_image_resize`).

**Interfaces:** route **`GET /api/v1/previews/{sha256}?kind=sheet|thumb|text&…`** (not `/blobs/{sha}/preview` — conflicts with `/{filename}`, code map): `sheet` — `SheetPage` (`previews/<sha>/sheet-<sheet>-<from>.json` cache), `thumb&page=&px=` — PNG (PDF via `DocPool::thumb`, images — resize; `px` ≤ 1024), `text` — PPTX slide text, TXT/JSON/YAML/code — HTML syntect. Permissions — same as blob download (`locate_blob`); `Cache-Control: private, max-age=…`, `ETag` = sha + parameters.

- [ ] **Step 1: Tests:** `preview_sheet_paging`, `preview_sheet_10k_first_screen_under_1s` (release threshold, specification §17), `preview_thumb_pdf_and_image`, `preview_text_pptx_and_code`, `preview_access_denied_for_foreign`, `preview_cache_reused`.
- [ ] **Step 2:** Implementation and journal. Commit `feat(previews): превью листов, миниатюры, текст`.

### Task 9: WebUI — attachments and viewers

**Files:** `web/src/components/viewers/{PdfViewer,DocxViewer,SheetViewer,SlidesViewer}.svelte`, `web/src/components/DocView.svelte` (note attachment list, opening the viewer), `web/src/lib/{api,router}.ts`, `web/viewer-pdf.html` + server route `/viewer/pdf` with its own CSP (`crates/zam-server/src/web.rs`), `web/build/license-policy.ts`, `web/.size-limit.json`, `web/e2e/documents.spec.ts`.

**Interfaces:**
- Note attachment list (`GET /nodes/{id}/attachments`): name, size, extraction state (`ocr_needed` — "recognition required"), open, detach (with confirmation).
- PDF: separate `/viewer/pdf?sha=&page=` document in an iframe; CSP only for this response — main policy plus `'wasm-unsafe-eval'` and `worker-src 'self' blob:` (controller decision, specification §11 item 3); pdf.js `isEvalSupported: false`, no PDF scripts; navigation to a page from search results (`locator`); text search pdf.js.
- DOCX: `docx-preview` → DOMPurify → `srcdoc` sandbox iframe without `allow-scripts`/`allow-same-origin` (Review Focus 5); `jszip` — under MIT in `license-policy.ts`.
- XLSX/ODS/CSV: `SheetViewer` by `/previews?kind=sheet` — virtual scrolling, pinned header, sheets, navigation to a `locator` range.
- PPTX: slide text with navigation.
- Viewers — lazy chunks (`{#await import}`); size-limit: `entry` ≤ current + 10 KB, separate entries for viewer chunks.

- [ ] **Step 1: e2e:** `pdf_opens_at_locator_page`, `docx_renders_in_sandbox_no_script`, `xlsx_sheet_switch_and_range`, `pptx_slide_text`, `attachments_list_detach`, `main_csp_unchanged`.
- [ ] **Step 2:** `npm run check|build|size|e2e|test:build`; journal, CHANGELOG. Commit `feat(web): вложения и просмотрщики PDF/DOCX/XLSX/PPTX`.

### Task 10: `eval/docs/` test set and document eval, A/B PDF

**Files:** `xtask/src/{docs_corpus.rs,eval/docs.rs}`, `eval/docs-queries.toml`, `eval/README.md`, `eval/results/2026-10-xx-m5-*`.

**Interfaces:** `cargo xtask docs-corpus` generates `eval/docs/` (synthetic data per specification §6: DOCX, XLSX 10k rows × 3 sheets, PPTX 20 slides, PDF single-column/two-column/Cyrillic/CJK/500 pages/scan/adversarial) deterministically from a seed; corpus binaries are not committed to git (`eval/docs/` under `.gitignore`, git holds the generator and queries). `cargo xtask eval --docs` — recall@5 on attachments and `locator` accuracy (≥ 30 queries), CI bootstrap, same as M4/M4.5; modes FTS, int8 CPU, fp16 CUDA (GPU allowed by the owner). A/B: `--pdf-backend pdfium|pdf_oxide` (pdf_oxide — only in xtask as a dev-dependency for comparison, in the product only with a clear win, decision recorded in the journal). Speed: PDF 500 pages — extraction time, XLSX preview — first screen.

- [ ] **Step 1:** Generator and runner. Test `docs_corpus_deterministic`, `docs_eval_smoke`.
- [ ] **Step 2:** Runs, `eval/results/2026-10-xx-m5-summary.md` summary, journal. Commit `test(eval): набор документов, eval вложений, A/B PDF`.

### Task 11: Bundle smoke tests and delivery

**Files:** `xtask/src/smoke.rs`, `xtask/src/package.rs` (verify that pdfium loads from the bundle), `deploy/README-install.md`, `README.md`.

- Smoke: attach a PDF and a DOCX to a note → index → search by a fragment containing `locator` → `/read` by `locator` → page preview. Verify that pdfium loads from the bundle directory (`doc-worker` `Ping`).
- [ ] **Step 1:** Smoke steps and bundle layout test. Local run of the Windows package smoke. CI. Commit `test(smoke): документы в комплектах`.

### Task 12: M5 acceptance e2e, transfer to the specification, version `0.0.7-m5`

**Files:** `crates/zam-server/tests/m5_acceptance.rs`, specification (v1.18: specification content in §5, §6, §8, §9, §12, §15, §16, §17, §19, §23), specification (status "transferred"), CHANGELOG `[0.0.7-m5]`, README, `docs/journal.md`, stage journal, versions `Cargo.toml`/`web/package.json`.

- Acceptance tests — specification §7: `documents_indexed_searchable_readable`, `hostile_files_contained`, `worker_killed_attachment_failed_server_alive`, `xlsx_preview_under_1s`, `human_attachment_not_in_qdrant`.
- [ ] **Step 1:** e2e, full run `ZAM_REQUIRE_ML=1 cargo test --workspace --no-fail-fast`, smoke, CI green (CI, Edge, CUDA).
- [ ] **Step 2:** Transfer to the specification, documents, "M5 summary", "Clarify with the owner". Commit `chore(release): 0.0.7-m5`.
