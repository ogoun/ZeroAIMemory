// REST страниц M7.3 (спецификация §6.1–§6.7, §6.9): «Внутренние работы» (настройки исполнителя
// `works.*`, проверка подключения, очередь и ручной запуск, журнал отправок, токены), «Проверка
// памяти» (статус, ручной прогон, «Принять как норму») и «Кандидаты в Rules» (список, карточка,
// «Принять», «Отклонить»). Модуль раздела, как `code.ts`: импортируют только ленивые страницы, в
// стартовую загрузку он не идёт (оболочке нужны лишь число кандидатов — `api.ts` — и точки шапки —
// `attention.svelte.ts`). Страницы — своего пользователя: сессия пользователя — он сам,
// администратор — его пользователь. M7.4 (§7.6 пп. 2–3, §7.7 пп. 1–2): сводка работ всех
// пользователей (`GET /admin/works`), «Внутренние работы» пользователя глазами администратора
// (`user` у функций очереди и настроек: чтение — `?user=`, запуск — `X-Zam-User`, настройки —
// `/admin/users/{id}/settings`), набор проб — список, ручная проба и снятие. M7.5 (§8.8 п. 1):
// «Предложения» — кандидаты в Rules и уборки (`type=tidy`: список, «Применить», «Отклонить»).
// M8.10 (§17.6г): «Локальные модели» — подключения и модель у каждой задачи (`PATCH {models}`),
// проверка `POST /models/test`, справка к запросу агента (`PATCH {preprocess}`).
import { call, getEntry, getNode, listSpaces, spaceRef, type Space, type UserSettings } from './api';
import type { CheckRun, CheckStatus } from './checkVerdict';
import { JOURNAL_OF_KIND } from './journals';
import type { Route } from './router';
import { spaceRights } from './spaceAccess.svelte';
import { spaceLabelMap } from './spaceNames';
import type { TidyFields } from './tidyCard';
import type { JsonFault } from './worksOutcome';
import type { ModelsPatch, ModelTestBody } from './localModels';
import type { PreprocessPatch, PreprocessSummary } from './preprocess';
import type { RuleScope } from './projectRules';
import type { WorkKind, WorksMode } from './worksText';

// ---- ссылка на запись или заметку (`i:<id>`, `n:<id>`) → адрес карточки ----

const spacesOf = new Map<string, Promise<Space[]>>();

/** Пространства пользователя (`GET /spaces`) — один запрос на пользователя и страницу; сбой —
 * следующий вызов спросит снова. Ответ — и в реестр прав (`spaceRights`, M7.7 §13.6): по нему
 * «Предложения» показывают действия записи только при праве записи. */
function userSpaces(user: string): Promise<Space[]> {
  let list = spacesOf.get(user);
  if (!list) {
    list = listSpaces(user).then((r) => {
      spaceRights.remember(user, r);
      return r.spaces;
    });
    spacesOf.set(user, list);
    list.catch(() => spacesOf.delete(user));
  }
  return list;
}

/** Справочник «id пространства → имя для человека» пользователя (M7.7, решение 184): имя
 * решения, «Knowledge», «Rules» — общий для «Внутренних работ», «Предложений», «Проверки памяти». */
export const spaceLabels = async (user: string): Promise<Map<string, string>> => spaceLabelMap(await userSpaces(user));

/** Свои решения пользователя (не участника) — цели правил проекта в окне принятия кандидата (M9.1,
 * правила проекта §10.2: поле «Куда»); тот же запрос `GET /spaces`, что у `spaceLabels`. */
export const ownSolutions = async (user: string): Promise<Space[]> =>
  (await userSpaces(user)).filter((s) => s.kind === 'solution' && s.role !== 'member');

/**
 * Адрес записи журнала или заметки по ссылке `<буква>:<id>` (цель пробы, основание кандидата):
 * пространство — из самой записи (`space_id`), адрес — с его ссылкой (`spaceRef`). Ссылка не на
 * запись или заметку, запись удалена или недоступна — `null`.
 */
export async function refRoute(user: string, ref: string): Promise<Route | null> {
  const m = /^([a-z]):([0-9A-Za-z]{1,64})$/.exec(ref.trim());
  if (!m) return null;
  const [, letter, id] = m;
  const spaces = await userSpaces(user);
  const sp = (sid: string) => spaces.find((s) => s.id === sid);
  if (letter === 'n') {
    const n = (await getNode(user, id)).node;
    const s = sp(n.space_id);
    return s ? { name: 'node', user, space: spaceRef(s), node: n.id, anchor: null } : null;
  }
  // запись журнала — по id (буква ссылки вида не меняет): журнал — по её виду
  const e = await getEntry(user, id);
  const s = sp(e.space_id);
  const journal = JOURNAL_OF_KIND[e.kind];
  return s && journal ? { name: 'journal', user, space: spaceRef(s), journal, entry: e.id } : null;
}

// ---- настройки исполнителя (§6.1 п. 2, §6.2 п. 1) и локальные модели (M8.10 §17.6г) ----

// Подключения моделей — список `models` («Локальные модели»): типы и тела правок — `localModels.ts`
// (модуль без DOM, его читает `node --test`); здесь — REST.
export type { ModelConn, ModelConnBody, ModelConnInput, ModelEntry, ModelsPatch, ModelTestBody } from './localModels';

/** Пауза исполнителя (`{class, since}`; у `vault_changed` — полные адреса «был → стал»);
 * `model_id` — её подключение (M8.10 §17.6г п. 4; `null` — подключения нет). */
export interface WorksPause {
  class: string;
  since: string;
  from?: string;
  to?: string;
  model_id?: string | null;
}

/** Поле `works` настроек пользователя (подключения модели здесь нет с M8.10 — список `models`). */
export interface WorksSettings {
  /** Общий режим (с умолчанием сервера). */
  mode: WorksMode;
  /** Переопределения видов. */
  kinds: Partial<Record<WorkKind, WorksMode>>;
  limits: WorksLimits | null;
  check: 'on' | 'off';
  /** Первая пауза (сервер без `pauses` знает одну). */
  pause: WorksPause | null;
  /** Все паузы — своя у каждого подключения (M8.10, волна исправлений; `pausesOf`). */
  pauses?: WorksPause[];
  /** Действующий режим вида и причина `off`. */
  effective: Record<string, { mode: WorksMode; reason: string | null }>;
}

/** Правка `works` (`PATCH /auth/settings {works}`): `kinds.<вид> = null` снимает вид. */
export interface WorksPatch {
  mode?: WorksMode;
  kinds?: Partial<Record<WorkKind, WorksMode | null>>;
  check?: 'on' | 'off';
  /** Личный предел токенов (не больше потолков сервера); `null` — снять (M7.6 §9.9). */
  limits?: WorksLimits | null;
}

/** Личный предел токенов модели пользователя на сутки и месяц UTC (`works.limits`). */
export interface WorksLimits {
  daily_tokens: number;
  monthly_tokens: number;
}

/** Ответ `PATCH`: все настройки и предупреждения (`models_external: <id> <хост>`). */
export type SettingsSaved = UserSettings & { works: WorksSettings; warnings?: string[] };

/** Настройки пользователя: свои — `GET /auth/settings`; чужие (администратор, `user`) —
 * `GET /admin/users/{id}/settings` (та же форма ответа). */
const settingsPath = (user?: string | null) => (user ? `admin/users/${encodeURIComponent(user)}/settings` : 'auth/settings');
/** `?user=` чужого пользователя (администратор) у чтения очереди, токенов и журнала. */
const userQ = (user: string | null | undefined, sep: '?' | '&') => (user ? `${sep}user=${encodeURIComponent(user)}` : '');

/** Настройки исполнителя (`user` — чужой пользователь администратора). */
export const worksSettings = (user?: string | null) => call<UserSettings & { works: WorksSettings }>('GET', settingsPath(user));

/** Правка настроек исполнителя (`user` — чужой пользователь администратора; аудит — от имени
 * администратора). */
export const patchWorks = (works: WorksPatch, user?: string | null) => call<SettingsSaved>('PATCH', settingsPath(user), { works });

/** Правка подключений и моделей задач (`PATCH {models}`, M8.10 §17.6г п. 6): одна операция над
 * списком за запрос и назначения; ошибки полей — 400/422 `models.<id|new>.<поле>: …`, изменённый
 * адрес записи Vault — 409 `{code: vault_changed, was, now}`, вне LAN — `warnings`. */
export const patchModels = (models: ModelsPatch, user?: string | null) => call<SettingsSaved>('PATCH', settingsPath(user), { models });

/** Проверка подключения (§6.2 п. 9): фиксированный запрос без данных памяти. На паузе
 * `vault_changed` — 409 `{code: vault_changed, was, now}` без обращения. Неудача после отправки —
 * с полным адресом запроса `url`, у `not_found` — имена моделей сервера `models`, если он их
 * отдаёт (M7.6, решение 169); `host`, `external` — куда ушёл запрос (M8.10). */
export interface ModelTest {
  ok: boolean;
  ms: number | null;
  class?: string;
  hint?: string;
  thinking?: boolean;
  url?: string;
  models?: string[];
  /** Слотов у сервера модели (M8.10 §3.2; признак `preprocess_lanes`); `null` — неизвестно. */
  total_slots?: number | null;
  host?: string | null;
  external?: boolean;
}

/** `POST /models/test` (M8.10 §17.6г п. 6): сохранённое подключение — `{id, task}`, несохранённое
 * — `{conn, task}`; `task` — полоса слотов сервера (у `preprocess` — интерактивная). Успешная
 * проверка подключения паузы снимает её (кроме `vault_changed`). */
export const testModel = (body: ModelTestBody, user?: string | null) => call<ModelTest>('POST', `models/test${userQ(user, '?')}`, body);

// ---- справка к запросу агента (M8.4 §11, M8.10 §17.5; задача `preprocess` «Локальных моделей») ----

/** Правка `preprocess` (`PATCH /auth/settings {preprocess}`; `user` — чужой пользователь
 * администратора): не того типа — 400, вне диапазонов и `enabled: true` без модели задачи
 * `preprocess` — 422 с полем в `detail` (`preprocess.<поле>: …`). */
export const patchPreprocess = (preprocess: PreprocessPatch, user?: string | null) =>
  call<SettingsSaved>('PATCH', settingsPath(user), { preprocess });

// ---- очередь, токены, журнал (§6.2 пп. 7–8, §6.3) ----

export interface WorkItem {
  n: number;
  target: string;
  rev: number;
  kind: string;
  title: string;
  /** Пространство записи элемента и его имя (M7.7; у кандидата в Rules запись — в решении или
   * Knowledge, а работа — в Rules); не найдено — `null`. */
  space?: string | null;
  space_name?: string | null;
}

/** Работа очереди (`j:<id>`). */
export interface Work {
  id: string;
  kind: string;
  space: string;
  /** Имя и вид пространства работы (M7.7, признак `works_result_reasons`). */
  space_name?: string | null;
  space_kind?: string | null;
  mode: 'agent' | 'model';
  origin: 'nightly' | 'manual';
  night: string | null;
  state: string;
  items: WorkItem[];
  claimed_session: string | null;
  claimed_until: string | null;
  attempts: number;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  result: unknown;
  error_class: string | null;
}

/** `GET /works`: очередь и последние работы, действующие режимы видов, пауза. */
export interface WorksList {
  works: Work[];
  modes: Record<string, { mode: WorksMode; reason: string | null }>;
  paused?: WorksPause;
  pauses?: WorksPause[];
}
export const listWorks = (limit = 30, user?: string | null) => call<WorksList>('GET', `works?limit=${limit}${userQ(user, '&')}`);

/** `GET /works/usage`: токены суток и месяца UTC к пределам, ночь сервера. */
export interface WorksUsage {
  day: { tokens: number; limit: number };
  month: { tokens: number; limit: number };
  ceiling: { daily: number; monthly: number };
  last_night: string | null;
  night: { at: string; tz: string; window_min: number };
  modes: Record<string, { mode: WorksMode; reason: string | null }>;
  /** Ночная проверка сервера и пользователя (как `check` у `GET /check/status`): `server = off` —
   * администратор её выключил (`reason`: `disabled` | `check_off`), выключатель пользователя не
   * действует. */
  check: { server: 'nightly' | 'off'; user: 'on' | 'off'; reason: string | null };
  paused?: WorksPause;
  pauses?: WorksPause[];
}
export const worksUsage = (user?: string | null) => call<WorksUsage>('GET', `works/usage${userQ(user, '?')}`);

/** Ручной запуск вида (§6.3 п. 2): агент — работы в очереди, модель — сразу (202). Чужой
 * пользователь администратора — заголовком `X-Zam-User` (у `POST /works/run` нет `?user=`). */
export interface WorksRun {
  mode: 'agent' | 'model';
  run: string | null;
  queued: string[];
  /** Агент (M7.7, признак `works_result_reasons`): поставлено работ и при нуле — причина. */
  packages?: number;
  empty_reason?: string | null;
  empty_text?: string | null;
}
export const runWorks = (kind: WorkKind, user?: string | null) => call<WorksRun>('POST', 'works/run', { kind }, user ?? undefined);

/** Состояние ручного запуска модели (`GET /works/runs/{run}`, M7.7): идёт или закончен, взятые
 * работы и при нуле — причина одной строкой; `failed` — сбой сервера. Запуска нет (сервер
 * перезапущен, прошли сутки) — 404. */
export interface WorksRunState {
  run: string;
  kind: string;
  state: 'running' | 'done' | 'failed';
  started_at: string;
  finished_at: string | null;
  packages: number;
  works: string[];
  empty_reason: string | null;
  empty_text: string | null;
}
export const worksRunState = (run: string, user?: string | null) =>
  call<WorksRunState>('GET', `works/runs/${encodeURIComponent(run)}`, undefined, user ?? undefined);

/** Строка журнала отправок — метаданные, без текста пакета и ответа. */
export interface WorkCall {
  ts: string;
  work: string | null;
  kind: string;
  host: string;
  model: string;
  input_tokens: number;
  output_tokens: number;
  estimated: boolean;
  /** Длительность, мс; `null` — ответа не было (`aborted` по остановке сервера, `internal`,
   * отказ до отправки: `limit`, `unavailable` без соединения, …): показывается «—», а не 0.
   * `aborted` с длительностью — кончилось окно ночи (срок попытки, урезанный остатком окна,
   * вышел). */
  ms: number | null;
  outcome: string;
  http_status: number | null;
  external: boolean;
  items: number | null;
  run: string | null;
  /** Ответ не разобран как JSON (работа `bad_json`, M7.7): причина этой попытки без текста ответа. */
  json_error?: JsonFault | null;
  /** Строка `kind: "preprocess"` (M8.4): сводка запуска препроцессинга; у прочих — `null`. */
  preprocess?: PreprocessSummary | null;
  /** Подключение строки (M8.10 §17.6г п. 6): id и имя из списка `models`; не найдено (удалено или
   * изменено) — `null`. */
  model_id?: string | null;
  model_name?: string | null;
}
export const workCalls = (days: number, user?: string | null) =>
  call<{ days: number; calls: WorkCall[] }>('GET', `works/calls?days=${days}${userQ(user, '&')}`);

// ---- сводка администратора (M7.4 §7.6 п. 2, признак `admin_works`) ----

/** Строка сводки `GET /admin/works`: режимы видов, пауза, очередь, упавшие за 7 суток, последняя
 * ночь, токены суток и месяца, последний законченный прогон проверки. База пользователя не
 * открылась — только `{user, login, error}`. */
export interface AdminWorksRow {
  user: string;
  login: string;
  error?: string;
  modes?: Record<string, { mode: WorksMode; reason: string | null }>;
  paused?: WorksPause;
  pauses?: WorksPause[];
  queued?: number;
  running?: number;
  failed_7d?: number;
  last_night?: string | null;
  tokens?: { day: number; month: number };
  check?: { status: string | null; verdict: string | null };
  /** M7.6 (§9.9): личный предел (`null` — нет) и действующий — меньший из потолка и личного. */
  limits?: WorksLimits | null;
  limit?: { daily: number; monthly: number };
}

/** Сводка работ всех пользователей — только администратор; с M7.6 — потолки и действующие
 * настройки сервера (признак `admin_works_settings`; у старого сервера полей нет). */
export interface AdminWorks {
  users: AdminWorksRow[];
  ceiling?: { daily: number; monthly: number };
  settings?: ServerSettings;
}
export const adminWorks = () => call<AdminWorks>('GET', 'admin/works');

// ---- настройки сервера внутренних работ (M7.6 §9.9, признак `admin_works_settings`) ----

/** Ключ `[works]` в форме администратора: действующее значение, значение файла конфигурации,
 * источник (`webui` — задано в WebUI, `config` — файл), когда действует, допустимое. */
export interface ServerField {
  value: boolean | number | string;
  file: boolean | number | string;
  source: 'webui' | 'config';
  applies: 'next_call' | 'next_night';
  options?: string[];
  min?: number;
  max?: number;
}
export interface ServerSettings {
  /** Номер правки: другой у `PATCH` — 409 `settings_changed`. */
  rev: number;
  fields: Record<string, ServerField>;
}
export const serverSettings = () => call<ServerSettings>('GET', 'admin/works/settings');
/** Правка: значение — сильнее файла, `null` — вернуть к файлу. */
export const patchServerSettings = (rev: number, values: Record<string, unknown>) =>
  call<ServerSettings>('PATCH', 'admin/works/settings', { rev, values });

// ---- проверка памяти (§6.5) ----

export const checkStatus = () => call<CheckStatus>('GET', 'check/status');
/** Прогоны, новые первыми (без провалов проб): у каждого — `accepted_at`, эпизод, повод;
 * `trigger`/`status` — фильтр сервера. */
export const checkRuns = (limit: number, f: { trigger?: 'nightly' | 'manual'; status?: string } = {}) =>
  call<{ items: CheckRun[] }>(
    'GET',
    `check/runs?limit=${limit}${f.trigger ? `&trigger=${f.trigger}` : ''}${f.status ? `&status=${f.status}` : ''}`,
  );
/** Последний законченный ночной прогон — по нему открыта ли регрессия и что можно принять
 * (правило строки дайджеста сервера). */
export const lastNightlyRun = async (): Promise<CheckRun | null> =>
  (await checkRuns(1, { trigger: 'nightly', status: 'done' })).items[0] ?? null;
/** Ручной прогон (202 `{run}`); идёт — 409 `/problems/check-running`. */
export const runCheck = () => call<{ run: string; status: string }>('POST', 'check/run');
/** «Принять как норму» — последний законченный ночной прогон эпизода. */
export const acceptCheck = (run: string) => call<CheckRun>('POST', 'check/accept', { run });

// ---- набор проб (M7.4 §7.6 п. 3, признак `check_probes_manage`) ----

export type ProbeKind = 'probe' | 'cache' | 'negative' | 'manual';

/** Проба ночной проверки (`GET /check/probes`): цели — ссылки с ревизией при создании. */
export interface Probe {
  id: string;
  space: string | null;
  question: string;
  kind: ProbeKind;
  targets: { ref: string; rev: number }[];
  split: 'dev' | 'test';
  overlap: number | null;
  author_kind: 'agent' | 'model' | 'human' | 'system';
  author: string | null;
  work: string | null;
  status: 'active' | 'retired';
  retired_reason: string | null;
  created_at: string;
  retired_at: string | null;
}

/** Фильтры списка проб (сервер): пустое — без фильтра. */
export interface ProbeFilter {
  kind?: ProbeKind | '';
  status?: 'active' | 'retired' | '';
  split?: 'dev' | 'test' | '';
}

/** Сколько проб показывает список (сервер — до 1000, по умолчанию 200). */
export const PROBES_PAGE = 200;

export const listProbes = (f: ProbeFilter) => {
  const q = new URLSearchParams({ limit: String(PROBES_PAGE) });
  if (f.kind) q.set('kind', f.kind);
  if (f.status) q.set('status', f.status);
  if (f.split) q.set('split', f.split);
  return call<{ items: Probe[] }>('GET', `check/probes?${q}`);
};
/** Ручная проба (201 `{id: "x:<id>"}`): повтор вопроса — 409 `/problems/probe-duplicate`, предел
 * проб у цели — 409 `/problems/probes-limit`, цель не найдена или из другого пространства — 422. */
export const addProbe = (question: string, targets: string[]) => call<{ id: string }>('POST', 'check/probes', { question, targets });
/** Снять пробу (204) — только человек; причина 3..=500 символов, аудит `check.probe.retire`. */
export const retireProbe = (id: string, reason: string) => call<void>('DELETE', `check/probes/${encodeURIComponent(id)}`, { reason });

// ---- кандидаты в Rules (§6.7) ----

export interface ProposalSource {
  ref: string;
  rev: number | null;
  current_rev?: number;
  kind?: string;
  title?: string;
  /** `false` — запись удалена или недоступна (как несуществующая). */
  live: boolean;
  /** Пространство источника (M7.7, признак `proposals_workbench`): id, имя и вид. */
  space?: string;
  space_name?: string | null;
  space_kind?: string | null;
  /** У записи журнала: вид insight, надёжность, время записи. */
  insight_kind?: string | null;
  certainty?: string | null;
  created_at?: string;
}

/** Правило Rules, с которым пересекается кандидат (`overlap`, M7.7): заметка, путь, ревизия,
 * первые строки, причина (`title` — тот же заголовок, `vector` — по смыслу, `words` — общие
 * слова) и оценка. */
export interface RuleOverlap {
  node: string;
  path: string;
  rev: number;
  head: string;
  reason: 'title' | 'vector' | 'words' | string;
  score: number | null;
}

export interface Proposal {
  id: string;
  /** `rule` — кандидат в Rules (M7.3); `tidy` — кандидат уборки (M7.5 §8.7, признак `tidy`). */
  type: 'rule' | 'tidy' | 'team';
  status: 'proposed' | 'accepted' | 'declined' | 'withdrawn' | 'stale' | 'skipped';
  /** Пространство цели (у `rule` — Rules или решение правил проекта). */
  space: string;
  /** Цель кандидата в правила (M9.1, правила проекта §8.4; признак `project_rules`): `all` — Rules,
   * `project` — каталог `rules/` решения `solution` (GUID). Старый сервер полей не шлёт — `all`. */
  scope?: RuleScope;
  solution?: string | null;
  path: string;
  content: string;
  reason: string | null;
  basis: string[];
  targets: { ref: string; rev: number }[];
  author_kind: 'agent' | 'model' | 'human';
  author: string | null;
  work: string | null;
  session: string | null;
  /** В тексте есть команды shell (`$ …`, `cmd /c`, `powershell`, конвейер `curl … | sh`, `iex`,
   * `rm -rf`, `chmod +x`, `sudo`, …; эвристика сервера `works::rules::has_shell`). */
  shell: boolean;
  created_at: string;
  decided_at: string | null;
  decided_by: string | null;
  decision_note: string | null;
  /** Созданная заметка правила (`n:<id>`) — в пространстве цели. */
  result_ref: string | null;
}

/** Сохранённое объяснение предложения (`payload.explanation`, M7.7 §13.4). */
export interface Explanation {
  about: string;
  why: string;
  actions: { button: string; effect: string }[];
  advice: string;
  confidence: string;
  check: string[];
  words?: number;
  author_kind: 'agent' | 'model';
  /** `model:<имя>` или сессия агента. */
  author: string;
  model: string | null;
  at: string;
  work: string;
}

/** Работа объяснения (последняя у предложения). */
export interface ExplainWork {
  id: string;
  state: 'queued' | 'running' | 'done' | 'failed' | 'expired' | 'cancelled';
  mode: 'agent' | 'model';
  error_class: string | null;
  error: string | null;
  json_errors: { attempt: number; kind: string; line: number | null; column: number | null; detail: string | null }[] | null;
  skip_reason: string | null;
  created_at: string;
  finished_at: string | null;
}

/** «Объяснить» в карточке (`explain`, признак `proposals_explain`): кто объясняет (режим вида
 * `explain` и причина `off`), модель и срок обращения, расход за сутки, сохранённое объяснение,
 * последняя работа. */
export interface ExplainState {
  mode: 'off' | 'agent' | 'model';
  reason: string | null;
  model: string | null;
  timeout_s: number;
  daily: { used: number; limit: number };
  explanation: Explanation | null;
  work: ExplainWork | null;
}

/** Карточка: ещё сумма Rules в дайджесте сейчас и с кандидатом (у `rule`), источники с
 * заголовками. */
export interface ProposalCard extends Proposal {
  rules_tokens?: { now: number; after: number };
  sources: ProposalSource[];
  /** Кандидат в Rules: правила, с которыми он пересекается (M7.7). */
  overlap?: RuleOverlap[];
  /** «Объяснить» (M7.7 §13.4); у сервера без признака `proposals_explain` — нет. */
  explain?: ExplainState;
}

/** Предложение уборки (M7.5 §8.7, `type: tidy`): тип кандидата, сигналы, записи (L1 и ревизия на
 * момент предложения), допустимые операции, выбранная операция и `stale` — запись изменилась
 * после предложения («Применить» — 409). */
export type TidyProposal = Proposal & TidyFields;
export type TidyProposalCard = ProposalCard & TidyFields;

/** Список предложений типа `type` (`rule` — по умолчанию у сервера); `status` — один статус, без
 * него — все, кроме `skipped`. */
export const listProposals = (type: Proposal['type'], status?: Proposal['status']) =>
  call<{ proposals: (Proposal & Partial<TidyFields>)[] }>(
    'GET',
    `proposals?type=${type}&limit=200${status ? `&status=${status}` : ''}`,
  );
export const getProposal = (id: string) => call<ProposalCard & Partial<TidyFields>>('GET', `proposals/${encodeURIComponent(id)}`);
/** «Применить» предложение уборки — только сессия WebUI (§8.7 п. 3): `text` — правка человеком
 * текста `merge` или `append`; ревизия записи не та — 409 `code: stale`, решено раньше — 409
 * `code: not_open`. `result` — новая запись `merge`, цель операции или созданный термин. */
export const applyTidy = (id: string, body: { text?: string; verify_refs?: boolean }) =>
  call<{ proposal: Proposal & Partial<TidyFields>; result: string; warnings?: string[]; verified?: number }>(
    'POST',
    `proposals/${encodeURIComponent(id)}/accept`,
    body,
  );
/** «Принять»: путь и текст можно поправить; заметку Rules создаёт тот же код, что у WebUI.
 * `append_to` (M7.7) — дописать текст к заметке Rules `n:<id>` вместо новой заметки. Смена цели
 * (M9.1, правила проекта §8.5) — `scope` и у `project` — `solution` (GUID своего решения); без них —
 * цель предложения. `note.path` правила проекта — путь узла `rules/<путь>`. */
export const acceptProposal = (
  id: string,
  edit: { path?: string; content?: string; append_to?: string; scope?: RuleScope; solution?: string },
) => call<{ proposal: Proposal; note: { id: string; path: string } }>('POST', `proposals/${encodeURIComponent(id)}/accept`, edit);
/** «Объяснить» (M7.7 §13.4): `buttons` — подписи и последствия кнопок карточки, `again` —
 * «Объяснить заново». Модель — ответ после обращения (срок — `timeout_s`), агент — 202 с работой
 * в очереди; сохранённое — без обращения (`cached`). */
export const explainProposal = (id: string, body: { buttons: { label: string; consequence: string }[]; again?: boolean }) =>
  call<{ explain: ExplainState; cached: boolean }>('POST', `proposals/${encodeURIComponent(id)}/explain`, body);
/** «Отмена» объяснения: обращение модели бросается, работа агента снимается. */
export const cancelExplain = (id: string) =>
  call<{ explain: ExplainState; cached: boolean }>('POST', `proposals/${encodeURIComponent(id)}/explain/cancel`);
/** «Отклонить»; `verifyRefs` (M7.7) — «Запись верна» у «возможно устарело»: ссылки записи на
 * файлы подтверждаются (`verified` — сколько). */
export const declineProposal = (id: string, note?: string, verifyRefs?: boolean) =>
  call<Proposal & { verified?: number }>('POST', `proposals/${encodeURIComponent(id)}/decline`, {
    ...(note ? { note } : {}),
    ...(verifyRefs ? { verify_refs: true } : {}),
  });
