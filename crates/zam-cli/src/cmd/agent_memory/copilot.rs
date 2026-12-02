//! GitHub Copilot (M8.7 §7.1): Copilot Memory — в облаке GitHub (для Pro/Pro+ включена с
//! 2026-03-04), API переноса нет, ключа в файлах проекта нет — только совет человеку. Агент
//! используется в проекте, если в нём есть `.github/copilot-instructions.md` или
//! `.github/copilot-memories.jsonl` **[решение исполнителя M8.7]**.
use super::{Adapter, Disable, Env, Read, Store};

pub struct Copilot;

impl Adapter for Copilot {
    fn id(&self) -> &'static str {
        "copilot"
    }

    fn title(&self) -> &'static str {
        "GitHub Copilot"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[
            ".github/copilot-instructions.md",
            ".github/copilot-memories.jsonl",
        ]
    }

    fn detect(&self, _env: &Env) -> Option<Store> {
        None
    }

    fn read(&self, _env: &Env, _store: &Store) -> Read {
        Read::default()
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Advice(
            "Copilot Memory хранится в облаке GitHub — выключите в Repository Settings → Copilot → \
             Memory; Copilot CLI — \"memory\": false в ~/.copilot/settings.json или /memory off",
        )
    }
}
