// Обновление сервера в WebUI (M8.9, спецификация `docs/specs/2026-12-03-m8.9-auto-update.md` §7,
// API — §5.4 и `docs/api-compat.md`, раздел «Обновление сервера»): тексты и правила страницы
// «Администрирование → Обновление» — одно место. Время — помощники «Копий» (`backups.ts`).
// Модуль без runtime-импортов, кроме `.ts`: его читает `node --test` (`web/test/update.test.ts`).
import { ApiError, timedOut } from './apiError.ts';
import { dateTime, hhmm } from './backups.ts';
import { localTime } from './time.ts';
import type { ClientSeen, UpdateCheck, UpdateJob, UpdateJobState, UpdateMode } from './api';

/** Опрос страницы, пока идёт задача обновления или сервер перезапускается (§7). */
export const UPDATE_POLL_MS = 3000;

/** Итог задачи: `done`, `rolled_back`, `failed` (`JobState::terminal` сервера). */
export const isTerminal = (s: UpdateJobState): boolean => s === 'done' || s === 'rolled_back' || s === 'failed';

/**
 * Шаги строки «Ход» (§7: копия → загрузка → проверка → остановка → установка → запуск → готово) и
 * состояния `status.json`, при которых шаг — текущий. **[решение исполнителя M8.9]**: `requested`
 * (запрос записан, помощник ещё не взял) — на шаге «загрузка»: это первое, что сделает помощник;
 * откат и итоги — без шагов (у них своя строка).
 */
const STEPS: { label: string; states: UpdateJobState[] }[] = [
  { label: 'копия', states: ['backup'] },
  { label: 'загрузка', states: ['requested', 'downloading'] },
  { label: 'проверка', states: ['verifying'] },
  { label: 'остановка', states: ['stopping'] },
  { label: 'установка', states: ['installing'] },
  { label: 'запуск', states: ['starting'] },
  { label: 'готово', states: ['done'] },
];

export type StepMark = 'done' | 'current' | 'todo';

/** Шаги хода идущей задачи с отметками; откат и итоговые состояния — пусто. */
export function jobSteps(state: UpdateJobState): { label: string; mark: StepMark }[] {
  if (isTerminal(state)) return [];
  const at = STEPS.findIndex((s) => s.states.includes(state));
  if (at < 0) return [];
  return STEPS.map((s, i) => ({ label: s.label, mark: i < at ? 'done' : i === at ? 'current' : 'todo' }));
}

/** Что происходит сейчас — у нетерминальных состояний. */
const STATE_TEXT: Partial<Record<UpdateJobState, string>> = {
  backup: 'снимается копия каталога данных',
  requested: 'запрос записан — ждём помощника обновления',
  downloading: 'загружается выпуск',
  verifying: 'проверяется архив выпуска',
  stopping: 'сервер останавливается',
  installing: 'устанавливаются файлы новой версии',
  starting: 'запускается новая версия',
  rolling_back: 'откат к прежней версии',
};

/** Текст состояния задачи: идущей — что делается, итоговой — итог (`resultText`). */
export const stateText = (j: UpdateJob): string => STATE_TEXT[j.state] ?? resultText(j);

/** Итог задачи для строки «Последнее обновление»: «готово», «откат: причина», «не удалось:
 * причина». */
export function resultText(j: UpdateJob): string {
  const why = j.error ?? 'причина не известна';
  if (j.state === 'done') return 'готово';
  if (j.state === 'rolled_back') return `откат: ${why}`;
  if (j.state === 'failed') return `не удалось: ${why}`;
  return STATE_TEXT[j.state] ?? j.state;
}

/** Режим запуска сервера (§5.1): «служба systemd zam-server», «служба Windows …», «не служба …». */
export function modeText(m: UpdateMode): string {
  if (m.kind === 'console') return 'не служба (консоль, NSSM и т. п.)';
  const kind = m.kind === 'systemd' ? 'служба systemd' : 'служба Windows';
  return m.service ? `${kind} ${m.service}` : kind;
}

/** Момент сегодня (по местному дню `now`) — «ЧЧ:ММ», иначе дата и время, как на «Копиях». */
export function whenText(iso: string, now: number, timeZone?: string): string {
  const day = (t: string | number) =>
    localTime(new Date(t).toISOString(), { year: 'numeric', month: '2-digit', day: '2-digit', ...(timeZone ? { timeZone } : {}) });
  return day(iso) === day(now) ? hhmm(iso, timeZone) : dateTime(iso, timeZone);
}

/** Строка «Проверка выпусков» (§7): «включена · 12:03, следующая 18:03» или «выключена». */
export function checkLine(c: UpdateCheck, now: number, timeZone?: string): string {
  if (!c.enabled) return 'выключена';
  const last = c.checked_at ? whenText(c.checked_at, now, timeZone) : 'ещё не проверялись';
  return c.next_at ? `включена · ${last}, следующая ${whenText(c.next_at, now, timeZone)}` : `включена · ${last}`;
}

/** Дата выпуска: «10.12.2026». */
export const dateOnly = (iso: string, timeZone?: string): string =>
  localTime(iso, { year: 'numeric', month: '2-digit', day: '2-digit', ...(timeZone ? { timeZone } : {}) });

/** Ссылка на страницу выпуска — только `https://` (адрес приходит из ответа GitHub через
 * сервер). */
export const releaseUrl = (u: string): string | null => (u.startsWith('https://') ? u : null);

/** `code` тела 429 «Проверить сейчас»: идёт другая проверка (обычно фоновая) — сервер ждал её
 * 5 с. */
export const CHECK_RUNNING = 'update_check_running';

/** Отказ 429 «Проверить сейчас» по `code` тела: идёт другая проверка (`CHECK_RUNNING`) — «уже
 * идёт»; иначе частая проверка (прошлая — меньше минуты назад) — по `Retry-After`, если он есть. */
export const rateText = (retryAfter: number | null, code: unknown = null): string =>
  code === CHECK_RUNNING
    ? 'Проверка выпусков уже идёт: повторите через минуту.'
    : `Проверять выпуски можно не чаще раза в минуту: повторите через ${retryAfter ? `${retryAfter} с` : 'минуту'}.`;

/** Срок одного запроса опроса страницы «Обновление», мс: повисший запрос (сервер принял
 * соединение и молчит) иначе останавливал бы опрос, и подсказка о долгой недоступности не
 * появлялась бы. */
export const UPDATE_REQUEST_MS = 15_000;

/** Запрос прерван сроком — правило одно с текстом ошибки «Сервер не ответил вовремя»
 * (`netErrorText`), поэтому живёт в `apiError.ts`. */
export { timedOut };

/** Сервер недоступен (перезапуск при обновлении): сетевой сбой `fetch`, истёкший срок опроса
 * (`timedOut`) или 502–504 прокси и останавливающегося сервера. */
export const unreachable = (e: unknown): boolean =>
  e instanceof ApiError
    ? e.status === 502 || e.status === 503 || e.status === 504
    : e instanceof TypeError || timedOut(e);

/** Плашки страницы после неудачного опроса: на странице — ровно одна из них. */
export interface PollPlates {
  /** Момент первого неудачного опроса подряд (мс) — срок недоступности для подсказки
   * (`stuckHint`). Снимает его только ответ сервера, не смена плашки: чередование отказов
   * (500 прокси, обрыв, 500…) отсчёт заново не начинает. */
  downSince: number;
  /** Плашка «Сервер перезапускается…» (или «Сервер недоступен, жду…» до первого ответа) с
   * момента `downSince`; `null` — её нет. */
  restarting: number | null;
  /** Текст плашки ошибки опроса; пусто — её нет. */
  error: string;
}

/**
 * Неудачный опрос страницы «Обновление» → плашки (M8.10 §11, D63: одна плашка). Сервер
 * недоступен (`unreachable`), а ждать есть чего (`waiting`: идёт задача, сервер уже
 * перезапускается или вида ещё нет) — «Сервер перезапускается…», ошибки нет; прочий отказ —
 * ошибка `text`, а «перезапускается…» снимается. Момент первого сбоя (`downSince`, иначе `now`)
 * сохраняется при любом исходе. Опрос после прочего отказа — по `pollNeeded`.
 */
export function pollFailed(
  downSince: number | null,
  e: unknown,
  waiting: boolean,
  now: number,
  text: string,
): PollPlates {
  const since = downSince ?? now;
  if (unreachable(e) && waiting) return { downSince: since, restarting: since, error: '' };
  return { downSince: since, restarting: null, error: text };
}

/**
 * Опрос страницы «Обновление» нужен (§7; M8.10 §11, D63): задача не итоговая, сервер
 * перезапускается (`restarting`) или вида ещё нет (`view === null`: страница открыта, а сервер
 * не ответил ни разу). Последнее — и после прочего отказа (500, не-JSON прокси): ошибка на
 * странице, а опрос идёт дальше, и страница поднимается сама, когда сервер ответит.
 */
export const pollNeeded = (restarting: number | null, view: { job: UpdateJob | null } | null): boolean =>
  restarting !== null || view === null || (!!view.job && !isTerminal(view.job.state));

/** Срок недоступности сервера, после которого страница подсказывает, где смотреть: обычный
 * перезапуск — 1–3 мин, долгие миграции баз — дольше, но не 20 мин. */
export const STUCK_MS = 20 * 60_000;

/** Подсказка долгой недоступности: минуты, команда статуса задачи, журнал помощника и журнал
 * юнита помощника (`null` — не служба systemd или режим не известен). */
export interface StuckHint {
  minutes: number;
  status: string;
  log: string;
  journal: string | null;
}

/**
 * Подсказка долгой недоступности (сервер не вернулся: откат не удался, служба стоит): сервер не
 * отвечает с `since` по `now` не меньше `STUCK_MS` — что проверить (`mode` — из последнего ответа;
 * `null` — режим ещё не известен). Раньше — `null`.
 */
export function stuckHint(since: number, now: number, mode: UpdateMode | null): StuckHint | null {
  if (now - since < STUCK_MS) return null;
  return {
    minutes: Math.floor((now - since) / 60_000),
    status: 'zam-server update status',
    log: '<data_dir>/update/update.log',
    journal: mode?.kind === 'systemd' && mode.service ? `journalctl -u ${mode.service}-update` : null,
  };
}

/** Пометка клиента `zam` старее сервера (§7): обновится сам при старте сессии (§6.3). */
export function clientNote(c: ClientSeen, current: string): string | null {
  const o = cmpVersion(c.version, current);
  return o !== null && o < 0 ? 'обновится при старте сессии' : null;
}

// ---- порядок версий: как `zam_core::version` (разбор и `Ord`) ----

interface Version {
  core: [bigint, bigint, bigint];
  pre: string | null;
}

const DIGITS = /^\d+$/;
const PRE_PART = /^[0-9A-Za-z-]+$/;

/** `X.Y.Z[-pre][ (sha)]` с необязательным ведущим `v`; не версия — `null`. */
function parseVersion(s: string): Version | null {
  let t = s.trim();
  if (t.startsWith('v')) t = t.slice(1);
  const sp = t.indexOf(' ');
  const head = sp < 0 ? t : t.slice(0, sp);
  const tail = sp < 0 ? '' : t.slice(sp + 1).trim();
  if (tail && !(tail.startsWith('(') && tail.endsWith(')'))) return null;
  const dash = head.indexOf('-');
  const core = (dash < 0 ? head : head.slice(0, dash)).split('.');
  const pre = dash < 0 ? null : head.slice(dash + 1);
  if (core.length !== 3 || !core.every((n) => DIGITS.test(n))) return null;
  if (pre !== null && !pre.split('.').every((p) => PRE_PART.test(p))) return null;
  return { core: [BigInt(core[0]), BigInt(core[1]), BigInt(core[2])], pre };
}

const sign = (a: bigint | string | number, b: bigint | string | number): number => (a < b ? -1 : a > b ? 1 : 0);

/** Отрезки части `pre`: подряд идущие цифры (числом) и не-цифры (строкой); числа младше текста. */
function runs(part: string): (bigint | string)[] {
  return (part.match(/\d+|\D+/g) ?? []).map((r) => (DIGITS.test(r) ? BigInt(r) : r));
}

function cmpRuns(a: (bigint | string)[], b: (bigint | string)[]): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const [x, y] = [a[i], b[i]];
    if (typeof x !== typeof y) return typeof x === 'bigint' ? -1 : 1;
    const o = sign(x, y);
    if (o) return o;
  }
  return sign(a.length, b.length);
}

/** Естественный порядок `pre`: части через `.` по очереди, при равном начале больше частей —
 * старше. */
function cmpPre(a: string, b: string): number {
  const [pa, pb] = [a.split('.'), b.split('.')];
  for (let i = 0; i < Math.min(pa.length, pb.length); i++) {
    const o = cmpRuns(runs(pa[i]), runs(pb[i]));
    if (o) return o;
  }
  return sign(pa.length, pb.length) || sign(a, b);
}

/** Сравнение версий: < 0 — `a` старше… младше `b`, 0 — равны, > 0 — новее; не версия — `null`. */
export function cmpVersion(a: string, b: string): number | null {
  const [x, y] = [parseVersion(a), parseVersion(b)];
  if (!x || !y) return null;
  for (let i = 0; i < 3; i++) {
    const o = sign(x.core[i], y.core[i]);
    if (o) return o;
  }
  if (x.pre === null || y.pre === null) return x.pre === y.pre ? 0 : x.pre === null ? 1 : -1;
  return cmpPre(x.pre, y.pre);
}
