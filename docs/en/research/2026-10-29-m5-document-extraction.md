# M5 research. Text extraction and document viewing (DOCX, XLSX, PPTX, PDF)

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-29-m5-document-extraction.md)

Date: 2026-10-29. The goal is to select libraries and a security scheme for the M5 "Documents" stage (specification §19, §5, §15.3, §16, §9.3 `locator`). The note "(from knowledge)" means not verified against sources in this session. "Not measured" means the figures need to be taken on `eval/docs/` (there is no document corpus in the repository yet: `eval/corpus/` contains only `en`, `ru`). Freshness rule: take a version no newer than 2026-10-15 (14 days before the research date). Version and date data comes from the crates.io API, npm registry, GitHub API, and RustSec as of 2026-10-29.

## 0. What already exists in the project

- Specification §5: DOCX/PPTX — `zip` + `quick-xml`. XLSX/XLS/ODS — `calamine` 0.36. PDF — `pdfium-render` 0.9, `pdf_oxide` is a candidate for A/B. `pdf-extract`, `lopdf`, `mupdf` were rejected (AGPL).
- `deploy/pdfium.toml`: pdfium is pinned to `chromium/8100` (2026-10-12) for Windows x64 and Linux x64. The package already includes `pdfium.dll` / `libpdfium.so` (§16.2). Archive sizes: 3.9 MB (win-x64) and 3.8 MB (linux-x64) in `.tgz`.
- `Cargo.toml`: `zip = "9"` (deflate), in `Cargo.lock` it is 9.0.5. `quick-xml` and `calamine` are not yet connected as direct dependencies.
- `crates/zam-store/src/blobs.rs`: blobs are stored in `<data_dir>/blobs/<user>/<aa>/<sha256>`, written through `.incoming/*.part`, sha256 computed on the fly, limit `limit`. `attachments` (node, sha256, name, MIME, size). Derived data — `previews/<user>/<sha256>/…` (§6.1). Text extraction is naturally tied to the `sha256` blob: cache key = `sha256` + extractor version.
- Working toolchain 1.99.1, project MSRV 1.92.
- `/read` with `locator` currently returns 422 `locator-unsupported` (§9.3). Attachment chunks must receive `level=attachment` and `locator` (§8.2, item 8).

## 1. Text extraction

### 1.1. Candidate summary

| Crate | Version as of 2026-10-29 (date) | Meets the 14-day rule | License | Activity | Native code / unsafe | Verdict |
|---|---|---|---|---|---|---|
| `zip` | 9.1.3 (10-27); 9.0.5 (10-17); 9.0.3 (10-13) | 9.0.3 (lock already has 9.0.5 — 2 days "fresher" than the rule) | MIT | very high (8 releases in 3 weeks) | pure Rust with `default-features=false` + `deflate` | take it (already in the project) |
| `quick-xml` | 0.42.0 (08-22) | 0.42.0 | MIT | high (95 open issues) | pure Rust | take it, `>= 0.41` is required (RUSTSEC-2026-0194/0195) |
| `calamine` | 0.37.0 (10-18); 0.36.1 (07-27) | 0.36.1 | MIT | high (push 10-29, 46 issues) | pure Rust. Pulls in `zip ^8.6` and `quick-xml ^0.41` (duplicate versions in the graph) | take it for XLSX/XLS/ODS |
| `pdfium-render` | 0.9.4 (09-06) | 0.9.4 | MIT OR Apache-2.0 | mid-tier, one lead author | dynamic linking to pdfium (C++), unsafe inside FFI | primary for PDF |
| pdfium (`pdfium-binaries`) | chromium/8125 (10-26); 8111 (10-19); 8100 (10-12) | 8100 (pinned) | BSD-3/Apache-2.0 | weekly releases | C++ | primary PDF engine |
| `pdf_oxide` | 0.3.78 (09-08) | 0.3.78 | MIT OR Apache-2.0 | high (1.2k stars, 1691 commits, 309 open issues, a release every 1–3 weeks) | pure Rust by default, unsafe in FFI and font parsers | A/B candidate, fallback option |
| `office_oxide` | 0.1.15 (10-15); 0.1.14 (10-13) | 0.1.15 (exactly 14 days) | MIT OR Apache-2.0 | high, created 2026-03-01, 161 stars | pure Rust, dependencies `zip 9`, `quick-xml 0.42`, `serde`, `encoding_rs`, `flate2` | reference for A/B DOCX/PPTX, not primary |
| `lopdf` | 0.46.0 (10-21); 0.45.0 (09-08) | 0.45.0 | MIT | high | pure Rust, but no reading-order extraction, RUSTSEC-2026-0187 | rejected |
| `pdf-extract` | 0.12.1 (09-16) | 0.12.1 | MIT | medium | on `lopdf`, `pdf_oxide` covers 91.5 % of files per benchmark (competitor self-reported) | rejected |
| `oxidize-pdf` | 5.5.4 (10-28), 5.4.2 (10-11) | 5.4.2 | MIT (per crates.io) | nearly daily releases, 177k downloads | pure Rust, the `bzsanti/oxidizePdf` repository linked from crates.io did not open | not adopted: unstable versions, low proven track record |
| `hayro` / `hayro-syntax` | 0.8.0 (10-04) | 0.8.0 | Apache-2.0 OR MIT | high, 830 stars, MSRV 1.92 | pure Rust, rasterizer only, no text, the author warns of possible timeouts and OOM | only as a fallback for server-side previews |
| `mupdf` | 0.8.0 (06-22) | 0.8.0 | AGPL-3.0 | — | C | prohibited by license |
| `docx-rs` | 0.4.22 (07-21) | 0.4.22 | MIT | medium | Pure Rust, but according to the description — a .docx writer. | Not suitable for reading. |
| `docx-rust` | 0.1.11 (2026-01-22) | yes | MIT | Low | pure Rust | We don't take it. |
| `undoc`, `unpdf` | 0.27.1 / 0.51.0 (10-24 / 10-27) | No, 0.51.0 is too new. | MIT | Low adoption (29K / 23K downloads). | — | We don't take it. |
| `ooxmlsdk` | 0.14.0 (10-19) | none | MIT OR Apache-2.0 | — | Heavy typed SDK model. | We don't take it. |

Sources: crates.io API (`https://crates.io/api/v1/crates/<name>`), GitHub API (`https://api.github.com/repos/…`), RustSec (`https://github.com/rustsec/advisory-db/tree/main/crates`), project READMEs: https://github.com/yfedoseev/pdf_oxide, https://github.com/yfedoseev/office_oxide, https://github.com/ajrcarey/pdfium-render, https://github.com/LaurenzV/hayro, https://github.com/zip-rs/zip2, https://github.com/tafia/calamine..

### 1.2. DOCX and PPTX.

**Recommendation: own implementation on `zip` + `quick-xml` (as in specification §5), crate `zam-docs`.**

Rationale:
- We need not just text but structure for `locator` and `heading_path`: DOCX — `Heading1…9` styles (via `word/styles.xml`, `w:outlineLvl`, `w:pStyle`), paragraphs, tables (`w:tbl` → rows as blocks with a header), lists, footnotes, headers and footers (optional), text boxes. PPTX — slide numbers in `ppt/presentation.xml` order (not by file name `slideN.xml`), slide title (placeholder `title`), text, tables, speaker notes (`notesSlides`). That is 800–1200 lines of code maintained by us, and exactly the set of tags we need.
- We don't need writing, editing, formatting, DOC/PPT (binary CFB), or conversion — but `office_oxide` includes all of that (`create.rs`, `edit.rs`, `convert_*`, `cfb`, `doc`, `ppt`, `ffi.rs`, `python.rs`, `wasm.rs`): a large attack and maintenance surface for a small fraction of the functionality.
- `office_oxide` is young (first commit 2026-03-01, version 0.1.x, a release every 2–10 days, fixes like "a 254 KB craft file took 6 s and 700 MB" — meaning DoS protection is still being finished). Its IR is rich (paragraph styles, tables, headers and footers, `PageSetup`, text boxes), there is a text output limit (`limits::set_max_text_chars`, 256 Mi characters by default), the verification corpus is 6062 files (self-reported). Its 1.07 million downloads are mostly transitive (dependency `pdf_oxide`).
- Cross-validation: we keep `office_oxide` as a dev-dependency for `eval/docs/` tests — we compare our text against its output (as an oracle), without it entering the release.

What we do ourselves:
- Reading `[Content_Types].xml`, `_rels/*.rels`, slide and sheet order by relationships, not by file names.
- Streaming parsing (`quick_xml::Reader`, events, no DOM), depth counter, limits (see §3).
- Normalization: `w:tab` → `\t`, `w:br` → `\n`, `w:noBreakHyphen`, `w:sym` — skip, do not include deleted revisions (`w:del`), include inserted ones (`w:ins`). Do not include hidden text (`w:vanish`).
- Convert paragraphs and tables into Markdown-like blocks to reuse the `zam-index` chunker (tables/lists are not split, §8.2).

Fallback option: `office_oxide` (take version 0.1.15 or newer after 2 weeks) if on `eval/docs/` our implementation loses more than X% of the text. For legacy `.doc`/`.ppt`/`.xls`, it is the only known pure-Rust candidate (outside M5).

### 1.3. XLSX / XLS / ODS

**Recommendation: `calamine` 0.36.1.** MIT license, pure Rust, 16.6 million downloads, supports xlsx/xlsm/xlam, xls, xlsb, ods (https://docs.rs/calamine/0.36.1/calamine/). Version 0.37.0 was released on 2026-10-18 and is available from 2026-11-01 per the rule.
- Locator: sheet name + `A1:K200` range (row blocks with a header, §8.2).
- Downsides: it pulls in `zip ^8.6` and `quick-xml ^0.41`, so the graph will contain two major versions of `zip` (8 and 9). The RUSTSEC fixes affect only `extract()` on disk (we don't use it), so the risk is low. But this must be accounted for in the audit, and we must wait until calamine moves to zip 9.
- Large sheets: a shared string referenced by all cells creates a "text bomb" (the `office_oxide` README describes the same attack). We need our own ceiling on the number of cells and total text size, independent of the library. Streaming sheet reading is via `worksheet_cells_reader` (to the best of our knowledge; verify on 500K rows), otherwise the entire sheet is loaded into memory.
- Fallback option: custom parsing of `xl/worksheets/sheetN.xml` + `sharedStrings.xml` on `quick-xml` (XLSX is easier than DOCX, ~400 rows) if calamine does not fit in memory/time or forces a `zip` duplicate.
- CSV — via `csv` (trivially, as far as known), outside the scope of this research.

### 1.4. PDF

**Recommendation: `pdfium-render` 0.9.4 + pdfium chromium/8100 (as in the specification). Fallback option and A/B target: `pdf_oxide` 0.3.78.**

Comparison by the task criteria:

| Criterion | pdfium (`pdfium-render`) | `pdf_oxide` | Other pure-Rust options (`lopdf`, `pdf-extract`, `oxidize-pdf`) |
|---|---|---|---|
| Text quality | Reference: Chrome engine. Encodings, ToUnicode, CID fonts, vertical writing (as far as known) | 99.5% parity with PyMuPDF/pypdfium2 across 3830 PDFs is claimed (self-reported in the README, not independently verified) | `pdf_oxide` reports 91.5% for `pdf_extract` and 80.2% for `lopdf` (its own benchmark) |
| Column order | FPDFText returns characters in content stream order, not by columns. A custom layout restorer based on character coordinates (XY-cut) is required. | Built into `ReadingOrder::ColumnAware` (XY-cut, v0.3.19) and `ReadingOrder::Structure` via Tagged PDF (v0.3.75, 2026-07-23). The 07-2026 releases fix sorting panics on scans and vertical writing. | none |
| Cyrillic | Excellent (as far as known) | Supported via ToUnicode/encodings. Verify on `eval/docs/ru`. | — |
| CJK | Excellent. Vertical text, predefined CMaps (as far as known) | `encoding_rs` handles Shift-JIS/EUC-JP with tategaki mode. Maturity is lower, an eval is needed. | — |
| Scans | No text layer → empty text. Detect and flag it. | Same. Optional `ocr`/`ml` available via `tract`/`ort`. | — |
| Speed | Milliseconds per page (as far as known), 500 pages takes roughly seconds. Not measured. | 0.8 ms average per file, p99 9 ms (self-reported, small files). Not measured on 500 pages. | `lopdf` is fast but has no extraction. |
| Memory/security | C++, recurring CVEs: heap buffer overflow in PDFium CVE-2026-2648 (02-2026), CVE-2026-4455 (03-2026), CVE-2026-6305/6306 (04-2026). `pdfium-binaries` updates are applied weekly. `pdfium-render` 0.9.4 (09-2026) fixed two double-free bugs in the wrapper | Safe Rust, but unsafe code in font parsing. Panics and stack overflow are real risks (`lopdf` RUSTSEC-2026-0187: recursion of 10,000 levels = SIGABRT, not caught by `catch_unwind`) | Same. |
| Dependencies | `pdfium-render` + dynamic library (already included) | Heavy dependency tree by default: `nom`, `regex`, `taffy`, `image`, `brotli`, `ttf-parser` (marked as unsupported, RUSTSEC-2026-0192), `chrono`, `env_logger`, `office_oxide`, `serde_json`, `aes`, `sha2`. Unnecessary ones can be disabled via features, but some are unconditional dependencies. MSRV 1.88 | — |
| Size | pdfium ≈ 3.9 MB (.tgz), already shipped | Binary size increase not measured | — |

Why pdfium remains the primary option: it is already included and in CI (manifest with hashes), provides the best quality for CJK/Cyrillic/non-standard fonts and a shared engine for page thumbnails. The cost is C++ in the process and a monthly race with CVEs (a `deploy/pdfium.toml` update policy is needed: every 2–4 weeks, no older than 14 days. For critical CVEs — out of schedule, this is a justified exception, documented in an ADR).

Why `pdf_oxide` remains the fallback: pure Rust (no native library, no glibc-only issue, §16.4 item 14), built-in column logic, but young (first release 2025-11-05, 78 versions in 11 months), 309 open issues, a single author, almost all figures are self-reported, and the dependency tree is broad. The decision on whether to replace is made based on A/B testing on `eval/docs/` (metrics: proportion of extracted characters relative to the reference, block ordering in two-column articles, CJK, Cyrillic, time for 500 pages, peak memory).

Scans without a text layer: OCR is out of scope for M5. In M5: a "page without text" detector (character count per page below threshold when images are present), `ocr_needed` status in attachment metadata, indexing by filename and captions (§8.2). For the next phase (OCR), candidates are: `oar-ocr` 0.10.2 (2026-10-26, Apache-2.0. PP-OCRv6 on ONNX Runtime, but tied to its own `ort` version — the `ort =2.0.0-rc.14` project, possible conflict, needs verification) or a custom pipeline on our `ort` with PaddleOCR models. `ocrs` 0.13.1 (MIT OR Apache-2.0) rejected: Latin only (README), "early preview." OCR models are separate `models fetch` artifacts, like bge-m3.

PDF locator: page number (1-based) + page label if available (`FPDF_GetPageLabel`, to the best of our knowledge). A chunk does not cross a page boundary (or stores a page range `p.12-13`). Running headers and page numbers in text: heuristically remove repeating lines at the top/bottom of pages (identical on ≥ 50% of pages) — done by our code on top of any engine.

## 2. Preview and viewing in WebUI

| Format | Recommendation | Fallback |
|---|---|---|
| PDF | `pdf.js` (`pdfjs-dist` 6.4.299 from 2026-10-03, Apache-2.0, no dependencies), lazy loading, page-by-page with `Range` | Server-side page rasterization `pdfium-render` → PNG in `previews/…` (cache). Pure-Rust `hayro` 0.8.0 as a future fallback |
| DOCX | `docx-preview` 0.4.1 (2026-09-21, Apache-2.0, depends on `jszip`) | Server-side HTML from our structure (headings, paragraphs, tables) via `ammonia`. `mammoth` 1.13.0 (BSD-2-Clause) — "semantic" HTML without layout |
| XLSX/XLS/ODS/CSV | Server: `calamine` → JSON by sheets and ranges, table in the browser | — |
| PPTX | v1: slide text (our structure), as specified in the specification | v2: client-side library based on A/B results (see below) |

### 2.1. In-browser PDF vs. server-side rasterization

`pdf.js` 6.4.299 (https://www.npmjs.com/package/pdfjs-dist):
- Apache-2.0 license, no dependencies. Release schedule — once a month (6.0.227 05-30, 6.1.200 06-27, 6.2.108 07-28, 6.3.289 08-29, 6.4.299 10-03)
- Size (jsDelivr): `pdf.min.mjs` 459 KB, `pdf.worker.min.mjs` 1.26 MB, CMap 1.17 MB and standard fonts 0.8 MB (loaded on demand), `wasm/` (openjpeg 251 KB, jbig2 104 KB, qcms 97 KB. `quickjs-eval.wasm` 469 KB is only needed for PDF scripts — not shipped). Total in WebUI is about 2 MB core + lazy resources
- Security: CVE-2024-4367 (JavaScript execution via fonts at `isEvalSupported: true`) is fixed in 4.2.67. It does not reproduce in 6.x, but we still set `isEvalSupported: false` and `enableScripting: false`, do not ship `pdf.sandbox`, and keep `pdfjs-dist` no older than the current minor release. For WASM decoders, CSP will require `'wasm-unsafe-eval'` (the specification §15 only prohibits `unsafe-inline` for scripts, so this is not a conflict, but it must be documented). Without it, pdf.js falls back to JS (`*_nowasm_fallback.js`, +445 and +152 KB).
- Full-text search, zoom, and page navigation by `locator` are built-in capabilities.
- It runs on the client, shifting PDF parsing load and risk from the server to the user's browser (its sandbox). This is a plus for server security.

Server-side rasterization is still needed for first-page thumbnails (attachment card, §15.2) — `pdfium-render` is already in place. Downsides for full viewing: server CPU for 20 users, PNG cache on disk, no text selection or search without a text layer. Solution: pdf.js as the primary viewer, server-side PNG only for thumbnails and the "simplified viewing" mode when pdf.js fails.

### 2.2. DOCX and PPTX in the browser without external services

- `docx-preview` 0.4.1 (https://github.com/VolodymyrBaydalka/docxjs, 2.1k stars, 100 open issues): the `dist/docx-preview.min.js` itself is 75 KB. It renders into the DOM, headers and footers are enabled by default (`renderHeaders`), but pagination and fields are weaker than in Word. Layout is "not pixel-perfect." License is Apache-2.0. The `jszip` 3.10.2 dependency is dual-licensed under `(MIT OR GPL-3.0-or-later)` — in `LICENSES/` we fix the choice as MIT.
- Output security: specification §15.2 allows DOMPurify for DOCX previews. In practice, render `docx-preview` into a detached container, pass `innerHTML` through DOMPurify, and display it in `<iframe sandbox>` without `allow-scripts`. Serve only the file that has already passed server-side limit checks (§3) to the browser.
- `mammoth` 1.13.0: good for "readable" HTML, loses formatting. 8 dependencies. Fallback option only.
- PPTX: no mature, proven client-side viewer was found. Candidates (all MIT, all young, fidelity is the authors' claim and unverified): `pptx-glimpse` 5.3.1 (2026-09-21, SVG/PNG, `@resvg/resvg-wasm`), `PptxViewJS` 1.1.9 (2026-03-22, Canvas), `pptx-browser` 4.1.5 (2026-02-28), `slidecanvas` (pulls in `next`, `react`, `fabric` — rejected). Recommendation: in v1, show slide text (as in specification §15.3). In v2, run `pptx-glimpse` and `PptxViewJS` against `eval/docs/` and make a decision. There is no server-side PPTX→PDF/HTML conversion without LibreOffice, and the specification prohibits it.

## 3. Security of untrusted file parsing

### 3.1. Zip (DOCX, XLSX, PPTX)

Facts from the vulnerability registry (RustSec, 2026-10): `zip` — RUSTSEC-2025-0168 (symlinks during extraction), RUSTSEC-2026-0367/0368/0369 (SUID/SGID, symlinks outside the directory, permissions via symlinks, fixed in `>= 9.0.0`). All four concern `extract()` to disk. We **never extract to disk** — we read entries into memory with limits. Additionally, `zip` 9.1.0 added `ExtractOptions::with_size_limit` and header consistency checks, but only for `extract`. For entry-by-entry reading, the limits are ours.

Mandatory limits (values are starting points, in `[docs]` configuration):
- The file size itself — blob limit (200 MB, §10) and separately `docs.max_file_mb` (for example, 100 MB for extraction).
- Number of archive entries ≤ 10,000.
- Size of an extracted entry: XML parts ≤ 64 MB, the rest are not read at all (only the needed parts are read by names from `[Content_Types].xml` and relationships).
- Total extracted bytes ≤ 512 MB. The ratio of extracted to compressed for an entry over 1 MB is ≤ 200:1.
- Read only through `Read::take(лимит + 1)` and count actual bytes. The size declared in the header is not trusted.
- Reject encrypted entries, non-standard methods (stored and deflate are allowed; `Cargo.toml` already has `deflate` without the rest), and entries with `..`/absolute paths/duplicate names (we do not write to disk, but duplicates are a validation bypass technique).
- "Overlapping entries" (the Fifield bomb, where hundreds of entries point to the same compressed data) is protected against by the total limit on actually read bytes, not the sum of declared sizes.

### 3.2. XML and XXE

- `quick-xml` does not load external entities or DTDs and does not expand custom entities automatically: `unescape` knows only five predefined and numeric ones; an unknown entity is an error. Classic XXE is impossible as long as we **do not** use `unescape_with` with a custom resolver. Billion laughs also does not trigger without a resolver. The open issue https://github.com/tafia/quick-xml/issues/1029 (2026-10-27, "Limit total entity expansion during attribute value normalization") — monitor it; `quick-xml` has no built-in limit on nesting depth or token count.
- Rules: respond with error `invalid-document` to the `Event::DocType` event in OOXML (`<!DOCTYPE>` does not occur in DOCX/XLSX/PPTX); do not use `serialize`-DOM; stream parsing with your own depth counter (≤ 256), number of attributes per tag (≤ 256), number of `xmlns` (≤ 64), and text token length; `>= 0.41` version (RUSTSEC-2026-0194 — quadratic time when checking for duplicate attributes, RUSTSEC-2026-0195 — unbounded memory allocation on `xmlns` in `NsReader`); disabling the duplicate attribute check is not necessary, a version with the fix is sufficient.
- Do not open or resolve external references (`TargetMode="External"`, `oleObject`, hyperlinks): extract text only; there are no network requests during parsing.
- Macros (`vbaProject.bin`), embedded OLE, and Excel DDE fields — ignore them; in Excel, values starting with `=`, `+`, `-`, `@` are not executed when exported or displayed in a table (the browser simply treats them as text) — CSV injection protection is only needed if we export to CSV.

### 3.3. Time, memory, isolation

1. Limits common to all formats: parsing timeout (for example, 60 s per file, 300 s for a PDF of 500+ pages), total text ceiling (default 64 Mi characters; for comparison, `office_oxide` has 256 Mi), chunk count ceiling, number of concurrent parses ≤ 2 (semaphore), priority lower than interactive requests. All of it in `spawn_blocking`, not in the async executor.
2. OOXML and XLSX (pure Rust): in-process, with a cooperative deadline check every N events and accounting for allocated memory (a byte counter for parsed structures). Catch panics with `catch_unwind` (there must be no `panic = "abort"` for this path in the workspace; check the profiles).
3. PDF (pdfium): computation cannot be stopped, and C++ memory corruption and OOM bring down the entire process, including the database and the write queue. This follows directly from the CVE registry above and from `lopdf` cases (stack overflow is not catchable).
   - Option A: in-process + semaphore + "discard the result" timeout. Does not protect against a crash. Acceptable only for trusted PDFs.
   - Option B (recommended): the workflow is the same binary, restarting itself as `zam-server doc-worker` for a file (or a batch), exchanging data via stdin/stdout, memory limit (Windows Job Object `JOB_OBJECT_LIMIT_PROCESS_MEMORY`, Linux `setrlimit(RLIMIT_AS)`/cgroup if available), timeout with forced termination, zero network (where possible). This is not an external service and not a new dependency: the mechanism already exists for Qdrant (`process-wrap`: Job Object and `PR_SET_PDEATHSIG`, §4.3). The "thing in itself" requirement is preserved (a single binary), but this is the owner's decision — **confirmation is required**.
   - Option C: replace pdfium with `pdf_oxide` and stay in-process — this removes C++, but does not remove stack overflows/OOM (these must be limited separately, by thread stack size and limits); for reliability, B is still better.
4. Browser side: files are served as `Content-Disposition: attachment` or in `<iframe sandbox>`/pdf.js; `X-Content-Type-Options: nosniff` headers, CSP from §15.

## 4. Final recommendations

| Format | Primary solution | Fallback | Build ourselves / ready-made |
|---|---|---|---|
| DOCX | `zip` + `quick-xml`, structure: headings, paragraphs, tables | `office_oxide` ≥ 0.1.15 (also for DOC); after A/B | Ourselves (≈ 1000 lines) |
| PPTX | Same: slides in order from `presentation.xml`, slide title, text, notes | `office_oxide` | Ourselves |
| XLSX / XLS / ODS | `calamine` 0.36.1; locator `Лист!A1:K200` | Our own XLSX parsing on `quick-xml` | Ready-made + our own limits |
| PDF | `pdfium-render` 0.9.4 + pdfium chromium/8100, layout by character coordinates, workflow (option B) | `pdf_oxide` 0.3.78 based on A/B results | Ready-made engine, custom layout and headers/footers |
| PDF scans | M5: detector + `ocr_needed` status | Separate stage: PaddleOCR on our `ort` (`oar-ocr` as a reference) | — |
| PDF preview | `pdf.js` 6.4.299 (client) + pdfium thumbnails (server) | Server-side PNG pages | Ready |
| DOCX preview | `docx-preview` 0.4.1 + DOMPurify + sandbox iframe | Server-side HTML from our structure. `mammoth` | Ready |
| XLSX preview | Per-sheet JSON from `calamine` | — | The UI itself |
| PPTX preview | v1 — text. v2 — A/B `pptx-glimpse` / `PptxViewJS` | — | Ready at v2 |

`zam-docs` module schema (proposal): trait `Extractor { fn extract(&self, src: &mut dyn ReadSeek, limits: &Limits) -> Result<ExtractedDoc> }`, where `ExtractedDoc` is an ordered list of `Block { kind: Heading(level)|Para|Table|List|Code, text, locator: Locator }`, `Locator ∈ { Page(n), Sheet{name, range}, Slide(n), Section(path) }`. The result is cached by `sha256` blob and extractor version in `previews/` (or in the DB). The chunker is shared with Markdown (§8.2). The PDF implementation choice is driven by feature/configuration (`pdfium` / `pdf_oxide`) so that A/B does not require rewriting.

## 5. What the owner needs to decide

1. Workflow (same binary, `zam-server doc-worker`) for parsing PDFs — is it acceptable under the "self-contained, no external processes" principle? Recommended: yes. Otherwise, option A or C remains.
2. pdfium update policy: pin once every 2–4 weeks with an exception for critical CVEs (violates the "no newer than 14 days" rule in the opposite direction — specifically newer is needed to close a vulnerability).
3. `eval/docs/` composition: DOCX/XLSX/PPTX/PDF files are needed in Russian, English, and Chinese/Japanese, two-column articles, scans, 500-page PDFs, and "hostile" files (zip bomb with overlap, deeply nested XML, a billion references to a shared XLSX string).
4. Accept `'wasm-unsafe-eval'` in CSP WebUI for WASM decoders pdf.js (or reject WASM at the cost of +0.6 MB of JS fallbacks).
5. `zip 8` duplicates (via `calamine`) and `zip 9` in the graph — accept before the release of `calamine` with `zip 9`.

## 6. What has not been verified

- Speed and memory on a 500-page PDF: the figures have not been measured. A benchmark on `eval/docs/` (pdfium vs `pdf_oxide`) is needed.
- Quality of column ordering and CJK on real documents: no independent comparison of pdfium and `pdf_oxide` from 2026 was found. The `pdf_oxide` figures are self-reported.
- Fidelity of `docx-preview` and PPTX viewers on our corpus.
- The `oxidize-pdf` repository at the crates.io link did not open (404). The license was taken from crates.io.
- Versions as of 2026-10-29 are listed according to official APIs. `oar-ocr` compatibility with `ort =2.0.0-rc.14` has not been verified.
