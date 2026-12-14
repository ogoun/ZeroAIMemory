//! Правила проекта в `POST /recall` (M9.1, правила проекта §6, §7.1, §11.1, §17.2): раздел
//! `### Правила проекта` дайджеста, пакета восстановления и `brief` — сразу за `### Правила`, со
//! строкой пояснения; резерв сверх бюджета и поле `project_rules_tokens`; событие учёта
//! `project_rules`; общий приоритет правил обоих разделов под пределом вывода; правила владельца у
//! участника; подсказка к запросу «правило проекта …»; пункт протокола агента.
//!
//! Сервер без моделей (поиск — FTS); `recall.timeout_ms` поднят, чтобы отладочная сборка на HDD
//! не обрезала сбор. Правила проекта пишет агент с `rules.agent_write = true` (запрет записи без
//! флага — `project_rules_access.rs`), у участника — сессия WebUI владельца.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, id};
use common::reports::{self, web, world_cfg};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e71";
const RECALL: &str = "/api/v1/recall";
/// Заголовок раздела правил проекта.
const TITLE: &str = "### Правила проекта";
/// Строка под заголовком раздела — выводится вместе с ним.
const NOTE: &str = "Уточняют общие правила; при противоречии действует правило проекта.";

fn roomy(c: &mut ServerConfig) {
    c.recall.timeout_ms = 30_000;
}

/// Сервер с записью агента в Rules и правила проекта (`rules.agent_write`).
async fn server(name: &str) -> Api {
    server_cfg(name, |_| {}).await
}

async fn server_cfg(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    let a = api(&format!("prr-{name}"), |c| {
        roomy(c);
        tweak(c);
    })
    .await;
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules": {"agent_write": true}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Правила проекта"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    a
}

/// `POST /recall` токеном `tok` в сессии `session` (`None` — без сессии).
async fn recall(a: &Api, tok: &str, session: Option<&str>, body: Value) -> Resp {
    let h: Vec<(&str, &str)> = session.map(|s| ("x-zam-session", s)).into_iter().collect();
    a.tok_h(tok, Method::POST, RECALL, Some(body), &h).await
}

async fn ok(a: &Api, session: Option<&str>, body: Value) -> Value {
    let r = recall(a, &a.token, session, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Заметка первым токеном в пространстве `space`: ссылка `n:<id>`.
async fn note(a: &Api, space: &str, path: &str, content: &str) -> String {
    format!("n:{}", id(&a.note(space, path, content).await))
}

/// Термин словаря в Knowledge: строка «Словарь: 1 термин» дайджеста.
async fn term(a: &Api, title: &str) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({"kind": "term", "title": title, "body": "",
                        "data": {"definition": format!("Определение: {title}")}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

fn ids(j: &Value) -> Vec<String> {
    j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// `reason` подсказки `id` в `items`; нет — `None`.
fn reason_of(j: &Value, id: &str) -> Option<String> {
    j["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .map(|i| i["reason"].as_str().unwrap_or_default().to_string())
}

/// Строки раздела `title` (без заголовка) до пустой строки; нет раздела — пусто.
fn section(text: &str, title: &str) -> Vec<String> {
    let Some(rest) = text.split(&format!("{title}\n")).nth(1) else {
        return Vec::new();
    };
    rest.split("\n\n")
        .next()
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Текст без раздела `title` (заголовок, его строки и пустая строка перед ним) — часть, что
/// упаковывается в бюджет (разделы правил — сверх него).
fn without_section(text: &str, title: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let Some(start) = lines.iter().position(|l| *l == title) else {
        return text.to_string();
    };
    let end = lines[start..]
        .iter()
        .position(|l| l.is_empty())
        .map_or(lines.len(), |k| start + k);
    let mut kept: Vec<&str> = Vec::new();
    if start > 0 && lines[start - 1].is_empty() {
        kept.extend(&lines[..start - 1]);
        kept.extend(&lines[end..]);
    } else {
        kept.extend(lines.get(end + 1..).unwrap_or_default());
    }
    kept.join("\n")
}

/// Длинный текст правила: 12 пунктов кириллицей (L1 — до 200 токенов, с «…»), `l0` и, если
/// задана, надёжность во frontmatter.
fn heavy(title: &str, l0: &str, certainty: Option<&str>) -> String {
    let body: String = (0..12)
        .map(|k| {
            format!(
                "## Пункт {k}\n\nПредложение {k} правила «{title}» требует проверки изменений и \
                 записи в журнал.\n\n"
            )
        })
        .collect();
    let cert = certainty.map_or(String::new(), |c| format!("certainty: {c}\n"));
    format!("---\nl0: {l0}\n{cert}---\n# {title}\n\n{body}")
}

/// Учёт сессии `session`: `tokens` из `GET /sessions/{id}`.
async fn session_tokens(a: &Api, session: &str) -> Value {
    let r = a
        .t(Method::GET, &format!("/api/v1/sessions/{session}"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["tokens"].clone()
}

/// §6.1, §6.2: две заметки `rules/a` и `rules/b/c` — раздел сразу за `### Правила`, строка
/// пояснения под заголовком, пути без `rules/`, текст правила целиком; `items` — `reason:
/// project_rules`, `title` — полный путь; строка словаря — за разделом правил проекта.
#[tokio::test]
async fn project_rules_digest_section() {
    let a = server("digest").await;
    let general = note(
        &a,
        "rules",
        "стиль",
        "# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    let ra = note(
        &a,
        G,
        "rules/a",
        "# A\n\nСборку запускаем только через make.\n",
    )
    .await;
    let rc = note(
        &a,
        G,
        "rules/b/c",
        "# C\n\nТесты гоняем перед каждым коммитом.\n",
    )
    .await;
    term(&a, "Сборочный конвейер").await;
    let j = ok(
        &a,
        Some("pd-1"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let rules_at = text.find("### Правила\n").expect("### Правила");
    let head = format!("{TITLE}\n{NOTE}\n");
    let project_at = text.find(&head).unwrap_or_else(|| panic!("{head}: {text}"));
    assert!(project_at > rules_at, "{text}");
    // раздел правил проекта — сразу за `### Правила`: между ними только строки общих правил
    assert_eq!(
        text[rules_at..project_at].matches("### ").count(),
        1,
        "между разделами правил — другой раздел: {text}"
    );
    let lines = section(text, TITLE);
    assert_eq!(lines.first().map(String::as_str), Some(NOTE), "{text}");
    for want in [
        format!("a {ra}"),
        "  Сборку запускаем только через make.".to_string(),
        format!("b/c {rc}"),
        "  Тесты гоняем перед каждым коммитом.".to_string(),
    ] {
        assert!(lines.contains(&want), "{want}: {lines:?}");
    }
    assert!(!lines.iter().any(|l| l.contains("rules/")), "{lines:?}");
    // общее правило — в своём разделе, не в разделе проекта
    assert!(
        section(text, "### Правила")
            .iter()
            .any(|l| l.contains(&general)),
        "{text}"
    );
    assert!(!lines.iter().any(|l| l.contains(&general)), "{lines:?}");
    assert_eq!(reason_of(&j, &general).as_deref(), Some("rules"));
    for (r, path) in [(&ra, "rules/a"), (&rc, "rules/b/c")] {
        assert_eq!(reason_of(&j, r).as_deref(), Some("project_rules"), "{j}");
        let item = j["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == r.as_str())
            .unwrap();
        assert_eq!(item["title"], path, "{item}");
        assert_eq!(item["kind"], "note", "{item}");
    }
    // строки после правил — за последним разделом правил
    let glossary = text
        .find("Словарь: 1 термин")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(glossary > project_at, "{text}");
    assert!(j["project_rules_tokens"].as_u64().unwrap() > 0, "{j}");
}

/// Текст правила проекта проходит маскировку агентского ответа: секрет не попадает ни в раздел
/// дайджеста, ни в JSON карточки. Исходная заметка в базе остаётся доступна человеку в WebUI.
#[tokio::test]
async fn project_rules_secret_masked_in_recall() {
    let a = server("secret-mask").await;
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let content = format!("# Секрет\n\nКлюч развёртывания: {key}\n");
    let rule = note(&a, G, "rules/секрет", &content).await;
    let j = ok(
        &a,
        Some("pr-secret"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let raw = serde_json::to_string(&j).unwrap();
    assert!(!raw.contains(&key), "{raw}");
    assert!(raw.contains("‹secret›"), "{raw}");
    assert!(ids(&j).contains(&rule), "{j}");
}

/// §6.1: без правил проекта раздела нет, `project_rules_tokens: 0`, события `project_rules` в
/// учёте сессии нет; `### Правила` — как прежде.
#[tokio::test]
async fn project_rules_absent_no_section() {
    let a = server("absent").await;
    note(
        &a,
        "rules",
        "стиль",
        "# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    note(&a, G, "README", "# README\n\nСервис расчёта доставки.\n").await;
    for (k, event) in ["session_start", "recovery"].into_iter().enumerate() {
        let session = format!("pa-{k}");
        let j = ok(&a, Some(&session), json!({"event": event, "solution": G})).await;
        let text = j["text"].as_str().unwrap();
        assert!(text.contains("### Правила\n"), "{event}: {text}");
        assert!(!text.contains(TITLE), "{event}: {text}");
        assert!(!text.contains(NOTE), "{event}: {text}");
        assert_eq!(j["project_rules_tokens"], 0, "{event}: {j}");
        assert!(j["rules_tokens"].as_u64().unwrap() > 0, "{event}: {j}");
        let t = session_tokens(&a, &session).await;
        assert!(t.get("project_rules").is_none(), "{event}: {t}");
        assert!(t.get("rules").is_some(), "{event}: {t}");
    }
    let j = ok(
        &a,
        Some("pa-brief"),
        json!({"event": "brief", "solution": G, "task": "поправь сборку"}),
    )
    .await;
    assert!(!j["text"].as_str().unwrap().contains(TITLE), "{j}");
}

/// §6.5: корни `### Решение` — без папки `rules` (у правил проекта свой раздел).
#[tokio::test]
async fn project_rules_not_in_solution_section() {
    let a = server("solution-roots").await;
    let readme = note(
        &a,
        G,
        "README",
        "---\nl0: Сервис расчёта доставки\n---\n# README\n\nСервис расчёта доставки.\n",
    )
    .await;
    let docs = note(&a, G, "docs/обзор", "# Обзор\n\nОбзор сервиса.\n").await;
    let rule = note(
        &a,
        G,
        "rules/a",
        "# A\n\nСборку запускаем только через make.\n",
    )
    .await;
    let j = ok(
        &a,
        Some("ps-1"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let roots = section(text, "### Решение");
    assert!(roots.iter().any(|l| l.contains(&readme)), "{text}");
    assert!(roots.iter().any(|l| l.contains("docs/")), "{text}");
    assert!(
        !roots
            .iter()
            .any(|l| l.contains("rules/") || l.contains("rules ")),
        "{roots:?}"
    );
    let folders: Vec<&Value> = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "folder")
        .collect();
    assert!(!folders.iter().any(|i| i["title"] == "rules"), "{j}");
    assert!(folders.iter().any(|i| i["title"] == "docs"), "{j}");
    assert!(!ids(&j).contains(&docs), "заметка в папке — не корень: {j}");
    assert_eq!(reason_of(&j, &rule).as_deref(), Some("project_rules"));
}

/// Review Focus 6 (§4.1): папки, похожие на каталог правил (`Rules/`, `правила/`, `rules-old/`,
/// вложенная `a/rules/`), — обычные заметки решения: в разделе правил проекта их нет.
#[tokio::test]
async fn project_rules_lookalike_not_in_digest() {
    let a = server("lookalike").await;
    let real = note(
        &a,
        G,
        "rules/настоящее",
        "# Настоящее\n\nПравило проекта.\n",
    )
    .await;
    let mut fakes = Vec::new();
    for path in ["Rules/x", "правила/x", "rules-old/x", "a/rules/x"] {
        fakes.push(note(&a, G, path, "# X\n\nНе правило проекта.\n").await);
    }
    let j = ok(
        &a,
        Some("pl-1"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let lines = section(text, TITLE);
    assert_eq!(lines.first().map(String::as_str), Some(NOTE), "{text}");
    assert!(lines.contains(&format!("настоящее {real}")), "{lines:?}");
    for f in &fakes {
        assert!(
            !lines.iter().any(|l| l.contains(f.as_str())),
            "{f}: {lines:?}"
        );
        assert_ne!(
            reason_of(&j, f).as_deref(),
            Some("project_rules"),
            "{f}: {j}"
        );
    }
    assert!(!text.contains("Не правило проекта."), "{text}");
    // без настоящего правила раздела нет совсем
    let b = server("lookalike-only").await;
    for path in ["Rules/x", "правила/x", "rules-old/x", "a/rules/x"] {
        note(&b, G, path, "# X\n\nНе правило проекта.\n").await;
    }
    let j = ok(
        &b,
        Some("pl-2"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    assert!(!j["text"].as_str().unwrap().contains(TITLE), "{j}");
    assert_eq!(j["project_rules_tokens"], 0, "{j}");
}

/// §6.3, §6.4: `digest_tokens = 200` — оба раздела правил целиком сверх бюджета (дайджест и
/// пакет восстановления), остальное — в бюджете; `rules_tokens` и `project_rules_tokens` > 0.
#[tokio::test]
async fn project_rules_reserved_beyond_budget() {
    let a = server_cfg("reserved", |c| {
        c.recall.digest_tokens = 200;
        c.recall.recovery_tokens = 200;
    })
    .await;
    let long = "Длинное пояснение правила с подробностями и примерами. ".repeat(40);
    let mut general = Vec::new();
    let mut project = Vec::new();
    for i in 0..3 {
        general.push(
            note(
                &a,
                "rules",
                &format!("общее-{i}"),
                &format!("# Общее {i}\n\n{long}\n"),
            )
            .await,
        );
        project.push(
            note(
                &a,
                G,
                &format!("rules/проект-{i}"),
                &format!("# Проект {i}\n\n{long}\n"),
            )
            .await,
        );
    }
    for i in 0..6 {
        let r = a
            .t(
                Method::POST,
                &format!("/api/v1/spaces/{G}/entries"),
                Some(json!({"kind": "insight", "title":
                            format!("Ловушка номер {i} с длинным заголовком про сборку"),
                            "body": "текст", "data": {"kind": "gotcha"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    for (k, event) in ["session_start", "recovery"].into_iter().enumerate() {
        let j = ok(
            &a,
            Some(&format!("pr-{k}")),
            json!({"event": event, "solution": G}),
        )
        .await;
        let text = j["text"].as_str().unwrap();
        let got = ids(&j);
        for r in general.iter().chain(&project) {
            assert!(got.contains(r), "{event}: {r}: {text}");
        }
        assert!(!text.contains("не показано — правил"), "{event}: {text}");
        let rest = without_section(&without_section(text, "### Правила"), TITLE);
        assert!(
            zam_store::fits_budget(&rest, 200),
            "{event}: без правил {} > 200: {rest}",
            zam_store::count_tokens(&rest)
        );
        let rules = j["rules_tokens"].as_u64().unwrap();
        let project_rules = j["project_rules_tokens"].as_u64().unwrap();
        assert!(rules > 100 && project_rules > 100, "{event}: {j}");
        assert!(
            j["tokens"].as_u64().unwrap() >= rules + project_rules,
            "{event}: {j}"
        );
    }
}

/// §6.2: больше `rules_max` правил проекта (20 — `RULES_MAX`; порог числа пользователя его
/// только поднимает) — первые 20 по приоритету, самое новое — строкой «не показано — правил
/// проекта: 1» в конце раздела; общие правила — без своей строки.
#[tokio::test]
async fn project_rules_hidden_over_max() {
    let a = server("over-max").await;
    note(
        &a,
        "rules",
        "стиль",
        "# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    let mut rules = Vec::new();
    for i in 0..21 {
        rules.push(
            note(
                &a,
                G,
                &format!("rules/п-{i:02}"),
                &format!("# Правило {i}\n\nКоротко про {i}.\n"),
            )
            .await,
        );
    }
    let j = ok(
        &a,
        Some("ph-1"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let got = ids(&j);
    for r in &rules[..20] {
        assert!(got.contains(r), "{r}: {text}");
    }
    assert!(!got.contains(&rules[20]), "сверх предела: {text}");
    let lines = section(text, TITLE);
    assert_eq!(
        lines.last().map(String::as_str),
        Some("ZeroAIMemory: не показано — правил проекта: 1 (memory_tree solution:/rules)"),
        "{text}"
    );
    assert!(!text.contains("не показано — правил: "), "{text}");
}

/// Review Focus 7 (§6.3): предел вывода в символах (как у хука Claude, но тесный — снимаются
/// правила обоих разделов) — текст в пределе; каждое правило показано или учтено строкой своего
/// раздела; приоритет общий: правила проекта `axiom` уходят только после всех общих правил
/// `hypothesis`, а новые правила проекта без надёжности — раньше общих; строки словаря — за
/// разделом правил проекта (или их строкой о снятом — в конце текста).
#[tokio::test]
async fn project_rules_output_limit_joint_order() {
    let a = server("limit-joint").await;
    let mut general = Vec::new();
    for i in 0..12 {
        general.push(
            note(
                &a,
                "rules",
                &format!("общее-{i:02}"),
                &heavy(
                    &format!("Общее {i}"),
                    &format!("Кратко об общем правиле {i}."),
                    Some("hypothesis"),
                ),
            )
            .await,
        );
    }
    let mut axioms = Vec::new();
    for i in 0..6 {
        axioms.push(
            note(
                &a,
                G,
                &format!("rules/ось-{i:02}"),
                &heavy(
                    &format!("Ось {i}"),
                    &format!("Кратко об оси проекта {i}."),
                    Some("axiom"),
                ),
            )
            .await,
        );
    }
    let mut fresh = Vec::new();
    for i in 0..6 {
        fresh.push(
            note(
                &a,
                G,
                &format!("rules/новое-{i:02}"),
                &heavy(
                    &format!("Новое {i}"),
                    &format!("Кратко о новом правиле {i}."),
                    None,
                ),
            )
            .await,
        );
    }
    term(&a, "Сборочный конвейер").await;
    let max = 1000;
    let j = ok(
        &a,
        Some("pj-1"),
        json!({"event": "session_start", "solution": G,
               "output_limit": {"unit": "chars", "max": max}}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let size = text.chars().count();
    assert!(size <= max, "{size} > {max}: {text}");
    let missing = |set: &[String]| set.iter().filter(|r| !text.contains(r.as_str())).count();
    let (m_general, m_axioms, m_fresh) = (missing(&general), missing(&axioms), missing(&fresh));
    // ни одно правило не пропало молча — строка своего раздела
    assert!(m_general > 0, "общие правила не снимались: {text}");
    assert!(
        text.contains(&format!(
            "ZeroAIMemory: не показано — правил: {m_general} (memory_tree Rules)"
        )),
        "{m_general}: {text}"
    );
    let m_project = m_axioms + m_fresh;
    assert!(
        text.contains(&format!(
            "ZeroAIMemory: не показано — правил проекта: {m_project} (memory_tree \
             solution:/rules)"
        )),
        "{m_project}: {text}"
    );
    // общий приоритет: новые правила проекта без надёжности — первыми, `axiom` — последними
    assert_eq!(m_fresh, fresh.len(), "{text}");
    if m_axioms > 0 {
        assert_eq!(
            m_general,
            general.len(),
            "axiom снят раньше hypothesis: {text}"
        );
    }
    assert!(
        m_axioms < axioms.len(),
        "все правила проекта axiom сняты: {text}"
    );
    // строки словаря — после правил проекта
    let project_at = text.find(TITLE).unwrap_or_else(|| panic!("{text}"));
    let glossary = text
        .find("Словарь: 1 термин")
        .or_else(|| text.find("строк словаря"))
        .unwrap_or_else(|| panic!("строка словаря пропала: {text}"));
    assert!(glossary > project_at, "{text}");
}

/// §6.4: `rules_in_budget: true` — разделы правил в бюджете, резерва нет: `rules_tokens` и
/// `project_rules_tokens` — 0; раздел правил проекта — на месте.
#[tokio::test]
async fn project_rules_in_budget_zero() {
    let a = server("in-budget").await;
    note(
        &a,
        "rules",
        "стиль",
        "# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    let rule = note(
        &a,
        G,
        "rules/a",
        "# A\n\nСборку запускаем только через make.\n",
    )
    .await;
    for (k, event) in ["session_start", "recovery"].into_iter().enumerate() {
        let j = ok(
            &a,
            Some(&format!("pb-{k}")),
            json!({"event": event, "solution": G, "rules_in_budget": true}),
        )
        .await;
        assert_eq!(j["rules_tokens"], 0, "{event}: {j}");
        assert_eq!(j["project_rules_tokens"], 0, "{event}: {j}");
        let text = j["text"].as_str().unwrap();
        assert!(
            text.contains(&format!("{TITLE}\n{NOTE}\n")),
            "{event}: {text}"
        );
        assert!(ids(&j).contains(&rule), "{event}: {text}");
    }
}

/// §6.4: событие учёта `project_rules` равно полю ответа `project_rules_tokens`, `rules` —
/// `rules_tokens`, событие запроса — без обоих резервов.
#[tokio::test]
async fn project_rules_session_tokens_event() {
    let a = server("session-tokens").await;
    note(
        &a,
        "rules",
        "стиль",
        "# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    note(
        &a,
        G,
        "rules/a",
        "# A\n\nСборку запускаем только через make.\n",
    )
    .await;
    let j = ok(
        &a,
        Some("pt-1"),
        json!({"event": "session_start", "solution": G}),
    )
    .await;
    let all = j["tokens"].as_u64().unwrap();
    let rules = j["rules_tokens"].as_u64().unwrap();
    let project_rules = j["project_rules_tokens"].as_u64().unwrap();
    assert!(rules > 0 && project_rules > 0, "{j}");
    let t = session_tokens(&a, "pt-1").await;
    assert_eq!(t["project_rules"]["calls"], 1, "{t}");
    assert_eq!(t["project_rules"]["tokens"], project_rules, "{t}");
    assert_eq!(t["rules"]["calls"], 1, "{t}");
    assert_eq!(t["rules"]["tokens"], rules, "{t}");
    assert_eq!(t["session_start"]["calls"], 1, "{t}");
    assert_eq!(
        t["session_start"]["tokens"],
        all - rules - project_rules,
        "{t}"
    );
}

/// §6.6, §6.7: пакет восстановления — тот же раздел с текстом правил; `brief` — раздел со строкой
/// пояснения за Rules, строки L0 `<путь без rules/> — <L0> n:<id>` в бюджете пакета.
#[tokio::test]
async fn project_rules_recovery_and_brief() {
    let a = server("recovery-brief").await;
    note(
        &a,
        "rules",
        "стиль",
        "---\nl0: Коммиты пишем по-русски.\n---\n# Стиль\n\nКоммиты пишем по-русски.\n",
    )
    .await;
    let ra = note(
        &a,
        G,
        "rules/a",
        "---\nl0: Сборка только через make.\n---\n# A\n\nСборку запускаем только через make.\n",
    )
    .await;
    let rc = note(
        &a,
        G,
        "rules/b/c",
        "---\nl0: Тесты перед коммитом.\n---\n# C\n\nТесты гоняем перед каждым коммитом.\n",
    )
    .await;
    let j = ok(
        &a,
        Some("pv-1"),
        json!({"event": "recovery", "solution": G}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    assert!(text.contains(&format!("{TITLE}\n{NOTE}\n")), "{text}");
    let lines = section(text, TITLE);
    assert!(lines.contains(&format!("a {ra}")), "{lines:?}");
    assert!(
        lines.contains(&"  Сборку запускаем только через make.".to_string()),
        "{lines:?}"
    );
    assert!(j["project_rules_tokens"].as_u64().unwrap() > 0, "{j}");
    let j = ok(
        &a,
        Some("pv-2"),
        json!({"event": "brief", "solution": G, "task": "поправь сборку"}),
    )
    .await;
    let text = j["text"].as_str().unwrap();
    let rules_at = text
        .find("### Правила\n")
        .unwrap_or_else(|| panic!("{text}"));
    let project_at = text
        .find(&format!("{TITLE}\n{NOTE}\n"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(project_at > rules_at, "{text}");
    let lines = section(text, TITLE);
    assert!(
        lines.contains(&format!("a — Сборка только через make. {ra}")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&format!("b/c — Тесты перед коммитом. {rc}")),
        "{lines:?}"
    );
    // L0 — без текста правила под строкой
    let at = lines.iter().position(|l| l.ends_with(ra.as_str())).unwrap();
    assert!(
        lines.get(at + 1).is_none_or(|l| !l.starts_with("  ")),
        "{lines:?}"
    );
    assert_eq!(reason_of(&j, &ra).as_deref(), Some("project_rules"), "{j}");
    // правила пакета — в его бюджете: резерва нет
    assert_eq!(j["project_rules_tokens"], 0, "{j}");
}

/// Review Focus 8 (§6.8): участник решения (`rw` и `ro`) получает правила проекта владельца из
/// его базы; ждущий доступа — раздела нет.
#[tokio::test]
async fn project_rules_member_digest() {
    let w = world_cfg("prr-member", roomy).await;
    let r = web(
        &w.a,
        &w.o.web,
        Method::POST,
        "/api/v1/nodes",
        Some(
            json!({"space": reports::G, "path": "rules/a", "kind": "note",
                    "content": "# A\n\nСборку запускаем только через make.\n"}),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let rule = format!("n:{}", id(&r.json()));
    for (who, tok) in [("rw", &w.rw.tok), ("ro", &w.ro.tok)] {
        let r = recall(
            &w.a,
            tok,
            Some(&format!("pm-{who}")),
            json!({"event": "session_start", "solution": reports::G}),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.text());
        let j = r.json();
        let text = j["text"].as_str().unwrap();
        let lines = section(text, TITLE);
        assert_eq!(
            lines.first().map(String::as_str),
            Some(NOTE),
            "{who}: {text}"
        );
        assert!(lines.contains(&format!("a {rule}")), "{who}: {lines:?}");
        assert_eq!(
            reason_of(&j, &rule).as_deref(),
            Some("project_rules"),
            "{who}"
        );
        assert!(
            j["project_rules_tokens"].as_u64().unwrap() > 0,
            "{who}: {j}"
        );
    }
    // ждущий доступа — без правил проекта чужого решения
    let (_, stranger) = w.a.new_user("Глеб").await;
    let r =
        w.a.tok(
            &stranger,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": reports::G, "name": "Исследование"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let r = recall(
        &w.a,
        &stranger,
        Some("pm-stranger"),
        json!({"event": "session_start", "solution": reports::G}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert!(!j["text"].as_str().unwrap().contains(TITLE), "{j}");
    assert!(!ids(&j).contains(&rule), "{j}");
    assert_eq!(j["project_rules_tokens"], 0, "{j}");

    // Пользователь вообще без запроса доступа — тоже без правил чужого решения.
    let (_, outsider) = w.a.new_user("Без запроса").await;
    let r = recall(
        &w.a,
        &outsider,
        Some("pm-outsider"),
        json!({"event": "session_start", "solution": reports::G}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert!(!j["text"].as_str().unwrap().contains(TITLE), "{j}");
    assert!(!ids(&j).contains(&rule), "{j}");
    assert_eq!(j["project_rules_tokens"], 0, "{j}");
}

/// §7.1: `event=prompt` с запросом о правиле проекта — строка «правило проекта <путь без rules/>
/// › <секция>», `reason: project_rules`; обычная заметка решения подсказкой не выдаётся.
#[tokio::test]
async fn project_rules_prompt_hint() {
    let a = server("prompt").await;
    let rule = note(
        &a,
        G,
        "rules/телескоп",
        "# Телескоп\n\nТелескоп калибруем перед каждой съёмкой.\n",
    )
    .await;
    let plain = note(
        &a,
        G,
        "заметки/зеркало",
        "# Зеркало\n\nЗеркало телескопа протираем раз в месяц.\n",
    )
    .await;
    let j = ok(
        &a,
        Some("pp-1"),
        json!({"event": "prompt", "solution": G, "prompt": "калибровка телескоп"}),
    )
    .await;
    assert_eq!(ids(&j), std::slice::from_ref(&rule), "{j}");
    assert!(!ids(&j).contains(&plain), "{j}");
    let text = j["text"].as_str().unwrap();
    assert!(
        text.starts_with("ZeroAIMemory: правило проекта телескоп › Телескоп n:"),
        "{text}"
    );
    assert!(!text.contains("rules/"), "{text}");
    assert_eq!(
        reason_of(&j, &rule).as_deref(),
        Some("project_rules"),
        "{j}"
    );
}

/// Заметка с путём ровно `rules` — не правило проекта: guard использует этот путь для каталога,
/// а подсказка, как дайджест и хранилище, принимает только заметки строго под `rules/`.
#[tokio::test]
async fn project_rules_root_note_not_prompt_hint() {
    let a = server("prompt-root-note").await;
    let root = note(
        &a,
        G,
        "rules",
        "# Корень\n\nТелескоп калибруем по корневой заметке.\n",
    )
    .await;
    let j = ok(
        &a,
        Some("pp-root"),
        json!({"event": "prompt", "solution": G, "prompt": "калибровка телескоп"}),
    )
    .await;
    assert!(!ids(&j).contains(&root), "{j}");
    assert_ne!(reason_of(&j, &root).as_deref(), Some("project_rules"));
    assert!(
        !j["text"].as_str().unwrap().contains("корневой заметке"),
        "{j}"
    );
}

/// §11.1: протокол агента (ru и en) описывает правила проекта: раздел дайджеста и каталог
/// `solution:/rules`.
#[tokio::test]
async fn guide_mentions_project_rules() {
    let a = api("prr-guide", |_| {}).await;
    for (q, words) in [
        (
            "",
            [
                "**Правила проекта**",
                "правила проекта — каталог `rules/` решения",
            ],
        ),
        (
            "?lang=en",
            [
                "**Project rules**",
                "project rules — the solution's `rules/` folder",
            ],
        ),
    ] {
        let r = a
            .t(Method::GET, &format!("/api/v1/agent-guide{q}"), None)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{q}");
        let g = r.text();
        assert!(g.contains("solution:/rules"), "{q}: {g}");
        assert!(g.contains("`### Правила проекта`"), "{q}: {g}");
        for w in words {
            assert!(g.contains(w), "{q}: {w}");
        }
    }
}
