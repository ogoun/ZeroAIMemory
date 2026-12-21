# Project rules: `rules/` directory of the solution (0.0.36)

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-12-07-project-rules.md)

Date: 2026-12-07.

**Basis:**
- Owner's words, 2026-12-07: "There are global rules and there are project rules, and I don't see a Rules section for projects where rules could be entered… This needs to be done in the current release. A Rules item in every project. This is important";
- The feature is included in release 0.0.36-m9.1 — owner's decision i:01M98TR09PEWJAN28SK87T6ZR1; idea w:01M98TM33KENC9WFC5SQN8KZK2, task k:01M98TMJTXENTB822B8HE3E29C;
- Implementation — option A, "reserved root directory in the solution space" — controller decision i:01M98VD1HBEX3VKSFF1V79JGT4 (items 1–9 of the decision are detailed below and have not been revised);
- Code map — `.tmp/m91/project-rules/code-map.md` (outside git);
- `файл:строка` links are given from commit `7ad90f90` (branch m9.1); paths without a prefix are relative to `crates/zam-server/src/`.

**Non-goals:**
- Team-level rules over projects — deferred (i:01M93S5X6YEY19J3ZNGGHMRFQ5);
- A new space type (option B) and project rules inside personal Rules (option C);
- Automatic migration of folders with other names (`правила/`, `Rules/`, `rules-old/`);
- Database migration: there is none;
- Similarity check without writing (`api/similar`): project rules are compared in it as solution notes (§16 item 9).

---

## 1. Goal and acceptance criteria

**Goal.** Every project (solution) has its own rules alongside the user's shared rules (Rules):
- The user writes them in the WebUI in the "Rules" item of the solution;
- The agent receives them at the start of every session of this project, just like the shared rules;
- Participants of a shared solution see and receive the same rules.

**Acceptance criteria:**

| № | Criterion | How it is verified. |
|---|---|---|
| PP1 | The `rules/<path>` note of the solution is delivered in the `session_start` digest and in the recovery package as section `### Правила проекта` immediately after `### Правила`: text up to 200 tokens, over budget, is not evicted. Without project rules the section is absent | Integration test, live verification |
| PP2 | An agent token without `rules.agent_write` cannot change project rules through any write route (§5.3): 403 with a hint. With the flag — it can. A person — the owner and participant `rw` — can always change them | Integration tests for each point |
| PP3 | A participant of another solution receives the owner's project rules in the digest and sees them in the WebUI tree | Integration test, e2e |
| PP4 | The `### Решение` section does not show the `rules/` catalog | Integration test. |
| PP5 | The hint for a request returns a project rule labeled "project rule". The nightly check treats it as hintable | Integration and unit tests |
| PP6 | `GET /index/status?only=rules&solution=<GUID>` is a `project` block with a number, L1, and `rules_heavy`. The WebUI shows a "many rules" badge on the solution's Rules | Integration test, e2e |
| PP7 | The agent suggests a project rule (REST, MCP, CLI). Checks stay within scope. The user accepts and can change the scope. The nightly `rules` run suggests project rules | Integration tests, e2e |
| PP8 | The user moves a rule between shared and project scope in a single operation. An occupied path returns 409 `path_taken`. The source ends up in the trash | Integration test, e2e |
| PP9 | WebUI: "Rules" is the first item of every solution, "New rule", the candidate's scope is visible and changeable, "To project…" and "To shared" buttons | e2e |
| PP10 | Legacy clients keep working as before. The solution's `rules/` root folder after the update contains project rules. Folders with other names are left untouched | Integration test, CHANGELOG |

---

## 2. Current state

**Spaces.** Types are `rules`, `human`, `knowledge`, `solution` (`zam-store/src/user_db.rs:164-200`). A solution space is a flat tree of nodes with no reserved names: `NodePath::parse` (`zam-store/src/paths.rs:29-58`) does not forbid them. The node path is stored as a string (`Node.path`, `zam-store/src/nodes/mod.rs:178`).

**Rules today:**
- One personal space per user. Its digest is received by every session of every project.
- The agent writes to Rules only when the server flag `rules.agent_write` is set (`api/scope.rs:62`). The check runs in `check_access` (`api/scope.rs:275-302`). A rejection returns `RULES_WRITE_DENIED` (`api/scope.rs:143-145`).
- The check knows only the space and does not inspect the node path.

**Digest** (`api/recall/mod.rs`):
- The `### Правила` section (`SECTION_RULES`, :579) is assembled in `digest` (:1926-2038) from `personal_space(targets, Rules)`;
- The count limit is `rules_max` (`RULES_MAX = 20` or the user threshold), the section token limit is `rules_tokens`
  (`UserFlags::rules_max`/`rules_tokens_max`, `api/user_settings.rs:212-221`);
- L1 rules are `rule_l1` (:2992), the order is `rule_order` (:3116);
- The reserve above `digest_tokens` is `arrange` (:4101, :4166);
- Trimming to the channel limit is `RulesFit` (:744-859), `rules_reserved_at` (:864, searches for a single section),
  `pack_limited` (:926), `pack_rules_in_budget` (:889);
- Accounting is `rules_tokens` of the response (:5126, :5308) and the `session_tokens` `rules` event (`RULES_TOKEN_EVENT`, :3208, :5211);
- The package to the subagent is `rules_l0` (:2408), the call is in `brief` (:2481);
- The `### Решение` section is the roots of the solution space (:2040-2070): the `rules/` folder would land there.

**Project rules today are ordinary solution notes.** An agent with token `rw` writes `solution:/rules/x` like any other note. In the ZeroAIMemory solution, rules live in the `правила/` folder (n:01M7GA138XERCTZB79TM3JYQZQ, 3 notes) and enter the digest only as the root's L0 line in `### Решение`.

**Rules candidates** (`api/proposals.rs`, `works/rules.rs`):
- The goal is always one — personal Rules: `rules::rules_space` (`works/rules.rs:367`);
- The path is `rule_path` (`works/rules.rs:163`), either `rules:` only or without a prefix;
- The `check_free` (:372), `similar_rules` (:515), `overlapping_rules` (:616), `rules_tokens` (:718) checks are by
  Rules;
- The nightly `rules` job filters out "specific to a single project" entries (`INSTRUCTION_RU/EN`, :756-777).

**WebUI:** a solution in the tree has journals and nodes (`web/src/components/Tree.svelte:643-…`), there is no rules item.

---

## 3. Terms

- **Global rules** are notes in the user's personal Rules space. They apply across all of the user's projects. Goal `all`.
- **Project rules** are live notes under the `rules` root folder of the solution space. They apply in that solution's sessions for all of its participants. Goal `project`.
- **Project rules catalog** is the root folder named exactly `rules` of the solution space.
- **Rule path** is the note's path within its rules catalog: for global rules, the path in Rules, for project rules, the path under `rules/` (`архитектура/слои` for the `rules/архитектура/слои` node).
- **Rule goal** is where the rule or candidate is written: `all` (personal Rules) or `project` (the solution's `rules/` catalog). The API field is `scope`.
- **Rule move** is a single human operation: the note is created at another goal, and the source goes to the trash.

---

## 4. Storage and addressing (controller solution, item 1)

### 4.1 Catalog
- The catalog is a folder node at path `rules` in the root of the solution space. Rules are live notes under it at any depth (the general traversal depth limit is 16 levels from the root of the space, as with Rules).
- Single-function flag `zam_core::space::is_project_rules_path(path: &str) -> bool`: `path == "rules" || path.starts_with("rules/")`. It is used for both reading (digest, status, hints) and write verification — this is a security invariant (§14).
- The name is compared byte-by-byte, like node paths (`paths.rs:3`): `Rules/`, `правила/`, `rules-old/`, `rules /` — regular folders.
- A note (not a folder) at path `rules` is not a directory: there are no project rules. The directory cannot be created until a person renames it (the path is occupied).
- The directory is created by the first rule: `ensure_ancestors` (`zam-store/src/nodes/write.rs:63`) creates folder `rules` on its own. An empty directory is acceptable.

**New `zam_core::space` values** (`crates/zam-core/src/space.rs`):
- `pub const PROJECT_RULES_DIR: &str = "rules";`
- `pub fn is_project_rules_path(path: &str) -> bool`;
- `pub fn project_rule_rel(path: &str) -> Option<&str>` — rule path: `"rules/a/b"` → `Some("a/b")`, `"rules"` and others → `None`.

**New `zam_store`** (`crates/zam-store/src/nodes/read.rs`):
- `pub async fn project_rule_notes(db: &Db, space_id: Id) -> Result<Vec<Node>, StoreError>`:
  - live folder `rules` (`get_node_by_path`), then `list_children(db, space_id, Some(folder.id), 15)`, notes only;
  - order — traversal of `list_children`;
  - if the folder does not exist or there is a note at path `rules` — an empty list.

### 4.2 Addresses
- Project rule node: `solution:/rules/<path>`, `<GUID>:/rules/<path>`, or `n:<id>`.
- `memory_tree solution:/rules`, `zam tree solution:/rules` — already working (`mcp/tools.rs:1407`,
  `crates/zam-cli/src/target.rs:151`).
- **New:** `POST /read` (`memory_read`) understands `solution:/<path>` — a solution from `X-Zam-Solution`. Currently `api/read.rs:491` passes the word `solution` to `space_scope`, and `SpaceRef::parse` (`api/scope.rs:115`) responds with 404. Without a header the element is `not_found`, as before.
- The `rules:` prefix still denotes personal Rules.

### 4.3 Visibility, search, export
- Project rules are notes of the solution space: all solution participants see them (like a shared CLAUDE.md repository).
- Search finds them as solution notes when the solution is in scope. `include_rules` affects only personal Rules (`api/search/targets.rs:178`) and does not change. The vector index works the same as for solution notes.
- They leave with the solution export and return with the archive import (`api/transfer/*`) without any format changes.

### 4.4 Existing data
- No migration.
- The root folder `rules/` of the solution becomes project rules after the update:
  - its notes appear in the digest under section `### Правила проекта`;
  - for an agent without `rules.agent_write`, writing to it is blocked.

  This is recorded in the CHANGELOG and in `deploy/README-install.md` ("check `memory_tree solution:/rules` before updating").
- Folders with other names are not migrated. In the ZeroAIMemory solution the user migrates the `правила/` folder manually (WebUI — "Rename/move" in `rules/…`).

---

## 5. Path write and verification (controller solution, item 2)

### 5.1 Rule

| Who | Rules of the project in your own solution | Rules of the project in another solution |
|---|---|---|
| WebUI session of the owner | writes | — |
| WebUI session of the `rw` participant | — | writes |
| WebUI session of the `ro` participant | — | 403, as before (`effective_write`, `api/scope.rs:306`) |
| administrator (`Principal::Admin`, `X-Zam-User`) | writes | writes |
| `rw` token (agent), `rules.agent_write = true` | writes | writes if the participant is `rw` |
| `rw` token (agent), `rules.agent_write = false` | 403 `PROJECT_RULES_WRITE_DENIED` | 403 `PROJECT_RULES_WRITE_DENIED_MEMBER` |
| `ro` token | 403, as before | 403, as before |

The `rules.agent_write` flag is the same server-side flag as for Rules (`RULES_AGENT_WRITE`, `api/scope.rs:62`). It is read on every request, as in `authorize` (`api/scope.rs:334-349`). A human token (`tokens.human`) is also a token: same as Rules (`check_access` looks only at `Principal::Token`).

### 5.2 Unified helper
`api/scope.rs`:

```rust
/// `detail` 403 записи агента в правила проекта своего решения (M9.1, правила проекта §5).
pub const PROJECT_RULES_WRITE_DENIED: &str = "запись в правила проекта (rules/ решения) агенту \
     закрыта (rules.agent_write = false): предложите правило проекта: memory_write {path: \
     \"solution:/rules/<path>\", content, candidate: {reason, scope: \"project\"}} (REST — POST \
     /proposals {scope: \"project\"}, CLI — zam rules candidate --project); решает человек";
/// То же в чужом решении (участник): кандидата туда нет (§8.2).
pub const PROJECT_RULES_WRITE_DENIED_MEMBER: &str = "запись в правила проекта (rules/ решения) \
     агенту закрыта (rules.agent_write = false): правило проекта чужого решения пишет человек в WebUI";

/// Запись в узел `path` пространства `space`: правило проекта (§4.1) по токену без
/// `rules.agent_write` — 403 (`role` — свой текст участнику); иначе `Ok`.
pub async fn guard_project_rules(
    st: &AppState,
    p: &Principal,
    space: &Space,
    role: Role,
    path: &str,
) -> Result<(), ApiError>;
```

The check order goes from cheap to expensive, and the setting is read only when it actually matters:
1. `space.kind != Solution`, `!is_project_rules_path(path)`, or the principal is not a token — `Ok`;
2. `st.system.get_setting::<bool>(RULES_AGENT_WRITE)` — `true`: `Ok`;
3. otherwise `ApiError::Denied(…)` — 403. Message: `role == Role::Member(_)` — `_MEMBER`, otherwise
   `PROJECT_RULES_WRITE_DENIED`.

The `ro` denial, the `ro` participant, and the token scope (M8.2) are checked earlier by their own checks: the helper does not repeat them.

### 5.3 Node write points
All node write points call the helper. The node is looked up by id in one place — in `node_scope` at `Mode::Write` after `locate` (`api/scope.rs:710-735`), by the `node.path` of the found node (live or deleted). Paths specified by the request are verified in the handler.

| Route | Handler | What is verified |
|---|---|---|
| `POST /nodes` (note and folder) | `nodes/write.rs:191` `create` | `req.path` after `space_scope` (:200) |
| `PUT /nodes/{id}` | `nodes/write.rs:311` `replace` | Node path (`node_scope`, :318) |
| `PATCH /nodes/{id}` | `nodes/write.rs:434` `patch` | Node path (`node_scope`, :441) |
| `POST /nodes/{id}/move {path}` | `nodes/write.rs:837` `move_to` | Node path (`node_scope`, :844) **and** the new `req.path` path |
| `DELETE /nodes/{id}` | `nodes/write.rs:863` `remove` | Node path (`node_scope`, :870) |
| `POST /nodes/{id}/restore` | `nodes/write.rs:892` `restore` | Node path (`node_scope`, :899) |
| `POST /nodes/{id}/revert` | `nodes/history.rs:137` `revert` | Node path (`node_scope`, :145) |
| `POST /blobs` (attachment) | `blobs.rs:165` `upload` | Node path (`node_scope`, :181) |
| `DELETE /nodes/{id}/attachments/…` | `blobs.rs:301` `remove` | Node path (`node_scope`, :308) |
| `POST /cache/{id}/promote {to: note}` | `cache.rs:511` `do_promote` | `PromoteAs::Note` path (`promote_as`, :467) |
| `POST /spaces/{space}/docs/import/commit` | `doc_import.rs:514` `commit` | `folder` (`folder_of`, :523) — before the write. The path of each file in `import_one` (:439) — file error |
| `POST /spaces/{space}/import` (archive) | `transfer/import.rs` | Plan folders and notes under `rules` — conflicts (§5.4) |
| `POST /edges` (source — node) | `graph.rs:468` `create` | Source node path (`live_target` → `node_scope`, :492) |
| `DELETE /edges/{id}` | `graph.rs:538` `remove` | Source node path of the edge (the node by the `es.edge` source) |
| `POST /proposals/{id}/accept`, `POST /nodes/{id}/rule-move` | §8.5, §9 | Human only — the assistant skips it |

Creating and deleting an edge from a project rule — the same boundary as for Rules: there `authorize` closes writes to the Rules space entirely, and the agent neither adds nor removes a link from a Rules note.

Other node-modifying routes do not change (`entries` journals, Vault, edges to the target node). The internal workings of the nodes server do not write.

### 5.4 Archive and document import
- **Archive** (`transfer/import.rs`): in the import task next to `reject_secret_items` (:680, call :1162)
  `fn reject_project_rules_items(plan: &mut Plan) -> Vec<zam_store::import::Conflict>`:
  - When: the target space is a solution, the principal is a token, `rules.agent_write = false`;
  - removes from `plan.folders` and `plan.notes` the nodes with `is_project_rules_path(path)`;
  - each one is a `{id, path, reason: "rules: запись в правила проекта агенту закрыта (rules.agent_write = false)"}` conflict
    in the `conflicts` result;
  - the rest is written. `on_conflict=revision` revisions over `rules/…` are also not written.
- **Documents** (`doc_import.rs`): `folder` under `rules` — 403 with the §5.2 text before the write, and no analysis is consumed. A file path `rules` at the root (empty `folder`, heading "rules") is an error for that file with the same text.

---

## 6. Digest, package for the subagent, restoration (controller solution, item 3)

### 6.1 Section
- Heading — `const SECTION_PROJECT_RULES: &str = "### Правила проекта";`.
- Position — immediately after `### Правила`. The lines after the rules (dictionary, verified commands, the code string and mini-map, `arrange` :4262-4277) go after the **last** of the rule sections in `chosen`, not after `### Правила`.
- Under the heading, one line (part of the heading, like `IDEA_REVIEW_STEPS`, :4158): `const PROJECT_RULES_NOTE: &str = "Уточняют общие правила; при противоречии действует правило проекта.";`
- The section exists only if the session solution contains at least one project rule. Packaging omits an empty section.

Digest format:

```
### Правила
общие — Общие принципы владельца … n:01M7G9JFYREPFV96YQVNSGSYQM
  …
### Правила проекта
Уточняют общие правила; при противоречии действует правило проекта.
архитектура-и-зависимости [axiom] n:01M7GA…
  Зависимости слоёв — только вниз: …
```

### 6.2 Build
The Rules build (:1926-2036) is extracted into a function and called twice:

```rust
/// Правила одного раздела (Rules или правила проекта): блоки, урезание, непоказанные.
struct RulesPart { cands: Vec<Cand>, short: HashMap<TargetRef, RuleShort>, hidden: usize, cut: bool }

async fn rule_section(
    target: usize, db: &Db, notes: Vec<zam_store::Node>, shown: fn(&str) -> &str,
    reason: &'static str, rules_max: usize, rules_tokens: usize, deadline: &mut Deadline,
) -> Result<RulesPart, ApiError>;
```

For project rules:
- source — `solution_space(targets)` (:1156) with `health.alive[i]`, notes — `zam_store::project_rule_notes`;
- `shown` — `project_rule_rel`: in the rule line and in `rule_l1(text, shown)`, the rule path without `rules/` (`архитектура-и-зависимости`, not `rules/архитектура-и-зависимости`);
- `Cand.title` — the full node path (`rules/…`), `Cand.reason` — `"project_rules"`;
- the count limit is the same `rules_max` as for the user (`flags.rules_max()`, :4735), separate from Rules;
- the section token limit is the same `rules_tokens` (`flags.rules_tokens_max()`), separate from Rules;
- the rest is the same as for Rules: `rule_order`, `rule_l1` (secret mask, `RULE_L1_TOKENS = 200`), `rule_head`;
- beyond the limits, the `fn project_rules_hidden_line(n) -> String` line: `"ZeroAIMemory: не показано — правил проекта: {n} (memory_tree solution:/rules)"`;
- a truncated rule — the same `RULES_SHORT_NOTE` line (:3204) in the project rules section.

The `Lines` line (:2925) receives `project_rules_hidden: usize` and `project_rules_cut: bool`. `rules_short` truncation is shared across both sections (keyed by node).

### 6.3 Channel reserve and limit
- Both sections — the reserve above `digest_tokens` in the digest and the recovery package. `arrange` (:4166): `sec.reserved = rules_reserved && RULE_SECTIONS.contains(title)`, where
  `const RULE_SECTIONS: [&str; 2] = [SECTION_RULES, SECTION_PROJECT_RULES]`.
- **Generalization to two sections:**
  - `rules_reserved_at` → `fn rules_reserved_all(packed: &[Section]) -> Vec<usize>` — all reserve sections with
    a header from `RULE_SECTIONS`;
  - `RulesFit` holds the rules of both sections: a rule has a section index, a section has its own `hidden` and its own line about
    items not shown (`rules_hidden_line` or `project_rules_hidden_line`); `apply` rebuilds each section;
  - steps (1), (1′), (1″), (3) and (2) of `pack_limited` (:926) and the `pack_rules_in_budget` cycle (:889) remain unchanged in
    meaning: the "rule from the end of priority" is selected **across both sections at once**;
  - `pack_rules_in_budget`: "the whole section fit in" — all blocks of both sections.
- **Common priority** (author's decision, §16 item 3): `RuleShort.rank` is the position of a rule in `rule_order` based on the union of both sections, recalculated after both are collected (`fn joint_ranks(...)`). Within a section, selection up to `rules_max` and the section's token limit follow its own order, as now.
- Under the channel limit no rule disappears silently: the removed ones are counted by the line of their section.

### 6.4 Accounting
`/recall` response:
- `rules_tokens` — tokens of the reserve section `### Правила`, as now;
- new `project_rules_tokens` field — tokens of the reserve section `### Правила проекта`, `0` without it.

With `rules_in_budget: true`, for the preprocessing reference and in the control group — both `0`, as `rules_tokens` does now.
(:5156-5160, :5171-5172).

`session_tokens`:
- `rules` — the Rules section, as now;
- new `const PROJECT_RULES_TOKEN_EVENT: &str = "project_rules"` event — the project's rules section;
- request event — `tokens − rules − project_rules`.

A separate event is the author's decision (§16 item 4).

### 6.5 `### Решение` section
The roots of the decision (:2043-2052) without the `rules` folder node: `!(n.kind == Folder && n.path == PROJECT_RULES_DIR)` filter before `roots_more` counting. The note with the `rules` path remains (it is not a directory).

### 6.6 Package for the subagent (`brief`)
- `rules_l0` (:2408) is generalized: `async fn rules_l0(health, deadline, rules_max, project: bool) -> Result<Vec<Cand>, ApiError>`. The L0 lines `<путь правила> — <L0> [надёжность] n:<id>` and the L0 mask stay as they are now.
- `brief` (:2464) places `(Some(SECTION_PROJECT_RULES), rules_l0(…, true))` immediately after Rules.
- The section heading is the `PROJECT_RULES_NOTE` line. The rules fit within the packet budget, like L0 Rules.
- `section_limit` (:4050): `Some(SECTION_PROJECT_RULES) => rules_max` at `Event::Brief` and in the digest.

### 6.7 Recovery
The recovery packet uses the same `digest(recovery = true)`: the section and the reserve are the same as in the digest.

### 6.8 Participant in another's solution
The request target is the owner's database with the solution space (`resolve_targets`, `api/search/targets.rs:252-259`). `solution_space(targets)` provides it, and the project rules are read from the owner's database like the rest of the solution space. The limits are the participant's own thresholds (as with Rules, `recall/mod.rs:4725-4736`).

---

## 7. Hints, verification, status (controller decision, item 4)

### 7.1 Hint for a request
`api/recall/prompt.rs:244`: a note is a hint candidate if `space_kind == "rules"` **or** `space_kind == "solution"` and `is_project_rules_path(path)`. For a project rule (:282-297):
- `lead` — `"правило проекта "`;
- the heading is the rule path without `rules/` (› section, if present);
- `reason` — `"project_rules"`.

Other notes of the solution still do not go into hints.

### 7.2 Nightly verification
`check/run.rs:432` → `fn hintable(p: &Probe, rules: Option<Id>, project_rules: &HashSet<Id>) -> bool`. The `n:` target is hintable if the probe is in Rules or the node is a project rule. The `project_rules` set is the ids of the `project_rule_notes` notes of each solution space of the database. It is collected once per run next to `rules` (:472).

### 7.3 `GET /index/status?only=rules`
- The solution is a `solution=<GUID>` request parameter (new, takes precedence over the heading) or `X-Zam-Solution` (`header_solution`, `api/index.rs:301`). The WebUI does not send the heading and takes the parameter.
- The `rules` object has a `project` field:

```json
{"rules": {"solution": "<GUID>|null", "count": 13, "l1_tokens": 1840, "warn_count": 10, "warn_tokens": 1500,
           "warning": "rules_heavy",
           "project": {"solution": "<GUID>", "count": 3, "l1_tokens": 410, "warn_count": 10,
                       "warn_tokens": 1500, "warning": null}}}
```

- `project` computes `async fn project_rules_of(db, space_id, guid, warn) -> Result<Value, StoreError>`: the `project_rule_notes` notes, L1 is `rule_l1(text, project_rule_rel(path))`. The `RULES_L1_CACHE` cache (:171) is keyed by solution space id.
- `warning: "rules_heavy"` is by the thresholds of the requesting user (`rules.warn_count`, `rules.warn_tokens`), separately for the project.
- Access is `space_scope(guid, Mode::Read)`. For a participant, the owner's database.
- `project: null` if there is no solution in the request, no access, the solution is outside the token scope, a read failure (WARN), or for an administrator without `X-Zam-User`. If there is no catalog, zeros.
- The full `/index/status` response uses the same `rules.project` field. `dbs[]` has no such field.

---

## 8. Candidates (controller decision, item 5)

### 8.1 Target
`works/rules.rs`:

```rust
/// Цель правила (M9.1, правила проекта §8.1): поле API `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RuleScope { #[default] All, Project }

/// Где лежат правила цели: Rules или каталог `rules/` своего решения.
#[derive(Debug, Clone)]
pub struct RuleTarget {
    pub scope: RuleScope,
    /// Пространство Rules или пространство решения — `proposals.space_id`.
    pub space: Id,
    /// GUID и имя решения (`Project`).
    pub solution: Option<(SolutionGuid, String)>,
}

impl RuleTarget {
    pub async fn all(db: &Db) -> Result<RuleTarget, StoreError>;
    /// Решение `guid` в **личной** базе `db`; в реестре с другим владельцем — `RuleError::ForeignSolution`
    /// (422), нет — `RuleError::NoSolution` (404).
    pub async fn project(st: &AppState, db: &Db, guid: &SolutionGuid) -> Result<RuleTarget, RuleError>;
    /// Цель предложения по его `space_id`.
    pub async fn of_space(db: &Db, space: Id) -> Result<RuleTarget, StoreError>;
    /// Путь узла по пути правила: `All` — тот же, `Project` — `rules/<path>`.
    pub fn node_path(&self, rule: &NodePath) -> NodePath;
    /// Адрес для текстов: `rules:/<path>` | `solution:/rules/<path>`.
    pub fn address(&self, rule: &str) -> String;
    /// Заметки цели с текстом текущей ревизии, по пути (обобщение `rule_notes`, :395).
    pub async fn notes(&self, db: &Db) -> Result<Vec<(Node, String)>, StoreError>;
}
```

- `space_id` proposals — the space of the goal: Rules or solution. The solution space is in the user's personal store.
- A scoped token (M8.2) sees and counts proposals of the spaces within its scope — `in_token_scope` (`api/proposals.rs:251`) and `ScopeFilter` work without changes.
- `RuleError` (`works/rules.rs:81`) — new variants with responses §8.2:
  - `SolutionRequired` — 400;
  - `NoSolution` — 404;
  - `ForeignSolution` — 422.

  For a night-work item, all three — item rejection with the same text.

### 8.2 `POST /proposals`
Body (`CreateBody`, `api/proposals.rs:284`, `deny_unknown_fields`) — new fields:
- `scope?: "all" | "project"` (`all` by default);
- `solution?: "<GUID>"` — the solution of goal `project`; if absent — `X-Zam-Solution`.

Solution:
- both absent — 400 `scope: project — укажите solution (GUID решения) или заголовок X-Zam-Solution`;
- solution not in the registry — 404;
- solution belongs to another user (not in the personal store) — 422 `правило проекта чужого решения пишет человек в WebUI`;
- solution outside the scope of the scoped token — 403 `/problems/token-scope` (`require_solution_in_scope`).

**Path** — `fn rule_path(raw: &str, scope: RuleScope) -> Result<NodePath, RuleError>` (generalization of `works/rules.rs:163`):

| `scope` | Accepted | Otherwise |
|---|---|---|
| `all` | `rules:/<path>`, `<path>` | 400, as currently |
| `project` | `solution:/rules/<path>`, `<GUID>:/rules/<path>` (same GUID as the goal), `<path>` | 400 `path: путь правила проекта — solution:/rules/<путь> или путь под rules/` |

The rule path is stored without `rules/`.

**Checks** — `check_candidate(st, db, owner, target: &RuleTarget, path, content, reason)` (:690) within the goal
(§8.3).

**Duplicate filtering.** `dedup_key`:
- for `all` — the previous `key_text(Rule, path, content)`;
- for `project` — `key_text(Rule, "<GUID>:/rules/<path>", content)`.

The same text in different goals — different proposals.

The response — as currently. 403 for a human — the text "the candidate is proposed by the agent; the human writes the rule themselves".

### 8.3 Checks within the goal
- `check_free(db, target, path)` — node `target.node_path(path)` in `target.space` is free. If occupied — 409 `code: path_taken`, address in the body — `target.address(path)`.
- `similar_rules`, `rules_all`, `overlapping_rules`, `rule_scores`, `rule_vector_scores` (:420-688) accept `&RuleTarget`: notes — `target.notes(db)`, vector filter — `space_ids: vec![target.space]`, and `Project` additionally has `path_prefix: Some("rules")` (`zam_index::VectorFilter::path_prefix`). Live ids — only notes of the target.
- `rules_tokens(db, target, add)` (:718) — the sum of the target's rule rows (rule path, `rule_l1`).
- The general rule and the project rule do not duplicate each other: the project rule refines the general one (clause 3 of the solution).

### 8.4 Card
`proposal_json` and `mark_*` (`api/proposals.rs:139-237`) — new fields in `type: rule`:
- `scope: "all" | "project"`;
- `solution: "<GUID>" | null`.

Both fields are derived from the `space_id` space view: the `list_spaces` directory of the database is read once per response and passed into `proposal_json`. The `space` field (target space id) is unchanged; the WebUI takes the project name from it. `GET /proposals/{id}` (:647): `rules_tokens {now, after}` and `overlap` — by target (`RuleTarget::of_space`). The address text in `overlap[].path` is the rule path.

### 8.5 Acceptance
`AcceptBody` (:707) — new fields:
- `scope?: "all" | "project"`;
- `solution?: "<GUID>"`.

Acceptance target:
- no fields — the proposal target;
- `scope: "all"` — Rules;
- `scope: "project"` without `solution` — the proposal solution; the `all` proposal — 400 `solution: укажите GUID своего решения`;
- `solution` of a foreign solution — 422 (text of §8.2).

Further:
- `rule_path(path, scope)`, mask (:808), `check_free` in the target;
- note — `create_note_in` (`nodes/write.rs:253`) in `space_scope(<GUID>|"rules", Mode::Write)`;
- revision message — `origin_message` (`works/rules.rs:740`), as it is now; if the path is occupied — 409 `path_taken` with the target address;
- `append_to` (`accept_rule_append`, :867) — the `n:<id>` note must be a target rule (in Rules or in `rules/` of its own target solution), otherwise 422 `append_to: такого правила нет в выбранной цели — выберите действующее правило`.

Response — `{proposal, note}`. `note.space` — the target space.

**Changing the target on acceptance.** The `space_id` of the proposal is replaced with the space of the new target in the same solution entry: `zam_store::proposals::Decision` (`zam-store/src/proposals.rs:452`) receives the `space: Option<Id>` field, `None` — unchanged. The card (`scope`, `solution`) and the link to the note after acceptance show where the rule went.

### 8.6 MCP
`memory_write … candidate` (`mcp/tools.rs:1600`):
- `candidate: {reason, basis?, scope?: "all" | "project"}`.
- No `scope` — the target is taken from the path form: `solution:/rules/…` and `<GUID>:/rules/…` — `project`, otherwise `all`.
- `scope` and the path diverge (`all` and `solution:/…`, `project` and `rules:/…`) — `candidate.scope: project — путь solution:/rules/<путь>; all — rules:/<путь>` argument error.
- In `project`, `scope: "project"` and `solution` (the GUID of the path or `X-Zam-Solution`) go into the `POST /proposals` body.
- Response: `Кандидат в правила проекта o:<id> solution:/rules/<путь> — решает человек (WebUI «Предложения»); свои — GET /proposals?author=me`.
- Schema (:295):
  - description `candidate`, up to 300 characters: `кандидат в правила вместо записи: scope all — Rules (path rules:/<путь>), project — правила проекта (path solution:/rules/<путь>); content до 200 токенов, без URL и блоков кода; reason 20–2000 символов; решает человек`;
  - property `scope` `{"type": "string", "enum": ["all", "project"]}`.
- The description of tool `memory_write` (:115-119) does not change: the limit is 300 characters (`tests/mcp.rs:153`).
- `reason` without a value — `candidate.reason: почему это правило для всех проектов или для этого проекта`.

### 8.7 CLI
`crates/zam-cli/src/cmd/rules.rs`, `main.rs` (`RulesCmd::Candidate`):
- `zam rules candidate <path> --file F --reason R [--basis ID]… [--project]`;
- `--project` — `scope: "project"`, `solution` — `solution_guid(ctx, None)` (`crates/zam-cli/src/cmd/mod.rs:459`):
  no `solution.toml` — code 1 (`EXIT_CONFIG`) with the previous text "solution not set: --solution GUID or .zeroaimemory/solution.toml in the current directory or above";
- path — `rules:/<path>` and `<path>` without `--project`; `solution:/rules/<path>`, `<GUID>:/rules/<path>` and `<path>` with it;
- the old server responds to the unknown field `scope` with a body parsing error. `old_server(ctx, e, &[400, 422], "project_rules", …)` (`crates/zam-cli/src/cmd/mod.rs:448`) checks the flag in `/health`; if the flag is missing — code 1 (`EXIT_CONFIG`) `сервер не поддерживает правила проекта: обновите zam-server до 0.0.36-m9.1 или новее`;
- the success line — `o:<id> — кандидат в правила проекта solution:/rules/<путь>: решает человек (WebUI «Предложения»)`;
- `zam rules candidates` — the address from the `scope` card: `rules:/<path>` or `<GUID>:/rules/<path>`.

### 8.8 Nighttime work of `rules`
- **Sources** (`collect`, :820) — unchanged. For a source from the solution, send the `project: <solution-name>` signal (the `project: …` line of the packet entry, `works/package.rs:105-108`).
- **Instruction** (`INSTRUCTION_RU/EN`, lines 756–777). For content specific to one project, propose `project` as the target. Decisions about product behavior remain `skip`. See the text below. The limit is 300 tokens (test `instruction_within_budget`, line 1304). Keep the test phrases at lines 1297–1299, “разрабатываемого продукта”, “уже покрыто” and “product being built”. If necessary, shorten the example in both languages to “Taking keys from Vault is a product decision. Only look up secrets through the vault is an agent rule.”

  RU:
  > For each entry, decide whether it contains an agent work rule — agent behavior, not a product fact. A decision about
  > the behavior of the product being built is ineligible. Return {n, skip}. For example, “the program reads keys from Vault and waits if it
  > is unavailable” is a product decision. “Look up secrets only through the vault” is an agent rule. For accepted candidates, return {n, rule:
  > {path, title, content, scope}, reason}: scope "all" means the rule is valid in any project, "project" means only in
  > the project of the entry (it has a "project: <name>" line); path — a free path among the goal's rules (segments separated by
  > "/"), title — a short rule name, content — imperative, up to 200 tokens, without URLs and code blocks, and for "all" — also
  > without project paths; reason — why the rule applies to all projects or to this project (20–2000 characters). Entry
  > n="0" — the active rules (Rules and project rules: path and L0), there is no summary for it: if the rule is already covered — skip
  > with the path, if it overlaps — name it in reason. The summary does not change memory: a human accepts the candidate.

  EN:
  > For each record decide whether it holds an agent working rule — the agent's behaviour, not a product fact. A
  > decision about the behaviour of the product being built is not a candidate: {n, skip}. Example: “the program
  > reads keys from Vault and waits when it is down” is a product decision; “do not look for secrets around the
  > vault” is an agent rule. Yes — {n, rule: {path, title, content, scope}, reason}: scope "all" — the rule holds in
  > any project, "project" — only in the record's project (it has the line “project: <name>”); path — a free path
  > among the target's rules (segments joined by “/”), title — a short rule name, content — imperative, up to 200
  > tokens, without URLs and code blocks, for "all" also without project paths; reason — why it is a rule for all
  > projects or for this project (20–2000 characters). Record n="0" lists the current rules (Rules and project
  > rules: path and L0) and takes no result: already covered — skip naming it, overlapping — name it in reason. The
  > result does not change memory: a human accepts the candidate.

- **Schema** (`SCHEMA`, :779): `{"items": [{"n": 1, "rule": {"path": "…", "title": "…", "content": "…", "scope": "all|project"}, "reason": "…"}], "skip": "<reason>"?}`.
- **Context** `n="0"` (`context`, :935) → `context(db, rules: Id, projects: &[(Id, String)], budget)`:
  - after the notes — Rules, the rules of solutions whose sources are in the package, as lines
    `- проект «<имя>»: <путь правила> — <L0>`;
  - the same write limit (`min(budget/4, 1500)`) and order: first the paths, the tail — `- ещё правил: N`, then L0;
  - the entry header — "Active rules (Rules and project rules) — do not repeat them (there is no lead-in for this entry)".
  - correction 2026-12-08, M9.1 T14: the entry contains at most 50 rule lines in total (`RULES_TITLES_MAX`, shared with Rules), and
    up to 25 of them are guaranteed for project rules; free space on one side is taken by the other. Those that did not fit into the list — in the same
    tail: "N more rules".
- **Item check** (`accept`, :1041):
  - no `rule.scope` — `all`; not `all`/`project` — rejection `scope: all или project`;
  - `project` whose source is not from a solution — rejection `scope project — только у записи решения (строка project:)`;
  - the `project` target — the source's solution (`zam_store::works::ref_spaces`);
  - `check_candidate` — with a target, "the same path in the result" — by the pair (target, path).
- **Write** — `zam_store::works::ItemWrite::Rule` (`zam-store/src/works.rs:581`) receives the `space: Option<Id>` field: `None` — the workspace (Rules), `Some` — the solution. In `finish` (:704-729) — `NewProposal { space: space.unwrap_or(w.space_id), … }`. `dedup_key` — the former `key_source` (the source is offered once, to any target).

### 8.9 "Explain"
`works/explain.rs`:
- the default buttons (:136) for the `project` target: "Add to project rules" — "the rule will be in every session of the project «<name>»"; "Do not add" — "project rules are not changed; the source will not be offered again";
- the explanation text (:533-560): `Объяснение кандидата в правила проекта «<имя>»: solution:/rules/<путь>`, the `Правила проекта в каждой сессии проекта: сейчас ~{now} токенов, с правилом ~{after}` line;
- `rules_tokens` and `overlapping_rules` — per target.

### 8.10 Counters
`GET /proposals/counts` → `{rules, tidy}` (:461): `rules` — open candidates of both targets. The limit of open `PROPOSALS_OPEN_MAX = 50` is shared. The meaning of the numbers does not change.

---

## 9. Moving a rule (controller decision, item 6)

**Route** — `POST /api/v1/nodes/{id}/rule-move`, body `{to: "all" | "project", solution?: "<GUID>", path?: "<rule-path>"}`, in `memory_routes`.

**Who:** only a human — a WebUI session or an administrator with `X-Zam-User`. For a token — 403 `перенос правила — только человек в WebUI`.

**Source** — a live note in the user's personal base:
- in Rules (then `to: "project"`);
- or under `rules/` of their own solution (then `to: "all"` or `"project"` of another of their own solutions).

**Purpose:**
- `to: "project"` — `solution` is required (GUID of your own solution).
- `path` by default — the path of the source rule.

**Responses:**

| Case | Response |
|---|---|
| success | 200 `{node: <Node новой заметки>, from: "n:<id источника>"}` |
| source — a folder, deleted, not a rule | 422 `переносится живая заметка правила: Rules или rules/ своего решения` |
| source or purpose in someone else's solution | 422 `перенос правила — только в своей базе: Rules и свои решения` |
| purpose matches the source | 422 `правило уже в этой цели` |
| the source has attachments | 422 `у правила есть вложения — перенесите их вручную` |
| The migration target was removed between the check and the write. | 422 `цель переноса удалена — выберите другую цель` (amendment 2026-12-08, M9.1 T14). |
| path occupied | 409 `{code: "path_taken", path: "<address>", node: "n:<id>"}`, `путь <адрес> уже занят заметкой n:<id> — передайте другой path` |
| No `solution` on `to: project`. | 400 `solution: GUID своего решения` |
| the source's text was not accepted by the store (for example, an unknown `certainty:` in the frontmatter) | 422 with the store text (amendment 2026-12-08, M9.1 T14). |
| Solution `solution` does not exist. | 404 (amendment 2026-12-08, M9.1 T14). |
| `solution` at `to: all` | 400 `solution — только у to: project` (amendment 2026-12-08, M9.1 T14). |
| The GUID in `path` (`<GUID>:/rules/…`) is not the target solution. | 400 `path: решение пути <GUID> — не решение цели <GUID>` (amendment 2026-12-08, M9.1 T14). |

**Write** — in a single writer transaction, new `zam-store/src/nodes/tree_ops.rs` feature:

```rust
/// Перенос заметки в другое пространство той же базы: новая заметка `dst_path` с текстом текущей
/// ревизии источника (ревизия 1, сообщение `a.message`) и мягкое удаление источника (как
/// `delete_node`: в корзину вместе с историей и связями). Путь занят — `Conflict`.
pub async fn relocate_note(db: &Db, src: Id, dst_space: Id, dst_path: NodePath, a: Attribution)
    -> Result<Node, StoreError>;
```

- The revision message of the new note is `перенесено из <адрес источника> (n:<id>)`.
- Reliability and frontmatter live in the text and are migrated along with it.
- Edges and history stay with the source in the trash. "Restore" brings it back.
- Then:
  - `render_gen.bump_space` of both spaces.
  - `index.notify`, `docs.notify`;
  - `rule.move {from: "n:<id>", to: "n:<id>", from_space, to_space}` audit without text.

---

## 10. WebUI (controller solution, item 7)

Everything new is behind `hasFeature('project_rules')`. Without the flag, the tree and pages remain as before.

### 10.1 Tree (`web/src/components/Tree.svelte`)
- For every solution, both your own and others', the first item under the solution line (before the journals) is a "Rules" line:
  - `rules` icon, same as for personal Rules.
  - `title` — "Project rules: at the start of every session of this project".
  - Expansion shows nodes under path `rules` via `nodeList`.
  - Folder `rules` does not exist (404 tree) — the list is empty, "Empty", not an error.
- Context menu of the "Rules" row of the solution:
  - "New rule" — `askCreate` with base `rules`, creates `rules/<name>`. The folder is created by the server.
  - Only with `canWrite`. For participant `ro` there is no menu.
- "Many rules" banner at the "Rules" row of the solution:
  - Data — `rulesStatus(uid, guid)` → `rules.project` when the solution is expanded.
  - Text in `title` and in the note under the row — `projectRulesHeavyText(r)`: "There are many project rules: N, L1 total ≈ T
    tokens — the digest of each session of the project outputs them beyond the budget. The threshold is C rules or K tokens: merge or
    shorten the rules or raise the threshold." and a "Settings" link (`rulesSettingsHref`).
  - Re-read after a write to `rules/…` of this solution (as with :200-201).
- The root node list of the solution does not show folder `rules` (filter in `nodeList` at the root of the solution space). The note with path `rules` remains in the list.

### 10.2 "Proposals → Rules" (`web/src/routes/Proposals.svelte`)
- List row and card — target: "Global (Rules)" or "Project «<name>»" (name — `projectName(card.space)`).
- Solution button — "Add to Rules" or "Add to project rules": `ruleButtons(tokens, scope, name)` (`web/src/lib/tidyCard.ts:609`). For a project — "the rule will be in every session of project «<name>»".
- Token row — `rulesTokensText(t, scope)` (`web/src/lib/worksText.ts:708`): "Rules in every session: …" or "Project rules in every session of the project: …".
- Acceptance window (:957-990): "Where" field — `<select>`:
  - "Global (Rules) — for all projects".
  - "Project «<name>»" — for each of your own solutions (`listSpaces` of the user).
  - By default — the target of the proposal.
  - Changing the target sends `scope` and `solution` (`acceptProposal`, `web/src/lib/worksApi.ts:553`).
  - "Append to «…»" — only the rules of the proposal target (window without target selection).
- Links to notes (`noteHref`, :576) — by target: `space: 'rules'` or solution GUID.
- The texts "Added to Rules: rules:/…" — per target: "Added to project rules: solution:/rules/…".

### 10.3 Rule note (`web/src/components/DocView.svelte:344-346`)
Next to "Export…" and "Edit" — for a note of your own store when `canWrite`:
- In Rules — "To project…": a window for selecting your own solution and path (the same one by default).
- Under `rules/` of your own solution — "To shared": confirmation "Move the rule to Rules? It will be present in every session of all your projects. The source will go to the trash.".

After 200 — move on to a new note, `role="status"` status "Rule moved: <address>". 409 — the server text and the path field for editing.

### 10.4 Miscellaneous
- `web/src/components/SessionsView.svelte:68-82` (`EVENT_TITLE`) — `project_rules: 'правила проекта (резерв дайджеста и восстановления)'` after `rules`.
- `web/src/routes/AgentSetup.svelte` (threshold block, `#rules`) — the line "Thresholds apply to Rules and separately to the rules of each project".
- `web/src/lib/api.ts`:
  - `RulesStatus.project?: RulesStatus | null`;
  - `rulesStatus(user?, solution?)` — `index/status?only=rules&solution=…`;
  - `ruleMove(id, body)`;
  - `projectRulesHeavyText`.
- New `web/src/lib/projectRules.ts`:
  - `PROJECT_RULES_DIR = 'rules'`;
  - `isProjectRulePath(path)`;
  - `ruleTargetLabel(scope, name)`;
  - `ruleAddress(scope, path)`;
  - `rootWithoutRules(nodes)`.

---

## 11. Agent protocol and documents (controller solution, item 8)

### 11.1 `zam guide` protocol
`agent_setup/guide.ru.md` and `guide.en.md`, the texts are synchronized.

**"Proactive recall"**, after the "Rules" item (`guide.ru.md:233`):
> - **Project rules** (`### Правила проекта`, right after `### Правила`) — the rules of the current solution from its catalog
>   `rules/` (address `solution:/rules/<path>`): the same lines and the same abbreviation; they refine the shared rules, and in
>   case of a contradiction the project rule applies. "not shown — project rules: N" — the rest are in
>   `memory_tree solution:/rules`. In the package to the subagent — as L0 lines.

**"Rules candidates"** (:248-258):
- In the "When" item — "…and it is not in Rules. A rule of this project only is a candidate for project rules (below)".
- A new item after "How":
  > - **Rule for one project** — `memory_write {path: "solution:/rules/<path>", content, candidate: {reason,
  >   scope: "project"}}`; CLI — `zam rules candidate <path> --project …`; REST — `POST /proposals {…, scope:
  >   "project", solution?}`. Only the current solution is allowed. Other solutions return 422 and require a human to write the project rule
  >   in WebUI. Paths, near-duplicates, and intersections are checked among the project's rules. `reason` — why the rule is for this
  >   of the project.
- The item "Write to Rules without permission" is supplemented: "…; writing to the `rules/` solution likewise: 403 with a hint for the candidate
  `scope: "project"`».

**"Internal operations → View quality"** (:150): "…candidate for Rules — a rule for all projects…; a rule only for the project's write entry (line `project:`) — `scope: "project"`".

**"Spaces"** (:262): "…; project rules — the `rules/` solution directory: read at the start of each project session, written by a human (the agent — with the same permission as for Rules)".

The English text is a verbatim translation of the same items in the same places `guide.en.md`.

### 11.2 Instruction block
Unchanged — open question §19 item 1, recommendation.

### 11.3 Documents
- **Specification** `docs/specs/2026-10-17-zeroaimemory-tz.md`:
  - §7.1 — the "Project rules" row in the spaces table.
  - §7.15 "Candidates for Rules" — the `scope` purpose, project rules, nightly operation.
  - §10.3 — the `### Правила проекта` section, reserve, `project_rules` accounting.
  - §15.1 — tree: the "Rules" item for the solution.
- **`docs/api-compat.md`:**
  - `project_rules` indicator.
  - Write denial (§5.2).
  - `/read solution:`;
  - `index/status` `rules.project`;
  - `/recall` `project_rules_tokens` fields, `project_rules` event.
  - `POST /proposals` `scope`/`solution`, card, `accept`.
  - `rule-move`;
  - MCP `candidate.scope`.
- **`docs/features.md`** — project rules in the "Notes", "Startup digest", and "Candidates for Rules" sections.
- **`docs/cli-reference.md`** — `zam rules candidate --project`, `project_rules` row for `zam sessions tokens`.
- **`README.md`** — the "Project rules" row of the spaces table (:143) and the WebUI paragraph.
- **CHANGELOG** (via the memory journal) and **`deploy/README-install.md`** — the existing root `rules/` becomes project rules (§4.4).

Reference sections — current behavior only, history goes in CHANGELOG (owner rule n:01M8H77YKAEZT80FVVKEX4KKCZ).

---

## 12. API — summary

| Request | New |
|---|---|
| `GET /health` | `features` += `project_rules` (append to the end of the list) |
| `POST /nodes`, `PUT/PATCH/DELETE /nodes/{id}`, `…/move`, `…/restore`, `…/revert`, `POST /blobs`, `DELETE …/attachments/…`, `POST /cache/{id}/promote`, `…/docs/import/commit`, `POST /edges`, `DELETE /edges/{id}` | 403 `PROJECT_RULES_WRITE_DENIED(_MEMBER)` for `rules/…` of a solution by a token without the flag |
| `POST /spaces/{space}/import` | `rules: …` conflicts in the final result of the task |
| `POST /read` | `solution:/<path>` — solution from `X-Zam-Solution` |
| `POST /recall` | `### Правила проекта` section, `project_rules_tokens` field, `project_rules` event |
| `GET /index/status?only=rules[&solution=]` | `rules.project` |
| `POST /proposals` | `scope`, `solution` |
| `GET /proposals`, `GET /proposals/{id}` | `scope`, `solution`, `rules_tokens`, `overlap` — by target |
| `POST /proposals/{id}/accept` | `scope`, `solution` |
| `POST /nodes/{id}/rule-move` | New route (§9) |
| MCP `memory_write` | `candidate.scope` |
| CLI | `zam rules candidate --project` |

---

## 13. Compatibility

- **Old clients** (hooks, CLI, MCP of previous versions) with a new server:
  - The digest receives one more section — text.
  - The `project_rules_tokens` field and the `project_rules` event are added, and existing fields do not change their meaning.
  - The `/read`, `/index/status`, and `/proposals` strings remain the same, with new fields on top.
- **New CLI with an old server:** `--project` → 400 «unknown field scope» → message §8.7. Everything else works as before.
- **WebUI** — the same version as the server. Without the `project_rules` flag, the new elements are absent.
- **Existing data** — §4.4. An agent that wrote solutions into `rules/…` without the flag gets a 403 with a hint about the candidate after the update. This behavior is intentional and is documented in the CHANGELOG.
- **Proposals from previous versions** — `space_id` = Rules, `scope: "all"`: unchanged.
- **Export and import** — the format is the same. Importing an old archive with `rules/` by a token without the flag produces conflicts §5.4, and a WebUI session works as before.
- **xtask eval** (`xtask/src/eval/sessions.rs:859-880`) assigns `### Правила проекта` to the `rules` class based on the beginning of the header — no edits are needed.

---

## 14. Security

**Invariant:** anything the digest reads as a project rule is protected from writes by the agent. Both places refer to the same `is_project_rules_path`, so a name with different casing, a space, or a similar-looking letter is not a project rule and does not end up in the digest.

**Bypassing the ban for the agent** is closed at every point in §5.3:
- Writing a node by id — in one place (`node_scope` at `Mode::Write`): edit, replace, delete, restore, rollback, attachments, edge from a rule.
- Paths specified by the request — in the handler: create, move into a directory and out of it (both sides), promote, `doc_import` (folder and file path), archive import (every node of the plan).
- The `rules` folder itself is a path: `rules` — the agent does not create, delete, or rename the directory.

**Where the agent writes:** a `rw` participant with the `rules.agent_write = true` flag edits the owner's project rules — the flag is server-side, as with Rules. This is specified in §5.1.

**Secrets:**
- L1 and L0 of project rules are masked in the digest, in the subagent package, and in the status, as with Rules (`rule_l1`, `mask_text`);
- a candidate with the `‹secret›` mask is not accepted (`check_candidate`), acceptance with a mask returns 422;
- transfer copies the text as-is (a human performs it, the values are in their store).

**Cross-tenant leaks:**
- a candidate into another solution is impossible (422): proposals are stored in the personal store and are not written to another store;
- `index/status` of another solution — per `space_scope(Mode::Read)`, out of scope — `project: null` without distinguishing "no solution" from "no access".

**Human:** transfer and acceptance — WebUI session only, audit without text.

---

## 15. Token consumption

- **Digest:** the project rules section is a reserve beyond `digest_tokens`. Each rule takes a `<путь> [надёжность] n:<id>` line (~15 tokens) and text up to 200. The heading and description line take ~20 tokens, only when rules are present.
- **Worst case** — a second reserve up to `rules_tokens_max()` (4000 tokens by default). The agent channel limit (Claude Code 9000 characters, Codex 7500 bytes) still governs the entire output: below it, rules from both sections are truncated according to the common priority (§6.3).
- **Expected:** 3–5 project rules of 50–150 tokens each — 200–700 tokens per project session. Transferring rules from one project's Rules into project rules **reduces** consumption in other projects.
- **Query hint:** +0 calls — project rules are already included in the solution search results.
- **Subagent package:** L0 lines within the `brief_tokens` budget, +~20 tokens for the heading when rules are present.
- **Measurement:** `session_tokens` `project_rules` (§6.4), the "Sessions" page, `zam sessions tokens`.
- **Warning threshold:** `rules_heavy` for a project shows the owner that there are too many rules.

---

## 16. Solutions and rejected options

1. **Structure — a `rules/` directory in the solution** — solution of controller i:01M98VD1HBEX3VKSFF1V79JGT4. **Rejected:**
   - a new space type — migration with a `spaces` rebuild and extension of the participant access model;
   - project rules in personal Rules — not visible to participants and not exported with the solution.
2. **Entry validation by id — in `node_scope`, not in each handler** **[author's solution]**.
   - **Pro:** a single point covers eight routes and all future ones that go through `node_scope(Mode::Write)`.
   - **Rejected** validation in every handler: skipping one creates a bypass.
3. **Shared priority of two sections under the channel limit — `rule_order` by union** **[author's decision]**.
   - **In favor:** "the same `rule_order` order" (item 3 of the controller's decision): the project's `axiom` takes precedence over the shared `hypothesis`.
   - **Rejected:**
     - "reduce the project first" loses the project owner's decisions.
     - "reduce the shared ones first" loses the owner's principles in favor of project notes.
4. **Track as a separate `project_rules` event and `project_rules_tokens` field** **[author's decision]**.
   - **In favor:**
     - The function's cost is visible in "Sessions" and `zam sessions tokens` without parsing the text.
     - The event and field are added — old readers display the unknown event as-is.
       (`web/src/components/SessionsView.svelte:67`, `crates/zam-cli/src/cmd/sessions.rs:35`);
     - `rules` does not change the meaning.
   - **Rejected** summing in `rules`: it would conflate two reserves, and the function's cost is determined from text only.
5. **Limits and thresholds — the same user settings, configured separately for each section** **[author's decision]**: "their own limits … like `rules_max()`/`rules_tokens_max()`" — the same formula, a separate counter.
   - **Rejected** new `project_rules.warn_*` settings: the user manages the threshold in one place.
   - **Revisit** if the owner requests separate project thresholds.
6. **The proposal's goal — its `space_id`, without a new column** **[author's decision]**: the space unambiguously defines the goal, no migration is needed.
7. **Move — a new note and the source to trash**, in a single transaction **[author's decision]**.
   - **Rejected** cross-space node move with history: history, chunks, points, edges, and `context_prefix`
     are bound to the space — the scope and risk are disproportionate.
   - "With history": the history stays with the source in trash and is restored along with it.
8. **Path in the digest line — without `rules/`** **[author's decision]**: saves tokens, reads as a path in Rules; the address is `n:<id>`.
9. **`api/similar` is not changed** **[author's decision]**: project rules are already included in candidates as decision record note entries. A separate "project rule" class in the response is a new form with no consumer.
10. **Archive import rejection — per-file conflicts, not a blanket 403 for the entire task** **[author's decision]**: the same way as a rejection
    on a secret (`reject_secret_items`). The rest of the archive content is written.

---

## 17. Validation

Validation order is the decision of owner i:01M94M5NESE5F8JHQN81NC8FFY: tests are written alongside the implementation and run in the "Validation" stage (task 14).

### 17.1 Unit
- `zam_core::space`: `is_project_rules_path` — `rules` and `rules/a` — yes; `Rules/a`, `rules-old/a`, `a/rules/b`, `правила/a` — no; `project_rule_rel("rules/a/b") == Some("a/b")`, `project_rule_rel("rules") == None`.
- `api/scope.rs`: `guard_project_rules` is the §5.1 table without the server (principal, space kind, path, flag, role).
- `recall/mod.rs`:
  - `arrange` — rows after the rules go after the last of the rule sections. Without a project section, keep as is.
  - `RulesFit` — common priority: the project `axiom` is shortened after the common `hypothesis`.
  - `project_rules_hidden_line(2)` — exact row.
- `check/run.rs`: `hintable` with `project_rules`.
- `works/rules.rs`:
  - `rule_path(raw, scope)` — the §8.2 table.
  - `RuleTarget::node_path` and `address`;
  - Instructions within the 300-token limit, test phrases in place.
  - `SCHEMA` contains `"scope"`.
- `zam-store`:
  - `project_rule_notes` — no folders, `rules` note, nested.
  - `relocate_note` — path occupied → `Conflict` unchanged, success → source in the trash.
- `zam-cli`:
  - `rules::rule_path` with `--project`.
  - `ORDER` in `cmd/sessions.rs` contains `project_rules` after `rules`.

### 17.2 Integration (server)
- **Access** (`tests/project_rules_access.rs`): each §5.3 endpoint by token without the flag — 403 and text; with the flag — success; human — success; `rw` participant (token) — `_MEMBER` text; `ro` participant (human) — 403; other folders — 201; archive import — conflicts; `/read solution:/rules/x`; `index/status` `rules.project`; `project_rules` indicator.
- **Digest** (`tests/project_rules_recall.rs`): section and row, order; no rules — no section; `### Решение` without `rules/`; reserve under a small budget; `project_rules_tokens` and event; items not shown beyond `RULES_MAX`; common shortening under `output_limit`; `rules_in_budget`; restoration; `brief`; participant; hint for the query.
- **Candidates and transfer** (`tests/project_rules_proposals.rs`): creation, path forms, another solution, no solution, duplicates and paths within the target, two proposals in two targets, acceptance, target change, `append_to`, card, MCP, nightly run, explanation, `rule-move` in all §9 cases.
- **CLI** (`crates/zam-cli/tests/rules.rs`): `zam rules candidate --project`, old server.

### 17.3 WebUI
- `web/test/projectRules.test.ts` — `projectRules.ts` functions, `ruleButtons` and `rulesTokensText` with a target.
- e2e `web/e2e/project-rules.spec.ts`:
  - Tree: "Rules" first, empty, "New rule", root without `rules`.
  - Banner at threshold 1.
  - Proposals: target visible, target change on acceptance, link.
  - Transfer "To project…" and "To common".
  - `ro` participant sees "Rules" without the menu.

### 17.4 Live verification (task 14)
- In the ZeroAIMemory solution, a person moves `правила/` to `rules/`.
- A new Claude Code and Codex session — the `### Правила проекта` section in the digest, an explanatory line, `project_rules` under "Sessions".
- An agent write to `solution:/rules/x` — 403 with a hint; the `scope: "project"` candidate — under "Proposals" with the target "Project «ZeroAIMemory»".

---

## 18. Implementation tasks and scope

Volume — lines of code and tests, tests ≈ 40 %.

| № | Primary | Depends on | Scope, thousand lines |
|---|---|---|---|
| 16 | Server: `zam_core::space`, `project_rule_notes`, `guard_project_rules` at all write points (§5), `/read solution:`, `index/status` `rules.project`, the `project_rules` flag | 7 (position of the flag in `FEATURES`) | 1,3 |
| 17 | Digest, restoration, `brief`: section, two backups, shared priority, accounting; `### Решение`; hint for the request; nightly check; `zam sessions tokens`; the `zam guide` protocol — "Proactive recall", "Spaces" | 16 | 1,5 |
| 18 | Candidates: `RuleTarget`, REST, card, acceptance, MCP, CLI, nightly work, "Explain"; the `rule-move` and `relocate_note` move; the `zam guide` protocol — "Candidates for Rules", "View quality" | 16 | 1,9 |
| 19 | WebUI: tree, tiles, "Proposals", move, "Sessions", "Agent connection"; unit and e2e | 16–18 | 1,2 |

Total — about 5.9 thousand lines. Execution order — after task 13: T16 → T17 → T18 → T19 → T14 → T15.

---

## 19. Open questions for the controller

1. **The agent instruction block does not change.**
   - **Why.** The worst case for the v11 block test is 497 tokens in ru and 495 in en against a limit of 500
     (`tests/agent_setup.rs:139-143`). Substituting `{rules}` (`agent_setup/templates.rs:111-114`, "General rules — in
     Rules.") exists only with `rules.agent_write = true`. Any mention of project rules costs about 10 tokens: the test
     will exceed the limit. Compressing other lines means a new version of the block, v12: a reminder about the outdated block in all
     projects and `zam init` for everyone.
   - **Where the agent learns about project rules without the block:** the explanatory line under the digest heading (§6.1), the
     write-rejection text (§5.2), the `zam guide` protocol (§11.1).
   - **Options:**
     - A — do not change the block **(recommendation)**;
     - B — substitute "General rules — in Rules, project rules — in solution:/rules/." and compress another line, block
       v12.
   - **Controller decision (2026-12-07): A.** The v11 block does not change; the agent learns about project rules from the line
     Section notes, rejection text, and `zam guide`. Revisit in the next release of the block for a different reason.
2. **Solution pitfalls and techniques — sources for `rules` nightly work.**
   - **Currently** `gotcha | pattern` are drawn only from Knowledge (`source_kind`, `works/rules.rs:808-814`): "pitfall of
     a solution — a project fact." For the `project` purpose, such a pitfall (`useful ≥ 2` or `opened ≥ 3`) is a natural
     candidate for a project rule. This changes the volume of nightly candidates, hence the question.
   - **Options:**
     - A — take them, but only for the `project` purpose, rejecting `all` elements from that source;
     - B — keep the sources unchanged, `project` purpose — only for axiom-solution decisions (as in §8.8)
       **(recommendation for 0.0.36: smaller volume and risk; A — in the next release after measurement)**.
   - **Controller decision (2026-12-07): B.** In 0.0.36 the nightly work sources remain unchanged; option A — as a separate
     idea after measuring candidate quality (w:01M98KBK0QE7CTRE328KW37H1F).
