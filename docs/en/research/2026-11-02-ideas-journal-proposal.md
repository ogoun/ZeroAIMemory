# "Ideas" journal: the user's concepts that the agent offers to implement

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-02-ideas-journal-proposal.md)

**Status:** owner's responses received 2026-11-04 (section 6). Stage M5.7. Owner's idea — 2026-11-02, elaboration — implementer.

## 1. Owner's idea

> "In the shared sections, add a catalog — Tasks, or Plans. Where the user can record their ideas for implementation. Proactive agents will be able to read these plans and offer to start implementing them."

## 2. What already exists and how this differs

- **"Tasks" (`task`, specification §7.8, M4.5).** This is a working journal: plan, `next_step`, session capture, `in_progress`/`blocked`. A task is something already decided to be done. An idea is something a person wants but has not started yet: it has no `next_step` and no capture, and working on it without the person's consent is not allowed.
- **"Questions" (`question`, §7.9).** This is the "agent asked — person answered" mechanism. It is convenient to use for offering to start work.
- **Proactive recall (§10).** Startup digest and triggers. Through them an idea reaches the agent.

Conclusion: a **separate "Ideas" journal (`idea`)** is needed on top of the already existing mechanisms. A new status inside "Tasks" does not work: two different entities would get mixed, and the digest and task capture rules would have to be loaded with exceptions.

## 3. Proposed model (implementer's draft)

- **Where it lives.** In the solution (ideas for a project) and in Knowledge (general ideas without a project). This is the "shared section" from the owner's wording. In the WebUI tree — a pinned journal next to "Tasks". The link is `d:<id>` (choose the final prefix during planning).
- **Entry.** `title`. `body` — the concept in free-form Markdown. `data: {priority: low|normal|high, horizon?: дата «не раньше», links ≤ 50}`. Tags and `area` — same as journal entries.
- **Who writes.** The person writes in the WebUI. The agent writes only on the person's dictation: in chat it says "record the idea …" — the same way as `axiom` (§7.5). The agent formats its own thoughts as `question` or `insight`, not as a person's idea.
- **Statuses.** `new` → `proposed` (agent offered to start) → `accepted` (task created) | `deferred` (before the date) | `declined`. `done` is set when the linked task is closed. In `accepted` the idea transitions in a single transaction: a `task` is created with a `derived_from` edge to the idea, and the idea receives `data.task_id`.
- **How the agent offers.**
  1. The startup digest gets a `### Идеи` section: up to 3 ideas from the solution in `new` by priority and freshness. A line of the form `ZeroAIMemory: идея «<заголовок>» — d:<id>`.
  2. By meaning: `/recall` surfaces an idea close to the current work (vector search, the same threshold as hints).
  3. The offer is formatted as a `question` with the options "start / postpone / decline". The answer in the WebUI or in chat moves the idea to the required status. Without the person's answer the agent does not start implementation (rule of the instruction block).
- **Against being intrusive.** One idea is shown to a session once (`session_seen`). After `declined` the idea is never offered again. `deferred` stays silent until `horizon`. Search is disabled by the `ideas.proactive` setting, like the other kinds of proactive recall (§10).
- **API.** `memory_log kind=idea`. `memory_update_entry action=status`. CLI `zam idea list|new|accept|defer|decline`. WebUI "Ideas" page with a list, filters, and "Start" and "Postpone" buttons.

## 4. Place in the plan

A separate small stage **M5.7 "Ideas"** after M5.6 "Code map". Estimate — about a day: journal model, transitions, digest, WebUI page. The task, question, and digest mechanisms already exist. The current stage M5.5 is not touched.

## 5. Questions to the owner

1. A separate "Ideas" journal (recommended) or an "idea" status inside "Tasks"?
2. Where should ideas live: in both the solution and Knowledge (recommended), or in only one place?
3. How persistently should the agent suggest them: only in the startup digest, or also based on the context of the current work (both recommended, shown once per session)?
4. Can the agent record ideas on its own (for example, from deferred review comments), tagged "from agent," or only when dictated by a person?
5. Timeline: stage M5.7 after "Code Map" (recommended) or earlier?

## 6. Owner responses (2026-11-04)

1. A separate "Ideas" journal (kind=idea) — A. On accepted, a task is created with a derived_from edge.
2. Where to store — A: both in the solution (project-level; the agent suggests them within that project) and in Knowledge (general; visible in WebUI and search, the agent does not suggest them on its own unless there is an explicit connection to the current work or upon request).
3. Persistence — A: digest (### Ideas, up to 3) + contextual via /recall. Once per session, declined ideas are not suggested again, deferred ideas stay silent until horizon. Toggle: ideas.proactive. A suggestion is a question with options to start/defer/decline. Without a response, the agent does not start.
4. The agent can record its own ideas. The user chose option A (the Cyrillic letter Ef is on the A key). Mark these ideas as “from the agent” and give them a separate WebUI filter. Omit them from the digest and /recall. Add an “Adopt as my own” button.
5. Timeline — A: M5.7 "Ideas" immediately, before M6, branch m5.7-ideas, version 0.0.10-m5.7. M6 becomes 0.0.11-m6 (changes response 23 for M6).
