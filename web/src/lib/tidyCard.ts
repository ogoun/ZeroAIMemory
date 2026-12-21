// Карточка предложения уборки памяти (M7.5, спецификация §8.8 п. 1; сервер — §8.7,
// `GET /proposals?type=tidy`, признак `tidy`): тексты типа кандидата, сигналов и операции, дифф
// `merge` для `DiffView` (`keep` против `text` или `drop`), доступность «Применить» (`stale` —
// кнопка недоступна с объяснением), поля и тело окна «Применить», текст отказа 409. Решает только
// человек: страница ничего не применяет сама, «Применить» — его действие на текущей ревизии.
// M7.7 (§13.3, решения 185, 186): подписи кнопок решения — глагол операции и вид записи
// («Отозвать ловушку» / «Не отзывать», «Отправить сбой на пересмотр» / «Запись верна»), строка
// последствий под каждой кнопкой, «Запись верна» у «возможно устарело» подтверждает ссылки на
// файлы; строка статуса после решения («Отклонено: «…»»); операция `confirm`; факты записей
// карточки (`record_facts`). Модуль без DOM и без runtime-импортов, кроме `.ts`: его читает
// `node --test` (`web/test/tidyCard.test.ts`).
import { plural } from './plural.ts';
import { kindNoun, type FileFact } from './recordTools.ts';
import type { RuleScope } from './projectRules';

/** Тип кандидата сборщика (`zam_store::tidy::CandidateType`). */
export type TidyCandidate = 'contradiction' | 'probe_fail' | 'stale' | 'near_duplicate' | 'noisy' | 'repetition';
/** Операция кандидата (`zam_store::tidy::Op`); удаления нет. */
export type TidyOpName = 'merge' | 'retract' | 'revisit' | 'triggers' | 'term' | 'append' | 'confirm' | 'keep' | 'compact';

/** Запись кандидата (`payload.records`): ссылка и ревизия на момент предложения, L1. */
export interface TidyRecord {
  ref: string;
  rev: number;
  kind: string;
  insight_kind?: string | null;
  space?: string;
  title: string;
  l1: string;
  status?: string | null;
  certainty?: string | null;
  /** `certainty = axiom` — «решение человека». */
  human_decision?: boolean;
  /** Время записи (с M7.7). */
  created_at?: string;
}

/** Связанная запись в фактах карточки (`record_facts[].related`, M7.7 §13.3): почему связана —
 * `link:<тип>`, `files:<путь>`. */
export interface RelatedFact {
  ref: string;
  rev?: number;
  title: string;
  kind?: string;
  insight_kind?: string | null;
  certainty?: string | null;
  status?: string | null;
  space?: string;
  space_name?: string | null;
  space_kind?: string | null;
  created_at?: string;
  why: string[];
}

/** Живое состояние записи предложения (`record_facts`, только карточка `GET /proposals/{id}`):
 * пространство, вид, надёжность, ревизия, время записи и правки, первые строки, показы, ссылки на
 * файлы, связанные записи. Удалённая — `live: false`. */
export interface RecordFacts {
  ref: string;
  live: boolean;
  rev?: number;
  space?: string;
  space_name?: string | null;
  space_kind?: string | null;
  kind?: string;
  insight_kind?: string | null;
  status?: string | null;
  certainty?: string | null;
  title?: string;
  head?: string;
  created_at?: string;
  updated_at?: string;
  usage?: { shown: number; opened: number; useful: number; useless: number };
  files?: FileFact[];
  related?: RelatedFact[];
}

export interface TidyTrigger {
  type: string;
  pattern: string;
  tools?: string[] | null;
}

/** Операция итога исполнителя (`payload.op`). */
export interface TidyOp {
  op: TidyOpName | string;
  keep?: string;
  drop?: string;
  target?: string;
  text?: string;
  triggers?: TidyTrigger[];
  title?: string;
  definition?: string;
  aliases?: string[];
  /** `confirm`: доказательство — более поздняя связанная запись `theorem`/`axiom`. */
  evidence?: string;
}

export interface TidySignal {
  name: string;
  value: string;
}

/** Поля карточки уборки сверх общих полей предложения. */
export interface TidyFields {
  status: string;
  candidate: TidyCandidate | string;
  signals: TidySignal[] | null;
  records: TidyRecord[] | null;
  ops?: string[] | null;
  op: TidyOp | null;
  /** Запись изменилась после предложения (ревизия не та): «Применить» — 409. */
  stale: boolean;
  /** Связанные записи, которые видел исполнитель (с M7.7; раньше — нет). */
  related?: TidyRecord[] | null;
  /** Факты записей — только у карточки. */
  record_facts?: RecordFacts[] | null;
}

// ---- тип кандидата ----

export const CANDIDATE_TITLE: Record<string, string> = {
  contradiction: 'Противоречие',
  probe_fail: 'Проба не находит запись',
  stale: 'Возможно устарело',
  near_duplicate: 'Почти-дубли',
  noisy: 'Шумная подсказка',
  repetition: 'Повтор в тексте',
};

/** Что значит тип кандидата — строка под заголовком карточки. */
export const CANDIDATE_NOTE: Record<string, string> = {
  contradiction: 'Записи противоречат друг другу (связь contradicts) дольше трёх суток, и обе действуют.',
  probe_fail: 'Пробный вопрос ночной проверки не находит запись ни в бюджете, ни в глубоком поиске три ночи подряд.',
  stale: 'Изменились файлы, на которые ссылается запись, или она давно на пересмотре.',
  near_duplicate: 'Записи почти совпадают по смыслу или по имени термина.',
  noisy: 'Подсказку часто показывают, но агент её не открывает и полезной не отмечает.',
  repetition: 'Подряд повторяются одинаковые предложения.',
};

export const candidateTitle = (c: string): string => CANDIDATE_TITLE[c] ?? c;

/** Заголовок карточки: «Почти-дубли: «A» и «B»», «Возможно устарело: «A»». */
export function tidyTitle(f: Pick<TidyFields, 'candidate' | 'records'>): string {
  const titles = (f.records ?? []).map((r) => `«${r.title}»`);
  const head = candidateTitle(f.candidate);
  if (!titles.length) return head;
  return `${head}: ${titles.length > 2 ? `${titles.slice(0, -1).join(', ')} и ${titles.at(-1)}` : titles.join(' и ')}`;
}

// ---- сигналы ----

const DAYS: [string, string, string] = ['сутки', 'суток', 'суток'];
const n = (v: string): number => Number(v);
const days = (v: string): string => `${v} ${plural(n(v), ...DAYS)}`;

/** Сигнал сборщика строкой для человека. */
export function signalText(s: TidySignal): string {
  const v = s.value;
  switch (s.name) {
    case 'cosine':
      return `Сходство по смыслу (косинус): ${v.replace('.', ',')}`;
    case 'same_name':
      return `Совпадает имя термина: «${v}»`;
    case 'contradicts_days':
      return `Противоречие не разрешено ${days(v)}`;
    case 'stale_refs':
      return `Изменились связанные файлы: ${v}`;
    case 'stale_file':
      return `Файл: ${v}`;
    case 'recorded_at':
      return `Записано: ${v}`;
    case 'stale_weak':
      return `Слабый сигнал: ${v}`;
    case 'revisit_days':
      return `На пересмотре ${days(v)}`;
    case 'probe_fails':
      return `Не находится ${v} ${plural(n(v), 'ночной прогон', 'ночных прогона', 'ночных прогонов')} подряд`;
    case 'question':
      return `Вопрос пробы: «${v}»`;
    case 'shown':
      return `Показов подсказкой: ${v}`;
    case 'opened':
      return `Открыто агентом: ${v}`;
    case 'useful':
      return `Отмечено полезным: ${v}`;
    default:
      return `${s.name}: ${v}`;
  }
}

// ---- операция ----

export const OP_TITLE: Record<string, string> = {
  merge: 'Объединить',
  retract: 'Отозвать',
  revisit: 'На пересмотр',
  triggers: 'Заменить триггеры',
  term: 'Термин',
  append: 'Дописать',
  compact: 'Убрать повторы',
  confirm: 'Подтвердить гипотезу',
  keep: 'Оставить как есть',
};

/** Запись кандидата по ссылке (или связанная, которую видел исполнитель); иначе — `null`. */
export const recordOf = (f: Pick<TidyFields, 'records'> & Partial<Pick<TidyFields, 'related'>>, ref: string | undefined): TidyRecord | null =>
  (ref && ((f.records ?? []).find((r) => r.ref === ref) ?? (f.related ?? []).find((r) => r.ref === ref))) || null;

/** Подпись записи: «Заголовок» (i:…), запись вне кандидата — только ссылка. */
export function recordLabel(f: Pick<TidyFields, 'records'> & Partial<Pick<TidyFields, 'related'>>, ref: string | undefined): string {
  const r = recordOf(f, ref);
  return r ? `«${r.title}» (${r.ref})` : (ref ?? '?');
}

const triggerText = (t: TidyTrigger): string => `${t.type} «${t.pattern}»${t.tools?.length ? ` (${t.tools.join(', ')})` : ''}`;

/** Операция строкой: что произойдёт с записями, если человек её применит. */
export function opText(f: Pick<TidyFields, 'op' | 'records'> & Partial<Pick<TidyFields, 'related'>>): string {
  const op = f.op;
  if (!op) return 'Операции нет.';
  const label = (r: string | undefined) => recordLabel(f, r);
  switch (op.op) {
    case 'merge':
      return op.text
        ? `Объединить: ${label(op.keep)} замещается новой записью с объединённым текстом, ${label(op.drop)} отзывается как дубль.`
        : `Объединить: ${label(op.drop)} отзывается как дубль ${label(op.keep)}; текст ${op.keep ?? ''} не меняется.`;
    case 'retract':
      return `Отозвать ${label(op.target)}: запись остаётся в истории со статусом «отозвана».`;
    case 'revisit':
      return `Отправить ${label(op.target)} на пересмотр (статус «на пересмотре»).`;
    case 'triggers': {
      const list = op.triggers ?? [];
      return `Заменить триггеры ${label(op.target)}: ${list.length ? list.map(triggerText).join('; ') : 'без триггеров'}.`;
    }
    case 'term':
      return op.target
        ? `Псевдонимы к термину ${label(op.target)}: ${(op.aliases ?? []).join(', ')}.`
        : `Новый термин «${op.title ?? ''}»: ${op.definition ?? ''}${op.aliases?.length ? ` Псевдонимы: ${op.aliases.join(', ')}.` : ''}`;
    case 'compact':
      return 'Убрать повторяющиеся предложения и сохранить историю.';
    case 'append':
      return `Дописать к ${label(op.target)} текст ниже.`;
    case 'confirm':
      return `Подтвердить гипотезу ${label(op.target)}: надёжность станет theorem, доказательство — более поздняя запись ${label(op.evidence)}.`;
    case 'keep':
      return 'Оставить как есть.';
    default:
      return `Операция ${op.op}.`;
  }
}

/** Краткая операция для строки списка: «Объединить», «Отозвать «A»». */
export function opShort(f: Pick<TidyFields, 'op' | 'records'>): string {
  const op = f.op;
  if (!op) return '';
  const title = OP_TITLE[op.op] ?? op.op;
  const target = op.op === 'merge' ? op.drop : op.target;
  const r = recordOf(f, target);
  return r ? `${title}: «${r.title}»` : title;
}

/** Записи «решение человека» (`axiom`) — предупреждение в карточке и окне «Применить». */
export function humanDecisionText(f: Pick<TidyFields, 'records'>): string {
  const h = (f.records ?? []).filter((r) => r.human_decision);
  if (!h.length) return '';
  const list = h.map((r) => `«${r.title}» (${r.ref})`).join(', ');
  return h.length === 1
    ? `${list} — решение человека (axiom): меняйте её, только если она явно ошибочна.`
    : `${list} — решения человека (axiom): меняйте их, только если они явно ошибочны.`;
}

// ---- дифф `merge` (`DiffView`) ----

/** Строк в диффе, при которых считается построчный дифф (больше — целиком «было/стало»). */
export const DIFF_LINES_MAX = 2000;

const lines = (s: string): string[] => (s === '' ? [] : s.replace(/\r\n?/g, '\n').replace(/\n$/, '').split('\n'));

/**
 * Построчный дифф `a` → `b` в формате, который понимает `DiffView`: шапка `--- from` / `+++ to`,
 * один кусок `@@ -1,N +1,M @@` и строки «␠», «-», «+» (наибольшая общая подпоследовательность
 * строк; тексты больше `DIFF_LINES_MAX` строк — целиком «-» и «+»). Одинаковые тексты — пустая
 * строка (`DiffView` пишет «Различий нет.»).
 */
export function lineDiff(a: string, b: string, from: string, to: string): string {
  const x = lines(a);
  const y = lines(b);
  if (x.length === y.length && x.every((l, i) => l === y[i])) return '';
  const out: string[] = [];
  if (x.length > DIFF_LINES_MAX || y.length > DIFF_LINES_MAX) {
    out.push(...x.map((l) => `-${l}`), ...y.map((l) => `+${l}`));
  } else {
    // длины общих подпоследовательностей суффиксов: lcs[i][j] — для x[i..], y[j..]
    const lcs: number[][] = Array.from({ length: x.length + 1 }, () => new Array<number>(y.length + 1).fill(0));
    for (let i = x.length - 1; i >= 0; i--) {
      for (let j = y.length - 1; j >= 0; j--) {
        lcs[i][j] = x[i] === y[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < x.length && j < y.length) {
      if (x[i] === y[j]) {
        out.push(` ${x[i]}`);
        i++;
        j++;
      } else if (lcs[i + 1][j] >= lcs[i][j + 1]) {
        out.push(`-${x[i++]}`);
      } else {
        out.push(`+${y[j++]}`);
      }
    }
    while (i < x.length) out.push(`-${x[i++]}`);
    while (j < y.length) out.push(`+${y[j++]}`);
  }
  return [`--- ${from}`, `+++ ${to}`, `@@ -1,${x.length} +1,${y.length} @@`, ...out].join('\n') + '\n';
}

/** Что сравнивает дифф `merge`. */
export interface MergeDiff {
  /** `text` — `keep` против объединённого текста; `drop` — `keep` против `drop` (текста нет). */
  against: 'text' | 'drop';
  /** Подпись диффа. */
  caption: string;
  diff: string;
}

/**
 * Дифф карточки `merge` (§8.8 п. 1): `keep` против `text`, без текста — против `drop`. Тексты
 * записей — полные тела (`bodies` по ссылке; не загрузились — L1 из предложения, с пометкой);
 * правка человеком в окне (`edited`) заменяет `text`. Не `merge` — `null`.
 */
export function mergeDiff(
  f: Pick<TidyFields, 'op' | 'records'>,
  bodies: Record<string, string | undefined> = {},
  edited?: string,
): MergeDiff | null {
  const op = f.op;
  if (op?.op !== 'merge') return null;
  const keep = recordOf(f, op.keep);
  const drop = recordOf(f, op.drop);
  const text = (r: TidyRecord | null, ref: string | undefined) => (ref && bodies[ref] !== undefined ? bodies[ref]! : (r?.l1 ?? ''));
  const l1 = (ref: string | undefined) => (ref && bodies[ref] === undefined ? ' (L1)' : '');
  const keepText = text(keep, op.keep);
  // правка в окне — пустая: без текста (у `merge` с предложенным текстом окно её не отправит)
  const merged = edited !== undefined ? (edited.trim() ? edited : undefined) : op.text || undefined;
  if (merged !== undefined) {
    return {
      against: 'text',
      caption: `Что станет с ${recordLabel(f, op.keep)}: было${l1(op.keep)} — стало (объединённый текст)`,
      diff: lineDiff(keepText, merged, `${op.keep ?? ''}${l1(op.keep)}`, 'объединённый текст'),
    };
  }
  return {
    against: 'drop',
    caption: `Чем различаются ${recordLabel(f, op.keep)} и ${recordLabel(f, op.drop)}${l1(op.keep) || l1(op.drop) ? ' (L1)' : ''}`,
    diff: lineDiff(keepText, text(drop, op.drop), `${op.keep ?? ''}${l1(op.keep)}`, `${op.drop ?? ''}${l1(op.drop)}`),
  };
}

// ---- «Применить» ----

/** Объяснение недоступной кнопки «Применить» и отказа 409 `code: stale`. */
export const STALE_TEXT =
  'Запись изменилась после предложения — применить нельзя: ревизия не та. Кандидат вернётся следующей ночью с новыми ревизиями; предложение можно отклонить.';

/** Решение по карточке: `show` — ряд решения есть (предложение открыто), `apply` — «Применить»
 * доступно; иначе `why` — объяснение у кнопки. */
export function decideState(f: Pick<TidyFields, 'status' | 'stale'>): { show: boolean; apply: boolean; why: string } {
  if (f.status !== 'proposed') return { show: false, apply: false, why: f.status === 'stale' ? STALE_TEXT : '' };
  if (f.stale) return { show: true, apply: false, why: STALE_TEXT };
  return { show: true, apply: true, why: '' };
}

/** Окно «Применить»: поле текста (`merge`, `append`) или подтверждение без полей. */
export interface ApplyForm {
  /** `text` — с полем текста; `confirm` — окно-подтверждение. */
  kind: 'text' | 'confirm';
  /** Подпись поля. */
  label: string;
  /** Текст поля при открытии (предложенный исполнителем). */
  initial: string;
  /** Пустое поле не отправить (у `append` и у `merge` с предложенным текстом). */
  required: boolean;
  /** Подсказка под полем. */
  hint: string;
  /** Необратимо по смыслу (отзыв): красная кнопка, фокус — на «Отмена». */
  danger: boolean;
}

export function applyForm(f: Pick<TidyFields, 'op' | 'records'>): ApplyForm {
  const op = f.op;
  const confirm = (danger: boolean): ApplyForm => ({ kind: 'confirm', label: '', initial: '', required: false, hint: '', danger });
  switch (op?.op) {
    case 'merge':
      return op.text
        ? {
            kind: 'text',
            label: 'Текст объединённой записи',
            initial: op.text,
            required: true,
            hint: `Текст заменит ${op.keep ?? ''}; ${op.drop ?? ''} отзывается как дубль. Достоверность новой записи — меньшая из двух; без правки текста — не выше theorem.`,
            danger: false,
          }
        : {
            kind: 'text',
            label: 'Текст объединённой записи (необязательно)',
            initial: '',
            required: false,
            hint: `Пусто — ${op.drop ?? ''} отзывается как дубль ${op.keep ?? ''}, текст ${op.keep ?? ''} не меняется. С текстом — ${op.keep ?? ''} замещается новой записью.`,
            danger: false,
          };
    case 'append':
      return { kind: 'text', label: 'Дописать', initial: op.text ?? '', required: true, hint: `Текст допишется в конец ${op.target ?? ''} новой ревизией.`, danger: false };
    case 'retract':
      return confirm(true);
    default:
      // revisit, triggers, term, confirm — подтверждение без полей
      return confirm(false);
  }
}

/**
 * Тело `POST /proposals/{id}/accept` по набранному `typed` (§8.7 п. 3: `text` — правка человеком
 * текста `merge` или `append`): текст отправляется, только если человек его изменил (тот же текст —
 * как без правки: достоверность `merge` — не выше `theorem`); пустое необязательное поле `merge` —
 * без текста. Пустое обязательное — ошибка (`Error`).
 */
export function applyBody(form: ApplyForm, typed: string): { text?: string } {
  if (form.kind !== 'text') return {};
  const t = typed.trim();
  if (!t) {
    if (form.required) throw new Error(`${form.label}: пустой текст.`);
    return {};
  }
  return t === form.initial.trim() ? {} : { text: t };
}

/** Текст отказа «Применить» по ответу сервера 409 (`code`): `stale` — запись изменилась,
 * `not_open` — предложение уже решено (другим окном или ночью). Иное — `null`. */
export function conflictText(code: unknown, status?: unknown): string | null {
  if (code === 'stale') return STALE_TEXT;
  if (code === 'not_open') return `Предложение уже решено${typeof status === 'string' && status ? ` (${status})` : ''} — обновите карточку.`;
  return null;
}

/** Строка итога после «Применить» (перед ссылкой на результат — `i:<новая>`, цель или
 * `t:<термин>`): что сделано; `withText` — у `merge` ушёл текст (предложенный или набранный);
 * предупреждения сервера (не отозван `drop`) — дописываются. */
export function appliedText(op: TidyOp | null, withText: boolean, warnings: string[] = []): string {
  const what =
    op?.op === 'confirm'
      ? 'гипотеза подтверждена (theorem)'
      : op?.op === 'merge'
      ? op.text || withText
        ? 'записи объединены'
        : 'дубль отозван'
      : op?.op === 'retract'
        ? 'запись отозвана'
        : op?.op === 'revisit'
          ? 'запись на пересмотре'
          : op?.op === 'triggers'
            ? 'триггеры заменены'
            : op?.op === 'term'
              ? op.target
                ? 'псевдонимы добавлены'
                : 'термин создан'
              : op?.op === 'append'
                ? 'текст дописан'
                : op?.op === 'compact' ? 'повторы убраны' : 'готово';
  const warn = warnings.length ? ` Внимание: ${warnings.join('; ')}.` : '';
  return `Применено: ${what} от вашего имени, в истории записи — «из предложения».${warn} Результат — `;
}

// ---- кнопки решения (M7.7, решение 185) ----

/** Кнопка решения: подпись (глагол операции и вид записи) и строка последствий под ней. */
export interface DecisionButton {
  label: string;
  consequence: string;
}

/** Кнопки решения карточки: применить операцию и отказаться; `verify` — отказ подтверждает
 * ссылки записи на файлы («Запись верна», `decline {verify_refs}`), `applyVerify` — то же вместе с
 * операцией (`append`, `confirm` устаревшей записи, `accept {verify_refs}`). */
export interface TidyDecision {
  apply: DecisionButton;
  decline: DecisionButton & { verify: boolean };
  applyVerify: boolean;
}

/** Последствие «Запись верна» у записи со ссылками `stale`. */
export const VERIFY_CONSEQUENCE = 'ссылки на файлы подтверждаются — пометка «возможно устарело» снимается; предложение закрывается';
/** Последствие отказа без подтверждения ссылок. */
export const DECLINE_CONSEQUENCE = 'запись не меняется, предложение закрывается';

/** У кандидата «возможно устарело» есть ссылки на файлы `stale`: по фактам карточки, если они
 * есть (ссылки могли уже подтвердить), иначе по сигналу сборщика. */
export function hasStaleRefs(f: Pick<TidyFields, 'candidate' | 'signals'> & Partial<Pick<TidyFields, 'record_facts'>>): boolean {
  if (f.candidate !== 'stale') return false;
  if (f.record_facts?.length) return f.record_facts.some((r) => (r.files ?? []).some((x) => x.state === 'stale'));
  return (f.signals ?? []).some((s) => s.name === 'stale_refs' && Number(s.value) > 0);
}

/** Кнопки решения по операции (решение 185): «удалить» не пишем — удаления нет. */
export function decisionButtons(f: Pick<TidyFields, 'op' | 'records' | 'candidate' | 'signals'> & Partial<Pick<TidyFields, 'record_facts' | 'related'>>): TidyDecision {
  const op = f.op;
  const stale = hasStaleRefs(f);
  const target = recordOf(f, op?.op === 'merge' ? op.keep : op?.target) ?? (f.records ?? [])[0] ?? null;
  const acc = kindNoun(target, 'acc');
  const gen = kindNoun(target, 'gen');
  const verifyTail = stale ? '; ссылки на файлы подтверждаются' : '';
  const plainDecline = (label: string, consequence = DECLINE_CONSEQUENCE) => ({ label, consequence, verify: false });
  const recordOk = stale
    ? { label: 'Запись верна', consequence: VERIFY_CONSEQUENCE, verify: true }
    : plainDecline('Запись верна');
  switch (op?.op) {
    case 'retract':
      return {
        apply: { label: `Отозвать ${acc}`, consequence: 'агент её больше не увидит; в истории запись остаётся' },
        decline: stale ? recordOk : plainDecline('Не отзывать'),
        applyVerify: false,
      };
    case 'revisit':
      return {
        apply: { label: `Отправить ${acc} на пересмотр`, consequence: 'статус «на пересмотре» — агент увидит пометку и проверит запись' },
        decline: recordOk,
        applyVerify: false,
      };
    case 'merge': {
      const keep = recordOf(f, op.keep);
      const drop = recordOf(f, op.drop);
      const k = keep ? `«${keep.title}»` : (op.keep ?? '');
      const d = drop ? `«${drop.title}»` : (op.drop ?? '');
      return {
        apply: {
          label: 'Объединить в одну',
          consequence: op.text ? `${k} заменится объединённой записью, ${d} отзывается как дубль` : `${d} отзывается как дубль ${k}`,
        },
        decline: plainDecline('Это разные записи', 'записи не меняются; как дубли их больше не предложат'),
        applyVerify: false,
      };
    }
    case 'compact':
      return {
        apply: { label: 'Убрать повторы', consequence: 'уникальные фразы сохранятся в новой ревизии' },
        decline: plainDecline('Оставить прежний текст'),
        applyVerify: false,
      };
    case 'append':
      return {
        apply: { label: `Дописать в ${acc}`, consequence: `текст допишется в конец новой ревизией${verifyTail}` },
        decline: plainDecline('Не дописывать'),
        applyVerify: stale,
      };
    case 'triggers':
      return {
        apply: { label: `Заменить триггеры ${gen}`, consequence: 'набор триггеров подсказки заменится целиком' },
        decline: plainDecline('Оставить прежние'),
        applyVerify: false,
      };
    case 'term':
      return op.target
        ? {
            apply: { label: 'Добавить псевдонимы', consequence: 'псевдонимы добавятся к термину' },
            decline: plainDecline('Не добавлять'),
            applyVerify: false,
          }
        : {
            apply: { label: 'Добавить термин', consequence: 'в словаре появится новый термин' },
            decline: plainDecline('Не добавлять'),
            applyVerify: false,
          };
    case 'confirm': {
      const ev = recordOf(f, op.evidence);
      return {
        apply: {
          label: 'Подтвердить гипотезу',
          consequence: `надёжность станет theorem, доказательство — ${ev ? `«${ev.title}»` : (op.evidence ?? '')}${verifyTail}`,
        },
        decline: plainDecline('Не подтверждать'),
        applyVerify: stale,
      };
    }
    default:
      return { apply: { label: 'Применить', consequence: '' }, decline: plainDecline('Отклонить'), applyVerify: false };
  }
}

/** Строка статуса над списком после решения (решение 186): что сделано и с какой записью. */
export function decidedLine(f: Pick<TidyFields, 'op' | 'records'>, how: 'apply' | 'decline', verify = false): string {
  const op = f.op;
  const t = recordOf(f, op?.op === 'merge' ? op.keep : op?.target) ?? (f.records ?? [])[0] ?? null;
  const title = t ? `«${t.title}»` : '';
  if (how === 'decline') return verify ? `Запись верна: ${title} — ссылки на файлы подтверждены.` : `Отклонено: ${title}.`;
  switch (op?.op) {
    case 'retract':
      return `Отозвано: ${title}.`;
    case 'revisit':
      return `На пересмотре: ${title}.`;
    case 'merge': {
      const d = recordOf(f, op.drop);
      return `Объединено: ${title}${d ? ` и «${d.title}»` : ''}.`;
    }
    case 'compact':
      return `Повторы убраны в записи ${title}.`;
    case 'append':
      return `Дописано: ${title}.`;
    case 'triggers':
      return `Триггеры заменены: ${title}.`;
    case 'term':
      return op.target ? `Псевдонимы добавлены: ${title}.` : `Термин добавлен: «${op.title ?? ''}».`;
    case 'confirm':
      return `Гипотеза подтверждена: ${title}.`;
    default:
      return `Применено: ${title}.`;
  }
}

/** Кандидат в Rules (решение 185): подписи и последствия кнопок; `tokens` — прирост правил цели в
 * дайджесте каждой сессии (`rules_tokens.after − now`). Цель `project` (M9.1, правила проекта
 * §10.2) — правила проекта `name`: тексты — как у кнопок сервера по умолчанию (§8.9). */
export function ruleButtons(tokens: number | null, scope: RuleScope, name: string): { add: DecisionButton; decline: DecisionButton } {
  const n = tokens !== null && tokens > 0 ? `: ~${tokens} ${plural(tokens, 'токен', 'токена', 'токенов')}` : '';
  const project = scope === 'project';
  return {
    add: project
      ? { label: 'Добавить в правила проекта', consequence: `правило будет в каждой сессии проекта «${name}»${n}` }
      : { label: 'Добавить в Rules', consequence: `правило будет в каждой сессии всех ваших проектов${n}` },
    decline: { label: 'Не добавлять', consequence: `${project ? 'правила проекта' : 'Rules'} не меняются; источник больше не предлагается` },
  };
}
