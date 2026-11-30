// Область токена (M8.2 §1, признак сервера `token_scope`): типы ответа и запроса выпуска и текст
// колонки «Доступ» списков токенов. Модуль без runtime-импортов — модульный тест
// (`test/tokenScope.test.ts`).

/** Область токена в списках: проекты (`name` — `null`, если решения уже нет) и Knowledge. */
export interface TokenScopeInfo {
  solutions: { guid: string; name: string | null }[];
  knowledge: boolean;
}

/** Поле `scope` выпуска токена: GUID проектов и признак глобальной области Knowledge. */
export interface TokenScopeReq {
  solutions: string[];
  knowledge: boolean;
}

/** Колонка «Доступ»: `null` (и нет поля у старого сервера) — «всё»; иначе имена проектов через
 * запятую (решения нет в реестре — GUID) и «+ Knowledge»; только Knowledge — «Knowledge». */
export function tokenScopeText(scope: TokenScopeInfo | null | undefined): string {
  if (!scope) return 'всё';
  const names = scope.solutions.map((s) => s.name ?? s.guid).join(', ');
  if (!scope.knowledge) return names || '—';
  return names ? `${names} + Knowledge` : 'Knowledge';
}
