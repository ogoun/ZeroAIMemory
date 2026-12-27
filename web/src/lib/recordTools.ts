// Рабочее место разбора записей (M7.7, спецификация §13.3, решения координатора 185–189): вид
// записи по-человечески в падежах (подписи кнопок «Отозвать ловушку», «Заменить триггеры сбоя»),
// типы связи простыми словами («связана с», «уточняет», «опровергает»…), «почему связана»
// (связь, те же файлы, назвал исполнитель), факты ссылок на файлы («изменён … через N после
// записи»). Общий для «Предложений» (карточка уборки, записи и подсказки связей) и карточки записи
// Insights («Дописать», «Связать с…», «Связи»). Модуль без DOM и без runtime-импортов, кроме `.ts`:
// его читает `node --test` (`web/test/recordTools.test.ts`).

/** Падежи существительного вида записи: именительный, винительный, родительный. */
export interface KindForms {
  nom: string;
  acc: string;
  gen: string;
}

/** Вид insight (`data.kind`) и термин — по-человечески (решение 185: «ловушка, сбой, решение,
 * открытие, эксперимент, приём, термин»); неизвестный — «запись». */
export const KIND_FORMS: Record<string, KindForms> = {
  gotcha: { nom: 'ловушка', acc: 'ловушку', gen: 'ловушки' },
  failure: { nom: 'сбой', acc: 'сбой', gen: 'сбоя' },
  decision: { nom: 'решение', acc: 'решение', gen: 'решения' },
  discovery: { nom: 'открытие', acc: 'открытие', gen: 'открытия' },
  experiment: { nom: 'эксперимент', acc: 'эксперимент', gen: 'эксперимента' },
  pattern: { nom: 'приём', acc: 'приём', gen: 'приёма' },
  term: { nom: 'термин', acc: 'термин', gen: 'термина' },
};

const RECORD: KindForms = { nom: 'запись', acc: 'запись', gen: 'записи' };

/** Запись с видом: `kind` журнала и `insight_kind` (`data.kind`) у insight. */
export interface KindOf {
  kind?: string | null;
  insight_kind?: string | null;
}

/** Падежи вида записи: у термина — «термин», у insight — по `insight_kind`, иначе «запись». */
export function kindForms(r: KindOf | null | undefined): KindForms {
  if (!r) return RECORD;
  if (r.kind === 'term') return KIND_FORMS.term;
  return (r.insight_kind && KIND_FORMS[r.insight_kind]) || RECORD;
}

/** Вид записи в падеже `c`: «ловушка», «ловушку», «ловушки». */
export const kindNoun = (r: KindOf | null | undefined, c: keyof KindForms = 'nom'): string => kindForms(r)[c];

// ---- связи ----

/** Тип связи, который человек ставит сам (окно «Связать с записью»): простыми словами, как
 * предложение «эта запись <связана с> выбранной». `уточняет` — `derived_from`: запись выведена из
 * той, развивает её (решение 190: отдельного типа «уточняет» в ТЗ нет, `relates_to` — «связана с»). */
export const LINK_TYPES: readonly { type: string; label: string; hint: string }[] = [
  { type: 'relates_to', label: 'связана с', hint: 'об одном и том же' },
  { type: 'derived_from', label: 'уточняет', hint: 'развивает или поправляет выбранную' },
  { type: 'contradicts', label: 'опровергает', hint: 'говорит обратное' },
  { type: 'depends_on', label: 'зависит от', hint: 'без выбранной неверна' },
  { type: 'fixes', label: 'исправляет', hint: 'исправление описанного там' },
  { type: 'part_of', label: 'часть', hint: 'часть выбранной' },
];

/** Тип связи для человека (вкладка «Связи», подсказки): известные — словами, прочие — как есть. */
export const LINK_TYPE_TEXT: Record<string, string> = {
  ...Object.fromEntries(LINK_TYPES.map((t) => [t.type, t.label])),
  links_to: 'ссылается на',
  mentions: 'упоминает',
  caused_by: 'вызвана',
  supersedes: 'замещает',
};

export const linkTypeText = (t: string): string => LINK_TYPE_TEXT[t] ?? t;

/** Почему запись связана (сервер: `link:<тип>`, `files:<путь>`; карточка — ещё `named`, `pair`):
 * «связь «связана с»», «те же файлы: a.rs», «назвал исполнитель», «вторая запись кандидата». */
export function whyText(why: readonly string[]): string {
  const parts = why.map((w) => {
    const i = w.indexOf(':');
    const [k, v] = i < 0 ? [w, ''] : [w.slice(0, i), w.slice(i + 1)];
    if (k === 'link') return `связь «${linkTypeText(v)}»`;
    if (k === 'files') return `те же файлы: ${v}`;
    if (k === 'named') return 'её видел исполнитель';
    if (k === 'pair') return 'вторая запись кандидата';
    return w;
  });
  return [...new Set(parts)].join('; ');
}

/** Подсказка связи (карточка уборки): запись, её пространство по-человечески, вид и почему. */
export interface LinkSuggestion {
  ref: string;
  title: string;
  /** Имя пространства (решение, Knowledge) — `spaceLabel`. */
  space: string;
  kind?: string | null;
  insight_kind?: string | null;
  certainty?: string | null;
  created_at?: string | null;
  why: string[];
}

/** Подсказки связей записи без повторов: по ссылке, «почему» сливаются; сама запись — нет. */
export function mergeSuggestions(self: string, lists: readonly (readonly LinkSuggestion[])[]): LinkSuggestion[] {
  const out = new Map<string, LinkSuggestion>();
  for (const list of lists) {
    for (const s of list) {
      if (s.ref === self) continue;
      const have = out.get(s.ref);
      if (have) have.why = [...new Set([...have.why, ...s.why])];
      else out.set(s.ref, { ...s, why: [...s.why] });
    }
  }
  return [...out.values()];
}

/** Запись-доказательство «Подтвердить гипотезу»: более поздняя `theorem`/`axiom`. */
export interface Proof {
  ref: string;
  title: string;
  space: string;
  certainty?: string | null;
}

/** Доказательства гипотезы из подсказок: `theorem`/`axiom`, сделанные позже `after`. */
export function proofsOf(list: readonly (LinkSuggestion & { created_at?: string | null })[], after: string | null | undefined): Proof[] {
  const t = after ? new Date(after).getTime() : Number.NaN;
  return list
    .filter((s) => (s.certainty === 'theorem' || s.certainty === 'axiom') && (!s.created_at || Number.isNaN(t) || new Date(s.created_at).getTime() > t))
    .map((s) => ({ ref: s.ref, title: s.title, space: s.space, certainty: s.certainty }));
}

/** Ссылка `i:<id>` / `t:<id>` → узел графа `e:<id>` (`POST /edges`). */
export const edgeRef = (ref: string): string => `e:${ref.replace(/^[a-z]:/, '')}`;

// ---- ссылки на файлы ----

/** Ссылка записи на файл (`record_facts.files` карточки уборки). */
export interface FileFact {
  path: string;
  symbol?: string | null;
  state: string;
  stale_at?: string | null;
  stale_reason?: string | null;
  recorded_at?: string | null;
}

/** Причина устарелости ссылки по-человечески. */
export const STALE_REASON_TEXT: Record<string, string> = {
  source_changed: 'файл изменился',
  symbol_changed: 'изменилось тело символа',
  symbol_removed: 'символа больше нет',
};

/** Сколько прошло от `from` до `to`: «40 мин», «3 ч», «5 сут» (как сигнал сервера). */
export function between(from: string, to: string): string {
  const a = new Date(from).getTime();
  const b = new Date(to).getTime();
  if (Number.isNaN(a) || Number.isNaN(b)) return '';
  const min = Math.max(0, Math.floor((b - a) / 60_000));
  if (min < 60) return `${min} мин`;
  if (min < 48 * 60) return `${Math.floor(min / 60)} ч`;
  return `${Math.floor(min / (24 * 60))} сут`;
}

/** Путь ссылки: `путь` или `путь#символ`. */
export const fileLabel = (f: FileFact): string => (f.symbol ? `${f.path}#${f.symbol}` : f.path);

/** Факт устаревшей ссылки строкой: «файл изменился через 1 ч после записи» (время — вызывающий,
 * в местном поясе). Не `stale` — «без изменений». */
export function staleFact(f: FileFact, recordedAt: string | null | undefined): string {
  if (f.state !== 'stale') return 'без изменений';
  const why = STALE_REASON_TEXT[f.stale_reason ?? ''] ?? f.stale_reason ?? 'изменился';
  const after = f.stale_at && recordedAt ? between(recordedAt, f.stale_at) : '';
  return after ? `${why} через ${after} после записи` : why;
}

/** Сколько суток прошло с момента `iso` до `now`. */
export function daysSince(iso: string | null | undefined, now: number = Date.now()): number | null {
  if (!iso) return null;
  const t = new Date(iso).getTime();
  return Number.isNaN(t) ? null : Math.max(0, Math.floor((now - t) / 86_400_000));
}
