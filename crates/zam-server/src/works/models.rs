//! Локальные модели пользователя (M8.10 §17.6г): список подключений и своя модель у каждой задачи.
//!
//! - **Хранение** — одна строка `user_settings` (`system.db`) с ключом [`MODELS`]: `{list: [{id,
//!   name, …ModelConn}], for: {<задача>: <id>}}`. Запись списка ([`UserModel`]) — прежний объект
//!   подключения [`ModelConn`] (протокол, запись личного Vault — хранится id, модель, предел
//!   ответа, `body_extra`, закреплённый адрес) плюс `id` (выдаёт сервер, неизменен) и `name`
//!   (1–[`NAME_MAX`] символов, уникально у пользователя); записей — не больше [`MODELS_MAX`].
//!   Читается без строгости, как прежний `works.model`: нечитаемая запись списка пропускается,
//!   назначение незнакомой задачи (записала более новая версия) хранится, но не действует.
//!   Правит строку только `PATCH /auth/settings {models}` ([`crate::api::user_settings`]).
//! - **Задачи** — серверный перечень [`ModelTask`] (порядок показа — [`ModelTask::ALL`]):
//!   справка к запросу агента и четыре вида внутренних работ. Назначение `for` — задача → id
//!   подключения; нет ключа (или подключения с таким id) — модель задачи не выбрана. Работа и
//!   справка берут подключение своей задачи в момент вызова
//!   ([`super::settings::UserWorks::model_for`]).
//! - **Подключение исполнителя** ([`UserModels::executor`]) — назначенное хотя бы одному виду
//!   работ: его отказы и ошибки `auth`, `not_found` ставят паузу исполнителя (`works.pause`,
//!   одна на пользователя), справка на нём на паузе не действует — как у прежнего
//!   `works.model`. Только справочное подключение паузу не ставит — как прежнее своё
//!   `preprocess.model`.
//! - **Перенос при старте** ([`boot`], чистая часть — [`migrate`]): у пользователя без строки
//!   [`MODELS`] прежние `works.model` и `preprocess.model` становятся записями списка с
//!   назначениями; признак переноса — сама строка (и пустая). Прежние ключи не удаляются и
//!   больше не читаются: откат на 0.0.34 находит подключения такими, какими они были при переносе.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zam_core::Id;
use zam_store::SystemStore;
use zam_store::works::WorkKind;

use super::egress;
use super::settings::{ModelConn, Pause, WORKS_MODEL, conn_view};
use crate::config::WorksSection;
use crate::preprocess::settings::PRE_MODEL;

/// Ключ строки `user_settings`: подключения и назначения.
pub const MODELS: &str = "models";
/// Подключений у пользователя — не больше.
pub const MODELS_MAX: usize = 8;
/// Имя подключения — символов (после обрезки пробелов по краям), не меньше 1.
pub const NAME_MAX: usize = 60;
/// Имя подключения, перенесённого из прежнего `works.model` (§17.6г п. 5).
pub const WORKS_MODEL_NAME: &str = "Модель работ";
/// Имя подключения, перенесённого из прежнего своего `preprocess.model` (§17.6г п. 5).
pub const PRE_MODEL_NAME: &str = "Модель справки";

/// Задача модели (§17.6г п. 2): у каждой — своё подключение.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModelTask {
    /// Справка к запросу агента (локальный препроцессинг, интерактивная полоса слотов).
    Preprocess,
    /// «Объяснить» в карточках «Предложений».
    Explain,
    /// Пробные вопросы ночной проверки.
    Probes,
    /// Кандидаты в Rules.
    Rules,
    /// Уборка памяти.
    Tidy,
    /// Тестовый вид работ `echo` (только `test-hooks`).
    #[cfg(feature = "test-hooks")]
    Echo,
}

impl ModelTask {
    /// Все задачи в порядке показа (последние три вида — группа «Саморефлексия памяти» WebUI).
    #[cfg(not(feature = "test-hooks"))]
    pub const ALL: &'static [ModelTask] = &[
        ModelTask::Preprocess,
        ModelTask::Explain,
        ModelTask::Probes,
        ModelTask::Rules,
        ModelTask::Tidy,
    ];
    /// Все задачи в порядке показа и тестовая `echo`.
    #[cfg(feature = "test-hooks")]
    pub const ALL: &'static [ModelTask] = &[
        ModelTask::Preprocess,
        ModelTask::Explain,
        ModelTask::Probes,
        ModelTask::Rules,
        ModelTask::Tidy,
        ModelTask::Echo,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ModelTask::Preprocess => "preprocess",
            ModelTask::Explain => "explain",
            ModelTask::Probes => "probes",
            ModelTask::Rules => "rules",
            ModelTask::Tidy => "tidy",
            #[cfg(feature = "test-hooks")]
            ModelTask::Echo => "echo",
        }
    }

    /// Название задачи для человека (§17.6г п. 2).
    pub fn title(self) -> &'static str {
        match self {
            ModelTask::Preprocess => "Справка к запросу агента",
            ModelTask::Explain => "Объяснения в «Предложениях»",
            ModelTask::Probes => "Пробные вопросы ночной проверки",
            ModelTask::Rules => "Кандидаты в Rules",
            ModelTask::Tidy => "Уборка памяти",
            #[cfg(feature = "test-hooks")]
            ModelTask::Echo => "Тестовый вид работ",
        }
    }

    pub fn parse(s: &str) -> Option<ModelTask> {
        ModelTask::ALL.iter().copied().find(|t| t.as_str() == s)
    }

    /// Задача вида работ.
    pub fn of_kind(kind: WorkKind) -> ModelTask {
        match kind {
            WorkKind::Probes => ModelTask::Probes,
            WorkKind::Rules => ModelTask::Rules,
            WorkKind::Tidy => ModelTask::Tidy,
            WorkKind::Explain => ModelTask::Explain,
            #[cfg(feature = "test-hooks")]
            WorkKind::Echo => ModelTask::Echo,
        }
    }

    /// Вид работ задачи (у справки — нет).
    pub fn kind(self) -> Option<WorkKind> {
        WorkKind::ALL
            .iter()
            .copied()
            .find(|k| ModelTask::of_kind(*k) == self)
    }

    /// Ключи перечня через « | » — для текстов ошибок.
    pub fn names() -> String {
        ModelTask::ALL
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

/// Подключение пользователя: id, имя и прежний объект подключения (в JSON — поля подключения
/// верхним уровнем рядом с `id` и `name`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserModel {
    pub id: Id,
    pub name: String,
    #[serde(flatten)]
    pub conn: ModelConn,
}

/// Подключения пользователя и назначения задачам (строка [`MODELS`]; нет строки — пусто).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserModels {
    /// Подключения в порядке добавления.
    pub list: Vec<UserModel>,
    /// Назначения `for`: ключ задачи (строкой: и незнакомой этой версии) → id подключения.
    pub assigned: BTreeMap<String, Id>,
}

impl UserModels {
    /// Из значения строки: нечитаемая запись списка и назначение не строкой-id — мимо; не объект
    /// — пусто.
    pub fn from_value(v: &Value) -> UserModels {
        let list = v["list"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| serde_json::from_value::<UserModel>(m.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let assigned = v["for"]
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, id)| Some((k.clone(), id.as_str()?.parse::<Id>().ok()?)))
                    .collect()
            })
            .unwrap_or_default();
        UserModels { list, assigned }
    }

    /// Значение строки `{list, for}`.
    pub fn to_value(&self) -> Value {
        json!({"list": self.list, "for": self.assigned})
    }

    /// Подключение по id.
    pub fn get(&self, id: Id) -> Option<&UserModel> {
        self.list.iter().find(|m| m.id == id)
    }

    /// Подключение, назначенное задаче `t` (назначение на id, которого нет в списке, — не
    /// выбрана).
    pub fn for_task(&self, t: ModelTask) -> Option<&UserModel> {
        self.get(*self.assigned.get(t.as_str())?)
    }

    /// Задачи перечня, которым назначено подключение `id`, — в порядке показа.
    pub fn tasks_of(&self, id: Id) -> Vec<ModelTask> {
        ModelTask::ALL
            .iter()
            .copied()
            .filter(|t| self.assigned.get(t.as_str()) == Some(&id))
            .collect()
    }

    /// Подключение исполнителя — назначено хотя бы одному виду работ (см. модуль): его отказы
    /// ставят паузу исполнителя.
    pub fn executor(&self, id: Id) -> bool {
        self.tasks_of(id).iter().any(|t| t.kind().is_some())
    }

    /// Имя `name` уже есть у другого подключения (кроме `except`); сравнение без учёта регистра
    /// **[решение исполнителя M8.10]**: «Qwen» и «qwen» в списке выбора не различить.
    pub fn name_taken(&self, name: &str, except: Option<Id>) -> bool {
        let n = name.to_lowercase();
        self.list
            .iter()
            .any(|m| Some(m.id) != except && m.name.to_lowercase() == n)
    }

    /// Удаляет подключение `id` и его назначения (§17.6г п. 4); нет такого — `None`.
    pub fn remove(&mut self, id: Id) -> Option<UserModel> {
        let i = self.list.iter().position(|m| m.id == id)?;
        self.assigned.retain(|_, v| *v != id);
        Some(self.list.remove(i))
    }

    /// Назначает задаче `t` подключение `id` (`None` — модель не выбрана).
    pub fn assign(&mut self, t: ModelTask, id: Option<Id>) {
        match id {
            Some(id) => {
                self.assigned.insert(t.as_str().to_string(), id);
            }
            None => {
                self.assigned.remove(t.as_str());
            }
        }
    }

    /// Значение для аудита `user.settings.update`: записи списка без `body_extra` (§6.1 п. 2: там
    /// особенности поставщика, им не место в журнале аудита).
    pub fn audit_value(v: &Value) -> Value {
        let mut v = v.clone();
        if let Some(list) = v.get_mut("list").and_then(Value::as_array_mut) {
            for m in list.iter_mut().filter_map(Value::as_object_mut) {
                m.remove("body_extra");
            }
        }
        v
    }

    /// Поле `models` ответа настроек: `{list: [{id, name, …подключение, host, external, blocked,
    /// tasks}], for: {<задача>: id | null} — все задачи перечня, tasks: [{key, title}]}`; у записи
    /// списка `tasks` — ключи задач, которым она назначена ([`conn_view`]: ключ записи Vault
    /// наружу не уходит).
    pub fn to_json(&self, pause: Option<&Pause>, s: &WorksSection) -> Value {
        let list: Vec<Value> = self
            .list
            .iter()
            .map(|m| {
                let mut v = conn_view(&m.conn, pause, s);
                v["id"] = json!(m.id);
                v["name"] = json!(m.name);
                v["tasks"] = json!(
                    self.tasks_of(m.id)
                        .iter()
                        .map(|t| t.as_str())
                        .collect::<Vec<_>>()
                );
                v
            })
            .collect();
        let assigned: Map<String, Value> = ModelTask::ALL
            .iter()
            .map(|t| {
                (
                    t.as_str().to_string(),
                    json!(self.for_task(*t).map(|m| m.id)),
                )
            })
            .collect();
        let tasks: Vec<Value> = ModelTask::ALL
            .iter()
            .map(|t| json!({"key": t.as_str(), "title": t.title()}))
            .collect();
        json!({"list": list, "for": assigned, "tasks": tasks})
    }

    /// Подключение строки журнала отправок (`GET /works/calls`: `model_id`, `model_name`): в
    /// журнале нет id подключения (без миграции схемы базы пользователя), поэтому — запись списка
    /// с тем же хостом (`host_label` закреплённого адреса) и моделью, сначала назначенная задаче
    /// строки (`kind`); нет такой (удалена, изменена) — `None` **[решение исполнителя M8.10]**.
    pub fn of_call(&self, kind: &str, host: &str, model: &str) -> Option<&UserModel> {
        let same = |m: &&UserModel| {
            m.conn.model == model
                && m.conn.pinned.as_ref().map(egress::host_label).as_deref() == Some(host)
        };
        let assigned = ModelTask::parse(kind)
            .and_then(|t| self.for_task(t))
            .filter(same);
        assigned.or_else(|| self.list.iter().find(same))
    }

    /// Одно подключение `conn`, назначенное всем задачам перечня (тесты).
    #[doc(hidden)]
    pub fn all_tasks(conn: ModelConn) -> UserModels {
        let m = UserModel {
            id: Id::new(),
            name: WORKS_MODEL_NAME.into(),
            conn,
        };
        let assigned = ModelTask::ALL
            .iter()
            .map(|t| (t.as_str().to_string(), m.id))
            .collect();
        UserModels {
            list: vec![m],
            assigned,
        }
    }
}

/// Прежние подключения совпадают (§17.6г п. 5): протокол, адрес, запись Vault и модель.
fn same_conn(a: &ModelConn, b: &ModelConn) -> bool {
    a.protocol == b.protocol && a.pinned == b.pinned && a.vault == b.vault && a.model == b.model
}

/// Перенос прежних подключений одного пользователя (§17.6г п. 5) по его строкам `user_settings`:
/// `works.model` → «Модель работ», назначена видам работ (`explain`, `probes`, `rules`, `tidy`);
/// своё `preprocess.model` → «Модель справки», назначена `preprocess` (совпадает с `works.model`
/// по протоколу, адресу, записи Vault и модели — одно подключение «Модель работ»); без своего
/// `preprocess.model` при `works.model` — `preprocess` → «Модель работ». Записи Vault не
/// копируются: подключения ссылаются на те же. Нечитаемое прежнее значение — как без строки. Нет
/// ни одного — пусто. `new_id` — id новых записей.
pub fn migrate(rows: &[(String, Value)], mut new_id: impl FnMut() -> Id) -> UserModels {
    let read = |key: &str| {
        rows.iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| serde_json::from_value::<ModelConn>(v.clone()).ok())
    };
    let (works, pre) = (read(WORKS_MODEL), read(PRE_MODEL));
    let mut out = UserModels::default();
    let works_id = works.map(|conn| {
        let id = new_id();
        out.list.push(UserModel {
            id,
            name: WORKS_MODEL_NAME.into(),
            conn,
        });
        for t in ModelTask::ALL.iter().filter(|t| t.kind().is_some()) {
            out.assign(*t, Some(id));
        }
        id
    });
    let pre_id = match (pre, works_id) {
        (Some(p), Some(w)) if out.get(w).is_some_and(|m| same_conn(&m.conn, &p)) => Some(w),
        (Some(conn), _) => {
            let id = new_id();
            out.list.push(UserModel {
                id,
                name: PRE_MODEL_NAME.into(),
                conn,
            });
            Some(id)
        }
        (None, w) => w,
    };
    out.assign(ModelTask::Preprocess, pre_id);
    out
}

/// Перенос при старте сервера (§17.6г п. 5; шаг, как переход §17.5, не миграция схемы — ручной
/// откат выпуска возможен): каждому пользователю без строки [`MODELS`] — [`migrate`] и запись
/// строки (и пустой: признак, что перенос был), строка INFO в журнал сервера на пользователя.
/// Идемпотентен: строка есть — пользователь пропускается. Прежние ключи не удаляются. Сбой у
/// пользователя — WARN, остальные переносятся, старт продолжается.
pub async fn boot(system: &SystemStore) {
    let users = match system.list_users().await {
        Ok(u) => u,
        Err(e) => {
            tracing::warn!(error = %e, "локальные модели: перенос прежних подключений не выполнен");
            return;
        }
    };
    for u in users {
        let rows = match system.user_settings(u.id).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    user = %u.id,
                    error = %e,
                    "локальные модели: настройки не прочитаны — перенос пропущен"
                );
                continue;
            }
        };
        if rows.iter().any(|(k, _)| k == MODELS) {
            continue;
        }
        let models = migrate(&rows, Id::new);
        match system
            .set_user_settings(u.id, vec![(MODELS.to_string(), models.to_value())])
            .await
        {
            Ok(_) => tracing::info!(
                user = %u.id,
                login = %u.name,
                connections = models.list.len(),
                assigned = models.assigned.len(),
                "локальные модели: прежние подключения перенесены в список"
            ),
            Err(e) => tracing::warn!(
                user = %u.id,
                error = %e,
                "локальные модели: перенос прежних подключений не записан"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::settings::{BaseUrl, MAX_TOKENS_DEFAULT, ModelAuth, TokenField};

    fn conn(host: &str, model: &str) -> ModelConn {
        ModelConn {
            protocol: "openai".into(),
            vault: Id::new(),
            model: model.into(),
            auth: ModelAuth::Key,
            max_tokens: MAX_TOKENS_DEFAULT,
            token_field: TokenField::Auto,
            body_extra: Map::new(),
            pinned: Some(BaseUrl {
                scheme: "http".into(),
                host: host.into(),
                port: 8080,
                path: "/v1".into(),
            }),
            external: Some(false),
        }
    }

    /// Последовательные id переноса (проверка назначений без случайности).
    fn ids() -> (Vec<Id>, impl FnMut() -> Id) {
        let v: Vec<Id> = (0..4).map(|_| Id::new()).collect();
        let mut it = v.clone().into_iter();
        (v, move || it.next().unwrap())
    }

    fn row(key: &str, c: &ModelConn) -> (String, Value) {
        (key.to_string(), json!(c))
    }

    /// Задачи вида работ — все, кроме справки.
    fn work_tasks() -> Vec<ModelTask> {
        ModelTask::ALL
            .iter()
            .copied()
            .filter(|t| t.kind().is_some())
            .collect()
    }

    /// §17.6г п. 5, четыре случая: только `works.model`; своё `preprocess.model` (другое);
    /// оба одинаковые — одно подключение; нет ни одного — пусто. Записи Vault — те же.
    #[test]
    fn migrate_four_cases() {
        let w = conn("192.168.1.5", "qwen");
        let p = conn("192.168.1.6", "gemma");
        // только works.model: «Модель работ» у всех задач, справка — тоже
        let (id, next) = ids();
        let m = migrate(&[row(WORKS_MODEL, &w)], next);
        assert_eq!(m.list.len(), 1);
        assert_eq!(
            (m.list[0].id, m.list[0].name.as_str(), &m.list[0].conn),
            (id[0], WORKS_MODEL_NAME, &w)
        );
        for t in ModelTask::ALL {
            assert_eq!(m.for_task(*t).map(|x| x.id), Some(id[0]), "{t:?}");
        }
        // своё preprocess.model: второе подключение — только справке
        let (id, next) = ids();
        let m = migrate(&[row(WORKS_MODEL, &w), row(PRE_MODEL, &p)], next);
        assert_eq!(m.list.len(), 2);
        assert_eq!(
            (m.list[1].id, m.list[1].name.as_str(), m.list[1].conn.vault),
            (id[1], PRE_MODEL_NAME, p.vault)
        );
        assert_eq!(m.for_task(ModelTask::Preprocess).map(|x| x.id), Some(id[1]));
        for t in work_tasks() {
            assert_eq!(m.for_task(t).map(|x| x.id), Some(id[0]), "{t:?}");
        }
        assert!(m.executor(id[0]) && !m.executor(id[1]));
        // одинаковые по протоколу, адресу, записи Vault и модели — одно подключение (предел
        // ответа может отличаться)
        let mut same = w.clone();
        same.max_tokens = 1000;
        let (id, next) = ids();
        let m = migrate(&[row(WORKS_MODEL, &w), row(PRE_MODEL, &same)], next);
        assert_eq!(m.list.len(), 1);
        assert_eq!(m.for_task(ModelTask::Preprocess).map(|x| x.id), Some(id[0]));
        // только своё preprocess.model: «Модель справки», виды работ — не выбраны
        let (id, next) = ids();
        let m = migrate(&[row(PRE_MODEL, &p)], next);
        assert_eq!(m.list.len(), 1);
        assert_eq!(m.list[0].name, PRE_MODEL_NAME);
        assert_eq!(m.for_task(ModelTask::Preprocess).map(|x| x.id), Some(id[0]));
        assert!(work_tasks().iter().all(|t| m.for_task(*t).is_none()));
        // нет ни одного (и нечитаемое) — пусто
        let (_, next) = ids();
        let m = migrate(&[(WORKS_MODEL.into(), json!({"model": "x"}))], next);
        assert_eq!(m, UserModels::default());
        assert_eq!(m.to_value(), json!({"list": [], "for": {}}));
    }

    /// Строка `models` читается без строгости: нечитаемая запись и id не строкой — мимо,
    /// назначение незнакомой задачи хранится, но не действует; назначение на удалённое
    /// подключение — «не выбрана»; туда и обратно — то же значение.
    #[test]
    fn value_roundtrip_and_garbage() {
        let m = UserModels::all_tasks(conn("192.168.1.5", "qwen"));
        let id = m.list[0].id;
        let mut v = m.to_value();
        assert_eq!(v["list"][0]["vault"], format!("v:{}", m.list[0].conn.vault));
        assert_eq!(UserModels::from_value(&v), m);
        v["list"].as_array_mut().unwrap().push(json!({"id": "x"}));
        v["for"]["future_task"] = json!(id.to_string());
        v["for"]["rules"] = json!(5);
        let r = UserModels::from_value(&v);
        assert_eq!(r.list.len(), 1);
        assert_eq!(r.assigned.get("future_task"), Some(&id));
        assert!(r.for_task(ModelTask::Rules).is_none());
        assert_eq!(
            UserModels::from_value(&json!("мусор")),
            UserModels::default()
        );
        let mut gone = m.clone();
        gone.list.clear();
        assert!(gone.for_task(ModelTask::Explain).is_none());
    }

    /// §17.6г п. 4: удаление снимает назначения только этого подключения; имя занято без учёта
    /// регистра, кроме своего; ответ — все задачи перечня, у записи — её задачи, без ключа.
    #[test]
    fn remove_assign_names_view() {
        let mut m = UserModels::all_tasks(conn("192.168.1.5", "qwen"));
        let a = m.list[0].id;
        let b = Id::new();
        m.list.push(UserModel {
            id: b,
            name: "Справка".into(),
            conn: conn("192.168.1.6", "gemma"),
        });
        m.assign(ModelTask::Preprocess, Some(b));
        assert_eq!(
            m.tasks_of(b),
            vec![ModelTask::Preprocess],
            "справка — у второго"
        );
        assert!(m.name_taken("справка", None) && !m.name_taken("справка", Some(b)));
        let s = WorksSection::default();
        let j = m.to_json(None, &s);
        assert_eq!(j["for"]["preprocess"], json!(b));
        assert_eq!(j["for"]["tidy"], json!(a));
        assert_eq!(j["list"][1]["tasks"], json!(["preprocess"]));
        assert_eq!(j["list"][1]["host"], "192.168.1.6:8080");
        assert_eq!(
            j["tasks"][0],
            json!({"key": "preprocess", "title": "Справка к запросу агента"})
        );
        assert_eq!(j["tasks"].as_array().unwrap().len(), ModelTask::ALL.len());
        assert!(m.remove(a).is_some());
        assert!(work_tasks().iter().all(|t| m.for_task(*t).is_none()));
        assert_eq!(m.for_task(ModelTask::Preprocess).map(|x| x.id), Some(b));
        assert!(m.remove(a).is_none());
        let j = m.to_json(None, &s);
        assert_eq!(j["for"]["explain"], Value::Null);
    }

    /// `GET /works/calls`: строка журнала — подключение с тем же хостом и моделью, сначала
    /// назначенное задаче строки; нет такого — `None`.
    #[test]
    fn call_row_model() {
        let mut m = UserModels::all_tasks(conn("192.168.1.5", "qwen"));
        let a = m.list[0].id;
        let b = Id::new();
        m.list.push(UserModel {
            id: b,
            name: "Вторая".into(),
            conn: conn("192.168.1.5", "qwen"),
        });
        m.assign(ModelTask::Tidy, Some(b));
        let id = |k: &str, h: &str, md: &str| m.of_call(k, h, md).map(|x| x.id);
        assert_eq!(id("tidy", "192.168.1.5:8080", "qwen"), Some(b));
        assert_eq!(id("probes", "192.168.1.5:8080", "qwen"), Some(a));
        assert_eq!(id("test", "192.168.1.5:8080", "qwen"), Some(a));
        assert_eq!(id("tidy", "192.168.1.5:8080", "other"), None);
        assert_eq!(id("tidy", "192.168.1.9:8080", "qwen"), None);
    }

    /// Задачи перечня: порядок показа, разбор, вид работ ↔ задача.
    #[test]
    fn tasks_order_and_kinds() {
        let keys: Vec<&str> = ModelTask::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            &keys[..5],
            ["preprocess", "explain", "probes", "rules", "tidy"]
        );
        assert_eq!(ModelTask::parse("tidy"), Some(ModelTask::Tidy));
        assert_eq!(ModelTask::parse("works"), None);
        assert_eq!(ModelTask::Preprocess.kind(), None);
        for k in WorkKind::ALL {
            assert_eq!(ModelTask::of_kind(*k).kind(), Some(*k));
        }
    }
}
