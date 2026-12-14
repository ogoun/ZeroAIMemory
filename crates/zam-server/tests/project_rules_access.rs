//! Правила проекта (M9.1, правила проекта §4, §5, §7.3, §17.1): каталог `rules/` пространства
//! решения, запрет записи агенту без `rules.agent_write` во всех точках записи узла, импорт архива
//! — конфликты, `POST /read` с `solution:/<путь>`, `rules.project` в `GET /index/status`, признак
//! `project_rules` в `/health`.
//!
//! Мир — [`common::reports::world`]: владелец решения `o`, участники `rw` и `ro`; у каждого токен
//! `rw` и сессия WebUI. Начальные правила пишет сессия WebUI владельца (человек пишет всегда).

mod common;

use std::io::{Cursor, Read, Write};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, enc, id};
use common::reports::{G, User, W, web, with_ip, world};
use serde_json::{Value, json};
use zam_server::api::scope::{PROJECT_RULES_WRITE_DENIED, PROJECT_RULES_WRITE_DENIED_MEMBER};
use zam_server::api::transfer::import::PROJECT_RULES_CONFLICT;

/// Ответ со статусом `s` (иначе паника с контекстом и телом).
fn ok(r: &Resp, s: StatusCode, ctx: &str) {
    assert_eq!(r.status, s, "{ctx}: {}", r.text());
}

/// 403 правил проекта с текстом `detail`.
fn denied(r: &Resp, detail: &str, ctx: &str) {
    ok(r, StatusCode::FORBIDDEN, ctx);
    assert_eq!(r.json()["detail"], detail, "{ctx}");
}

/// Включает `rules.agent_write` (администратор, как в `index_rules.rs`).
async fn agent_write(a: &Api, on: bool) {
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules": {"agent_write": on}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK, "настройка rules.agent_write");
}

fn note_body(path: &str, content: &str) -> Value {
    json!({"space": G, "path": path, "kind": "note", "content": content})
}

/// Заметка решения сессией WebUI пользователя `u`: id узла.
async fn web_note(w: &W, u: &User, path: &str, content: &str) -> String {
    let r = web(
        &w.a,
        &u.web,
        Method::POST,
        "/api/v1/nodes",
        Some(note_body(path, content)),
    )
    .await;
    ok(&r, StatusCode::CREATED, path);
    id(&r.json())
}

/// Заметка решения токеном: ответ.
async fn tok_note(w: &W, tok: &str, path: &str) -> Resp {
    w.a.tok(
        tok,
        Method::POST,
        "/api/v1/nodes",
        Some(note_body(path, &format!("# {path}\n\nтекст правила\n"))),
    )
    .await
}

/// Узел решения по пути токеном владельца (`format=json`): `None` — нет.
async fn by_path(w: &W, path: &str) -> Option<Value> {
    let r =
        w.a.tok(
            &w.o.tok,
            Method::GET,
            &format!(
                "/api/v1/nodes/by-path?space={G}&path={}&format=json",
                enc(path)
            ),
            None,
        )
        .await;
    match r.status {
        StatusCode::OK => Some(r.json()),
        StatusCode::NOT_FOUND => None,
        s => panic!("{path}: {s} {}", r.text()),
    }
}

const BOUNDARY: &str = "zam-project-rules-7d41";

/// Загрузка файла `a.txt` к заметке `node` (`POST /blobs`, multipart): по токену `tok` или,
/// если задан `web_user`, сессией WebUI этого пользователя.
async fn upload(a: &Api, tok: &str, web_user: Option<&User>, node: &str) -> Resp {
    let mut b = Vec::new();
    b.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\n{node}\r\n")
            .as_bytes(),
    );
    b.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"a.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    b.extend_from_slice(b"data");
    b.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let r = Request::post("/api/v1/blobs").header(
        header::CONTENT_TYPE,
        format!("multipart/form-data; boundary={BOUNDARY}"),
    );
    match web_user {
        Some(u) => {
            let r = r
                .header(header::COOKIE, &u.web.cookie)
                .header("x-csrf-token", &u.web.csrf)
                .body(Body::from(b))
                .unwrap();
            a.send(with_ip(r, &u.web.ip)).await
        }
        None => {
            let r = r
                .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                .body(Body::from(b))
                .unwrap();
            a.send(r).await
        }
    }
}

/// Выжимка решения токеном `tok` по источнику `src` (`extra` — поля тела сверх обязательных).
async fn cache_put(a: &Api, tok: &str, query: &str, src: &str, extra: Value) -> Resp {
    let mut body = json!({"query": query, "summary": "Короткая выжимка.",
                          "sources": [{"id": format!("n:{src}")}], "solution": G});
    if let (Some(o), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    a.tok_h(
        tok,
        Method::POST,
        "/api/v1/cache",
        Some(body),
        &[("x-zam-session", "pr-cache")],
    )
    .await
}

/// §5.1–§5.2: токен владельца без `rules.agent_write` — `POST /nodes` в `rules/a` решения 403 с
/// текстом §5.2; обычная папка решения — 201.
#[tokio::test]
async fn project_rules_agent_write_denied() {
    let w = world("pr-denied").await;
    let r = tok_note(&w, &w.o.tok, "rules/a").await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "rules/a");
    let r = tok_note(&w, &w.o.tok, "notes/a").await;
    ok(&r, StatusCode::CREATED, "notes/a");
    assert!(by_path(&w, "rules/a").await.is_none());
}

/// §5.3 (Review Focus 6): токен владельца без `rules.agent_write` не пишет в `rules/` решения ни
/// одним путём записи узла — 403 с текстом §5.2; правило не меняется. Импорт архива — отдельные
/// тесты ниже.
#[tokio::test]
async fn project_rules_agent_bypass_closed() {
    let w = world("pr-bypass").await;
    let a = &w.a;
    let tok = w.o.tok.as_str();
    let rule = web_note(&w, &w.o, "rules/a", "# A\n\nправило A\n").await;
    let doc = web_note(&w, &w.o, "docs/x", "# X\n\nобычная заметка\n").await;
    // создание заметки и папки по пути `rules/…`, и самой папки `rules`
    let r = tok_note(&w, tok, "rules/b").await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "создание rules/b");
    let r = a
        .tok(
            tok,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": G, "path": "rules/sub", "kind": "folder"})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "папка rules/sub");
    let r = tok_note(&w, tok, "rules").await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "заметка rules");
    // правка, замена, откат, удаление по id
    let node = format!("/api/v1/nodes/{rule}");
    let r = a
        .tok_h(
            tok,
            Method::PUT,
            &node,
            Some(json!({"content": "# A\n\nзамена\n"})),
            &[("if-match", "1")],
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "PUT");
    let r = a
        .tok(
            tok,
            Method::PATCH,
            &node,
            Some(json!({"base_rev": 1, "ops": [{"op": "append", "content": "\nещё\n"}]})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "PATCH");
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("{node}/revert"),
            Some(json!({"rev": 1})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "revert");
    let r = a.tok(tok, Method::DELETE, &node, None).await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "DELETE");
    // перенос: из каталога (старый путь) и в каталог (новый путь)
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("{node}/move"),
            Some(json!({"path": "docs/a"})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "перенос из rules/");
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("/api/v1/nodes/{doc}/move"),
            Some(json!({"path": "rules/x"})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "перенос в rules/");
    // восстановление удалённого правила
    let gone = web_note(&w, &w.o, "rules/c", "# C\n\nправило C\n").await;
    let r = web(
        a,
        &w.o.web,
        Method::DELETE,
        &format!("/api/v1/nodes/{gone}"),
        None,
    )
    .await;
    ok(&r, StatusCode::NO_CONTENT, "удаление человеком");
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("/api/v1/nodes/{gone}/restore"),
            None,
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "restore");
    // вложение правила: загрузка и открепление (вложение ставит человек)
    let r = upload(a, tok, None, &rule).await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "вложение");
    let r = upload(a, "", Some(&w.o), &rule).await;
    ok(&r, StatusCode::CREATED, "вложение человеком");
    let sha = r.json()["sha256"].as_str().unwrap().to_string();
    let r = a
        .tok(
            tok,
            Method::DELETE,
            &format!("/api/v1/nodes/{rule}/attachments/{sha}/a.txt"),
            None,
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "открепление вложения");
    // связь от правила — запрет; к правилу — можно
    let r = a
        .tok(
            tok,
            Method::POST,
            "/api/v1/edges",
            Some(json!({"src": format!("n:{rule}"), "type": "relates_to",
                        "dst": format!("n:{doc}")})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "связь от правила");
    let r = a
        .tok(
            tok,
            Method::POST,
            "/api/v1/edges",
            Some(json!({"src": format!("n:{doc}"), "type": "relates_to",
                        "dst": format!("n:{rule}")})),
        )
        .await;
    ok(&r, StatusCode::CREATED, "связь к правилу");
    let r = web(
        a,
        &w.o.web,
        Method::POST,
        "/api/v1/edges",
        Some(json!({"src": format!("n:{rule}"), "type": "mentions",
                    "dst": format!("n:{doc}")})),
    )
    .await;
    ok(&r, StatusCode::CREATED, "связь от правила человеком");
    let edge = id(&r.json());
    let r = a
        .tok(tok, Method::DELETE, &format!("/api/v1/edges/{edge}"), None)
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "снятие связи от правила");
    // выжимка в заметку `rules/…`: при записи и отдельным превращением
    let r = cache_put(
        a,
        tok,
        "как писать правила",
        &doc,
        json!({"promote": {"as": "note", "path": "rules/p"}}),
    )
    .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "POST /cache с promote");
    let r = cache_put(a, tok, "как писать правила", &doc, json!({})).await;
    ok(&r, StatusCode::CREATED, "выжимка");
    let cid = id(&r.json());
    let promote = format!("/api/v1/cache/{cid}/promote");
    let r = a
        .tok_h(
            tok,
            Method::POST,
            &promote,
            Some(json!({"as": "note", "path": "rules/p"})),
            &[("x-zam-session", "pr-cache")],
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "promote в rules/");
    let r = a
        .tok_h(
            tok,
            Method::POST,
            &promote,
            Some(json!({"as": "note", "path": "docs/p"})),
            &[("x-zam-session", "pr-cache")],
        )
        .await;
    ok(&r, StatusCode::CREATED, "promote вне rules/");
    // импорт документов в папку `rules` — 403 до записи (анализ не нужен: отказ раньше)
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("/api/v1/spaces/{G}/docs/import/commit"),
            Some(json!({"token": "нет-такого", "folder": "rules/доки", "items": [{"i": 0}]})),
        )
        .await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "импорт документов");
    // правило не изменилось и не переехало; удалённое осталось в корзине
    let v = by_path(&w, "rules/a").await.expect("rules/a");
    assert_eq!(v["rev"], 1, "{v}");
    assert_eq!(v["node"]["id"], rule.as_str(), "{v}");
    assert!(by_path(&w, "rules/b").await.is_none());
    assert!(by_path(&w, "rules/x").await.is_none());
    assert!(by_path(&w, "rules/p").await.is_none());
    assert!(by_path(&w, "rules/c").await.is_none());
    assert!(by_path(&w, "docs/x").await.is_some());
}

/// §17.1: похожие папки (`Rules/`, `rules-old/`, `правила/`, вложенная `docs/rules/`) и `rules/`
/// не решения — обычные: токен пишет без флага.
#[tokio::test]
async fn project_rules_lookalike_folders_writable() {
    let w = world("pr-lookalike").await;
    for path in [
        "Rules/a",
        "rules-old/a",
        "правила/a",
        "docs/rules/a",
        "RULES/a",
    ] {
        let r = tok_note(&w, &w.o.tok, path).await;
        ok(&r, StatusCode::CREATED, path);
    }
    for space in ["knowledge"] {
        let r =
            w.a.tok(
                &w.o.tok,
                Method::POST,
                "/api/v1/nodes",
                Some(json!({"space": space, "path": "rules/a", "kind": "note",
                            "content": "# A\n\nзаметка Knowledge\n"})),
            )
            .await;
        ok(&r, StatusCode::CREATED, space);
    }
}

/// §5.1: с `rules.agent_write = true` токены владельца и участника `rw` пишут в `rules/`, как в
/// любую папку; после выключения — снова 403.
#[tokio::test]
async fn project_rules_agent_write_flag() {
    let w = world("pr-flag").await;
    agent_write(&w.a, true).await;
    let r = tok_note(&w, &w.o.tok, "rules/a").await;
    ok(&r, StatusCode::CREATED, "владелец");
    let rule = id(&r.json());
    let r =
        w.a.tok(
            &w.o.tok,
            Method::PATCH,
            &format!("/api/v1/nodes/{rule}"),
            Some(json!({"base_rev": 1, "ops": [{"op": "append", "content": "\nещё\n"}]})),
        )
        .await;
    ok(&r, StatusCode::OK, "правка");
    let r = tok_note(&w, &w.rw.tok, "rules/b").await;
    ok(&r, StatusCode::CREATED, "участник rw");
    // перенос в каталог, связь от правила, выжимка в `rules/`
    let doc = web_note(&w, &w.o, "docs/x", "# X\n\nзаметка\n").await;
    let r =
        w.a.tok(
            &w.o.tok,
            Method::POST,
            &format!("/api/v1/nodes/{doc}/move"),
            Some(json!({"path": "rules/x"})),
        )
        .await;
    ok(&r, StatusCode::OK, "перенос в rules/");
    let r =
        w.a.tok(
            &w.o.tok,
            Method::POST,
            "/api/v1/edges",
            Some(json!({"src": format!("n:{rule}"), "type": "relates_to",
                        "dst": format!("n:{doc}")})),
        )
        .await;
    ok(&r, StatusCode::CREATED, "связь от правила");
    let r = cache_put(
        &w.a,
        &w.o.tok,
        "выжимка в правило",
        &doc,
        json!({"promote": {"as": "note", "path": "rules/p"}}),
    )
    .await;
    ok(&r, StatusCode::CREATED, "выжимка в rules/");
    agent_write(&w.a, false).await;
    let r = tok_note(&w, &w.o.tok, "rules/c").await;
    denied(&r, PROJECT_RULES_WRITE_DENIED, "флаг снят");
}

/// §5.1: сессия WebUI владельца пишет в `rules/` без флага: создание, правка, перенос внутри
/// каталога, удаление.
#[tokio::test]
async fn project_rules_human_writes() {
    let w = world("pr-human").await;
    let rule = web_note(&w, &w.o, "rules/a", "# A\n\nправило\n").await;
    let node = format!("/api/v1/nodes/{rule}");
    let r = web(
        &w.a,
        &w.o.web,
        Method::PATCH,
        &node,
        Some(json!({"base_rev": 1, "ops": [{"op": "append", "content": "\nещё\n"}]})),
    )
    .await;
    ok(&r, StatusCode::OK, "правка");
    let r = web(
        &w.a,
        &w.o.web,
        Method::POST,
        &format!("{node}/move"),
        Some(json!({"path": "rules/b"})),
    )
    .await;
    ok(&r, StatusCode::OK, "перенос");
    let r = web(&w.a, &w.o.web, Method::DELETE, &node, None).await;
    ok(&r, StatusCode::NO_CONTENT, "удаление");
}

/// §5.1–§5.2: токен участника `rw` без флага — 403 с текстом для участника (кандидата в чужое
/// решение нет).
#[tokio::test]
async fn project_rules_member_rw_token_denied() {
    let w = world("pr-member-tok").await;
    let r = tok_note(&w, &w.rw.tok, "rules/m").await;
    denied(&r, PROJECT_RULES_WRITE_DENIED_MEMBER, "участник rw");
    let rule = web_note(&w, &w.o, "rules/a", "# A\n\nправило\n").await;
    let r =
        w.a.tok(
            &w.rw.tok,
            Method::PATCH,
            &format!("/api/v1/nodes/{rule}"),
            Some(json!({"base_rev": 1, "ops": [{"op": "append", "content": "\nещё\n"}]})),
        )
        .await;
    denied(
        &r,
        PROJECT_RULES_WRITE_DENIED_MEMBER,
        "правка участником rw",
    );
}

/// §5.1: участник `rw` в WebUI пишет в `rules/` решения.
#[tokio::test]
async fn project_rules_member_rw_human_writes() {
    let w = world("pr-member-web").await;
    web_note(&w, &w.rw, "rules/m", "# M\n\nправило участника\n").await;
    assert!(by_path(&w, "rules/m").await.is_some());
}

/// §5.1: участник `ro` в WebUI — 403 раньше, прежним отказом (не текстом правил проекта); его
/// токен — тоже.
#[tokio::test]
async fn project_rules_member_ro_human_403() {
    let w = world("pr-member-ro").await;
    let r = web(
        &w.a,
        &w.ro.web,
        Method::POST,
        "/api/v1/nodes",
        Some(note_body("rules/r", "# R\n\nправило\n")),
    )
    .await;
    ok(&r, StatusCode::FORBIDDEN, "участник ro в WebUI");
    assert_ne!(
        r.json()["detail"],
        PROJECT_RULES_WRITE_DENIED_MEMBER,
        "{}",
        r.text()
    );
    let r = tok_note(&w, &w.ro.tok, "rules/r").await;
    ok(&r, StatusCode::FORBIDDEN, "участник ro токеном");
    assert_ne!(
        r.json()["detail"],
        PROJECT_RULES_WRITE_DENIED_MEMBER,
        "{}",
        r.text()
    );
}

// ---------- импорт архива ----------

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// Импорт в решение токеном владельца с параметрами `q` (`?…` или пусто): итог задания.
async fn import(a: &Api, tok: &str, q: &str, zip: Vec<u8>) -> Value {
    zam_server::backup::test_hooks::set_free_space(&a.st.cfg.data_dir, Some(1 << 40));
    let r = Request::post(format!("/api/v1/spaces/{G}/import{q}"))
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::AUTHORIZATION, format!("Bearer {tok}"))
        .body(Body::from(zip))
        .unwrap();
    let r = a.send(r).await;
    ok(&r, StatusCode::ACCEPTED, "импорт");
    let status = format!("/api/v1{}", r.json()["status"].as_str().unwrap());
    let t0 = std::time::Instant::now();
    loop {
        let j = a.tok(tok, Method::GET, &status, None).await.json();
        match j["state"].as_str().unwrap() {
            "running" => {
                assert!(t0.elapsed() < std::time::Duration::from_secs(300), "{j}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            "done" => return j["report"].clone(),
            _ => panic!("импорт не выполнен: {j}"),
        }
    }
}

/// Конфликт `rules` итога с путём `path` (нет — паника).
fn rules_conflict<'a>(rep: &'a Value, path: &str) -> &'a Value {
    rep["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["path"] == path && c["reason"] == PROJECT_RULES_CONFLICT)
        .unwrap_or_else(|| panic!("нет конфликта {path}: {rep}"))
}

/// §5.4: импорт «папки `.md`» токеном без флага — заметки под `rules` не пишутся (конфликт на
/// узел, `dry_run` — тот же), остальные пишутся; с флагом — пишутся.
#[tokio::test]
async fn project_rules_import_folder_conflicts() {
    let w = world("pr-import-folder").await;
    let zip = || {
        zip_of(&[
            ("rules/a.md", "# A\n\nправило из архива\n".as_bytes()),
            ("docs/b.md", "# B\n\nобычная заметка\n".as_bytes()),
            ("Rules/c.md", "# C\n\nпохожая папка\n".as_bytes()),
        ])
    };
    let dry = import(&w.a, &w.o.tok, "?dry_run=true", zip()).await;
    rules_conflict(&dry, "rules/a");
    let rep = import(&w.a, &w.o.tok, "", zip()).await;
    assert_eq!(rep["created"], 2, "{rep}");
    let c = rules_conflict(&rep, "rules/a");
    assert!(c.get("id").is_none(), "у папки .md нет исходного id: {rep}");
    assert!(by_path(&w, "rules/a").await.is_none());
    assert!(by_path(&w, "docs/b").await.is_some());
    assert!(by_path(&w, "Rules/c").await.is_some());
    // с флагом — пишется
    agent_write(&w.a, true).await;
    let rep = import(&w.a, &w.o.tok, "?folder=again", zip()).await;
    assert!(
        rep["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["reason"] != PROJECT_RULES_CONFLICT),
        "{rep}"
    );
    assert!(by_path(&w, "rules/a").await.is_some());
}

/// Архив `zip` с заменой файла `name`: `f(текст)` — новый текст.
fn rewrite_zip(zip: &[u8], name: &str, f: impl Fn(&str) -> String) -> Vec<u8> {
    let mut src = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut found = false;
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        let file = e.name().unwrap().to_string();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        if file == name {
            found = true;
            data = f(std::str::from_utf8(&data).unwrap()).into_bytes();
        }
        out.start_file(file, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&data).unwrap();
    }
    assert!(found, "в архиве нет {name}");
    out.finish().unwrap().into_inner()
}

/// §5.4, второй проход **[решение исполнителя M9.1]**: свой архив, где у правила другой путь и
/// текст, с `on_conflict=revision` не правит и не выносит правило базы — конфликт с путём правила;
/// связь от правила пропускается (`links_skipped`, предупреждение).
#[tokio::test]
async fn project_rules_import_existing_rule_kept() {
    let w = world("pr-import-own").await;
    let rule = web_note(&w, &w.o, "rules/a", "# A\n\nправило базы\n").await;
    let doc = web_note(&w, &w.o, "docs/x", "# X\n\nзаметка\n").await;
    let r = web(
        &w.a,
        &w.o.web,
        Method::POST,
        "/api/v1/edges",
        Some(json!({"src": format!("n:{rule}"), "type": "relates_to",
                    "dst": format!("n:{doc}")})),
    )
    .await;
    ok(&r, StatusCode::CREATED, "связь от правила");
    let r =
        w.a.tok(
            &w.o.tok,
            Method::GET,
            &format!("/api/v1/spaces/{G}/export"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK, "экспорт");
    let zip = rewrite_zip(&r.body, "rules/a.md", |t| {
        assert!(t.contains("path: \"rules/a\""), "{t}");
        format!(
            "{}\nдописано в архиве\n",
            t.replace("path: \"rules/a\"", "path: \"moved/a\"")
        )
    });
    let rep = import(&w.a, &w.o.tok, "?on_conflict=revision", zip).await;
    let c = rules_conflict(&rep, "rules/a");
    assert_eq!(c["id"], rule.as_str(), "{rep}");
    assert!(rep["links_skipped"].as_u64().unwrap() >= 1, "{rep}");
    assert!(
        rep["warnings"].as_array().unwrap().iter().any(|x| x
            .as_str()
            .unwrap()
            .contains("связи от правил проекта пропущены")),
        "{rep}"
    );
    let v = by_path(&w, "rules/a").await.expect("правило на месте");
    assert_eq!(v["rev"], 1, "{v}");
    assert!(by_path(&w, "moved/a").await.is_none());
}

// ---------- чтение ----------

/// `POST /read` элемента `solution:/rules/a` (L2) токеном `tok` с заголовками `hdr`: элемент.
async fn read_rule(a: &Api, tok: &str, hdr: &[(&str, &str)]) -> Value {
    let r = a
        .tok_h(
            tok,
            Method::POST,
            "/api/v1/read",
            Some(json!({"items": [{"id": "solution:/rules/a", "tier": "L2"}]})),
            hdr,
        )
        .await;
    ok(&r, StatusCode::OK, "read");
    r.json()["items"][0].clone()
}

/// `GET /index/status{q}` токеном `tok` с заголовками `hdr`: ответ 200.
async fn status_of(a: &Api, tok: &str, q: &str, hdr: &[(&str, &str)]) -> Value {
    let r = a
        .tok_h(
            tok,
            Method::GET,
            &format!("/api/v1/index/status{q}"),
            None,
            hdr,
        )
        .await;
    ok(&r, StatusCode::OK, q);
    r.json()
}

/// §4.2: `POST /read` понимает `solution:/<путь>` — решение из `X-Zam-Solution`; без заголовка —
/// `not_found`, как прежде.
#[tokio::test]
async fn project_rules_read_solution_prefix() {
    let w = world("pr-read").await;
    web_note(&w, &w.o, "rules/a", "# A\n\nправило проекта A\n").await;
    let it = read_rule(&w.a, &w.o.tok, &[("x-zam-solution", G)]).await;
    assert!(
        it["text"].as_str().unwrap().contains("правило проекта A"),
        "{it}"
    );
    assert_eq!(it["path"], "rules/a", "{it}");
    let it = read_rule(&w.a, &w.o.tok, &[]).await;
    assert_eq!(it["error"], "not_found", "{it}");
    let it = read_rule(&w.a, &w.o.tok, &[("x-zam-solution", "not-a-guid")]).await;
    assert_eq!(it["error"], "not_found", "{it}");
    // участник `rw` читает правила проекта через то же решение
    let it = read_rule(&w.a, &w.rw.tok, &[("x-zam-solution", G)]).await;
    assert!(it["text"].is_string(), "{it}");
}

/// §7.3: `rules.project` в `GET /index/status?only=rules` и полном ответе — решение параметром
/// (сильнее заголовка) или `X-Zam-Solution`; участнику — база владельца; без решения или без
/// доступа — `null`; не GUID — 400; у `dbs[]` поля нет.
#[tokio::test]
async fn project_rules_status_block() {
    let w = world("pr-status").await;
    let a = &w.a;
    let only = format!("?only=rules&solution={G}");
    // каталога нет — нули
    let j = status_of(a, &w.o.tok, &only, &[]).await;
    assert_eq!(
        j["rules"]["project"],
        json!({"solution": G, "count": 0, "l1_tokens": 0, "warn_count": 10,
               "warn_tokens": 1500, "warning": null}),
        "{j}"
    );
    assert_eq!(j["rules"]["solution"], G, "{j}");
    web_note(&w, &w.o, "rules/a", "# A\n\nправило проекта A\n").await;
    web_note(&w, &w.o, "rules/sub/b", "# B\n\nправило проекта B\n").await;
    web_note(&w, &w.o, "Rules/c", "# C\n\nне правило\n").await;
    let j = status_of(a, &w.o.tok, &only, &[]).await;
    let p = &j["rules"]["project"];
    assert_eq!(p["count"], 2, "{j}");
    assert!(p["l1_tokens"].as_u64().unwrap() > 0, "{j}");
    assert_eq!(p["warning"], Value::Null, "{j}");
    // порог пользователя 1 — `rules_heavy` у правил проекта (отдельно от Rules: там правил нет)
    let r = a
        .adm(
            Method::PATCH,
            &format!("/api/v1/admin/users/{}/settings", w.o.id),
            Some(json!({"rules": {"warn_count": 1}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK, "порог пользователя");
    let heavy = status_of(a, &w.o.tok, &only, &[]).await;
    assert_eq!(
        heavy["rules"]["project"]["warning"], "rules_heavy",
        "{heavy}"
    );
    assert_eq!(heavy["rules"]["project"]["warn_count"], 1, "{heavy}");
    assert_eq!(heavy["rules"]["warning"], Value::Null, "{heavy}");
    let r = a
        .adm(
            Method::PATCH,
            &format!("/api/v1/admin/users/{}/settings", w.o.id),
            Some(json!({"rules": {"warn_count": 10}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK, "порог пользователя обратно");
    // заголовок вместо параметра — то же
    let h = status_of(a, &w.o.tok, "?only=rules", &[("x-zam-solution", G)]).await;
    assert_eq!(h["rules"]["project"], *p, "{h}");
    // участник — база владельца
    let m = status_of(a, &w.rw.tok, &only, &[]).await;
    assert_eq!(m["rules"]["project"]["count"], 2, "{m}");
    // без решения — `null`
    let n = status_of(a, &w.o.tok, "?only=rules", &[]).await;
    assert_eq!(n["rules"]["project"], Value::Null, "{n}");
    assert_eq!(n["rules"]["solution"], Value::Null, "{n}");
    // нет доступа (чужой пользователь) — `null`, как нет решения
    let (_, stranger) = a.new_user("Галина").await;
    let s = status_of(a, &stranger, &only, &[]).await;
    assert_eq!(s["rules"]["project"], Value::Null, "{s}");
    // несуществующее решение — тоже `null`
    let s = status_of(
        a,
        &w.o.tok,
        "?only=rules&solution=0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9eff",
        &[],
    )
    .await;
    assert_eq!(s["rules"]["project"], Value::Null, "{s}");
    // параметр не GUID — 400
    let r = a
        .tok(
            &w.o.tok,
            Method::GET,
            "/api/v1/index/status?only=rules&solution=xyz",
            None,
        )
        .await;
    ok(&r, StatusCode::BAD_REQUEST, "solution не GUID");
    // Лёгкий ответ без правил не использует `solution` и не отклоняет его (совместимость опроса
    // баннера перенарезки).
    let r = a
        .tok(
            &w.o.tok,
            Method::GET,
            "/api/v1/index/status?only=rechunk&solution=xyz",
            None,
        )
        .await;
    ok(&r, StatusCode::OK, "rechunk не разбирает solution");
    assert!(r.json().get("rules").is_none(), "{}", r.text());
    // полный ответ: `rules.project`, у `dbs[]` поля нет
    let f = status_of(a, &w.o.tok, &format!("?solution={G}"), &[]).await;
    assert_eq!(f["rules"]["project"]["count"], 2, "{f}");
    assert_eq!(f["rules"]["solution"], G, "{f}");
    assert!(f["dbs"][0]["rules"].get("project").is_none(), "{f}");
    // новое правило — счёт растёт (кэш L1 по снимку ревизий)
    web_note(&w, &w.o, "rules/c", "# C\n\nправило проекта C\n").await;
    let j = status_of(a, &w.o.tok, &only, &[]).await;
    assert_eq!(j["rules"]["project"]["count"], 3, "{j}");
    assert!(
        j["rules"]["project"]["l1_tokens"].as_u64() > p["l1_tokens"].as_u64(),
        "{j}"
    );
}

/// `/health.features` несёт `project_rules` после `memory_proxy`.
#[tokio::test]
async fn features_has_project_rules() {
    let w = world("pr-features").await;
    let h = w.a.t(Method::GET, "/api/v1/health", None).await;
    ok(&h, StatusCode::OK, "health");
    let f: Vec<String> = h.json()["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    let at = |name: &str| {
        f.iter()
            .position(|x| x == name)
            .unwrap_or_else(|| panic!("{name}"))
    };
    assert!(at("project_rules") > at("memory_proxy"), "{f:?}");
}
