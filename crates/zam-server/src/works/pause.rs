//! Пауза исполнителя внутренних работ и аудит подключённой модели (M7.3, спецификация §6.2 пп. 1,
//! 5, 6).
//!
//! - **Пауза** (`works.pause`, пишет только сервер через [`super::settings::put_pause`] и
//!   [`super::settings::drop_pause`]): `auth`, `not_found` — после ответа модели; `blocked`,
//!   `vault`, `vault_changed` — запрос не отправляется. С M8.10 (§17.6г п. 3–4, волна
//!   исправлений) пауза своя у подключения исполнителя (назначенного видам работ): помнит его id
//!   (`model_id`, [`super::settings::Pause::owner`]), останавливает только его задачи, паузы
//!   разных подключений живут вместе. Подключение уже не исполнитель (удалено или переназначено,
//!   пока шло обращение) — пауза не ставится (T13г N1). Снимают человек сохранением этого
//!   подключения и успешная проверка этого подключения; у `vault_changed` — только сохранение
//!   **с подтверждением** адреса, который видел человек (`PATCH models.update {id,
//!   confirm_url}`, ревью r1–r2 задачи 2). Подключение паузы удалено или больше не назначено ни
//!   одному виду работ — пауза снимается правкой `models` и при старте
//!   ([`super::models::fix_pause`], раунд правок 1 T13г). Снятие — условное: снимается пауза,
//!   по которой решили, а не поставленная заново (рецензия C Minor 5). «Был → стал» в паузе —
//!   полные адреса, в аудите `works.model.vault_changed` — хосты.
//! - **Аудит**: `works.model.paused {class}`, `works.model.vault_changed {from, to}`,
//!   `works.model.pause_cleared {class, by, from?, to?}` (`by` — [`BY_SAVE`], [`BY_TEST`],
//!   [`BY_REMOVE`], [`BY_REASSIGN`], [`BY_MIGRATE`]), `works.model.key_use {vault, host,
//!   model_id}` (имена действий — прежние: по ним ищут в журнале аудита).
//!   Отказ записи аудита не глотается: WARN с действием и пользователем ([`audit`]); там, где без
//!   записи действие идти не должно (`key_use` перед обращением с ключом), вызывающий не идёт
//!   дальше.
//! - `actor`/`ip` — кто действовал: человек (`PATCH`, проверка подключения) или `system` (ночь,
//!   ручной запуск очереди).

use serde_json::{Value, json};
use zam_core::Id;
use zam_store::SystemStore;

use super::egress;
use super::model::CallClass;
use super::settings::{self, Pause};
use crate::app::AppState;

/// Автор действий сервера (ночь, исполнение пакета).
pub const SYSTEM: &str = "system";

/// Кто снял паузу (`works.model.pause_cleared {by}`): сохранение её подключения.
pub const BY_SAVE: &str = "save";
/// Успешная проверка её подключения.
pub const BY_TEST: &str = "test";
/// Её подключение удалено (или его нет в списке) правкой `models`.
pub const BY_REMOVE: &str = "remove";
/// Её подключение больше не назначено ни одному виду работ (правка `models.for`).
pub const BY_REASSIGN: &str = "reassign";
/// Перенос при старте: подключения паузы нет или оно не исполнитель.
pub const BY_MIGRATE: &str = "migrate";

/// Запись аудита пользователя `user`; отказ — WARN с действием и пользователем, итог —
/// записалось ли.
pub async fn audit(
    st: &AppState,
    actor: &str,
    ip: Option<&str>,
    user: Id,
    action: &str,
    details: Value,
) -> bool {
    audit_in(&st.system, actor, ip, user, action, details).await
}

/// [`audit`] над хранилищем (перенос при старте — до состояния сервера).
pub async fn audit_in(
    system: &SystemStore,
    actor: &str,
    ip: Option<&str>,
    user: Id,
    action: &str,
    details: Value,
) -> bool {
    let target = user.to_string();
    match system
        .audit(actor, Some(user), action, Some(&target), ip, details)
        .await
    {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                user = %user,
                action,
                error = %e,
                "внутренние работы: строка аудита не записана"
            );
            false
        }
    }
}

/// Ставит паузу исполнителя (§6.2 п. 5) с аудитом `works.model.paused {class}` (у
/// `vault_changed` — и `works.model.vault_changed {from, to}`); `model` — подключение списка,
/// отказ которого её поставил (M8.10 §17.6г): заменяет его прежнюю паузу, паузы других
/// подключений не трогает ([`settings::put_pause`]). Подключение уже не исполнитель — паузы и
/// аудита нет (T13г N1). Сбой записи — WARN.
pub async fn set_paused(
    st: &AppState,
    user: Id,
    class: CallClass,
    change: Option<(String, String)>,
    model: Option<Id>,
    actor: &str,
    ip: Option<&str>,
) {
    let (from, to) = change.clone().unzip();
    let pause = Pause {
        class: class.as_str().to_string(),
        since: zam_store::time::now(),
        from,
        to,
        model_id: model,
    };
    match settings::put_pause(st, user, pause).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!(
                user = %user,
                class = class.as_str(),
                model = ?model,
                "внутренние работы: подключение уже не исполнитель — пауза не ставится"
            );
            return;
        }
        Err(e) => {
            tracing::warn!(user = %user, class = class.as_str(), error = %e, "внутренние работы: пауза не записана");
        }
    }
    audit(
        st,
        actor,
        ip,
        user,
        "works.model.paused",
        json!({"class": class.as_str()}),
    )
    .await;
    if let Some((from, to)) = change {
        // в паузе — полные адреса, в аудите — хосты без пути (§6.2 п. 1)
        audit(
            st,
            actor,
            ip,
            user,
            "works.model.vault_changed",
            json!({"from": host_of(&from), "to": host_of(&to)}),
        )
        .await;
    }
}

/// Хост адреса «был/стал» для аудита; не адрес («нет адреса», «не закреплён») — как есть.
fn host_of(label: &str) -> String {
    egress::parse_base_url(label).map_or_else(|_| label.to_string(), |b| egress::host_label(&b))
}

/// Детали аудита `works.model.pause_cleared {class, by, from?, to?}` снятой паузы `p` (одно место
/// формата: снятие человеком, проверкой и переносом при старте — T13г N3).
pub fn cleared_details(p: &Pause, by: &str) -> Value {
    let mut details = json!({"class": p.class, "by": by});
    if let (Some(from), Some(to)) = (&p.from, &p.to) {
        details["from"] = json!(from);
        details["to"] = json!(to);
    }
    details
}

/// Аудит снятия паузы `p` ([`cleared_details`]) над хранилищем.
pub async fn audit_cleared(
    system: &SystemStore,
    actor: &str,
    ip: Option<&str>,
    user: Id,
    p: &Pause,
    by: &str,
) -> bool {
    audit_in(
        system,
        actor,
        ip,
        user,
        "works.model.pause_cleared",
        cleared_details(p, by),
    )
    .await
}

/// Снимает паузу `p` (снимок, по которому решил вызывающий) с аудитом
/// `works.model.pause_cleared {class, by, from?, to?}`; `by` — [`BY_SAVE`], [`BY_TEST`],
/// [`BY_REMOVE`] или [`BY_REASSIGN`]. Паузу, поставленную заново после снимка, не снимает
/// ([`settings::drop_pause`]: рецензия C Minor 5) — ни записи, ни аудита.
pub async fn clear_pause(
    st: &AppState,
    user: Id,
    p: &Pause,
    by: &str,
    actor: &str,
    ip: Option<&str>,
) {
    match settings::drop_pause(st, user, p).await {
        Ok(true) => {
            audit_cleared(&st.system, actor, ip, user, p, by).await;
        }
        Ok(false) => {
            tracing::debug!(user = %user, class = %p.class, "внутренние работы: пауза уже другая — не снята");
        }
        Err(e) => {
            tracing::warn!(user = %user, error = %e, "внутренние работы: пауза не снята");
        }
    }
}
