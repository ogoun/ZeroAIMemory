// Правила проекта в WebUI (M9.1, правила проекта §10; признак `project_rules`): каталог `rules/`
// пространства решения — его правила, действуют в каждой сессии проекта у всех участников. Здесь —
// признак пути (тот же, что у сервера: `zam_core::space::is_project_rules_path`, §4.1), цель правила
// словами и его адрес (`rules:/<путь>` | `solution:/rules/<путь>`, §4.2), корень решения без папки
// `rules` (она в дереве — строкой «Rules», §10.1). Чистые функции дерева (`Tree.svelte`), страницы
// заметки (`DocView.svelte`, окно `RuleMoveDialog.svelte`) и «Предложений» (`Proposals.svelte`).
// Модуль без DOM и без runtime-импортов: его читает `node --test` (`web/test/projectRules.test.ts`).

/** Цель правила (поле API `scope`, §3): `all` — общие правила (Rules пользователя), `project` —
 * каталог `rules/` решения. */
export type RuleScope = 'all' | 'project';

/** Каталог правил проекта — корневая папка с этим именем в пространстве решения (§4.1). */
export const PROJECT_RULES_DIR = 'rules';

/** Узел — каталог правил проекта или узел под ним: ровно `rules` или `rules/…`, имя — побайтно
 * (`Rules/`, `rules-old/`, `правила/` — обычные папки; §4.1, §17.1). */
export const isProjectRulePath = (path: string): boolean =>
  path === PROJECT_RULES_DIR || path.startsWith(`${PROJECT_RULES_DIR}/`);

/** Путь правила проекта по пути узла: `rules/a/b` → `a/b`; сам каталог и прочие пути — `null`
 * (как `zam_core::space::project_rule_rel`). [решение исполнителя M9.1]: адрес принятого и
 * перенесённого правила и путь по умолчанию в окне переноса. */
export function projectRuleRel(path: string): string | null {
  const rel = path.startsWith(`${PROJECT_RULES_DIR}/`) ? path.slice(PROJECT_RULES_DIR.length + 1) : '';
  return rel || null;
}

/** Цель словами (§10.2): «Общие (Rules)» или «Проект «<имя>»». */
export const ruleTargetLabel = (scope: RuleScope, name: string): string =>
  scope === 'project' ? `Проект «${name}»` : 'Общие (Rules)';

/** Адрес правила по пути правила (без `rules/`, §3): `rules:/<путь>` или `solution:/rules/<путь>`
 * — как в текстах сервера (`RuleTarget::address`, §8.1). */
export const ruleAddress = (scope: RuleScope, path: string): string =>
  scope === 'project' ? `solution:/${PROJECT_RULES_DIR}/${path}` : `rules:/${path}`;

/** Корень пространства решения без папки `rules` (§10.1): она — строкой «Rules» решения. Заметка
 * с путём `rules` — не каталог, остаётся в списке. */
export const rootWithoutRules = <T extends { kind: string; path: string }>(nodes: T[]): T[] =>
  nodes.filter((n) => !(n.kind === 'folder' && n.path === PROJECT_RULES_DIR));
