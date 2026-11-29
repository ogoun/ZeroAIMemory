// Понятные итоги внутренних работ в WebUI (M7.7, «Понятные итоги внутренних работ»; решения
// 180–184): работа подробно — принятое (что и куда), отклонённое с причиной, отказы и без итога, у
// каждой строки — заголовок записи и пространство по имени; причина `bad_json` без текста ответа
// (работа и строка журнала отправок) и подсказка рецепта; итог ручного запуска у кнопки. Отдельный
// модуль, а не `worksText.ts`: им пользуется только «Внутренние работы» — общий с «Предложениями»
// чанк текстов не растёт. Модуль без DOM и без runtime-импортов, кроме `.ts`: его читает
// `node --test` (`web/test/worksOutcome.test.ts`).
import { plural } from './plural.ts';
import type { Protocol } from './worksText.ts';

/** Причина неразобранного ответа модели (`result.json_errors[]`, `json_error` строки журнала) —
 * без текста ответа: категория, строка и столбец в найденном JSON, что не так. */
export interface JsonFault {
  attempt: number;
  kind: string;
  line: number | null;
  column: number | null;
  detail: string | null;
}

const FAULT_KIND: Record<string, string> = {
  syntax: 'ошибка синтаксиса',
  eof: 'JSON оборван',
  data: 'данные не той формы',
  no_object: 'нет JSON-объекта',
  unclosed: 'объект не закрыт — ответ, похоже, оборван',
  not_object: 'JSON — не объект',
};

/** Причина одной попытки: «ошибка синтаксиса, строка 2, столбец 1 — лишняя запятая перед } или ]». */
export function jsonFaultText(f: Pick<JsonFault, 'kind' | 'line' | 'column' | 'detail'>): string {
  let s = FAULT_KIND[f.kind] ?? 'ответ не разобран';
  if (f.line != null && f.column != null) s += `, строка ${f.line}, столбец ${f.column}`;
  if (f.detail) s += ` — ${f.detail}`;
  return s;
}

/** Подсказка к `bad_json` (OpenAI-совместимый протокол, рецепта ещё нет в `body_extra`). */
export const JSON_RECIPE_HINT = 'Попробуйте рецепт «Ответ — JSON-объект» в подключении модели.';

/** Подсказка к `bad_json`, если рецепта «Ответ — JSON-объект» нет: у Anthropic рецепта нет — ''. */
export function badJsonHint(protocol: Protocol, bodyExtra: Record<string, unknown> | null | undefined): string {
  if (protocol === 'anthropic') return '';
  return bodyExtra && 'response_format' in bodyExtra ? '' : JSON_RECIPE_HINT;
}

/** Строка итога «куда смотреть» принятого элемента: пробы — «Проверка памяти», кандидаты и уборка
 * — «Предложения». */
export type DetailLink = 'check' | 'proposals';

/** Строка раскрытой работы: номер, запись (заголовок, пространство по имени, ссылка — вторичной),
 * что сделано или почему нет. */
export interface DetailLine {
  n: number | null;
  target: string;
  title: string;
  space: string;
  text: string;
  link: DetailLink | null;
}

/** Работа подробно: принятое, не записанное при закрытии, отклонённое, отказы исполнителя, без
 * итога; у `bad_json` — причины обеих попыток и ошибка схемы итога. */
export interface WorkDetailsView {
  accepted: DetailLine[];
  warnings: string[];
  rejected: DetailLine[];
  skip: DetailLine[];
  skipped: DetailLine[];
  json: string[];
  schema: string;
}

/** Работа для раскрытия: вид, элементы с заголовками и пространствами, итог. */
export interface WorkForDetails {
  kind: string;
  items: { n: number; target: string; title: string; space_name?: string | null }[];
  result: unknown;
}

const OP_SHORT: Record<string, string> = {
  merge: 'объединить',
  retract: 'отозвать',
  revisit: 'на пересмотр',
  triggers: 'заменить триггеры',
  term: 'термин',
  append: 'дописать',
  keep: 'оставить как есть',
};

const rec = (v: unknown): Record<string, unknown> => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {});
const arr = (v: unknown): Record<string, unknown>[] => (Array.isArray(v) ? v.map(rec) : []);
const str = (v: unknown): string => (typeof v === 'string' ? v : '');

/** Что сделал принятый элемент (`result.accepted[].item`) — по виду работы. */
function acceptedText(kind: string, item: Record<string, unknown>): { text: string; link: DetailLink | null } {
  if (kind === 'probes' && str(item.question)) return { text: `проба: «${str(item.question)}»`, link: 'check' };
  if (kind === 'rules') {
    const path = str(rec(item.rule).path);
    return { text: path ? `кандидат в Rules: ${path}` : 'кандидат в Rules', link: 'proposals' };
  }
  if (kind === 'tidy') {
    const op = str(rec(item.op).op);
    return { text: `предложение уборки: ${OP_SHORT[op] ?? (op || 'операция')}`, link: 'proposals' };
  }
  if (kind === 'explain') return { text: 'объяснение — в карточке предложения', link: 'proposals' };
  return { text: 'принято', link: null };
}

/** Работа подробно (раскрытие строки на «Внутренних работах»): у каждой строки — заголовок
 * записи и её пространство по имени из элементов работы (по `n`, иначе по ссылке). */
export function workDetails(w: WorkForDetails): WorkDetailsView {
  const r = rec(w.result);
  const itemOf = (n: unknown, target: string) =>
    w.items.find((i) => typeof n === 'number' && i.n === n) ?? w.items.find((i) => i.target === target);
  const line = (x: Record<string, unknown>, text: string, link: DetailLink | null = null): DetailLine => {
    const target = str(x.target);
    const it = itemOf(x.n, target);
    return {
      n: typeof x.n === 'number' ? x.n : null,
      target: target || it?.target || '',
      title: it?.title ?? '',
      space: it?.space_name ?? '',
      text,
      link,
    };
  };
  return {
    accepted: arr(r.accepted).map((a) => {
      const t = acceptedText(w.kind, rec(a.item));
      return line(a, t.text, t.link);
    }),
    warnings: (Array.isArray(r.warnings) ? r.warnings : []).map(str).filter(Boolean),
    rejected: arr(r.rejected).map((x) => line(x, str(x.reason) || 'отклонено')),
    skip: arr(r.skip).map((x) => line(x, str(x.why) || 'исполнитель отказался')),
    skipped: arr(r.skipped).map((x) => line(x, 'исполнитель не вернул итог')),
    json: arr(r.json_errors).map(
      (f) =>
        `ответ ${typeof f.attempt === 'number' ? f.attempt : '?'}: ${jsonFaultText({
          kind: str(f.kind),
          line: typeof f.line === 'number' ? f.line : null,
          column: typeof f.column === 'number' ? f.column : null,
          detail: str(f.detail) || null,
        })}`,
    ),
    schema: str(r.error),
  };
}

/** Есть что раскрыть: строки итога или причины `bad_json`. */
export function hasDetails(d: WorkDetailsView): boolean {
  return !!(d.accepted.length || d.warnings.length || d.rejected.length || d.skip.length || d.skipped.length || d.json.length || d.schema);
}

/** Итог ручного запуска у кнопки (M7.7): агент — работы в очереди или причина пустого запуска;
 * модель — идёт, закончен (сколько пакетов) или причина, сбой; итог неизвестен — `state: null`. */
export function runOutcomeText(
  kindTitle: string,
  r: { mode: 'agent' | 'model'; state?: 'running' | 'done' | 'failed' | null; packages?: number; queued?: string[]; empty_text?: string | null },
): string {
  const empty = `${kindTitle}: работ нет — ${r.empty_text || 'подходящих записей не нашлось'}.`;
  if (r.mode === 'agent') {
    const q = r.queued ?? [];
    return q.length ? `${kindTitle}: в очереди агента — ${q.join(', ')}. Агент возьмёт работу memory_recall event=work.` : empty;
  }
  if (r.state === 'running') return `${kindTitle}: запуск идёт — итог появится здесь, в очереди и журнале отправок.`;
  if (r.state === 'failed') return `${kindTitle}: запуск не завершился — сбой сервера (подробности — в журнале сервера).`;
  if (r.state == null) return `${kindTitle}: итог запуска неизвестен (сервер перезапускался) — смотрите очередь работ.`;
  const n = r.packages ?? 0;
  return n ? `${kindTitle}: запуск закончен — ${n} ${plural(n, 'пакет', 'пакета', 'пакетов')}, итог — в очереди и журнале отправок.` : empty;
}

