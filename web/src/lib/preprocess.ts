// Локальный препроцессинг запроса в WebUI (M8.4, спецификация
// `docs/specs/2026-11-30-m8.4-prompt-preprocess.md` §2, §11): разбор поля `preprocess` настроек
// пользователя (`GET/PATCH /auth/settings`, `/admin/users/{id}/settings`), перевод бюджета времени
// (секунды в интерфейсе, мс в API), проверка полей формы до отправки и разбор отказа сервера по
// полю (`preprocess.<поле>: …`), состояние `effective` словами для человека и строки
// `kind: "preprocess"` журнала вызовов (`GET /works/calls`). С M8.10 (§17.6г) модель справки —
// модель задачи `preprocess` на вкладке «Локальные модели» (`localModels.ts`): своего поля `model`
// у справки нет, `effective.conn` — id подключения задачи.
// Пределы и умолчания — как у сервера (`crates/zam-server/src/preprocess/settings.rs`).
// Модуль без DOM и без runtime-импортов, кроме `.ts`: его читает `node --test`
// (`web/test/preprocess.test.ts`).
import { plural } from './plural.ts';
import { num, outcomeText } from './worksText.ts';

/** Действующий препроцессинг: включён ли; почему нет (`off | disabled | model_access_off | no_model
 * | blocked | paused`); подключение — id модели задачи `preprocess` (M8.10 §17.6г п. 6). */
export interface PreprocessEffective {
  on: boolean;
  reason: string | null;
  conn: string | null;
}

/** Поле `preprocess` настроек пользователя. */
export interface PreprocessSettings {
  /** Действующее положение выключателя (своё или умолчание сервера). */
  enabled: boolean;
  /** Чьё положение действует (M8.10 §17.5): своё (`own`) или умолчание сервера (`server`);
   * `null` — сервер без трёх положений (признака `preprocess_server_default` нет). */
  enabled_source: 'own' | 'server' | null;
  /** Умолчание сервера; `null` — сервер его не шлёт. */
  server_default: boolean | null;
  budget_ms: number;
  max_steps: number;
  out_tokens: number;
  min_prompt_chars: number;
  effective: PreprocessEffective;
}

/** Числовые поля настройки (имена — как в `PATCH`). */
export type PreprocessNumber = 'budget_ms' | 'max_steps' | 'out_tokens' | 'min_prompt_chars';
export const PRE_NUMBERS: PreprocessNumber[] = ['budget_ms', 'max_steps', 'out_tokens', 'min_prompt_chars'];

/** Правка `PATCH {preprocess: {…}}`: только переданные поля (модель справки — `PATCH {models}`). */
export interface PreprocessPatch {
  /** `null` — «как на сервере» (M8.10 §17.5). */
  enabled?: boolean | null;
  budget_ms?: number;
  max_steps?: number;
  out_tokens?: number;
  min_prompt_chars?: number;
}

/** Умолчания сервера (значение, равное умолчанию, сервер не хранит). */
export const PRE_DEFAULTS: Record<PreprocessNumber, number> = {
  budget_ms: 30_000,
  max_steps: 1,
  out_tokens: 1200,
  min_prompt_chars: 24,
};

/** Диапазоны сервера (вне — 422). */
export const PRE_RANGES: Record<PreprocessNumber, readonly [number, number]> = {
  budget_ms: [30_000, 300_000],
  max_steps: [1, 12],
  out_tokens: [300, 4000],
  min_prompt_chars: [0, 2000],
};

/** Бюджет времени в интерфейсе — секунды: 30–300. */
export const BUDGET_S_RANGE = [PRE_RANGES.budget_ms[0] / 1000, PRE_RANGES.budget_ms[1] / 1000] as const;

const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);

/** Число поля из ответа: целое в диапазоне, иначе умолчание (как читает строки сервер). */
function numberOf(raw: Record<string, unknown>, k: PreprocessNumber): number {
  const v = raw[k];
  const [lo, hi] = PRE_RANGES[k];
  return typeof v === 'number' && Number.isInteger(v) && v >= lo && v <= hi ? v : PRE_DEFAULTS[k];
}

/**
 * Поле `preprocess` ответа настроек → настройки формы. Нет поля или не объект (сервер старше
 * 0.0.25-m8.4) — `null`: блока на странице нет. Числа не того вида — умолчания; `effective` нет —
 * выводится из `enabled` (`off`, если выключено); `effective.conn` не строка — `null`.
 */
export function parsePreprocess(raw: unknown): PreprocessSettings | null {
  if (!isObj(raw)) return null;
  const enabled = raw.enabled === true;
  const enabled_source = raw.enabled_source === 'own' || raw.enabled_source === 'server' ? raw.enabled_source : null;
  const server_default = typeof raw.server_default === 'boolean' ? raw.server_default : null;
  const e = isObj(raw.effective) ? raw.effective : null;
  const conn = typeof e?.conn === 'string' && e.conn ? e.conn : null;
  const effective: PreprocessEffective = e
    ? { on: e.on === true, reason: typeof e.reason === 'string' ? e.reason : null, conn }
    : { on: false, reason: enabled ? null : 'off', conn: null };
  return {
    enabled,
    enabled_source,
    server_default,
    budget_ms: numberOf(raw, 'budget_ms'),
    max_steps: numberOf(raw, 'max_steps'),
    out_tokens: numberOf(raw, 'out_tokens'),
    min_prompt_chars: numberOf(raw, 'min_prompt_chars'),
    effective,
  };
}

// ---- бюджет времени: секунды в интерфейсе, мс в API ----

/** Мс → секунды поля (до десятых: 30 000 → 30, 45 500 → 45,5). */
export const msToSeconds = (ms: number): number => Math.round(ms / 100) / 10;

/** Секунды поля → мс API (30 → 30 000, 45,5 → 45 500). */
export const secondsToMs = (s: number): number => Math.round(s * 1000);

/** Длительность для человека: «850 мс», «4,2 с», «1 мин 5 с». */
export function durationText(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return '—';
  if (ms < 1000) return `${num(Math.round(ms))} мс`;
  const s = ms / 1000;
  if (s < 60) return `${new Intl.NumberFormat('ru-RU', { maximumFractionDigits: 1 }).format(s)} с`;
  const whole = Math.round(s);
  const m = Math.floor(whole / 60);
  const rest = whole % 60;
  return rest ? `${m} мин ${rest} с` : `${m} мин`;
}

// ---- форма: проверка полей и отказ сервера ----

/** Поля формы: бюджет — в секундах; значение поля `<input type=number>` — число, `null` (пусто)
 * или строка. */
export interface PreprocessForm {
  budget_s: number | string | null;
  max_steps: number | string | null;
  out_tokens: number | string | null;
  min_prompt_chars: number | string | null;
}

/** Поле формы для ошибки: числовое (`budget_ms` — поле секунд) или выключатель. */
export type PreprocessField = PreprocessNumber | 'enabled';

/** Название поля в тексте ошибки. */
export const PRE_FIELD_TITLE: Record<PreprocessNumber, string> = {
  budget_ms: 'Бюджет времени',
  max_steps: 'Обращений к модели (пока всегда 1)',
  out_tokens: 'Размер справки',
  min_prompt_chars: 'Порог длины запроса',
};

/** Диапазон поля для человека: «от 30 до 300 с», «от 1 до 12». */
export function rangeText(k: PreprocessNumber): string {
  const [lo, hi] = PRE_RANGES[k];
  switch (k) {
    case 'budget_ms':
      return `от ${num(lo / 1000)} до ${num(hi / 1000)} с`;
    case 'out_tokens':
      return `от ${num(lo)} до ${num(hi)} токенов`;
    case 'min_prompt_chars':
      return `от ${num(lo)} до ${num(hi)} символов`;
    default:
      return `от ${num(lo)} до ${num(hi)}`;
  }
}

/** Умолчания строкой — подпись кнопки «По умолчанию»: «30 с, 1 обращение, 1 200 токенов, 24 символа». */
export function defaultsText(): string {
  const d = PRE_DEFAULTS;
  return [
    `${num(msToSeconds(d.budget_ms))} с`,
    `${num(d.max_steps)} ${plural(d.max_steps, 'обращение', 'обращения', 'обращений')}`,
    `${num(d.out_tokens)} ${plural(d.out_tokens, 'токен', 'токена', 'токенов')}`,
    `${num(d.min_prompt_chars)} ${plural(d.min_prompt_chars, 'символ', 'символа', 'символов')}`,
  ].join(', ');
}

/** Настройки → поля формы. */
export const formOf = (s: Pick<PreprocessSettings, PreprocessNumber>): PreprocessForm => ({
  budget_s: msToSeconds(s.budget_ms),
  max_steps: s.max_steps,
  out_tokens: s.out_tokens,
  min_prompt_chars: s.min_prompt_chars,
});

/** Значение поля как число (`null` — пусто или не число). */
function asNumber(v: number | string | null | undefined): number | null {
  if (typeof v === 'number') return Number.isFinite(v) ? v : null;
  if (typeof v !== 'string' || !v.trim()) return null;
  // строка — «9,5» и «1 200» тоже (запятая и разряды)
  const n = Number(v.trim().replace(',', '.').replace(/\s/g, ''));
  return Number.isFinite(n) ? n : null;
}

/** Значение поля формы в единицах API (`budget_ms` — мс) или текст ошибки поля. */
function fieldValue(form: PreprocessForm, k: PreprocessNumber): number | string {
  const raw = k === 'budget_ms' ? form.budget_s : form[k];
  const n = asNumber(raw);
  const [lo, hi] = PRE_RANGES[k];
  if (k === 'budget_ms') {
    if (n === null) return `${PRE_FIELD_TITLE[k]} — число секунд, ${rangeText(k)}.`;
    const ms = secondsToMs(n);
    return ms < lo || ms > hi ? `${PRE_FIELD_TITLE[k]} — ${rangeText(k)}.` : ms;
  }
  if (n === null || !Number.isInteger(n)) return `${PRE_FIELD_TITLE[k]} — целое число, ${rangeText(k)}.`;
  return n < lo || n > hi ? `${PRE_FIELD_TITLE[k]} — ${rangeText(k)}.` : n;
}

/**
 * Поля формы → правка `PATCH`: только изменённые против сохранённых `saved` (параллельная правка
 * другого поля не затирается). Ошибка хотя бы одного поля — `errors` по полям, правки нет.
 */
export function numbersPatch(
  form: PreprocessForm,
  saved: Pick<PreprocessSettings, PreprocessNumber>,
): { patch: Partial<Record<PreprocessNumber, number>> } | { errors: Partial<Record<PreprocessNumber, string>> } {
  const patch: Partial<Record<PreprocessNumber, number>> = {};
  const errors: Partial<Record<PreprocessNumber, string>> = {};
  for (const k of PRE_NUMBERS) {
    const v = fieldValue(form, k);
    if (typeof v === 'string') errors[k] = v;
    else if (v !== saved[k]) patch[k] = v;
  }
  return Object.keys(errors).length ? { errors } : { patch };
}

/**
 * Отказ сервера на правку (`detail` 400/422, `preprocess.<поле>: …`) → поле формы и текст для
 * человека: у бюджета — секунды вместо мс сервера. Не про поле — `null` (текст — общей ошибкой
 * блока).
 */
export function fieldError(detail: string): { field: PreprocessField; text: string } | null {
  const m = /^preprocess\.([a-z_]+)(?:\.[a-z_]+)?:\s*([\s\S]*)$/.exec(detail.trim());
  if (!m) return null;
  const [, key, rest] = m;
  if (key === 'enabled') return { field: 'enabled', text: enabledErrorText(rest) };
  if (!(PRE_NUMBERS as string[]).includes(key)) return null;
  const k = key as PreprocessNumber;
  if (/^от \d+ до \d+/.test(rest)) return { field: k, text: `${PRE_FIELD_TITLE[k]} — ${rangeText(k)}.` };
  if (/целое/.test(rest)) {
    return { field: k, text: k === 'budget_ms' ? `${PRE_FIELD_TITLE[k]} — число секунд, ${rangeText(k)}.` : `${PRE_FIELD_TITLE[k]} — целое число, ${rangeText(k)}.` };
  }
  return { field: k, text: `${PRE_FIELD_TITLE[k]}: ${rest}` };
}

/** Отказ включения (422) — понятными словами: модель справки не выбрана или обращения к модели
 * выключены. */
function enabledErrorText(rest: string): string {
  if (/model_access/.test(rest)) return 'Включить нельзя: обращения к модели выключены на сервере (настройка администратора).';
  if (/подключени|модел[иь] задачи/.test(rest)) return `Включить нельзя: ${NO_MODEL}.`;
  return rest;
}

/** Модели справки нет (`no_model`): где её выбрать. */
const NO_MODEL = 'модель для справки не выбрана — выберите её в строке «Справка к запросу агента» на вкладке «Локальные модели»';

// ---- три положения выключателя (M8.10 §17.5) ----

/** Положение выключателя: «как на сервере», «включена», «выключена». */
export type PreChoice = 'server' | 'on' | 'off';

/** Положения в порядке показа и их подписи. */
export const PRE_CHOICES: readonly { value: PreChoice; title: string }[] = [
  { value: 'server', title: 'Как на сервере' },
  { value: 'on', title: 'Включена' },
  { value: 'off', title: 'Выключена' },
];

/** Три положения показываются: сервер с признаком `preprocess_server_default` прислал источник
 * положения. Иначе — прежний флажок. */
export const hasChoices = (s: Pick<PreprocessSettings, 'enabled_source'>, feature: boolean): boolean =>
  feature && s.enabled_source !== null;

/** Выбранное положение по ответу сервера. */
export function choiceOf(s: Pick<PreprocessSettings, 'enabled' | 'enabled_source'>): PreChoice {
  if (s.enabled_source === 'server') return 'server';
  return s.enabled ? 'on' : 'off';
}

/** Положение → значение `PATCH {preprocess: {enabled}}`: `null` — «как на сервере». */
export function choicePatch(c: PreChoice): boolean | null {
  return c === 'server' ? null : c === 'on';
}

/** Подпись действующего значения под положениями: «Сейчас: включена (как на сервере)»,
 * «Сейчас: выключена (как на сервере)», «Сейчас: включена», «Сейчас: выключена». */
export function nowText(s: Pick<PreprocessSettings, 'enabled' | 'enabled_source'>): string {
  const state = s.enabled ? 'включена' : 'выключена';
  return s.enabled_source === 'server' ? `Сейчас: ${state} (как на сервере)` : `Сейчас: ${state}`;
}

/** Итог смены положения строкой статуса. */
export function choiceNotice(c: PreChoice): string {
  switch (c) {
    case 'server':
      return 'Препроцессинг запроса — как на сервере.';
    case 'on':
      return 'Препроцессинг запроса включён.';
    default:
      return 'Препроцессинг запроса выключен.';
  }
}

// ---- состояние словами ----

/** Почему включённый препроцессинг не действует (`effective.reason`). */
export function offReasonText(reason: string | null | undefined): string {
  switch (reason) {
    case 'disabled':
      return 'внутренние работы выключены на сервере (настройка администратора)';
    case 'model_access_off':
      return 'обращения к модели выключены на сервере (настройка администратора)';
    case 'no_model':
      return NO_MODEL;
    case 'blocked':
      return 'администратор запретил отправку на адрес подключения';
    case 'paused':
      return 'исполнитель внутренних работ на паузе, а модель справки — его подключение: снимите паузу на вкладке «Локальные модели» или выберите для справки другую модель';
    default:
      return reason ?? 'причина неизвестна';
  }
}

/** Состояние блока одной фразой: «Работает: модель «Qwen».», «Выключен.», «Включён, но не
 * действует: <причина>.»; `promptHook` — подсказки к запросу (`hooks.prompt`) у пользователя,
 * `conn` — имя подключения `effective.conn` (не нашлось — без имени). */
export function effectiveText(s: Pick<PreprocessSettings, 'enabled' | 'effective'>, promptHook = true, conn: string | null = null): string {
  const e = s.effective;
  if (e.on) {
    const whose = conn ? `модель «${conn}»` : '';
    if (!promptHook) {
      return `Включён${whose ? ` (${whose})` : ''}, но подсказки к запросу выключены на странице «Подключение агента» — препроцессинг не запускается.`;
    }
    return whose ? `Работает: ${whose}.` : 'Работает.';
  }
  if (!s.enabled || e.reason === 'off') return 'Выключен: запрос уходит агенту сразу, с обычными подсказками.';
  return `Включён, но не действует: ${offReasonText(e.reason)}.`;
}

// ---- журнал отправок: строки `kind: "preprocess"` ----

/** Сводка запуска препроцессинга у строки журнала (без текста памяти). */
export interface PreprocessSummary {
  /** Первые 80 символов запроса (маска секретов). */
  prompt: string;
  /** Обращений к модели. */
  steps: number;
  /** Найдено источников. */
  sources: number;
  /** Выбрано выдержек для агента. */
  selected: number;
  /** Класс ошибки модели или отказа (`auth`, `unavailable`, …). */
  reason?: string | null;
  /** Связующая фраза модели отброшена проверкой (числа, пути, идентификаторы не из источников). */
  note_dropped: boolean;
  /** Время запуска целиком, мс. */
  total_ms: number;
  /** Подключение: id модели задачи `preprocess` (M8.10; имя — `model_name` строки журнала); у
   * строк до 0.0.35 — `own` (своё) или `works` (внутренних работ). */
  conn: string;
}

/** Вид строки журнала. */
export const PREPROCESS_KIND = 'preprocess';

/** Итог строки препроцессинга: справка выдана, справка без вердикта модели (`fallback`), не
 * уложилась в срок, ошибка модели (с классом), ничего не нашлось. При сроке и ошибке агент получил обычные подсказки — это сказано в пояснении
 * журнала, не в каждой строке. */
export function preprocessOutcomeText(outcome: string, reason?: string | null, http?: number | null): string {
  switch (outcome) {
    case 'ok':
      return 'справка выдана';
    case 'fallback':
      // M8.10 §3.1: слота модели не дождались — причина видна и у страховки (§3.2: «модель
      // занята»; прочие причины страховки строка, как прежде, не показывает)
      // [решение исполнителя M8.10]
      return `справка без вердикта модели (лучшие совпадения поиска)${reason === 'busy' ? `: ${outcomeText(reason, null)}` : ''}`;
    case 'timeout':
      return 'не уложилась в срок';
    case 'empty':
      return 'ничего нужного не нашлось';
    case 'model_error':
      // класс — как у прочих строк журнала: «ключ не принят (auth, HTTP 401)»
      return `ошибка модели${reason ? `: ${outcomeText(reason, http)}` : ''}`;
    default:
      return outcome;
  }
}

/** Сводка строки для человека: ««запрос…» · шагов 2 · найдено 9, выбрано 3 · 4,2 с»; связка
 * отброшена — пометкой; у строк до 0.0.35 — подключение «своё» / «внутренних работ» (у новых —
 * имя модели в столбце «Модель» строки). */
export function preprocessSummaryText(s: PreprocessSummary | null | undefined): string {
  if (!s) return '';
  const parts: string[] = [];
  if (s.prompt) parts.push(`«${s.prompt}»`);
  parts.push(`обращений к модели ${num(s.steps)}`);
  parts.push(`найдено ${num(s.sources)}, выбрано ${num(s.selected)}`);
  parts.push(durationText(s.total_ms));
  if (s.conn === 'own') parts.push('своё подключение');
  else if (s.conn === 'works') parts.push('подключение внутренних работ');
  if (s.note_dropped) parts.push('пояснение модели отброшено проверкой');
  return parts.join(' · ');
}
