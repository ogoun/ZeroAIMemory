use std::collections::BTreeSet;

use super::*;

fn admin_call(
    base: &str,
    session: &crate::smoke::AdminSession,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value)> {
    let agent = crate::smoke::agent_with(Duration::from_secs(30));
    let url = format!("{base}{path}");
    let mut response = match method {
        "PATCH" => agent
            .patch(&url)
            .header("Cookie", &session.cookie)
            .header("X-CSRF-Token", &session.csrf)
            .content_type("application/json")
            .send(body.expect("PATCH body").to_string())?,
        "POST" => agent
            .post(&url)
            .header("Cookie", &session.cookie)
            .header("X-CSRF-Token", &session.csrf)
            .content_type("application/json")
            .send(body.expect("POST body").to_string())?,
        "DELETE" => agent
            .delete(&url)
            .header("Cookie", &session.cookie)
            .header("X-CSRF-Token", &session.csrf)
            .call()?,
        _ => bail!("admin_call: неизвестный метод {method}"),
    };
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string()?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

impl Session {
    /// Переносит размеченные цели в базу команды, а источники снимает из личной выдачи.
    /// Копии получают прежние ключи метрик: поиск оценивает содержимое, а не совпадение нового id.
    pub fn split_team(&mut self, targets: &BTreeSet<String>) -> Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        let admin = crate::smoke::admin_login(&self.base)?;
        let (status, value) = admin_call(
            &self.base,
            &admin,
            "PATCH",
            "/api/v1/admin/team",
            Some(&json!({
                "rev": 0,
                "enabled": true,
                "name": "eval-team",
                "default_role": "write",
                "review_all": false
            })),
        )?;
        if status != 200 {
            bail!("PATCH /admin/team: HTTP {status}: {value}");
        }

        let entries: BTreeMap<String, String> = self
            .entry_keys
            .iter()
            .map(|(id, key)| (key.clone(), id.clone()))
            .collect();
        for target in targets {
            let (source, original, copy_id) = if let Some(key) = target.strip_prefix(INSIGHT_REF) {
                let id = entries
                    .get(key)
                    .with_context(|| format!("нет insight {key} в загруженном корпусе"))?
                    .clone();
                (format!("i:{id}"), key.to_string(), id)
            } else {
                let (id, path) = self
                    .node_paths
                    .iter()
                    .find(|(_, path)| *path == target)
                    .map(|(id, path)| (id.clone(), path.clone()))
                    .with_context(|| format!("нет заметки {target} в загруженном корпусе"))?;
                (format!("n:{id}"), path, id)
            };
            let (status, value) = admin_call(
                &self.base,
                &admin,
                "POST",
                "/api/v1/proposals",
                Some(&json!({
                    "type": "team",
                    "source": source,
                    "reason": "Размеченный материал корпуса нужен для проверки общей памяти команды.",
                    "confirm": true
                })),
            )?;
            if status != 201 {
                bail!("перенос {target}: HTTP {status}: {value}");
            }
            let result = value["result_ref"]
                .as_str()
                .with_context(|| format!("перенос {target} не вернул result_ref: {value}"))?;
            let new_id = result
                .split_once(':')
                .map(|(_, id)| id.to_string())
                .context("result_ref команды без буквы ссылки")?;
            if target.starts_with(INSIGHT_REF) {
                self.entry_keys.insert(new_id, original);
            } else {
                self.node_paths.insert(new_id, original);
            }

            let (status, value) = if target.starts_with(INSIGHT_REF) {
                admin_call(
                    &self.base,
                    &admin,
                    "POST",
                    &format!("/api/v1/entries/{copy_id}/retract"),
                    Some(&json!({"reason": "Источник перенесён в базу команды для eval."})),
                )?
            } else {
                admin_call(
                    &self.base,
                    &admin,
                    "DELETE",
                    &format!("/api/v1/nodes/{copy_id}"),
                    None,
                )?
            };
            if status != 200 && status != 204 {
                bail!("снятие источника {target}: HTTP {status}: {value}");
            }
        }
        self.save_nodes()?;
        let dir = self.data.parent().context("каталог прогона")?;
        fs::write(
            dir.join(ENTRIES_FILE),
            serde_json::to_string(&self.entry_keys)?,
        )?;
        Ok(())
    }
}
