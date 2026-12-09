// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Правила проекта в WebUI (M9.1, правила проекта §10, §17.3): признак пути каталога `rules/`
// решения (как у сервера, §17.1), путь правила по пути узла, цель словами, адрес правила, корень
// решения без папки `rules`; кнопки решения и строка токенов кандидата с целью `project`.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  PROJECT_RULES_DIR,
  isProjectRulePath,
  projectRuleRel,
  ruleAddress,
  ruleTargetLabel,
  rootWithoutRules,
} from '../src/lib/projectRules.ts';
import { ruleButtons } from '../src/lib/tidyCard.ts';
import { rulesTokensText } from '../src/lib/worksText.ts';

test('project_rules_path_predicate', () => {
  assert.equal(PROJECT_RULES_DIR, 'rules');
  // таблица §17.1: сам каталог и узлы под ним на любой глубине
  for (const p of ['rules', 'rules/a', 'rules/a/b']) assert.equal(isProjectRulePath(p), true, p);
  // имя — побайтно: другой регистр, похожие имена, вложенная папка `rules`, пробелы — обычные папки
  for (const p of ['Rules/a', 'RULES', 'rules-old/a', 'rulesx', 'a/rules/b', 'a/rules', 'правила/a', 'rules /a', ' rules/a', '']) {
    assert.equal(isProjectRulePath(p), false, p);
  }
});

test('project_rule_rel', () => {
  assert.equal(projectRuleRel('rules/a/b'), 'a/b');
  assert.equal(projectRuleRel('rules/a'), 'a');
  // сам каталог, пустой хвост и прочие пути — не правило
  assert.equal(projectRuleRel('rules'), null);
  assert.equal(projectRuleRel('rules/'), null);
  assert.equal(projectRuleRel('Rules/a'), null);
  assert.equal(projectRuleRel('a/rules/b'), null);
});

test('rule_target_label', () => {
  assert.equal(ruleTargetLabel('project', 'ZeroAIMemory'), 'Проект «ZeroAIMemory»');
  // у общих имя не нужно
  assert.equal(ruleTargetLabel('all', 'ZeroAIMemory'), 'Общие (Rules)');
  assert.equal(ruleTargetLabel('all', ''), 'Общие (Rules)');
});

test('rule_address', () => {
  assert.equal(ruleAddress('all', 'git/коммиты'), 'rules:/git/коммиты');
  assert.equal(ruleAddress('project', 'архитектура/слои'), 'solution:/rules/архитектура/слои');
  // адрес принятого правила проекта — по пути узла без `rules/`
  assert.equal(ruleAddress('project', projectRuleRel('rules/db/миграции') ?? ''), 'solution:/rules/db/миграции');
});

test('root_without_rules', () => {
  const node = (kind: 'note' | 'folder', path: string) => ({ kind, path, name: path });
  const root = [node('folder', 'rules'), node('note', 'rules'), node('folder', 'Rules'), node('folder', 'docs'), node('note', 'README')];
  const shown = rootWithoutRules(root);
  // папка `rules` убрана; заметка `rules` и похожие папки — остались, порядок прежний
  assert.deepEqual(
    shown.map((n) => `${n.kind}:${n.path}`),
    ['note:rules', 'folder:Rules', 'folder:docs', 'note:README'],
  );
  // без папки — список тот же
  assert.deepEqual(rootWithoutRules([node('note', 'a')]), [node('note', 'a')]);
  assert.deepEqual(rootWithoutRules([]), []);
});

test('rule_buttons_project', () => {
  const p = ruleButtons(152, 'project', 'ZeroAIMemory');
  assert.equal(p.add.label, 'Добавить в правила проекта');
  assert.equal(p.add.consequence, 'правило будет в каждой сессии проекта «ZeroAIMemory»: ~152 токена');
  assert.equal(p.decline.label, 'Не добавлять');
  assert.equal(p.decline.consequence, 'правила проекта не меняются; источник больше не предлагается');
  assert.equal(ruleButtons(null, 'project', 'Альфа').add.consequence, 'правило будет в каждой сессии проекта «Альфа»');
  // прирост 0 и меньше — без числа
  assert.equal(ruleButtons(0, 'project', 'Альфа').add.consequence, 'правило будет в каждой сессии проекта «Альфа»');
  // цель `all` — прежние тексты
  const a = ruleButtons(1, 'all', 'ZeroAIMemory');
  assert.equal(a.add.label, 'Добавить в Rules');
  assert.equal(a.add.consequence, 'правило будет в каждой сессии всех ваших проектов: ~1 токен');
  assert.equal(a.decline.consequence, 'Rules не меняются; источник больше не предлагается');
});

test('rules_tokens_text_project', () => {
  assert.equal(rulesTokensText({ now: 410, after: 455 }, 'project'), 'Правила проекта в каждой сессии проекта: 410 → 455 токенов (+45)');
  assert.equal(rulesTokensText({ now: 0, after: 43 }, 'project'), 'Правила проекта в каждой сессии проекта: 0 → 43 токена (+43)');
  assert.equal(rulesTokensText({ now: 20, after: 21 }, 'all'), 'Rules в каждой сессии: 20 → 21 токен (+1)');
  assert.equal(rulesTokensText(undefined, 'project'), '');
});
