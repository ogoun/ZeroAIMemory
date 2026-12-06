// «Локальные модели» в WebUI (M8.10, спецификация `docs/specs/2026-12-05-m8.10-after-0.0.33.md`
// §17.6г п. 7; сервер — признак `local_models`, `docs/api-compat.md` «Локальные модели»): разбор
// поля `models` настроек пользователя (список подключений, модель у каждой задачи, перечень задач),
// задачи по группам («Саморефлексия памяти» — пробы, кандидаты в Rules, уборка), тела `PATCH
// {models}` и `POST /models/test`, новый id после «Добавить», предупреждение «вне локальной сети»,
// ошибки полей `models.<id|new>.<поле>`, проверка имени до отправки, текст подтверждения удаления,
// подключение паузы исполнителя.
// Модуль без DOM и без runtime-импортов, кроме `.ts`: его читает `node --test`
// (`web/test/localModels.test.ts`).
import { PROTOCOL_TITLE, pinnedUrl, protocolOf, type PauseView } from './worksText.ts';

export type { PauseView } from './worksText.ts';

// ---- подключение ----

/** Вход подключения (`PATCH`): запись личного Vault — `v:<id>` (адрес — её `data.url`, ключ — её
 * значение); протокол — OpenAI-совместимый или Anthropic Messages (у `anthropic` поле предела —
 * только `auto`). */
export interface ModelConnInput {
  protocol: 'openai' | 'anthropic';
  vault: string;
  model: string;
  auth: 'key' | 'none';
  max_tokens: number;
  token_field: 'auto' | 'max_tokens' | 'max_completion_tokens';
  body_extra: Record<string, unknown>;
}

/** Подключение в ответе: вход, закреплённый при сохранении адрес (`pinned`; нет — не приходит) и
 * поля для показа — `host` (на паузе «адрес изменён» — «стал»), `external` («вне LAN» без DNS) и
 * `blocked` (адрес запрещён администратором: причина). В `PATCH` поля показа не уходят. */
export interface ModelConn extends ModelConnInput {
  pinned?: { scheme: string; host: string; port: number; path: string };
  host?: string | null;
  external?: boolean;
  blocked?: string | null;
}

/** Подключение в `PATCH`: вход и подтверждение нового адреса записи Vault (`confirm_url` =
 * «стал»). */
export type ModelConnBody = ModelConnInput & { confirm_url?: string };

/** Подключение списка `models.list`: id (выдаёт сервер), имя и задачи, которым оно назначено. */
export interface ModelEntry extends ModelConn {
  id: string;
  name: string;
  tasks: string[];
}

/** Задача перечня сервера (`models.tasks`): ключ и подпись. */
export interface ModelTask {
  key: string;
  title: string;
}

/** Поле `models` настроек: подключения, модель задачи (`null` — «не выбрана»), перечень задач. */
export interface ModelsSettings {
  list: ModelEntry[];
  for: Record<string, string | null>;
  tasks: ModelTask[];
}

/** Подключений у пользователя — не больше (§17.6г п. 1). */
export const MODELS_MAX = 8;
/** Длина имени подключения, символов. */
export const NAME_MAX = 60;

/** Задача проверочного стенда сервера (только тестовая сборка): в интерфейсе её нет. */
const HIDDEN_TASKS = new Set(['echo']);

const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);

/** Только поля входа: `pinned`, `host`, `external`, `blocked`, `id`, `name`, `tasks` ответа сервер
 * в `PATCH` не принимает (вход строгий). */
export const connInput = (m: ModelConnInput): ModelConnInput => ({
  protocol: m.protocol,
  vault: m.vault,
  model: m.model,
  auth: m.auth,
  max_tokens: m.max_tokens,
  token_field: m.token_field,
  body_extra: m.body_extra,
});

/**
 * Поле `models` ответа настроек → подключения, модели задач и перечень задач. Нет поля или не
 * объект (сервер без `local_models`) — `null`. Записи без строковых `id` и `name` пропускаются;
 * задача `echo` (тестовая сборка) скрыта; модель задачи — id из списка, иначе `null`.
 */
export function parseModels(raw: unknown): ModelsSettings | null {
  if (!isObj(raw)) return null;
  const tasks: ModelTask[] = (Array.isArray(raw.tasks) ? raw.tasks : [])
    .filter(isObj)
    .filter((t) => typeof t.key === 'string' && t.key !== '' && !HIDDEN_TASKS.has(t.key))
    .map((t) => ({ key: t.key as string, title: typeof t.title === 'string' && t.title ? t.title : (t.key as string) }));
  const known = new Set(tasks.map((t) => t.key));
  const list: ModelEntry[] = (Array.isArray(raw.list) ? raw.list : [])
    .filter(isObj)
    .filter((m) => typeof m.id === 'string' && m.id !== '' && typeof m.name === 'string')
    .map((m) => {
      const own = Array.isArray(m.tasks) ? m.tasks.filter((t): t is string => typeof t === 'string' && known.has(t)) : [];
      return { ...(m as unknown as ModelEntry), body_extra: isObj(m.body_extra) ? m.body_extra : {}, tasks: own };
    });
  const ids = new Set(list.map((m) => m.id));
  const rawFor = isObj(raw.for) ? raw.for : {};
  const assigned: Record<string, string | null> = {};
  for (const t of tasks) {
    const v = rawFor[t.key];
    assigned[t.key] = typeof v === 'string' && ids.has(v) ? v : null;
  }
  return { list, for: assigned, tasks };
}

/** Подключение по id (`null` — нет такого или id нет). */
export const entryOf = (s: Pick<ModelsSettings, 'list'>, id: string | null | undefined): ModelEntry | null =>
  (id ? s.list.find((m) => m.id === id) : undefined) ?? null;

/** Модель задачи (подключение) или `null` — «не выбрана». */
export const modelFor = (s: ModelsSettings, task: string): ModelEntry | null => entryOf(s, s.for[task]);

// ---- задачи ----

/** Справка к запросу агента (интерактивная полоса слотов, блок справки §17.5). */
export const PREPROCESS_TASK = 'preprocess';
/** Задачи внутренних работ: ключ задачи — вид работы (режим исполнителя — на «Внутренних работах»). */
export const WORK_TASKS = ['explain', 'probes', 'rules', 'tidy'] as const;
/** Группа «Саморефлексия памяти» (§17.6г п. 2): три задачи под общим заголовком. */
export const REFLECTION_TASKS: readonly string[] = ['probes', 'rules', 'tidy'];
export const REFLECTION_TITLE = 'Саморефлексия памяти';

/** Задача — вид внутренней работы. */
export const isWorkTask = (k: string): boolean => (WORK_TASKS as readonly string[]).includes(k);

/** Строки раздела «Задачи»: задача — своей строкой; «Саморефлексия памяти» — группой под общим
 * заголовком на месте первой своей задачи. Порядок — как в перечне сервера. */
export interface TaskGroup {
  title: string | null;
  tasks: ModelTask[];
}

export function taskGroups(tasks: ModelTask[]): TaskGroup[] {
  const out: TaskGroup[] = [];
  let reflection: TaskGroup | null = null;
  for (const t of tasks) {
    if (REFLECTION_TASKS.includes(t.key)) {
      if (!reflection) {
        reflection = { title: REFLECTION_TITLE, tasks: [] };
        out.push(reflection);
      }
      reflection.tasks.push(t);
    } else out.push({ title: null, tasks: [t] });
  }
  return out;
}

/** Задачи подключения подписями: «Справка к запросу агента, Уборка памяти»; нет — «не назначено
 * задачам». */
export function tasksText(keys: string[], tasks: ModelTask[]): string {
  if (!keys.length) return 'не назначено задачам';
  const title = (k: string) => tasks.find((t) => t.key === k)?.title ?? k;
  return keys.map(title).join(', ');
}

/** Задача проверки подключения (слот полосы сервера): первая назначенная, иначе подсказка
 * (строка задачи, откуда открыто окно), иначе — пробы (фоновая полоса). */
export const testTaskOf = (entry: Pick<ModelEntry, 'tasks'> | null, hint?: string | null): string =>
  entry?.tasks[0] ?? hint ?? 'probes';

// ---- правки `PATCH {models}` и проверка ----

/** Правка `models`: одна операция над списком за запрос и назначения (`"new"` — подключение `add`
 * этого же запроса). */
export interface ModelsPatch {
  add?: ModelConnBody & { name: string };
  update?: Partial<ModelConnBody> & { id: string; name?: string };
  remove?: string;
  for?: Record<string, string | null>;
}

/** «Добавить»: новое подключение; `task` — сразу назначить задаче (окно открыто из её строки). */
export function addPatch(name: string, conn: ModelConnBody, task?: string | null): ModelsPatch {
  const p: ModelsPatch = { add: { name: name.trim(), ...conn } };
  if (task) p.for = { [task]: 'new' };
  return p;
}

/** «Изменить»: все поля окна (поля, которых нет, сервер оставил бы прежними). */
export const updatePatch = (id: string, name: string, conn: ModelConnBody): ModelsPatch => ({
  update: { id, name: name.trim(), ...conn },
});

/** «Подтвердить адрес»: подключение с подтверждением нового адреса записи Vault. */
export const confirmPatch = (m: ModelEntry, url: string): ModelsPatch => ({
  update: { id: m.id, ...connInput(m), confirm_url: url },
});

/** «Удалить». */
export const removePatch = (id: string): ModelsPatch => ({ remove: id });

/** Модель задачи: id или `null` — «не выбрана». */
export const assignPatch = (task: string, id: string | null): ModelsPatch => ({ for: { [task]: id } });

/** Тело `POST /models/test`: сохранённое — по id, несохранённое — вход окна (`conn`); `task` —
 * полоса слотов сервера. */
export type ModelTestBody = { id: string; task: string } | { conn: ModelConnInput; task: string };

/** Id подключения, добавленного правкой: по имени (сервер обрезает пробелы; без учёта регистра —
 * как его проверка уникальности), иначе — единственная новая запись. Не нашлось — `null`. */
export function newModelId(before: Pick<ModelEntry, 'id'>[], after: Pick<ModelEntry, 'id' | 'name'>[], name: string): string | null {
  const want = name.trim().toLowerCase();
  const byName = after.find((m) => m.name.trim().toLowerCase() === want);
  if (byName) return byName.id;
  const was = new Set(before.map((m) => m.id));
  const fresh = after.filter((m) => !was.has(m.id));
  return fresh.length === 1 ? fresh[0].id : null;
}

// ---- проверки и отказы ----

/** Управляющие символы (перевод строки, табуляция и прочие): в имени их сервер не принимает. */
const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

/** Имя подключения до отправки: 1–60 символов, без управляющих, уникально без учёта регистра
 * среди `taken` (имена прочих подключений). Ошибка — текстом, иначе `null`. */
export function nameError(name: string, taken: string[]): string | null {
  const n = name.trim();
  const len = [...n].length;
  if (!len || len > NAME_MAX) return `Имя подключения — от 1 до ${NAME_MAX} символов.`;
  if (CONTROL.test(n)) return 'Имя подключения — одной строкой, без табуляции.';
  const low = n.toLowerCase();
  if (taken.some((t) => t.trim().toLowerCase() === low)) return `Подключение «${n}» уже есть — имя должно быть уникальным.`;
  return null;
}

/** Имя нового подключения по умолчанию: имя модели (до 60 символов), занятое — с номером
 * «(2)», «(3)»…; модели нет — «Модель». */
export function suggestName(model: string, taken: string[]): string {
  const base = [...(model.trim() || 'Модель')].slice(0, NAME_MAX - 4).join('');
  const busy = new Set(taken.map((t) => t.trim().toLowerCase()));
  if (!busy.has(base.toLowerCase())) return base;
  for (let i = 2; ; i++) {
    const n = `${base} (${i})`;
    if (!busy.has(n.toLowerCase())) return n;
  }
}

/** Подпись поля подключения в тексте ошибки сервера. */
const FIELD_TITLE: Record<string, string> = {
  name: 'Имя подключения',
  vault: 'Запись Vault',
  model: 'Имя модели',
  max_tokens: 'Предел ответа',
  protocol: 'Протокол',
  token_field: 'Поле предела',
  body_extra: 'body_extra',
  auth: 'Ключ',
};

/** Отказ сервера на правку подключения (`models.<id|new>.<поле>: …`, 400/422) → поле и текст для
 * человека («Имя подключения: …»); не про поле подключения (`models.new: не больше 8…`,
 * `models.for.…`, `models.update.id`) — `field: null`, текст сервера после ключа. Не про `models` —
 * `null`. */
export function modelsError(detail: string): { field: string | null; text: string } | null {
  const m = /^models\.([^.:\s]+)(?:\.([a-z_]+))?(?:\.[a-z_]+)*:\s*([\s\S]*)$/.exec(detail.trim());
  if (!m) return null;
  const [, , field, rest] = m;
  if (field && FIELD_TITLE[field]) return { field, text: `${FIELD_TITLE[field]}: ${rest}` };
  return { field: null, text: rest };
}

/** Отказ 422 смены режима исполнителя «модель» без модели задачи вида (`works.mode: режим model
 * требует модели задачи — не выбрана у explain, rules: …`, §17.6г п. 3) → текст для человека с
 * задачами подписями; иной отказ — `null`. */
export function modeErrorText(detail: string, tasks: ModelTask[]): string | null {
  const m = /требует модели задачи — не выбрана у ([a-z_]+(?:,\s*[a-z_]+)*)/.exec(detail);
  if (!m) return null;
  const keys = m[1].split(/,\s*/).filter((k) => !HIDDEN_TASKS.has(k));
  return `Режим «модель» — только у работ с моделью задачи: модель не выбрана — ${tasksText(keys, tasks)}. Выберите её на вкладке «Локальные модели» или оставьте этим работам другой режим.`;
}

/** Подключения вне локальной сети из предупреждений ответа `PATCH` (`models_external: <id>
 * <хост>`): хост по id. */
export function externalWarnings(warnings: string[] | null | undefined): Map<string, string> {
  const out = new Map<string, string>();
  for (const w of warnings ?? []) {
    const m = /^models_external:\s*(\S+)\s+(.+)$/.exec(w);
    if (m) out.set(m[1], m[2].trim());
  }
  return out;
}

/** Хост подключения вне локальной сети (поле сервера `external`, без DNS) или `null`. */
export const externalHost = (m: Pick<ModelConn, 'host' | 'external'> | null | undefined): string | null =>
  m?.external ? m.host || 'адрес подключения' : null;

/** Подключение одной строкой: «OpenAI-совместимый (Chat Completions) · http://192.168.0.117:8000/v1 ·
 * модель qwen» (адрес — закреплённый при сохранении). */
export function connSummary(m: Pick<ModelConn, 'protocol' | 'pinned' | 'host' | 'model'>): string {
  const addr = m.pinned ? pinnedUrl(m.pinned) : m.host || 'адрес не закреплён';
  return `${PROTOCOL_TITLE[protocolOf(m.protocol)]} · ${addr} · модель ${m.model}`;
}

/** Окно «Удалить подключение?»: что станет с задачами (§17.6г п. 4). */
export function removeText(m: Pick<ModelEntry, 'name' | 'tasks'>, tasks: ModelTask[]): string {
  const vault = 'Запись Vault останется; подключение можно добавить заново.';
  if (!m.tasks.length) return `Подключение «${m.name}» удалится; задачам оно не назначено. ${vault}`;
  const parts = [`Подключение «${m.name}» удалится, у задач не останется модели: ${tasksText(m.tasks, tasks)}.`];
  if (m.tasks.some(isWorkTask)) parts.push('Режим «модель» у этих работ перестанет действовать, пока не выберете другую модель.');
  if (m.tasks.includes(PREPROCESS_TASK)) parts.push('Справка к запросу агента перестанет действовать — агент получит обычные подсказки.');
  parts.push(vault);
  return parts.join(' ');
}

/** Пауза подключения `id` из пауз исполнителя (`pausesOf`; `null` — подключение не на паузе). */
export const pauseOf = (pauses: PauseView[], id: string): PauseView | null => pauses.find((p) => p.model_id === id) ?? null;

/** Паузы, чьего подключения нет в списке: `model_id: null` (пауза до переноса подключений) или
 * подключение удалено (гонка правок) — общим блоком над списком. */
export const strayPauses = (pauses: PauseView[], s: Pick<ModelsSettings, 'list'>): PauseView[] =>
  pauses.filter((p) => !entryOf(s, p.model_id));

/** Что делать с паузой без подключения в списке (рецензия T13д, Minor 2): «Подтвердить адрес»
 * здесь не к чему — такую паузу снимает любая правка подключений или задач (`PATCH {models}`).
 * Без подключения пауза останавливает задачи всех подключений; подключение удалено — ничьих. */
export function strayPauseText(p: PauseView): string {
  const lift = 'Снимет её любая правка ниже: сохранение подключения, выбор модели у задачи или удаление подключения.';
  return p.model_id
    ? `Подключение этой паузы удалено — задачи других подключений она не останавливает. ${lift}`
    : `Подключения у этой паузы нет — пока она стоит, задачи моделей не идут. ${lift}`;
}

/** Задачи подключения `m`, которым данные уходят сейчас (рецензия T13д, Minor 3): вид работы — в
 * действующем режиме «модель» (`works.effective`), справка — если действует и на этом
 * подключении (`preConn` — подключение действующей справки, `null` — справка не действует). */
export function liveTasks(
  m: Pick<ModelEntry, 'id' | 'tasks'>,
  effective: Record<string, { mode: string } | undefined>,
  preConn: string | null,
): string[] {
  return m.tasks.filter((t) => (t === PREPROCESS_TASK ? preConn === m.id : isWorkTask(t) && effective[t]?.mode === 'model'));
}
