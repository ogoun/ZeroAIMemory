-- system.db, §11 ТЗ (этап M8.2, спецификация docs/specs/2026-11-30-m8.2-tokens-cleanup.md §1):
-- область токена. NULL — «всё»: все проекты пользователя (и созданные после выпуска токена) и
-- глобальная область Knowledge; так остаются все токены, выпущенные до миграции. Ограниченная
-- область — JSON {"solutions": ["<agent_solution_id>", …], "knowledge": true|false}: токен видит
-- только эти решения и Knowledge по признаку; Rules — любому токену. Задаётся только при выпуске.
ALTER TABLE tokens ADD COLUMN scope TEXT NULL CHECK (scope IS NULL OR json_valid(scope));
