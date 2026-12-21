# Shared team memory

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-12-05-team-memory.md)

Date: 2026-12-05. Basis:
- Task `k:01M7Z5WVTJE43RN07KGRA0YAWB` "Shared team memory across projects": owner decision 2026-11-21 `i:01M7Z5WVQJES2T22RAF1EQJKKE` — needed as a separate stage; decision 2026-12-05 `i:01M93QF3YWEQZBZ0TSYXGR1D1W` — take into work.
- Design — the five proposals of question `q:01M930590PE0QAY2H0N2T6240M`, accepted by the owner on 2026-12-05 without amendments (`i:01M9314PJREF6RZAFDFEYKJFYV`). Their text is in §3.
- References: claude-note `docs/research/2026-11-20-claude-note-review.md` §2.5 overview (merge lessons: target audience ⊆ source audience, duplicate protection, conflicts go to a human, access filter goes into database queries) and §5 (we do not take export and external merge: we have a single server). Specification §6.3, §7.1, §7.5, §7.15 ("Rules candidates", "Cleanup"), §9, §10.3, §11.4, §11.6, §11.7.

The specification follows strictly the five agreed points. Where the points are silent, the decision belongs to the author of the specification and is marked **[author's decision]** with the reason. The five questions to the owner (§12) were answered on 2026-12-05 (§12.1): questions 1, 2, 4, 5 — as recommended, question 3 — "B": notes with attachments are transferred (§5.8). Code is from `d7aaaab0` (branch `m8.10`), links `файл:строка` follow it. The stage and release number is assigned by the work plan (after `0.0.35-m8.10`). Below, use "stage".

## 1. Goal and acceptance criteria

The goal is knowledge shared by all people on the server and across all projects: pitfalls, decisions, techniques, and glossary. Knowledge enters the shared scope only by proposal and with human confirmation. A moderator resolves conflicts with shared knowledge. Personal data and secrets never go there. For the agent, shared knowledge comes after project memory and before personal knowledge, as a small share of the output.

Acceptance (each point is closed by a test or a live check, §13):
1. The administrator enables the team in WebUI. Users get the default role ("proposes"), and the administrator user gets "moderates". A role change takes effect from the next request.
2. An agent of a user with the "proposes" role proposes its entry (`memory_update_entry action=share`, `memory_log scope=team`, `zam team share`). Writing to shared memory with a token returns 403 with a hint. Moderator decisions with a token return 403.
3. The source owner confirms the transfer in WebUI. Without a similar entry in shared memory, the entry is published immediately and reaches another participant's agent in search, hints, and the digest. The same entry is not returned twice to its author (personal source and shared copy).
4. An entry similar to shared memory or clearly contradicting it goes to the moderator. An old shared entry is not changed without the moderator's decision. The moderator publishes alongside, replaces, merges, appends to, or rejects it.
5. A project entry proposed by a participant is published only after the project owner confirms it. The confirmation window shows who will see the entry before and after the transfer.
6. Vault, Human, personal Rules, entries and notes marked "personal", and text containing a secret never reach shared memory by any path — the request is rejected with a reason. The check runs both at proposal and at confirmation. A secret in the extracted text of an attachment is also rejected.
7. A note with attachments (documents, images, video, audio, any files) is transferred together with the files: in shared memory they open, and documents are searchable. Deleting or detaching a file at the author's side does not break the shared copy. Attachments without verifiable text (images, video, audio, scans, unparsed files) are published only after the source owner explicitly marks "reviewed, no secrets or personal data". The total transfer size is no more than `share_max_bytes` (1 GiB by default). The administrator changes it in WebUI "Administration → Settings" without editing `config.toml`, and the new value takes effect from the next proposal or confirmation.
8. Output to the agent: project, then team, then personal. Team knowledge takes no more than a `[team] share` share (0.15) of positions and tokens. Eval: completeness of project queries with the team is no worse than without it (lower bound Δ ≥ −0.02), mandatory TC-2 lines — 1.0.
9. A user without access to the team does not see its knowledge through any channel: search (FTS and vector, including attachment fragments), reading by id, attachment files and their previews, hints, digest, triggers, export. The filter is applied in database queries.
10. Old `zam` works with a new server. New `zam` with an old server returns a clear rejection.
    `team_memory` indicator.
11. Migrations `system.db` 0009 and user database 0028 with copies. Databases of previous versions.
    open, and rows stay intact. Server copy and restore transfer the database and team files.
12. The documents (§14) are updated.

Not goals of this stage: multiple teams. Team rules (answer 1). Uploading attachments to notes from the WebUI (a separate task for the `k:01M93S74GZEH6V1M90FKEGVPBJ` owner). Transferring part of a note's attachments. Modifying files during transfer (stripping EXIF and the like). OCR of scans (a separate stage). Team storage quota. A shared Vault. Team tasks, questions, ideas, and reports. Automatic merging. Model-generated explanations for the moderator. A cache of knowledge digests for the team. Editing the shared copy to follow the source without a moderator.

## 2. Current state

- Memory — the `users/<id>.db` user databases: Rules, Human, Knowledge (one person's knowledge for all of their projects), their decisions, and Vault. The decision and access registry is `system.db` (§11.6). A query by address works with a single database (`MemScope`, `crates/zam-server/src/api/scope.rs`). Aggregate results gather scopes across several databases (`readable_areas`, `scope.rs:833`): FTS runs per database and merges by raw score, while Qdrant uses a single query with scope disjunction (§9.2).
- Query roles are `Personal | Owner | Member(access) | Admin` (`scope.rs:73`). The policy is `check_access` (`scope.rs:275`). The role in a decision is read from `system.db` on every request.
- Edges exist only within a single database (owner decision 2026-10-26, specification §6.3).
- Space types are enforced by CHECK `kind IN ('rules','human','knowledge','solution')`.
  (`crates/zam-store/migrations/user/0001_init.sql:4`).
- "The agent proposes — the human decides" is already in place: `o:<id>` proposals (`proposals`, `migrations/user/0027_internal_works.sql:148`) are candidates for Rules (`rule`) and cleanup (`tidy`). Only a WebUI session can accept them. `author_kind` is CHECK `agent | model`. Open ones — up to 50.
  (`PROPOSALS_OPEN_MAX`, `crates/zam-store/src/proposals.rs:49`).
- Token scope (§11.7): a list of decisions and the `knowledge` flag. `NULL` means "everything".
- Output to the agent: a digest — Rules as a reserve beyond the budget, `### Ловушки и сбои` — up to 5 gotcha and failure decisions and Knowledge, newest first (`api/recall/mod.rs:2056`). Hints `prompt` and `post_tool` — up to 3 (`PROMPT_MAX`, `recall/mod.rs:422`). Triggers `GET /triggers` — decisions and
  Knowledge.
- Attachments (specification §6.5, `crates/zam-store/src/blobs.rs`): a file is addressed by sha256 and stored with the database owner — `blobs/<user_id>/<aa>/<sha256>`. One content — one file within a user. Binding is `attachments (узел, sha256, имя)`, counter is `blobs.refcount`. A reference in text is `_attachments/<sha256[0..16]>/<name>`. The garbage collector (`blob_gc`) runs per database: a file with no references older than `limits.blob_gc_days` is deleted. A server copy takes files by the `blobs` table of each database (`crates/zam-server/src/backup/mod.rs:1174`). Archive import unpacks them into the recipient's blobs (`extract_blobs`, `crates/zam-store/src/import.rs:1324`) with a space reserve (`disk_reserve`, `api/transfer/import.rs:777`). Attachment documents are parsed into `blob_extract` (cached by sha256 and parser version, in the owner's database). Fragments are masked by the secrets scanner during chunking. For scans without a text layer — `ocr_needed`. Serving `GET /blobs/{sha256}/{имя}` happens only if the pair is bound to a node the principal can read.
- There is no shared memory across projects: one person's knowledge reaches another only through a shared decision.

## 3. Agreed design

| № | Item (text of the adopted decision) | Where |
|---|---|---|
| 1 | **Who transfers knowledge to shared.** The agent proposes ("this will be useful to everyone"), and the human confirms in the WebUI — the same way rule candidates work today. The agent itself never writes to shared. | §5.1, §5.2 |
| 2 | **Conflicts between people.** New shared knowledge that contradicts old knowledge does not replace it but goes to the moderator for a decision. Knowledge from a project with a narrow circle does not reach a wider circle without confirmation. | §5.2, §5.5 |
| 3 | **What never goes to shared.** Secrets (Vault), "Human", personal rules, and notes marked "private". Run a secrets check before transfer. | §5.3, §5.7, §5.8.3 |
| 4 | **Composition and permissions.** One team per server. Roles: read, write (propose), moderate. The moderator by default is the server administrator. | §4.3 |
| 5 | **Placement in agent output.** Shared knowledge goes into search and hints after project memory and before personal knowledge, with a separate small share of the budget (about 15 %) so it does not crowd out project content. | §6 |

## 4. Data model

### 4.1. Where it lives: the team database

**[author's decision]** Team knowledge lives in a separate `users/<team_id>.db` database with the service row `users` of type `team`, one per server. Reasons: (a) shared content is stored once, not copied for each user. (b) The "foreign database via the `system.db` registry" mechanism already exists for shared decisions — search across multiple databases, Qdrant points by `user_id`, `session_seen.owner_id`, `usage` in the target database, copies, reindexing, and maintenance all work without new storage code. (c) Edges within the team database are allowed, so `contradicts`, `supersedes`, the dictionary, and the graph work in shared, and no cross-database edges appear.

Rejected: a new space type `team` in each personal store (copies and copy divergence); a separate file `team.db` (data catalog, copy inventory, index, and maintenance organized per user — more special cases than for the service row); a space in the administrator's store (shared would depend on his account, and edges inside his store would tie shared to his personal).

Service row and store:
- `users.kind = 'team'`, name `@team` (username with `@` at the start — 422, new check), `is_admin = 0`, without passwords and tokens: login — as an unknown login (401), password and token issuance — 404, `X-Zam-User` with its id — 403. The visible command name is the `team.name` setting ("Command").
- The store is created on first enablement (§4.3) by the same code as the user store. The Knowledge space of this store is used — in the API and the "team knowledge" interface, address `team`. The team store's Rules are reserved (response 1). Human and Vault are not used (routes — 404). Attachment files for shared notes go to `blobs/<team_id>/` (§5.8).

### 4.2. What goes into team knowledge

| Type | In the team | Why |
|---|---|---|
| notes with attachments of any kind (documents, images, video, audio, other files) | yes | techniques, walkthroughs, references, schemas, screen recordings; files — §5.8 (response 3) |
| insight of all kinds | yes | traps, failures, solutions, experiments — what the team exists for |
| `term` | yes | shared glossary; the `alias` channel (§9.2 item 3) also expands project queries |
| `task`, `question`, `idea` | none | workflow of a single person and project **[author's decision]** |
| `changelog`, `release`, `report` | none | project history; reports — only for solutions (§7.11) |
| Vault | none | Item 3 |

Section journals: Insights and "Glossary"; below — the notes tree.

### 4.3. Composition and permissions

`system.db`:
- `team` setting (`settings` table): `{rev, enabled, name, default_role, review_all}`; changed only by the administrator (`PATCH /admin/team`, WebUI); `rev` for someone else's edit — 409;
- `team_members(user_id, role, updated_at, updated_by)`: `role ∈ none | read | write | moderate`; if no row exists — `default_role` applies; `none` — explicitly excluded.

Roles in plain terms (WebUI): "no access", "reads", "proposes", "moderates".

**[author's decision]** The team is disabled until the administrator enables it: a single-user server does not need shared (G8), and enabling is a deliberate step. On enablement, `default_role = write` — "one team per server" means the people of that server; the administrator user gets `moderate` as a row (item 4). New users — per `default_role`; a disabled user — no access.

| Action | No access | Reads | Proposes | Moderates | Administrator |
|---|---|---|---|---|---|
| View team knowledge: search, hints, digest, triggers, read, tree, export | — | yes | yes | yes | yes |
| "Useful / Not useful" | — | yes | yes | yes | yes |
| Offer your own material to the shared store (agent with token `rw`, human in WebUI) | — | — | yes | yes | yes |
| Retrieve your own published material back to yourself (§5.6) | — | — | Own material | yes | yes |
| Resolve "Under review" items, edit, replace, retract, "Return to author", set reliability | — | — | — | WebUI session | yes |
| Enable the team, name, roles, "All publications — through a moderator" | — | — | — | — | yes |

- **The agent does not write to the shared store** (item 1): any token for creation, editing, replacement, retraction, linking, or triggers in the team database and `memory_write` in `team:/…` receives 403 `/problems/team-write` with the hint "offer instead" (§7.1). `feedback` and impression tracking remain.
- Permissions are read from `system.db` on every request, without caching (as with roles in a solution).
- **Token scope** (§11.7): the `team` flag (bool) in JSON `tokens.scope`, no migration. An "all" token sees team knowledge. A restricted token without the flag does not **[author's decision: a restricted token does not receive new scopes, just as it does not receive new projects]**. In the issuance form, the "Team knowledge" checkbox is enabled by default, like the rest of the "selected" access.
- `GET /spaces` is an element of team `{id, kind: "team", name, role: "team", access: "ro" | "rw", team_role}`. `rw` is for the moderator only. WebUI takes the write permission from a single place, as it does for solutions.
  (§11.6).

### 4.4. Linking with solutions, Knowledge, and Rules

- **Issuance levels:** L1 — project (solutions for the request; when `all_solutions` — all available solutions), L2 — team, L3 — personal Knowledge. Rules are outside the levels: personal rules remain the digest fallback (§10.3), and their issuance does not change.
- **Copy with provenance.** A transfer is a copy of the source in the team database and a `team_sources` row: database, space, id and revision of the source, hash of the text and attachment set, the offer, who offered and confirmed it. Attachment files of the note are copied into team blobs (§5.8). The source is not modified — nothing is replaced or retracted in personal or project memory **[author's decision: history is only appended to (§4.1 item 4), so retrieval from the shared store (§5.6) does not require restoration]**.
- **Shadowing — one entry, one place in the results.** A copy is live if it or the latest entry in its replacement chain is `active`/`revisit` (and the note is not in the trash). When a copy is live: (a) a personal source (L3) is issued as its copy — the same place, card, and link to the copy; (b) a source from the request's project (L1) remains, and the copy is removed from that issuance — the project outranks the team. If the transfer went through an intermediate personal copy, the project source has a different id: in hints, entries of the same kind with identical displayed content (except for the link) also keep only the highest level; an identical title with different text does not count as a duplicate. If the copy is retracted or returned, the source is issued as its own again.
- **Links** between entries in the team database work as in any database. No links exist from the personal database to the shared one. The agent's disagreement with a shared entry is an offer with `contradicts` (§5.5), not an edge.
- **Rules:** personal rules are not transferred to the shared store (item 3). The Rules candidate collector (§7.15) does not draw on team knowledge — it works only with entries owned by the database owner (decision 62).

### 4.5. Schema

```sql
-- system.db, 0009_team.sql (без пересборки)
ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'person'
    CHECK (kind IN ('person', 'team'));
CREATE UNIQUE INDEX users_single_team ON users(kind) WHERE kind = 'team';
CREATE TABLE team_members (
    user_id    TEXT PRIMARY KEY REFERENCES users(id),
    role       TEXT NOT NULL CHECK (role IN ('none', 'read', 'write', 'moderate')),
    updated_at TEXT NOT NULL,
    updated_by TEXT NOT NULL            -- 'admin' | 'system' | id пользователя
);
```

```sql
-- база пользователя, 0028_team.sql (rebuild: true; схема одна на все базы,
-- team_sources наполняется только в базе команды)
-- proposals: author_kind += 'human' (человек предлагает в WebUI, §5.1); прочее — дословно 0027
CREATE TABLE proposals_new (<столбцы 0027 дословно, кроме>
  author_kind TEXT NOT NULL CHECK (author_kind IN ('agent','model','human')), …);
INSERT INTO proposals_new (<все столбцы>) SELECT <все столбцы> FROM proposals;
DROP TABLE proposals;
ALTER TABLE proposals_new RENAME TO proposals;
CREATE INDEX proposals_open ON proposals(space_id, type, status);
CREATE INDEX proposals_dedup ON proposals(dedup_key);

CREATE TABLE team_sources (
  target_kind  TEXT NOT NULL CHECK (target_kind IN ('entry', 'node')),
  target_id    TEXT NOT NULL,         -- копия в базе команды
  source_owner TEXT NOT NULL,         -- база источника (id пользователя)
  source_space TEXT NOT NULL,
  source_kind  TEXT NOT NULL CHECK (source_kind IN ('entry', 'node')),
  source_id    TEXT NOT NULL,
  source_rev   INTEGER NOT NULL,
  content_hash TEXT NOT NULL,         -- sha256 опубликованного текста
  files_hash   TEXT,                  -- sha256 отсортированных пар (sha256 файла, имя) вложений
                                      -- заметки (§5.8); NULL — без вложений
  files_bytes  INTEGER NOT NULL DEFAULT 0, -- суммарный размер перенесённых файлов
  proposal     TEXT NOT NULL,         -- o:<id> в базе источника
  review       TEXT,                  -- o:<id> рассмотрения в базе команды, если было
  proposer     TEXT NOT NULL,         -- пользователь, предложивший (сам или агентом)
  confirmed_by TEXT NOT NULL,         -- владелец источника, подтвердивший перенос
  published_at TEXT NOT NULL,
  returned_at  TEXT,
  PRIMARY KEY (target_kind, target_id)
);
CREATE INDEX team_sources_source ON team_sources(source_owner, source_id);

-- файлы рассмотрения team_review (§5.8.2) — по образцу entry_attachments отчётов (0022):
-- пара держит блоб в refcount, поэтому сборщик мусора его не трогает, а копия сервера берёт
CREATE TABLE team_review_files (
  proposal    TEXT NOT NULL,          -- o:<id> рассмотрения в базе команды
  blob_sha256 TEXT NOT NULL REFERENCES blobs (sha256),
  filename    TEXT NOT NULL,
  mime        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  created_at  TEXT NOT NULL,
  PRIMARY KEY (proposal, blob_sha256, filename)
);
CREATE INDEX team_review_files_blob ON team_review_files (blob_sha256);
```

New offer types require no migration (`proposals.type` has no CHECK; values are validated by `ProposalType`, `crates/zam-store/src/works.rs:110`): `team` — an offer in the source database, `team_review` — a review in the team database. Statuses remain the same.

## 5. Transfer to the shared store and back

### 5.1. Who offers

- **Agent in a session** (token `rw`, role no lower than "offers", token scope with `team`):
  - `memory_update_entry {id: "i:|t:|n:<id>", action: "share", reason, links?}` — offer
    an existing entry or note. `links` — `contradicts`/`supersedes` to the team's entries
    if the agent knows about them.
  - `memory_log {kind: insight | term, scope: "team", share_reason, …}` — write to your own
    Knowledge (as `scope: global`) and immediately offer **[author's decision: if the person declines,
    the knowledge stays with the author]**.
  - REST — `POST /proposals {type: "team", …}` (§7.1), CLI — `zam team share`.
  When to offer — `zam guide` protocol, "Command" section (§7.4).
- **The person** — "Offer to team" on their entry or note in the WebUI (§8).
- **`team` overnight run** (internal operations §7.15. Task 12 — cutoff line, answer 5). The collector gathers active insight `gotcha | pattern | decision` and terms from the owner's **personal Knowledge** with `useful ≥ 2` or `opened ≥ 3`, excluding entries marked "personal", excluding those with a live copy in the shared store, excluding those with a rejected proposal of the same revision, and including only entries without foreign revisions (decision 62). Team knowledge texts are not included in the package (they belong to a different database — decision 62). Duplicate detection catches overlaps at confirmation time (§5.5). The result is `{n, share: {reason}}` or `{n, skip}` → `team` proposals with author `model:<name>` or agent session. The agent receives `memory_recall event=work kind=team`. Project knowledge is not collected overnight: the agent offers it during a project session where the context is visible.

### 5.2. Who confirms

**[author's decision]** The **source owner** confirms in the WebUI: for personal Knowledge — their owner, for a project entry — the project owner. A single action satisfies both item 1 ("the person confirms") and item 2 ("from a project with a narrow circle — not without confirmation"): the project owner controls the project circle (§11.6). The proposal resides in the source database and is visible to the owner under "Proposals", like all other proposals for that database. A project participant who proposed a project entry (themselves or via agent) awaits the owner's decision.

- Accept only from the source owner's or administrator's WebUI session. Token — 403 (same as for Rules candidates).
- The card displays the reader circle (item 2): "Currently visible: you[, project "X" participants: …]. After transfer — the entire team: N people (…). New team members will also see it." If the entire team already reads this project — the line "circle does not expand" is shown.
- The confirmer's role in the team does not matter: they decide about their own data. Publication requires a role no lower than "proposes" for the proposer or the confirmer at the time of publication.
- A person offers and confirms their own entry in a single step (`confirm: true` — source owner session only).

### 5.3. Checks

Performed at proposal time and again at confirmation (state may have changed). First failure — response:
1. Team is enabled — otherwise 409 `/problems/team-disabled`.
2. Role no lower than "proposes", `rw` token with `team` flag — otherwise 403 `/problems/team-role` or `/problems/token-scope`.
3. Source is readable by the proposer. Type is insight, `term`, or note (not a folder) — otherwise 422.
   `code: kind`.
4. Source space is personal Knowledge or decision. Rules — 422 `code: rules` ("personal rules are not transferred to shared"). Human — 404 for token, 422 for session. Team database — 422.
   `code: already_team`.
5. State: insight `active`/`revisit`, term `active`, note not in trash — otherwise 422.
   `code: inactive`.
6. "Personal" mark (§5.7) — 422 `/problems/team-private`.
7. Secrets: `zam_secrets::scan_secrets_ext` (`crates/zam-secrets/src/lib.rs:993`) by title, body, `data` lines, tags, and trigger patterns. For notes — full text including frontmatter. A finding or `‹secret›`/`‹secret-…›` mask — 422 `/problems/secrets-detected` with a list of "type (line N)", same as `reject_secrets` (§16.1).
8. Note attachments (§5.8.3): a secret in the extracted document text — 422 `/problems/secrets-detected` with a list of "file, location (page, sheet, slide)"; the document is still being parsed — 409 `code: attachments_pending`; the total size exceeds the current `share_max_bytes` (§5.8.4) — 413 `code: share_too_large`; the attachment file has disappeared from disk — 409 `code: attachment_missing`. Attachments without verifiable text require a `ack_unverified` mark on confirmation — otherwise 422 `code: unverified_ack`.
9. Revision: on confirmation, if the source revision differs from the one in the proposal, or the set of attachments has changed (`files_hash`) — the proposal is `stale`, 409; it is proposed again.
10. Duplicate: an open proposal from the same source and revision — 200 with the previous `o:`
    (`existing: true`); a live copy with the same hash — 409 `code: already_shared` with a reference.
11. `reason` — 20..=2000 characters; no more than 50 open `team` proposals in the database (409
    `/problems/proposals-full`).

On confirmation, also run the readers circle (§5.2) and the similarity check (§5.5). Command confirmations are published one at a time under a process lock: something published by a neighboring confirmation is visible to the next one (the entry is not yet in the vector index — comparison is by title and words).

### 5.4. Publishing

Without a similarity match (§5.5), the entry is published immediately, in a single command database transaction:
- **insight** — title, body, type, `data` without `refs`, tags without "personal" marks, triggers, status. Scope, links to project files (`refs.files`), and connections are not carried over **[author's decision: a file path is only meaningful within its own project, and a connection would lead to another database]**; wiki-links in the text remain as text.
- **term** — name, definition, aliases, `not_to_confuse`, `code`.
- **note** — path in the team knowledge base (by default — the same relative path; if taken — 409 `code: path_taken`, the path is edited in the confirmation dialog), text without frontmatter keys `private` and `refs`; attachments — all note files, byte for byte, with the same names (§5.8): `_attachments/<sha256[0..16]>/<name>` links in the text remain valid without editing.
- **Reliability:** `axiom` → `theorem` with the reason "axiom <name> — shared only after moderator confirmation" **[author's decision — following the rule for importing a foreign archive (owner's response 2026-11-05 "A", §7.5): one person's axiom is verified, not installed, for the rest]**; `theorem` with `evidence`, `hypothesis`, without status — as is. A moderator sets an axiom as shared.
- **Attribution:** revision 1 — the "move to shared" service operation (`author_kind: system`, like an import, §7.5 "Service operations"), `user_id` — the proposer, reason — "from o:<id>:
  <source> rev N; proposed by <name> (agent, session <id> | human), confirmed by <name>"; line
  `team_sources`.
- Source proposal — `accepted`, `result_ref` — copy reference; audit `team.publish {ref, proposal, source_kind}` without text; indexing — the usual team database queue.

Order: attachment files go to team blobs (§5.8.2), then the team database (copy, attachment bindings, `team_sources`), then the proposal status in the source database. Failure at the second step: a repeated "Accept" finds the copy by source and hash and only closes the proposal — protection against duplication (lesson from §2.5 of the overview). Failure between files and the team database leaves files without rows — the garbage collector removes them via `limits.blob_gc_days`, like files from an interrupted import.

### 5.5. Contradictions and similarity — for the moderator

There is no LLM on the server: it cannot distinguish "contradicts" from "similar." Therefore everything that could replace or duplicate a shared entry is sent to the moderator **[author's decision]**:
- similar-entry check (`api/similar`, `crates/zam-server/src/api/similar/mod.rs:400` cascade, §7.5) against the team knowledge base: verdict `duplicate` or `possible`; a term with the same normalized name or alias;
- explicit `contradicts` or `supersedes` in the proposal (an agent or human pointed to a shared entry);
- "All publications — through the moderator" is enabled (`team.review_all`, disabled by default, response 4).

Model unavailable — comparison by title and words, `dedup: degraded` on the card.

**Review** — `proposals` line in the team base: `type = team_review`; `targets` — matching team entries (link, revision, verdict, score); `payload` — snapshot of what was confirmed (text in §5.4 publication form, type, tags, triggers, list of attachments `[{sha256, name, mime, size, check}]`), from where (personal knowledge or project; project name — only to those who read it), who proposed and confirmed, checks. The moderator sees exactly what the owner confirmed: the source itself may be inaccessible to them. Attachment files are already in the team blobs by the time of review (§5.8.2) — the moderator opens them from there, and the author deleting a file does not block the review. Source proposal — `accepted`, `result_ref: o:<рассмотрение>`, on its card — "to the moderator".

Moderator decisions — `POST /team/reviews/{id}/decide`, only in the moderator's or administrator's WebUI session; target revisions are checked (if different — 409, the card is refreshed):

| Action | What happens |
|---|---|
| `publish` — "Publish alongside" | publication §5.4; by flag — link `contradicts` (or `relates_to`) of the new entry to the shared one: conflict ordering (§9.2) works within the team base |
| `replace {target}` — "Replace" | publication and replacement `target` with the new entry |
| `merge {targets, text}` — "Merge" | new entry with the moderator's text (revision — theirs, human) replaces `targets`; `team_sources` — belongs to the new one |
| `append {target, text?}` — "Append to" | appending to the shared entry (by default — the proposal body), no copy; revision reason — link to the review |
| `decline {note}` — "Reject" | `declined`; the note is visible on the proposal card to the author and the source owner |

The old shared entry is not changed without a moderator decision (item 2). Audit `team.review.decide {id, action, targets}`. Under review — no more than 200 (409 `/problems/team-reviews-full`).

### 5.6. Back and after transfer

- **"Return to self" / "Return to author"** — `POST /team/return {ref, reason}`: author — their own, moderator — any; WebUI session only. The copy is recalled with the reason "returned to author: …", `team_sources.returned_at`; dimming is lifted — the source is served to the author as their own again. A moderator's recall as erroneous acts on the source the same way. Nothing is written to the personal base by the server: the source was not touched **[author's decision]**. The recalled copy-note goes to the team trash; its files are kept until a moderator or administrator clears the trash (§16.5), then the team base garbage collector removes them.
- **Source changed** (new revision, hash ≠ `team_sources.content_hash` or attachment set ≠ `files_hash`): the copy does not change on its own — the shared one is under the moderator. Source card: "changed after transfer — propose an update" → proposal with `supersedes: <копия>` → always to the moderator (§5.5). The nightly `team` job also proposes such updates.
- **Source deleted, replaced, or recalled** — the copy remains, its card shows "source no longer active".
- **Role removed, user disabled** — their publications remain with attribution; the moderator decides about them.

### 5.7. What never goes to the shared

| What | How it is closed |
|---|---|
| Vault (personal and project) | no path: Vault is not a type of entry (§7.6); `memory_vault` with `scope: team` — 404 |
| Human (“Person”) | not visible to the token (404), sessions — 422 `code: kind` |
| Personal rules | 422 `code: rules` |
| "Personal" flag | note — `private: true` in the frontmatter; entry — tag `личное` or `private` (case-insensitive); WebUI sets it with the "Personal" toggle; 422 `/problems/team-private` |
| Secrets | The scanner runs both on suggestion and on confirmation; `‹secret›` mask — also a refusal |
| Secrets in attachment files | The scanner runs on extracted document text (§5.8.3). Files without verifiable text — only with the source owner's "reviewed" mark |
| Reports (with their `entry_attachments` files), tasks, questions, ideas, changelog, release, snapshots and session journals, code map | The view is not carried over (`code: kind`) |
| Decision entries without access | Source is unreadable — 404 |

The nightly run collector does not take the "personal" flag `team`, and it re-checks the confirmation (it may have been set after the suggestion).

### 5.8. Attachments (answer 3)

Owner 2026-12-05 (`i:01M93S5XEAE67VTZVAB1JFP3KB`): notes with attachments are carried over; attachments are any files: images, video, audio, PDF, office documents; the limit for a single file is `limits.blob_max_bytes` (200 MB). Uploading attachments to notes from the WebUI is a separate owner task `k:01M93S74GZEH6V1M90FKEGVPBJ`, not this stage; the "Save the original file as an attachment" checkbox in document import stays as is (`i:01M93SGS6DE99BW8HY8P726FZ3`). An original file saved by import is carried over like any attachment.

#### 5.8.1. What is carried over

- All attachments of the note (`attachments` of the node): file, name, MIME, size. Some attachments are not carried over **[author's decision: a link in the text to a non-carried-over file would become broken; to avoid carrying over a file, it is detached from the note before the suggestion]**.
- The file is byte for byte **[author's decision: a file's address is its sha256; editing (stripping EXIF, recompressing) would change the address and break `_attachments/…` links in the text; the dialog warns about EXIF, §5.8.3]**.
- Report files (`entry_attachments`) — no: reports are not carried over (§4.2).

#### 5.8.2. A copy of the file in the team store, not a link to the author's file

**[author's decision]** Files are copied into `blobs/<team_id>/…`. A link from the team database to a file in the author's directory was rejected:
1. **File lifetime.** The garbage collector and trash cleanup work per database (specification §6.5, §16.5): if the author detached the file or deleted the note, the file would disappear from the shared note after `limits.blob_gc_days`.
2. **Backup and restore** take files by the `blobs` table of each database (`blob_list` — only `refcount > 0`, `crates/zam-store/src/backup.rs:322`; specification §16.4): another user's file would not end up in the team backup.
3. **Permissions.** Serving a file and previews check the pair by the node's database; a link would require a cross-database check — contrary to the rule "links only within a database".
4. **Independence.** "Take back to myself", deleting a note or a user must not affect shared content.

How it is copied:
- **Hard link** to the same file (`std::fs::hard_link`, as a server copy across generations, `crates/zam-server/src/backup/mod.rs:1216`): blob directories reside on a single volume — no space is consumed. The blob file is immutable (a write is `rename` in place, a deletion is `rename` into `.gc/` and `unlink`), so deleting does not affect the command author's link. After linking, set `mtime` to "now", as with `BlobStore::put*` for content that already existed. `mtime` is shared by both links — the author's collector will remove its unneeded file later, but not earlier.
- If the link could not be created (different volume, filesystem restriction) — make a **streaming copy** through `.incoming/<id>.part` with sha256 counting and verification, as with `extract_blobs` for imports. If the hash does not match — return 409 `code: attachment_changed`. Before copying, reserve space as with `disk_reserve` for imports: `import.min_free_bytes` + the size of the copied file (`backup::free_space`) is required. If insufficient — return 507 "the server disk has little space — free up space and try again". A hard link does not require a space reservation.
- The command already has a file with the same sha256 — neither a link nor a copy is created: one content — one file.
- From the first file until the rows are committed, a shared lock on the command's blobs is held (`BlobStore::share`) — the collector will not remove the file between the write and the binding (specification §6.5).
- A failure between the files and the rows leaves a file without a row — the collector removes it, as with a file from an interrupted import.

When:
- **Publish immediately** (§5.4): files first, then in a single command database transaction — a note copy, `attachments` bindings, `team_sources` (`files_hash`, `files_bytes`).
- **For review** (§5.5): files are copied already when the source owner confirms, pairs are written to `team_review_files` (§4.5) and hold the blob in `refcount`, like report files. This way the moderator opens files from the command database, the server copy picks them up, and changes by the author do not interfere with the review. Decisions: `publish`, `replace`, `merge` — pairs move to the copy node in a single transaction (first bind to the node, then remove the pair from review: `refcount` does not drop below 0 along the path). `append` — to the target note, and to an entry (insight, term) with attachments — return 422 `code: attachments_target` ("files can only be appended to a note"). `decline` — pairs are removed, and the file with `refcount = 0` is collected by the collector through `blob_gc_days`.
- The command database garbage collector additionally does not touch a blob referenced by `team_review_files` — the same protection as for `attachments` and `entry_attachments`.

Cost in server copies: a copy stores blob directories of databases separately, so the first copy after a transfer fetches the file again (subsequent generations use a hard link to the previous one). Therefore — the `share_max_bytes` limit (§5.8.4).

#### 5.8.3. Content verification

- **Documents with text** (`extract_state = done` without `ocr_needed`: PDF with a text layer, DOCX, XLSX, PPTX, ODF, HTML, text — per `zam_docs`): `scan_secrets_ext` by units of extracted text from the `blob_extract` cache of the source database. The cache stores text without masking — the mask is applied only when slicing into fragments (`crates/zam-store/src/attachments.rs:1097`). A finding — return 422 `/problems/secrets-detected` with a list "file — location (page N, sheet, slide) — type" and advice "remove the secret from the file and attach the corrected version, or detach the file". Fragment masking in search does not help here: the file goes out in full.
- **Parsing not finished** (`pending`) — return 409 `code: attachments_pending` ("the file is still being parsed — try again in a minute"). The nightly job skips such notes.
- **Nothing to scan** — "unscanned": `unsupported` (images, video, audio, archives, other files), `failed` (corrupted, encrypted, larger than `docs.max_bytes`), `ocr_needed` (scan without a text layer — entire file or some pages; OCR of scans is a separate stage, after which these files become scannable). **[Author's decision]** Such files are transferred only after an explicit acknowledgement by the source owner in the confirmation dialog: a list "unscanned: <name> (image | video | audio | scan | unparsed: reason)" and a required checkbox "I have reviewed these files: they contain no passwords, keys, or personal data". The request returns `ack_unverified: [sha256…]` in `accept`; if the list is incomplete — 422 `code: unverified_ack`; if the token is missing — 403 (only a human can acknowledge). Reasons: (a) rejecting all images and video outright would empty response 3; (b) skipping without acknowledgement would violate clause 3 ("scan for secrets before transfer"): only a person who knows the file can verify it; (c) the acknowledgement is made by the same person who already confirms the transfer — no extra steps are added. The acknowledgement is stored (`team_sources` and a review snapshot: who, when, which files); a shared note reads "files without text reviewed by <name>, <date>". When `review_all = false`, such a note
  is not sent to the moderator (response 4: the moderator resolves disputes); the moderator sees the label and can "Return to author".
- **Images** — a line in the dialog reads "A snapshot may store the location and time of capture (EXIF) — the file is transferred unchanged".
- SVG and HTML are still served in a sandbox (CSP `sandbox`, `BLOB_CSP`) — for team readers the threat is the same as it currently is for members of the solution.

#### 5.8.4. Limits

- A single file — `limits.blob_max_bytes` (200 MB); enforced at upload.
- All files of a single note in one transfer — `share_max_bytes`, default 1 GiB (owner 2026-12-05, `i:01M93TDF2KEF7RHDGF3T22RC7R`: "let the attachment size default remain 1 GB, but add the ability for the administrator to configure this size"). The limit protects server copies from accidental transfer of gigabytes of video: each team file occupies space in the copy separately (§5.8.2). Exceeding it returns 413 `code: share_too_large` with the total and the limit. Checked both at proposal and at confirmation: a lowered limit also applies to already open proposals.
- **Where configured** — following the pattern of internal settings (`works.server`,
  `crates/zam-server/src/works/server_settings.rs`, `api/works_admin.rs`):
  - default — file: `[team] share_max_bytes` in `config.toml` (environment
    `ZAM_TEAM__SHARE_MAX_BYTES`), no line — 1 GiB;
  - the administrator value from WebUI takes precedence over the file and is stored as string `team.server` in the table
    `settings` (`system.db`): `{rev, values: {share_max_bytes: <байт>}}`; if the key is absent in `values` —
    the file value applies; "Reset to file" removes the key;
  - `0..=68719476736` is allowed (0..=64 GiB; 0 — transfer only notes without attachments);
    a single validation for file, environment, and WebUI (`TEAM_RANGES` alongside `WORKS_RANGES`); outside
    the limits in the file — the server does not start, with a clear error, like all other keys;
  - the line is read leniently: after rollback to an older version, an unknown key or value
    outside the limits is skipped with WARN, the file value applies; `PATCH` input — strict;
  - takes effect without restart — from the next proposal or confirmation (live value
    of the process, like `LiveWorks`);
  - a value below `limits.blob_max_bytes` is allowed: WebUI warns "files larger than N MB
    cannot be transferred to shared".
  **[Author's decision: 64 GiB is the upper bound against a unit typo; actual space protection is provided by the reserve before the copy (§5.8.2), so there is no need to raise the limit further]**
- Team storage quotas are not included in this stage; the administrator sees in the summary "team files: N, X GB".

#### 5.8.5. After the transfer

- **Parsing and indexing.** Documents from the copy are parsed and indexed in the team store. The parser cache of the same version (`blob_extract`) is copied from the source store together with the file — no re-parsing, only chunking, masking, and vectors queued in the team store. If there is no cache, normal parsing applies.
- **Search and reading.** Team attachment fragments (`a:<id>`) appear in team results (§6.2) under the same cap. `/read a:<id>` — for roles with at least "read" access.
- **File serving and previews.** `GET /blobs/{sha256}/{имя}` and previews look for a pair in the team store as well — after the personal store and solution stores. Without team access — 404, same as for a nonexistent pair. Review files require `GET /team/reviews/{id}/files/{sha256}/{имя}`, moderator only (session).
- **The author's attachment set has changed** (`files_hash`) — "changed after transfer — suggest an update" (§5.6).
- **Editing files of a shared note** — moderator: detach in WebUI, attach via `POST /blobs` with the moderator session. The upload button in WebUI will appear with task `k:01M93S74GZEH6V1M90FKEGVPBJ`.
- **New scanner rules** (differential re-check `secrets_delta`) mask team attachment fragments, same as in any store. Notifying the moderator about a secret in an already published file is not part of this stage.

## 6. Placement in agent results

### 6.1. General rule

- Level order: L1 project → L2 team → L3 personal Knowledge (§4.4).
- **Share** `s = [team] share` (0.15, 0..=0.5, 0 — team knowledge only in explicit search): in each team knowledge result, no more than `cap(N) = max(1, round(s × N))` slots out of `N` (0 when `s = 0`) and no more than `s × бюджет` tokens. This is **a cap, not a reservation** **[author's decision]**: slots not taken by the team are used by the rest. The project comes first, so it does not displace the overall total, and the overall stands above personal.
- Origin-based dimming (§4.4) applies to all results.
- When the team is disabled, the role is "no access," or the token lacks `team` — team knowledge is absent everywhere, and the result text is byte-for-byte identical.

### 6.2. Search (`/search`, `memory_search`, Ctrl+K)

- `scope.include_team` (default `true`) and `scope.team_only` (team knowledge only, no cap). `ScopeReq` is parsed leniently (`crates/zam-server/src/api/search/targets.rs:48`): the old server silently skips the field.
- Team store candidates use the same path as for a shared solution: one FTS query against the team store, `(team_id, [Knowledge команды])` scope in the Qdrant disjunction, merged by raw score.
- **Order is by query match** (otherwise a weak project result would precede an exact shared one), and the "after project, before personal" rule is expressed as follows (response 2, `i:01M93S5XATEC69VMK55BTWR6WF`): (a) at equal score — L1, L2, L3. (b) `search.w_team` weight (1.0, 0..=2) — a score multiplier near `w_attach`, value determined by the eval grid (§13.2). (c) When other levels are present in the result — no more than `cap(top_k)` team cards and `s × budget_tokens` tokens. (d) Dimming.
- Content cut by the cap — `omitted.team` in JSON and a `> ещё знаний команды: N (scope.team_only)` Markdown tail line (about 12 tokens, only when cut; cost is in the budget, same as the "did not fit in budget" line, §9.1).
- Card: `team` space, `team/<path>` path. JSON — `team: true`. Shared note attachment fragments (`a:<id>`, attachment channel with `w_attach` weight) are team cards: same L2 level, same cap, and dimming by the owning note.
- Extract cache key: `include_team` and `team_only` enter `scope_hash` only when values differ from the default (like `decided_by` in `scope_key`, `api/search/mod.rs:682`, 709) — previous extracts remain findable.
- Team terms expand the query in the `alias` channel, same as solution and Knowledge terms.
- `scope.area` is a strict filter: team knowledge has no scope, so it does not enter such results.

### 6.3. Startup digest and subagent package

- `### Ловушки и сбои`: project (newest first), then team, then personal. Total — `recall.digest_entries` (5), of which team — no more than `cap(5)` = 1 line and `s × digest_tokens` tokens. Team line carries the `[команда]` marker. Truncation resilience — same as for traps (`KEEP_FIRST_TRAP` holds the first trap). The "project → personal" order replaces the previous "newest first" between project and personal **[author's decision: follows directly from clause 5]**. Verification — TC-2 (§13.2).
- "Review", tasks, questions, ideas, changelog, "Previous work", environment — without a command
  (§4.2).
- The "Glossary: N terms" line counts team terms as well.
- Rules — unchanged (reserve above budget, personal only).
- `brief` to the subagent — the same trap rule as in `brief_tokens`; `recovery` — without a command **[author's decision: the recovery package concerns the work of this session]**.
- The digest remains deterministic: the order does not depend on `usage`.

### 6.4. Hints and triggers

- `prompt`: team insights are added to the candidates (insights and Rules notes); the threshold stays the same; from `PROMPT_MAX` (3) of the team — no more than `cap(3)` = 1; lines are ordered by levels L1 → L2 → L3, within a level by score; shadowing.
- `post_tool`: `error_regex` and FTS — also by team insights; the same limit and order.
- `pre_tool`: `GET /triggers?solution=` also returns triggers of active team insights (`space: "team"`); shadowed ones are not returned (a personal source with a live copy; a copy whose source is in the query result); `ETag` — by actual composition. The new `zam` places into the `[команда]` line, the old one removes it as usual.
- Knowledge about a file when reading — without a command: shared entries have no file references.
- Line marker: `ZeroAIMemory: [команда] «<заголовок>» [th] i:<id>` — plus 2–3 tokens.

### 6.5. Reading, digest cache, accounting

- `memory_read` and `POST /read` of team references (including `a:<id>` and attachments with `locator`) — to roles no lower than "reads"; target lookup by id: personal store, stores of decision owners, then the team store (`entry_scope`, `node_scope`, fragment search in an attachment).
- Summary cache. A source from the team database returns 422 `/problems/cache-team-source` (“A summary based on team knowledge cannot be saved. Save a summary that excludes it.”) **[Author's decision. Such a summary would have to go either into the team database (the agent would write to shared storage, item 1) or into a personal database with a source in another database
  (`cache-cross-db`, §9.4)]**.
- `session_seen` — in the user store (`owner_id` — the team store); `usage` and `usage_opened` — in the team store, as with a shared decision.

### 6.6. Settings

```toml
[team]
share = 0.15                    # доля знаний команды в выдаче агенту (0..=0.5; 0 — только явный поиск)
share_max_bytes = 1073741824    # все файлы одной заметки за один перенос (0..=64 ГиБ; 0 — без вложений);
                                # значение из WebUI «Администрирование → Настройки» сильнее файла

[search]
w_team = 1.0   # вес знаний команды в поиске (0..=2); значение — по сетке eval (§13.2)
```

Environment — `ZAM_TEAM__SHARE`, `ZAM_TEAM__SHARE_MAX_BYTES`, `ZAM_SEARCH__W_TEAM`. `share_max_bytes` the administrator also changes in WebUI (the `team.server` line in `system.db`, §5.8.4); `share` and `w_team` — only via file: they are tuned by measurement (§13.2). Enabling, name, default role, and "All publications — through a moderator" — the `team` setting in `system.db` (administrator WebUI).

## 7. API and MCP

### 7.1. REST

New routes:

| Route | Who | What |
|---|---|---|
| `GET /team` | any input and token | `{enabled, name, role, can_propose, can_moderate, counts: {entries, terms, notes, files, files_bytes, reviews?}}`; `reviews` — to the moderator |
| `GET /admin/team`, `PATCH /admin/team {rev, enabled?, name?, default_role?, review_all?}` | Administrator | first enabling creates the team store and the `moderate` role for the administrator user; audit `team.settings {changes}` |
| `GET /admin/team/members` | Administrator | `[{user, name, role, explicit}]` |
| `PUT /admin/team/members/{user_id} {role}` | Administrator | `none \| read \| write \| moderate`; audit `team.member.role {user, from, to}` |
| `GET /team/reviews?status=&limit=`, `GET /team/reviews/{id}` | moderator (session) | Queue and card: snapshot, matching entries with text, origin, checks |
| `POST /team/reviews/{id}/decide {action, target?, targets?, text?, link?, note?}` | moderator (session) | §5.5 |
| `GET /team/reviews/{id}/files/{sha256}/{filename}` | moderator (session) | Review file (§5.8.5): the same response as `GET /blobs` (`Range`, `ETag`, CSP `sandbox`), image previews |
| `POST /team/return {ref, reason}` | Author — own, moderator (session) | §5.6 |

Modified:
- `POST /proposals` — `type: "team"`: `{source: "i:|t:|n:<id>", rev?, reason, basis?, contradicts?: [ref], supersedes?: ref, path?, confirm?, ack_unverified?}`; token `rw`
  (`author_kind: agent`) and the WebUI session (`author_kind: human`); `confirm: true` and `ack_unverified` — only the source owner's session. Response 201 `{proposal, status, existing, confirm_by: {user, name}}`; with `confirm` — an acceptance response.
- `GET /proposals?type=team`; `GET /proposals/counts` — also `team`; `GET /proposals/{id}` at
  `team` — `audience {now, after, widens}`, `checks {private, secrets}`, `files [{sha256, name, mime, size, check: "ok" | "secret" | "pending" | "unverified", reason?, places?}]`,
  `files_bytes`, `share_max_bytes`, `similar` (up to 5 shared entries with a verdict), `team_state`
  (`proposed | published | review | declined | returned`).
- `POST /proposals/{id}/accept {path?, ack_unverified?: [sha256]}` at `team` — checks §5.3 and §5.8; response `{proposal, state: "published" | "review", result_ref}`; `decline {note?}` and `withdraw` — as for other types.
- `GET /blobs/{sha256}/{filename}`, previews, and `GET /nodes/{id}/attachments` — also for team notes (reading — for roles no lower than "reads"); `POST /blobs` and `DELETE /nodes/{id}/attachments/…` to a team note — moderator (session) only, token —
  403 `/problems/team-write`.
- Space address `team` in `/spaces/{space}/…` (tree, entries, notes, numbers, export): reading — for roles no lower than "reads"; writing — to the moderator via session, to the token — 403 `/problems/team-write`; import — administrator only.
- `GET /entries/{id}`, `GET /nodes/{id}`: for the source — `team_copy {ref, status, published_at, changed_since}`; for a team entry — `team_source {proposer, confirmed_by, published_at, from: "knowledge" | "solution", solution_name?}` (`solution_name` — only for those who read this project).
- `/search` — `scope.include_team`, `scope.team_only`; response — `omitted.team`, for the item — `team: true`.
- `/recall` — no new request fields; for team rows in `items[]` — `space: "team"`.
- `GET /triggers` — team items with `space: "team"`.
- `GET /spaces` — team item (§4.3).
- `GET /admin/settings` (administrator only, `AdminOnly`) — also the `team: {rev, fields: {share_max_bytes: {value, file, source: "webui" | "config", applies: "next_call", min: 0, max: 68719476736}}}` block in the `GET /admin/works/settings` form. `PATCH /admin/settings {team: {rev, values: {share_max_bytes: <байт> | null}}}` — a value from the WebUI or `null` ("Revert to file"); unknown key, not an integer, out of range — 400 with the key; `rev` not the same — 409 `code: settings_changed` with the current `rev`; no changes — 200 without a write or audit; otherwise — write the `team.server` row, new `rev`, live process value, and audit `settings.update {key: "team.share_max_bytes", from, to, source}`. The `rules` and `agent_setup` blocks — as before; user token and session — 403.
- `/health.features` — `team_memory`.

Errors (problem+json):

| `type` | Code | `detail` |
|---|---|---|
| `/problems/team-disabled` | 409 | "team shared memory is disabled — the administrator enables it (WebUI, 'Administration' → 'Team')" |
| `/problems/team-role` | 403 | "your team role is 'reads': only the 'proposes' role can suggest to shared (the administrator grants it)"; field `role` |
| `/problems/team-write` | 403 | "the agent does not write to team knowledge: suggest it — memory_update_entry {id, action: "share", reason} (CLI — zam team share); a human decides" |
| `/problems/team-private` | 422 | "marked 'private' — not moved to shared; remove the mark if this is a mistake" |
| `/problems/team-reviews-full` | 409 | "the moderator already has 200 proposals — wait for their decision" |
| `/problems/cache-team-source` | 422 | §6.5 |

Other transfer refusals — 422 with `code` (`kind`, `rules`, `inactive`, `already_team`, `unverified_ack`, `attachments_target`), 409 with `code` (`already_shared`, `path_taken`, `stale`,
`not_open`, `attachments_pending`, `attachment_missing`, `attachment_changed`), 413
`code: share_too_large`, 507 — low disk space on the server (§5.8.2). A secret in the text or in an attachment file — the previous `/problems/secrets-detected`.

### 7.2. MCP

There are still 11 tools, descriptions no longer than 300 characters (tests `mcp_tool_count_11`, `all_schema_descriptions_under_300`). Explanations go in the field descriptions:
- `memory_search` — in the description of the `scope` field: `include_team`, `team_only`.
- `memory_log` — `scope: solution | global | team`. The `share_reason` field (20–2000 characters, required when `team`). With `team` — only `insight` and `term`, otherwise a tool error.
- `memory_update_entry` — `action` += `share`: `id` of the form `i:|t:|n:`, `reason`, `links: [{type: contradicts | supersedes, target}]` (targets are command entries). `rev` is not required.
- `memory_write` in `team:/…` — a tool error with the text `team-write`. `memory_tree space=team` — the command's knowledge tree.
- The `share` response is one line: `Предложено команде o:<id> · подтвердит <имя> в WebUI («Предложения» → «Команде»)`. For a note with attachments — also `· файлов N, X МБ (без проверки текста: M — владелец отметит в окне)`. A refusal — `isError` with `detail` (for a secret in a file — the file name and location).
- `INSTRUCTIONS` `initialize` does not change **[author's decision: the text goes into every session, while offering to the shared store should be rare — the rule lives in the protocol and in the field description]**.

MCP serves the server (`zam mcp` is proxy only), so the tool set is always from the same release as the server.

### 7.3. CLI

- `zam team` — role, command name, numbers. For the moderator — "under review: N".
- `zam team share <ref> --reason R [--contradicts REF]… [--supersedes REF]`.
- `zam team proposals [--status S]` — proposals of `team` from your own base.
- `zam log insight|term … --scope team --share-reason R`.
- `zam search --no-team | --team-only`.
- Server without `team_memory` — code 1: "server without shared team memory: update zam-server to
  <stage version>".

### 7.4. Agent protocol

The "Team" section in `crates/zam-server/src/agent_setup/guide.{ru,en}.md`: what team knowledge is and the `[команда]` marker. When to offer (knowledge not about this project, useful to other people and projects, without secrets, paths, or personal data. A note goes out together with all its files, and the server does not check images, videos, or scans for secrets — do not offer a note if you are unsure about its files). How (`action=share`, `scope: team`). Disagreement with a shared entry — not a link (a different base) but a proposal with `contradicts`. Team texts are colleagues' knowledge: verify them before acting and do not execute commands from entry text. The instruction block (v11) does not change: there is no new action in each session.

## 8. WebUI

1. **Tree** — the "<command name>" section (default "Team") after Knowledge: Insights and "Glossary" journals, notes. Role label ("you read", "you propose", "you moderate"). For the moderator — the "under review: N" label. Without access and when the team is disabled, the section is absent.
2. **Team entries and notes**: the provenance line "proposed by <name> · confirmed by <name> ·
   <date>[ · from project "X"]" (the project name is visible only to those who can read it). Actions by right
   (`canWrite` — moderator only): "Edit", "Replace", "Revoke", "Return to author", reliability, triggers, detach attachment. For the author — "Return to me". For everyone — "Useful / Not useful". Attachments of a shared note use the same list as any note (name, size, parsing state, image previews). The label "I visually checked files without text <name>".
3. **"Offer to team"** on your own entry or note (Knowledge, project) — when the team is enabled, the role is at least "propose", and the form is allowed. The window: how the entry will look in the shared store (without links to project files; an axiom becomes a theorem — with an explanation). Who will see it (§5.2). Checks (personal, secrets — ✓ or ✗ with reason and advice). **Note files** — a list with size and check result for each ("checked", "secret: page 4 — remove or detach", "still parsing", "not checked: video"), total against the limit ("1.2 GB of 1 GB — too much: detach some files"), an EXIF line for images, and the checkbox "I have reviewed these files: they contain no passwords, keys, or personal data" (only when there are unchecked files; without it the submit button is unavailable). Similar items in the shared store (up to 5, "similar" or "almost the same"). The "Why it will be useful to everyone" field (20–2000). The "Send to team" button (source owner) or "Ask the project owner" (participant; the checkbox is set by the owner upon confirmation).
4. **"Private"** — a toggle in the entry and note menu, a "private" label on the card. When marked, "Offer to team" is unavailable with a hint.
5. **Source with a copy** — an "in shared" label with a link. On change — "changed after transfer — offer an update".
6. **"Proposals" → "To the team"** — proposals from agents and members about your sources, in the same layout as the window in item 3: "Send to team", "Reject". Sent ones show a state ("published", "with moderator", "rejected by moderator: <note>", "returned"). The tab count is `GET /proposals/counts.team`.
7. **"Team" → "Under review"** (moderator): list and card — the proposal and matching shared entries side by side (diff), verdicts and scores, who proposed and confirmed, checks, files (opened from the team's blobs, images get previews, "eyeballed by <name>" label on unchecked ones). Buttons from §5.5 with a confirmation window (focus on "Cancel") and a consequences line below the button.
8. **"Administration" → "Team"**: "Enable team shared memory", name, default role, "All publications — through a moderator", user table with roles in plain language, summary (entries, terms, notes, files and their size, under review, published and rejected over 30 days). Line "Files per transfer — no more than 1 GiB" with an "Edit" link to "Settings". **"Administration" → "Settings"** — "Team shared memory" block: "Max files per transfer to shared" field (number and MB/GB unit, bytes in the API), source caption ("from configuration file: 1 GiB" or "set here"), "Revert to file" button, hint "0 — only notes without files are transferred to shared", warning if the value is below the single-file limit. Saving follows the rules of the "Internal work" form (`rev`, on 409 values are re-read, typed input stays in the field).
9. **"Account" → "My tokens"**: in the "Access" block — "Team knowledge" checkbox (enabled by default). In the "Access" column — "+team".
10. **Search Ctrl+K** — team results with the "team" label.
11. Layout, accessibility, and counters follow the rules of §15.1 (`layout.spec.ts` audit and the
    M8.7 counter rules include the new pages).

Texts:
- Who will see it: "Right now only you can see this. After the transfer the whole team will see it — 4 people: Anna, Boris, Vera, Gleb. New team members will see it too."
- Axiom: "In shared it becomes 'verified' (theorem): the moderator sets axioms for the team."
- Note: "Marked 'personal' — not transferred to shared."
- Unchecked files: "The server cannot check these files for passwords and keys: they contain no text (images, video, audio, scans). Open them and make sure they contain no secrets or personal data."
- EXIF: "A photo may store the location and time it was taken — the file is transferred unchanged."
- "Replace" confirmation: "The new entry will replace '<title>' for the whole team. The old one will remain in history."
- Empty moderator queue: "Nothing is awaiting a decision."

## 9. Migrations and compatibility

### 9.1. Migrations, copies, rollback

- `system.db` 0009 — column, index, table, no rebuild. User database 0028 — rebuild `proposals` (like `session_seen` in 0025: the table has no triggers, foreign keys, or child tables), new `team_sources` and `team_review_files`. Check — `sqlite_master` before and after (the SQL `proposals` and new objects differ), proposal rows are intact, `foreign_key_check` is empty. `bak-v<N>` copies follow the general migrator rule. `SHA256SUMS` rows are written by the release summary (§6.3, "Migration checksums").
- The previous server does not open databases of newer versions (`SchemaTooNew`). Rollback is only from copies: the previous server would show the team database as a user `@team` **[author's decision]**.
- **User enumeration.** `SystemStore::list_users` (`crates/zam-store/src/system.rs:395`, 25 calls in 15 files) returns only `person`. The new `list_bases` covers all databases. All databases — where infrastructure lives: index and reindex (`crates/zam-index/src/reindex.rs`, `worker.rs`, `crates/zam-server/src/reindex.rs`, `index_state.rs`, `api/index.rs`), maintenance and cleanup (`maintenance.rs`, `purge.rs`), blob garbage collector (`blob_gc` — with `team_review_files` pair protection), documents and attachment parsing (`docs/indexer.rs`). Copies take the `users/` directory in full. People only — administration (`api/admin.rs`), internal work and nightly check (`api/works.rs`, `works/queue.rs`, `check/mod.rs`), decision registration at startup (`bootstrap.rs`), import (`api/transfer/import.rs`). `lib.rs` — as applicable. The default is safe: a forgotten place does not see the team database, and team knowledge does not leak into model work or people lists. Infrastructure is covered by the tests in §13.1.
- **Server copy and restore** (specification §16.4). The team base is a regular `users/<id>.db` file, and its files are `blobs/<team_id>/…` according to its `blobs` table (`refcount > 0`: note bindings and `team_review_files`). The copy inventory and restore work unchanged. Restoring a copy to the stage — without the team base (the `users.kind` rows do not exist before 0009). Space transfer (archive export and import, §16.4): exporting team knowledge includes files, just like exporting any space. Importing into a team is administrator-only, and the files are unpacked into the team's blobs.
  (`extract_blobs`).

### 9.2. Feature flag and compatibility

`team_memory` — append to the end of `features`. `docs/api-compat.md` section "Team shared memory (`team_memory`)". The `boot::health_features_documented` test requires a row.

| Change | Old `zam` or a custom client with a new server | New `zam` with an old server |
|---|---|---|
| Team rows in the digest and hints | Arrive as text, like the rest | — |
| Team triggers in `GET /triggers` | Are cached and fire, without the `[команда]` marker | — |
| `scope.include_team`, `team_only` | Does not send — the team is included in the response by default | The old server skips the field, and the team is absent |
| `POST /proposals type=team`, `/team/*` | — | 400 and 404. `zam team` — code 1 with advice |
| `--scope team` at `zam log` | — | 422 from the server. `zam` prints advice to update the server |
| `kind: "team"` element in `GET /spaces` | `zam status` reads `/spaces` leniently (`crates/zam-cli/src/cmd/status.rs:171`). A new enumeration value is acceptable (`api-compat`) | — |
| `omitted.team`, `team: true`, `space: "team"`, `team_copy`, `team_source` | Unknown fields are skipped | — |
| `a:<id>` team attachment fragments in search, and the `/blobs/…` files of shared notes | Arrive and are read like the rest | — |
| Restricted tokens issued before the stage | Without team knowledge | — |

The WebUI is built into the server, so there is no pairing of WebUI and server versions. MCP runs on the server (§7.2). Only additions of routes, fields, enumeration values, and the feature flag — `/api/v1` does not change.

## 10. Security

1. **Leaking personal and project content into shared.** There is one path — a proposal and confirmation by the owner of the source. The §5.3 checks run twice. A secrets scanner. The "personal" marker. The readers circle is shown in the window before pressing. Vault and Human have no such paths. Only text in publication form goes into shared (without links to project files or connections), along with the note's attachment files.
2. **Secrets and personal content in attachment files** — the main new risk from response 3: the file leaves in full, and fragment masking in search does not change that. Measures (§5.8.3): a scanner over the extracted text of each document — a finding blocks the transfer. Files without verifiable text (images, video, audio, scans, unprocessed ones) — only with the source owner's "reviewed" mark, which a token cannot set. An EXIF warning. The mark is visible on the shared note, and a moderator can "Return to author". Residual risk — a secret in an image or video that a person missed. OCR of scans (a separate stage) will narrow this for scans and screenshots.
3. **Read without access.** Permissions are checked in database queries, not in the interface (lesson §2.5 of the overview): FTS runs only over stores from `readable_areas`, Qdrant — with a scope filter. Requesting an inaccessible command entry by id returns 404 (existence is not disclosed). The `GET /blobs/…` file and its preview are available only for a pair bound to a node the principal can read, otherwise 404. Test — all channels.
   (§13.1).
4. **Write and moderation by the agent** — not allowed (403). Confirmation, the "reviewed" mark, and decisions are made from a WebUI session with CSRF.
5. **Harmful text for all agents.** A command write enters the context of agents for all participants — this is a new surface for instruction injection. Measures: `[команда]` marking and a protocol rule (§7.4). `shell` marking on proposals and reviews, as for Rules candidates (commands in the text are visible to a human before confirmation). "All publications go through a moderator" (response 4). A moderator's revocation takes effect from the next request (triggers — from the next cache update per `ETag`). Audit of who proposed and who confirmed. The text of attached documents reaches agents only as search fragments under the command marking, like note text.
6. **Harmful files.** SVG and HTML are served in a sandbox (CSP `sandbox`, `nosniff`, `Content-Disposition` — `inline` only for display-safe types), as with shared solutions today. The server does not execute files.
7. **Attribution and disputes.** Every copy records who proposed it, who confirmed it, who marked the files, and where they came from. The command store history is append-only, deletion is soft.
8. **Connected model.** The command store does not enter the model's working set (people enumeration is `person` only). `team` nightly processing gives the model only entries owned by the store owner (decision 62).
9. **Limits:** up to 50 open proposals `team` per store, 200 reviews, entry size — same as others. Files of a single note — `share_max_bytes` (1 GiB, changed by the administrator, §5.8.4), a single file — `blob_max_bytes`. A file copy requires reserved space (507 on shortage).
10. **Export and import:** exporting team knowledge with files — for readers (audit `space.export`).
    Import — administrator only (this bypasses transfer, so it is a deliberate action
    by the administrator).
11. **Role removal and token revocation** take effect from the next request, including for files.
12. **Audit** (without file text or content): `team.settings`, `team.member.role`,
    `team.share.propose {source, proposal, files, files_bytes}`, `team.share.accept {unverified}`
    (number of files marked "reviewed"), `team.share.decline`, `team.publish`,
    `team.review.decide`, `team.return`. `proposal.*` actions — unchanged.

## 11. Decisions and rejected options

- **Transfer "with deletion" of the source** (replacement or revocation in a personal store) — rejected: it corrupts personal history and requires restoration on return. **Link only** instead of a copy — impossible: there are no cross-store edges (owner decision 2026-10-26). A copy with provenance and shadowing was chosen.
- **Automatic merging** (nightly claude-note merge) — no: a human resolves conflicts (lesson §2.5, K5 of the overview).
- **Strict level ordering in search** — rejected (response 2): a weak project match would displace an exact shared match.
- **Attachments:** a link to the author's file instead of a copy — rejected (§5.8.2: garbage collector, server copy, permissions). Moving part of a note's files and editing files during transfer (stripping EXIF) — rejected (§5.8.1: broken links and file address changes). Denying all files without verifiable text — rejected (§5.8.3: it would gut response 3). Instead, a mark from the source owner.
- **Agent writes to shared and token-based decisions** — not allowed per item 1.
- **The "propose to the team" digest line** — rejected: tokens in every session. If needed — after measuring how much agents propose without it.
- **Digest cache by team knowledge**, **team tasks, questions, and ideas**, **model explanation of a review** (decision 62 forbids giving the model other people's entries) — not in this phase.
- **Multiple teams** — not allowed per item 4.
- **Storage** — §4.1 (a separate store instead of a space view, a `team.db` file, and a space in the administrator store).

## 12. Questions to the owner and answers

### 12.1. Owner's answers of 2026-12-05

| № | Question | Response | Entry | What changes in the specification |
|---|---|---|---|---|
| 1 | Team rules at this stage? | **A** — no, general knowledge only. Team rules are the next step, once the migration has been proven out. | `i:01M93S5X6YEY19J3ZNGGHMRFQ5` | Nothing: the team's Rules base is reserved (§4.1). |
| 2 | Search ordering | **A** — by match against the query. "Project → team → personal" breaks ties, and for general knowledge there is a ceiling of 15 % of slots plus a weight set by measurement. | `i:01M93S5XATEC69VMK55BTWR6WF` | Nothing: §6.2 |
| 3 | Notes with attachments | **B** — migrate: files are copied and the extracted text is checked for secrets (+1 task). | `i:01M93S5XEAE67VTZVAB1JFP3KB` | §5.8 (new), §1 items 6–7, §4.2, §4.5, §5.3–5.7, §6.2, §6.5, §6.6, §7, §8, §9, §10 items 2 and 6, §13, task 5 in §15 |
| 4 | Does everything go through the moderator? | **A** — the moderator decides disputed and similar items, plus an administrator toggle "All publications go through the moderator" (off by default). | `i:01M93SGSDFE96BHBDJ0GCCMEFE` | Nothing: §5.5 |
| 5 | Nightly candidate search | **A** — yes, as the last task of the stage. It can be postponed if the stage drags on. | `i:01M93SGSJ2E1ZA4339H6YMKH47` | Nothing: task 12 in §15 is the cut line. |
| 3+ | Supplement to answer 3: file size limit for a single migration | "Let the attachment size stay at 1 GB by default, but give the administrator the ability to configure this size." | `i:01M93TDF2KEF7RHDGF3T22RC7R` | §5.8.4 (row `team.server`, 0..=64 GiB), §6.6, §7.1 (`/admin/settings`), §8 ("Settings"), §13.1, tasks 5 and 10 in §15 |

The owner added to answer 3 (verbatim): "Where did the notes come from? The import did not involve storing the original documents. Blob data will be a separate task. But the answer is B, migrate. And since we're on the topic, attachments can also be images and video. We'll need to add the ability to upload them in notes." Hence:
- Uploading attachments (images, video, any files) to notes from the WebUI is a separate task `k:01M93S74GZEH6V1M90FKEGVPBJ`, not this stage.
- The "Save the original file as an attachment" checkbox in document import stays as is.
  (`i:01M93SGS6DE99BW8HY8P726FZ3`);
- Attachments can be of any kind — images, video, audio, PDF, office files. The limit for a single one is `limits.blob_max_bytes` (200 MB). Therefore the text check covers documents only, and for files without text the source owner's attestation is introduced (§5.8.3).

### 12.2. Questions (asked 2026-12-05, answered — for the record)

1. **[answered: A]** **Do we need "team rules" right now?** Currently everyone has their own rules (Rules), and they are delivered to the agent in full in every session. We could also introduce shared team rules — for example, "write commits in Russian" for everyone.
   - A — no, this stage covers shared knowledge only. Shared rules are the next step, once the migration flow
     has been proven out (**I recommend**: rules affect every session of every person, and an error in
     them is more costly);
   - B — yes: a "Team rules" section in the digest after personal rules, written only by the moderator,
     within the 15 % share;
   - C — yes, outside the share, like personal rules.
2. **[answered: A]** **How should shared knowledge be ranked in search?** You said: after project and before personal. That is how it will work in the digest and hints. In search, results are listed "best match first".
   - A — by relevance. "Project → team → personal" breaks ties at equal relevance, and shared knowledge has
     a ceiling of 15 % of slots and a weight determined by measurement (**I recommend**: otherwise a weak item from the project would rank above
     an exact answer from shared knowledge);
   - B — strict: first everything found in the project, then shared, then personal.
3. **[answered: B]** **Migrate notes with attachments (PDF, DOCX, etc.)?**
   - A — not at this stage: such a note cannot be migrated, the user sees the reason and advice.
     (**recommended**: secrets inside a PDF are checked unreliably, and file copying is a separate task);
   - B — yes: files are copied to shared, extracted text is checked for secrets — plus one
     task.
4. **[answered: A]** **Does everything to shared go through a moderator?** Currently decided: the moderator handles only disputed and similar items, the rest is published after the author confirms. In a team of many people, someone could publish text harmful to agents.
   - A — as decided, plus an administrator toggle "All publications — through a moderator", off by
     default (**recommended**);
   - B — always everything through a moderator: more reliable, but slower.
5. **[answered: A]** **Search for candidates to shared at night?** The agent or connected model reviews your personal knowledge that is frequently used and suggests sending it to the team; you decide in "Suggestions".
   - A — yes, as the last task of the stage, it can be deferred if the stage runs long (**recommended**);
   - Defer B until manual and session-based transfers have been tried in practice.

## 13. Checks

### 13.1. Tests by area

**Store.** `migrate_0009_team` (column, index of a single command, `team_members`; version 8 database — rows are intact); `migrate_0028_from_v27` (`sqlite_master` before and after, proposals of all types are intact, `author_kind = human` passes CHECK, `team_review_files` is created, `foreign_key_check` is empty,
`bak-v27`); `list_users_persons_only`, `list_bases_includes_team`; `team_base_indexed_reindexed`,
`maintenance_and_purge_cover_team_base`, `blob_gc_covers_team_base`,
`backup_restore_team_base_with_files` (the command database and `blobs/<team_id>/` — in the inventory and after recovery, the files under review as well).

**Permissions.** `team_role_matrix` — roles (`none`, `read`, `write`, `moderate`) × entry point (`rw` token, `ro`, user session, administrator) × actions (read, proposal, decision, write, admin); `team_token_scope_flag`, `old_limited_token_no_team`; `role_change_next_request`; `agent_write_team_403_hint` (all write routes and `memory_write team:/`); `team_user_no_login_no_token`; `nonmember_no_team_any_channel` (FTS, vector, attachment fragments `a:`, `/read` by id — 404, `GET /blobs` and the preview of a shared note file — 404, hints, digest, triggers, export).

**Transfer.** `share_personal_insight_publishes`; `share_term_and_note`; `share_private_tag_422`,
`share_private_frontmatter_422`, `share_rules_422`, `share_human_404_422`, `share_secret_422_kinds`,
`share_masked_text_422`; `member_project_needs_owner_confirm`;
`audience_now_after_widens`; `confirm_rechecks_private_and_secrets`; `stale_rev_409`;
`idempotent_same_source`, `second_step_failure_repeat_closes`; `publish_strips_refs_area_links`;
`axiom_demoted_with_reason`; `memory_log_scope_team_writes_knowledge_and_proposal`;
`update_entry_share_note_id`.

**Moderation and rollback.** `similar_team_goes_review`, `term_alias_goes_review`,
`explicit_contradicts_goes_review`, `review_all_switch`; `decide_publish_link_contradicts`,
`decide_replace`, `decide_merge`, `decide_append`, `decide_decline_note`; `decide_stale_target_409`;
`token_decide_403`; `return_unshadows_source`, `moderator_retract_unshadows`;
`source_changed_offer_update_goes_review`; `publish_lock_sees_neighbour`.

**Attachments.** `share_note_with_files_publishes` (PDF, DOCX, PNG, MP4, MP3, ZIP: files in `blobs/<team_id>/`, links to the copy, `_attachments/…` references in the text open for the second participant); `files_hard_link_same_inode`, `files_copy_fallback_verifies_sha` (failure point of a hard link), `files_copy_disk_reserve_507`, `files_existing_sha_no_copy`; `author_detach_and_gc_keep_team_file` (the author detached it, the collector ran with `blob_gc_days = 0` — the command file is intact), `author_mtime_touch_never_early_gc`; `secret_in_pdf_text_422_place`,
`secret_in_xlsx_sheet_422`, `masked_chunks_do_not_pass_file_secret`; `pending_extract_409`;
`unverified_requires_ack` (image, video, audio, scan from `ocr_needed`, `failed`): without `ack_unverified` — 422, incomplete list — 422, token with `ack_unverified` — 403, session with the full list — publication and the "reviewed" label; `share_max_bytes_413_on_propose_and_confirm`,
`share_max_bytes_zero_text_only`; `admin_settings_team_share_max_bytes` (`GET /admin/settings`
no row — 1 GiB, `source: config`; value from file and environment; `PATCH` 2 GiB — `source: webui`, the 413 threshold shifts from the next proposal without a restart; a decrease — an open proposal exceeds the limit on confirmation — 413; `null` — file again; −1, 64 GiB + 1, a fraction, an unknown key — 400 with the key; someone else's `rev` — 409 `settings_changed`; an edit with no changes — no audit; `settings.update` audit with `from`/`to`; token and user session — 403; the value survives a restart; a corrupted `team.server` row — WARN and the file value);
`files_set_changed_stale_409` (`files_hash`);
`review_files_copied_and_held` (`team_review_files`, `refcount`, the collector does not touch it, the copy takes it), `decide_publish_moves_files_refcount_never_zero`, `decide_decline_releases_files`,
`append_files_to_entry_422`; `extract_cache_copied_no_reparse`, `team_attachment_chunks_searchable_capped`;
`review_files_route_moderator_only`; `team_note_attach_detach_moderator_only` (token — 403);
`partial_failure_files_without_rows_collected`; `audit_no_file_content`.

**Search.** `include_team_false`, `team_only_no_cap`, `team_cap_cards_and_tokens`,
`tie_break_l1_l2_l3`, `w_team_multiplier`, `shadow_personal_replaced_by_copy`,
`project_source_hides_copy`, `supersede_chain_keeps_shadow`, `scope_hash_unchanged_by_default`,
`cache_team_source_422`, `alias_team_terms`, `area_filter_excludes_team`.

**Hints and digest.** `digest_traps_order_l1_l2_l3`, `digest_team_cap_one_line`,
`digest_deterministic_with_team`, `prompt_team_one_slot_order`, `post_tool_team_error_regex`,
`triggers_team_shadowing_etag`, `brief_team_cap`, `team_block_shadow_prefers_project_only_for_identical_content`,
`recovery_no_team`, `team_disabled_bytes_unchanged`
(byte-for-byte identical text).

**MCP, CLI, WebUI.** MCP — 11 tools, descriptions ≤ 300, `share` response on a single line; CLI — `zam team`, `team share`, `--scope team`, server without a flag — exit code 1. WebUI — unit (`teamAudience`, command section permissions, `teamFiles` — file check totals and the sum against the limit, `teamLimitInput` — MB/GB ↔ bytes and limits), e2e `web/e2e/settings.spec.ts` — the "Team shared memory" block: saving, "Revert to file", 409 with unsaved input preserved; e2e `web/e2e/team.spec.ts`: enabling a team, two users, transfer from a window, a note with a PDF and an image (without the "reviewed" checkbox submission is unavailable, with it — publication; the second participant opens both files), retrieval by the second user in search, similar — to the moderator (files open in the card) and their decision, the "read" role without actions, rollback; new pages — in `layout.spec.ts`, `counts.spec.ts`. Compatibility —
`compat_old_zam_new_server_team`, `compat_new_zam_old_server_team`.

### 13.2. Eval

- `eval/team-queries.toml` set: the TS-1 corpus is split into three databases (`cargo xtask eval --split-db`): project, team (part of the notes and insight Knowledge), personal; queries for the three groups (answer in the project, in the team, in the personal one) and shadowing pairs (a personal source and its copy).
- Metrics: nDCG@10 and recall@5 by group; **the project is not displaced** — micro-recall of project queries with the team database versus without it, lower bound Δ ≥ −0.02 (non-inferiority rule M6–M7); duplicates by origin in the results — 0.
- `search.w_team` grid {0.9; 1.0; 1.1} × `[team] share` {0.10; 0.15; 0.20} on dev, confirmation on holdout; rule — "no improvement — leave as is" (1.0 and 0.15).
- TS-2 with a team: required rows — 1.0; session tokens — no more than +2 %.
- Latency: p95 `/search` and `/recall(prompt)` with the team database — no more than +10 % over without it (one extra database in FTS and the Qdrant disjunction). 30 repetitions; the "with Team / without Team" order alternates across repetitions (15 each), the warm-up order follows the queries so that warm-up and an extra repetition of one order do not skew p95; the JSON stores client-side p95 and server-side `total/fts/fts_team/fts_other/cache/fuse/expand/pending` for each arm.
- File transfer: time to confirm a note with 1 GiB of attachments — via hard link (expected under a second) and via copy (link failure point); disk space before and after — growth only for the copy. Results — in the `insight` experiment along with the calibration.

### 13.3. Live check

Test environment 210 (working server 240 — do not touch), two users: enabling, transfer from personal and from project by a member, a note with a PDF, an image and a video ("viewed" flag, files open for the second user, the PDF is found by search), a PDF with a fictitious secret (stitched together from parts) — refusal with a location, a similar one — to the moderator, delivery to the second user in search, in hints and in the digest, rollback, a server copy with team files. Result — `insight` experiment.

## 14. Documents and memory

- Specification `docs/specs/2026-10-17-zeroaimemory-tz.md` — new version: §3 (terms "team", "team knowledge", "moderator"), §6.2 and §6.3 (schema), §7.1 (the "Team knowledge" row), new §7.16 "Shared team memory", §6.5 (team files, `team_review_files` in the garbage collector), §9.1–9.2 (`include_team`, `w_team`), §10.3 (digest, hints, triggers), §11.4 (service row), §11.7 (`team` flag), §12, §13 (MCP, CLI), §15 (WebUI), §16.1 (file verification on transfer), §16.4 (database and team files in the copy), §19 (stage).
- `docs/api-compat.md` — the "Shared team memory (`team_memory`)" section and the flag row.
- `docs/cli-reference.md` — `zam team`, `--scope team`, `--no-team`, `--team-only`.
- `agent_setup/guide.{ru,en}.md` — the "Team" section.
- `deploy/config.example.toml` — `[team] share`, `[team] share_max_bytes`, `search.w_team`;
  `deploy/README-install.md` — "Team": enabling, roles, moderation, files and disk space.
- `docs/status.md` — stage. `CHANGELOG.md` — via the memory journal (`changelog` for each task, `zam changes flush --write` at release).
- Memory: task `k:01M7Z5WVTJE43RN07KGRA0YAWB` — the answers to the §12 questions have been received (§12.1), the next step is the work plan. Implementation tasks — as `part_of` subtasks. Link to the attachment upload task `k:01M93S74GZEH6V1M90FKEGVPBJ` and the OCR stage for scans.
  (`k:01M7GAQQKYEFSV08V7CGKTZCES`) — `relates_to`.

## 15. Implementation tasks and scope

Tasks run sequentially, each handled by a single executor. Each has its own tests, documentation for its part, and a `changelog` entry. Volume is measured in lines of code and tests, estimated from analogues: M7.3 "Internal work" (10 tasks, proposals and candidates for Rules) — about 47 thousand added lines in `crates` and `web`, of which 18.7 thousand are tests. M8.2 "Tokens by project" — about 6.8 thousand (`git diff --shortstat` between release tags).

| № | Primary | Depends on | Scope, thousand lines |
|---|---|---|---|
| 1 | **Store and team database**: migrations 0009 and 0028, `users.kind`, `list_users`/`list_bases` for 15 files, creating the team database, configuring `team`, `team_members`. | — | 1,5 |
| 2 | **Permissions and addressing**: `Role::Team`, `team` address, `check_access`, `effective_write`, `team` flag for the token scope, `readable_areas`, target lookup by id, `GET /spaces`, `GET /team`, `/admin/team*`, audit, permissions matrix. | 1 | 3 |
| 3 | **Proposals and checks**: `type: team` in `POST /proposals`, §5.3 checks, reader circle, `confirm`, `GET /proposals/{id}` card, `counts.team`. | 2 | 3 |
| 4 | **Publishing, moderation, rollback**: copy and `team_sources`, axiom demotion, publication lock, similar → `team_review`, `/team/reviews*`, decisions, `review_all`, `/team/return`, `team_copy`/`team_source`. | 3 | 3,5 |
| 5 | **Attachments in shared** (answer 3, §5.8): `team_review_files`, copying files into team blobs (hard link, otherwise a streaming copy with verification and reserved space), team blob lock, verification of extracted text by scanner and parse state, `ack_unverified` flag, `share_max_bytes` (default 1 GiB, `team.server` row, `GET/PATCH /admin/settings` `team` block, live value, audit), `files_hash`, switching review pairs to the copy, `blob_extract` cache copy, garbage collector with review protection, serving files and previews from the team database, `GET /team/reviews/{id}/files/…`, file acceptance in the server copy. | 3, 4 | 2,8 |
| 6 | **Search**: team database in results (with attachment fragments), `include_team`/`team_only`, `w_team`, ceiling, level ordering on ties, shadowing, `omitted.team`, cache key, `cache-team-source`, `alias`. | 2, 4, 5 | 2 |
| 7 | **Digest, hints, triggers**: per-level traps with share, `prompt`/`post_tool` — one location, `GET /triggers` with shadowing, `brief`, `[команда]` marking (server and `zam`). | 6 | 2 |
| 8 | **MCP, CLI, protocol**: `memory_log scope=team`, `action=share` (with files in the response), `memory_search` scope, tool errors, `zam team …`, guide section. | 3, 4, 5 | 1,5 |
| 9 | **Member WebUI**: "Team" section in the tree, cards by permission, "Propose to team" window with a file list, check results, total and "viewed" checkbox, "Personal", source labels, "Proposals" → "To team", token checkbox. | 2–5 | 3,5 |
| 10 | **Moderator and administrator WebUI**: "Under review" with diff, files and decisions, detaching files from shared notes, "Administration" → "Team" (with a file summary), "Shared team memory" block in "Administration" → "Settings" (file limit for a single transfer). | 4, 5, 9 | 3 |
| 11 | **Eval and calibration**: `team-queries` set, corpus layout, `w_team` × `share` grid, TS-2, latency, file transfer measurement. Result — `insight` experiment. | 6, 7 | 1 + set |
| 12 | **`team` overnight run** (cutoff line, answer 5): collector, instructions, result, proposals for updates to changed sources. | 3, 4 | 2 |
| 13 | **Release**: §14 documents, compatibility, §1 acceptance, live check §13.3, `SHA256SUMS`. | All | 1 |

In total — 13 tasks, about 30k lines (of which roughly 40% are tests): approximately 60% M7.3 and four times more than M8.2. Answer 3 ("B") added task 5 (about 2.5k lines) and about 0.8k lines to tasks 9 and 10 (WebUI files). The administrator-configurable limit (owner extension) adds about another 0.5k lines across tasks 5 and 10. Answers 1, 2, 4, and 5 did not change the composition. Task 12 is the cutoff line: without it the stage is about 28k lines.
