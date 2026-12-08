//! Чтение узлов: по id и пути, содержимое ревизии, дети, поиск по имени.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use zam_core::Id;

use super::{NODE_COLS, Node, NodeKind, live_by_path, load_node, node_row, revision_text};
use crate::paths::NodePath;
use crate::{Db, StoreError};

/// Узел по id, в том числе удалённый (`deleted_at` заполнен). Нет → `NotFound`.
pub async fn get_node(db: &Db, id: Id) -> Result<Node, StoreError> {
    db.read(move |c| load_node(c, id)).await
}

/// Живой узел по пути. Нет → `NotFound`.
pub async fn get_node_by_path(db: &Db, space_id: Id, path: &NodePath) -> Result<Node, StoreError> {
    let path = path.as_str().to_string();
    db.read(move |c| live_by_path(c, space_id, &path)?.ok_or(StoreError::NotFound))
        .await
}

/// Текст ревизии `rev` (по умолчанию текущей): `(rev, content)`.
/// Нет узла или ревизии (у папки ревизий нет) → `NotFound`.
pub async fn node_content(db: &Db, id: Id, rev: Option<i64>) -> Result<(i64, String), StoreError> {
    db.read(move |c| {
        let rev = match rev {
            Some(r) => r,
            None => c
                .query_row("SELECT current_rev FROM nodes WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(StoreError::NotFound)?,
        };
        Ok((rev, revision_text(c, id, rev)?))
    })
    .await
}

/// Живые дети `parent` (`None` — корень пространства): папки, затем заметки, по имени.
/// `depth > 1` — плоский список в порядке обхода в глубину (pre-order) не глубже
/// `depth` уровней; связь восстанавливается по `parent_id`. `depth = 0` трактуется как 1.
pub async fn list_children(
    db: &Db,
    space_id: Id,
    parent: Option<Id>,
    depth: u32,
) -> Result<Vec<Node>, StoreError> {
    let depth = depth.max(1);
    db.read(move |c| {
        // один запрос — один снимок данных для всего поддерева
        let mut st = c.prepare(&children_sql())?;
        let rows = st.query_map(params![space_id, parent, depth], node_row)?;
        let mut by_parent: HashMap<Option<Id>, Vec<Node>> = HashMap::new();
        for n in rows {
            let n = n?;
            by_parent.entry(n.parent_id).or_default().push(n);
        }
        for v in by_parent.values_mut() {
            v.sort_by(|a, b| (a.kind, &a.name, a.id).cmp(&(b.kind, &b.name, b.id)));
        }
        let mut out = Vec::new();
        preorder(&mut by_parent, parent, &mut out);
        Ok(out)
    })
    .await
}

/// Правила проекта пространства решения `space_id` (M9.1, правила проекта §4.1): живые заметки
/// под живой корневой папкой [`zam_core::space::PROJECT_RULES_DIR`] на любой глубине (до 16
/// уровней от корня пространства, как у Rules) в порядке обхода [`list_children`]. Папки нет или
/// по пути `rules` лежит заметка — пустой список. Вид пространства проверяет вызывающий.
pub async fn project_rule_notes(db: &Db, space_id: Id) -> Result<Vec<Node>, StoreError> {
    let dir = NodePath::parse(zam_core::space::PROJECT_RULES_DIR)?;
    let folder = match get_node_by_path(db, space_id, &dir).await {
        Ok(n) if n.kind == NodeKind::Folder => n,
        Ok(_) | Err(StoreError::NotFound) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(list_children(db, space_id, Some(folder.id), 15)
        .await?
        .into_iter()
        .filter(|n| n.kind == NodeKind::Note)
        .collect())
}

/// Запрос поддерева для [`list_children`]: `?1` — пространство, `?2` — родитель,
/// `?3` — глубина. Шаг рекурсии ограничен `space_id`, чтобы работал индекс
/// `nodes_live_children`. `CROSS JOIN` фиксирует порядок (задача 19b M3): от строки очереди
/// `t` к её детям по полному ключу `(space_id, parent_id)` и от `t` к строке узла. При
/// обычном `JOIN` планировщик ставил `nodes` внешним циклом: каждый шаг рекурсии
/// просматривал все узлы пространства (с корзиной), а итоговая выборка — всю таблицу.
pub(crate) fn children_sql() -> String {
    format!(
        "WITH RECURSIVE t (id, lvl) AS (
             SELECT id, 1 FROM nodes
             WHERE space_id = ?1 AND parent_id IS ?2 AND deleted_at IS NULL
             UNION ALL
             SELECT c.id, t.lvl + 1 FROM t CROSS JOIN nodes c
             ON c.space_id = ?1 AND c.parent_id = t.id AND c.deleted_at IS NULL
             WHERE t.lvl < ?3
         )
         SELECT {NODE_COLS} FROM t CROSS JOIN nodes n ON n.id = t.id"
    )
}

fn preorder(
    by_parent: &mut HashMap<Option<Id>, Vec<Node>>,
    parent: Option<Id>,
    out: &mut Vec<Node>,
) {
    let Some(children) = by_parent.remove(&parent) else {
        return;
    };
    for n in children {
        let id = n.id;
        out.push(n);
        preorder(by_parent, Some(id), out);
    }
}

/// Живые заметки с точно таким именем, по пути (для разрешения вики-ссылок).
pub async fn find_by_name(db: &Db, space_id: Id, name: &str) -> Result<Vec<Node>, StoreError> {
    let name = name.to_string();
    db.read(move |c| {
        let mut st = c.prepare(&format!(
            "SELECT {NODE_COLS} FROM nodes n
             WHERE n.space_id = ?1 AND n.name = ?2 AND n.kind = 'note' AND n.deleted_at IS NULL
             ORDER BY n.path"
        ))?;
        let rows = st.query_map(params![space_id, name], node_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Attribution, AuthorKind, NewNote, UserDbs, create_folder, create_note, create_solution,
        delete_node,
    };

    async fn note(db: &Db, space: Id, path: &str) -> Node {
        create_note(
            db,
            NewNote {
                space_id: space,
                path: NodePath::parse(path).unwrap(),
                content: format!("# {path}\n\nтекст\n"),
                l0: None,
                attrib: Attribution::new(AuthorKind::Human),
            },
        )
        .await
        .unwrap()
    }

    async fn paths(db: &Db, space: Id) -> Vec<String> {
        project_rule_notes(db, space)
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.path)
            .collect()
    }

    /// §17.1 (M9.1, правила проекта): папки `rules` нет — пусто; по пути `rules` заметка — пусто;
    /// вложенные заметки — в порядке обхода `list_children` (папки, затем заметки, по имени);
    /// похожие папки и вложенная `rules` — не правила; удалённые не входят.
    #[tokio::test]
    async fn project_rule_notes_cases() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/unit-tmp/zam-store-project-rule-notes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = UserDbs::new(dir).get(Id::new()).await.unwrap();
        let (sol, _) = create_solution(&db, "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e31", "Проект")
            .await
            .unwrap();
        let space = sol.id;
        // папки нет
        assert!(paths(&db, space).await.is_empty());
        // заметка (не папка) по пути `rules` — не каталог
        let plain = note(&db, space, "rules").await;
        assert!(paths(&db, space).await.is_empty());
        delete_node(&db, plain.id, AuthorKind::Human).await.unwrap();
        // пустой каталог
        create_folder(&db, space, NodePath::parse("rules").unwrap())
            .await
            .unwrap();
        assert!(paths(&db, space).await.is_empty());
        for p in [
            "rules/a",
            "rules/sub/b",
            "rules/sub/deep/c",
            "Rules/x",
            "rules-old/y",
            "правила/z",
            "docs/rules/w",
        ] {
            note(&db, space, p).await;
        }
        assert_eq!(
            paths(&db, space).await,
            ["rules/sub/deep/c", "rules/sub/b", "rules/a"]
        );
        // удалённая — не правило
        let gone = get_node_by_path(&db, space, &NodePath::parse("rules/sub/b").unwrap())
            .await
            .unwrap();
        delete_node(&db, gone.id, AuthorKind::Human).await.unwrap();
        assert_eq!(paths(&db, space).await, ["rules/sub/deep/c", "rules/a"]);
    }
}
