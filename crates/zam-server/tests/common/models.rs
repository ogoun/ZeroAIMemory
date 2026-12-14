//! Локальные модели в тестах (M8.10 §17.6г): тела `PATCH {models}` и сохранение подключения так,
//! как его сохранял прежний `PATCH works.model` (одно подключение у всех задач).
use axum::http::{Method, StatusCode};
use serde_json::{Map, Value, json};

use super::api::{Api, Resp, ok};

/// Свои настройки администратора.
pub const SETTINGS: &str = "/api/v1/auth/settings";
/// Проверка подключения.
pub const TEST: &str = "/api/v1/models/test";
/// Задачи перечня (порядок показа сервера) и тестовая `echo` (интеграционные тесты собираются с
/// `test-hooks`: вид работ `echo` — своя задача).
pub const TASKS: [&str; 7] = [
    "preprocess",
    "explain",
    "probes",
    "rules",
    "tidy",
    "team",
    "echo",
];
/// Имя подключения, которое добавляют помощники.
pub const NAME: &str = "Модель";

/// `for` с подключением `to` (`"new"`, id или `null`) у задач `tasks`.
pub fn assign(tasks: &[&str], to: Value) -> Value {
    Value::Object(
        tasks
            .iter()
            .map(|t| ((*t).to_string(), to.clone()))
            .collect::<Map<String, Value>>(),
    )
}

/// Вход подключения `conn` с именем `name`.
pub fn named(conn: &Value, name: &str) -> Value {
    let mut c = conn.clone();
    c["name"] = json!(name);
    c
}

/// Тело `PATCH`: добавить подключение `conn` (вход без имени; имя — [`NAME`]) и назначить его
/// задачам `tasks`.
pub fn add_for(conn: &Value, tasks: &[&str]) -> Value {
    json!({"models": {"add": named(conn, NAME), "for": assign(tasks, json!("new"))}})
}

/// Тело `PATCH`: добавить подключение `conn` и назначить его всем задачам.
pub fn add_all(conn: &Value) -> Value {
    add_for(conn, &TASKS)
}

/// Тело `PATCH`: правка подключения `id` полями `conn` (вход без имени).
pub fn update(id: &str, conn: &Value) -> Value {
    let mut u = conn.clone();
    u["id"] = json!(id);
    json!({"models": {"update": u}})
}

/// Id первого подключения ответа настроек (`models.list[0].id`); нет — `None`.
pub fn first_id(settings: &Value) -> Option<String> {
    settings["models"]["list"][0]["id"]
        .as_str()
        .map(str::to_string)
}

/// Вход `conn` целиком: поля, которых в нём нет, — умолчания сервера (`openai`, `key`, предел
/// 4000, `auto`, без `body_extra`). Правка `models.update` берёт отсутствующие поля из
/// сохранённого подключения, а прежний `PATCH works.model` заменял подключение целиком.
pub fn full(conn: &Value) -> Value {
    let mut c = conn.clone();
    for (k, v) in [
        ("protocol", json!("openai")),
        ("auth", json!("key")),
        (
            "max_tokens",
            json!(zam_server::works::settings::MAX_TOKENS_DEFAULT),
        ),
        ("token_field", json!("auto")),
        ("body_extra", Value::Null),
    ] {
        if c.get(k).is_none() {
            c[k] = v;
        }
    }
    c
}

/// Тело «сохранить подключение `conn`, как прежний `works.model`» по ответу настроек
/// `settings`: список пуст — добавить и назначить всем задачам, иначе — правка первого всем
/// входом ([`full`]: замена целиком).
pub fn save_body(settings: &Value, conn: &Value) -> Value {
    match first_id(settings) {
        Some(id) => update(&id, &full(conn)),
        None => add_all(conn),
    }
}

/// Слить поля верхнего уровня `extra` (например `works`) в тело `body`.
pub fn with(mut body: Value, extra: Value) -> Value {
    if let (Some(b), Value::Object(e)) = (body.as_object_mut(), extra) {
        b.extend(e);
    }
    body
}

/// Сохранить подключение `conn` по адресу настроек `path` (свои — [`SETTINGS`], чужие —
/// `/admin/users/{id}/settings`), как прежний `PATCH works.model`; `extra` — прочие поля тела
/// (`json!({})` — нет).
pub async fn save_at(a: &Api, path: &str, conn: &Value, extra: Value) -> Resp {
    let s = a.adm(Method::GET, path, None, None).await;
    ok(&s, StatusCode::OK);
    let body = with(save_body(&s.json(), conn), extra);
    a.adm(Method::PATCH, path, Some(body), None).await
}

/// [`save_at`] своих настроек администратора.
pub async fn save(a: &Api, conn: &Value, extra: Value) -> Resp {
    save_at(a, SETTINGS, conn, extra).await
}

/// Id подключения задачи `task` у своих настроек администратора; не назначено — `None`.
pub async fn id_for(a: &Api, task: &str) -> Option<String> {
    let s = a.adm(Method::GET, SETTINGS, None, None).await;
    ok(&s, StatusCode::OK);
    s.json()["models"]["for"][task].as_str().map(str::to_string)
}

/// Тело `POST /models/test`: сохранённое подключение `id`, задача `task`.
pub fn test_id(id: &str, task: &str) -> Value {
    json!({"id": id, "task": task})
}

/// Проверка подключения задачи `task` администратора (`POST /models/test {id}`; подключение —
/// назначенное задаче, у задачи без подключения — первое в списке; пусто — несуществующий id).
/// `user` — `?user=` (чужие настройки).
pub async fn test(a: &Api, task: &str, user: Option<&str>) -> Resp {
    let path = user.map_or_else(
        || SETTINGS.to_string(),
        |u| format!("/api/v1/admin/users/{u}/settings"),
    );
    let s = a.adm(Method::GET, &path, None, None).await;
    ok(&s, StatusCode::OK);
    let s = s.json();
    let id = s["models"]["for"][task]
        .as_str()
        .map(str::to_string)
        .or_else(|| first_id(&s))
        .unwrap_or_else(|| zam_core::Id::new().to_string());
    let uri = user.map_or_else(|| TEST.to_string(), |u| format!("{TEST}?user={u}"));
    a.adm(Method::POST, &uri, Some(test_id(&id, task)), None)
        .await
}
