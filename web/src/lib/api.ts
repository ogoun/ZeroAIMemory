// Клиент REST API. Пути относительные: разрешаются от <base href>, который подставляет сервер.
import { ApiError, apiError, messageOf } from './apiError';
import { CSRF_PROBLEM, csrfToken, current, forget, refreshCsrf, send, signIn, withCsrfRetry, type Me } from './session';
import { changesCounts } from './counts';
import type { TokenScopeInfo, TokenScopeReq } from './tokenScope';
export type { TokenScopeInfo, TokenScopeReq } from './tokenScope';
// только тип: REST страниц M7.3 — ленивый модуль `worksApi.ts`, в стартовую загрузку он не идёт
import type { WorksSettings } from './worksApi';
import type { PreprocessSettings } from './preprocess';

export interface User {
  id: string;
  name: string;
  is_admin: boolean;
  created_at: string;
  disabled_at: string | null;
  tokens: number;
  /** Пароль входа в WebUI задан (§11.4). */
  has_password: boolean;
  /** При следующем входе пользователь обязан сменить пароль. */
  must_change_password: boolean;
}

export type Access = 'rw' | 'ro';

export interface TokenInfo {
  id: string;
  user_id: string;
  name: string;
  prefix: string;
  access: Access;
  created_at: string;
  last_used_at: string | null;
  last_ip: string | null;
  revoked_at: string | null;
  /** Область токена (M8.2 §1.3, признак `token_scope`): `null` (и у старого сервера — нет поля) —
   * «всё»; иначе проекты с именами и признак глобальной области Knowledge. */
  scope?: TokenScopeInfo | null;
}

export interface IssuedToken {
  info: TokenInfo;
  plaintext: string;
}

// Отказ API — `apiError.ts` (без runtime-импортов: модульный тест разбора `Retry-After`).
export { ApiError, messageOf };

/**
 * Стили подсветки кода сервера. Кэш — проверкой (`render.rs`, M7.2): `ETag` по хэшу содержимого
 * и `no-cache`, браузер получает новый CSS сразу. `?v=2` — след прежней ручной версии (кэш на
 * сутки до M7.2): сервер параметр принимает и не учитывает, поднимать его больше не нужно.
 */
export const HIGHLIGHT_CSS = 'api/v1/render/highlight.css?v=2';

// Сессия вкладки — `session.ts` (M8.10 §17.6б): CSRF-токен только в памяти, повтор записи после
// смены входа в другой вкладке, канал вкладок, восстановление входа при старте.
export { hasSession, isCsrfProblem, refreshCsrf, restore, withCsrfRetry, type Me } from './session';
export {
  EXPIRED_TEXT,
  LOGGED_OUT_TEXT,
  UNREACHABLE_TEXT,
  bootRetryMs,
  bootRetryable,
  listen as listenSession,
  onSessionChange,
  type SessionEvent,
} from './session';

/** Заголовок выбора пользователя: администратор действует от имени `user`. */
const USER_HEADER = 'X-Zam-User';

interface Req {
  body?: unknown;
  user?: string;
  headers?: Record<string, string>;
  /** Отмена запроса (устаревший поиск WebUI, аудит A31). */
  signal?: AbortSignal;
}

// ---- устаревание чисел разделов (M7.2, спецификация §5.3 п. 3) ----

/** Подписчик: числа разделов пользователя `user` устарели (`undefined` — запрос без выбора
 * пользователя: свой или любой). */
type EntriesChanged = (user: string | undefined) => void;
const entriesChanged = new Set<EntriesChanged>();

/** Подписка на изменения записей журналов и заметок из WebUI (кэш чисел разделов,
 * `counts.svelte.ts`): одна точка — успешный изменяющий запрос `request` по правилу
 * `changesCounts` (`counts.ts`), а не страницы. Возвращает отписку. Модуль подписчика
 * импортирует `api.ts`, а не наоборот — без кругового импорта (пре-флайт N40). */
export function onEntriesChanged(cb: EntriesChanged): () => void {
  entriesChanged.add(cb);
  return () => entriesChanged.delete(cb);
}

/** Сообщить подписчикам об изменении записей пользователя `user`. Задание импорта (M6 §12б.5)
 * кончается позже ответа `POST …/import` — его итог без `dry_run` зовёт это сам (пре-флайт N33). */
function notifyEntriesChanged(user: string | undefined): void {
  for (const cb of entriesChanged) cb(user);
}

/** Запрос к API: выбор пользователя, тело JSON или `FormData`; CSRF, разбор problem+json и повтор
 * после смены входа в другой вкладке (403 `/problems/csrf`) — `send` (`session.ts`, M8.10
 * §17.6б п. 3). Успешный запрос, меняющий числа разделов (`changesCounts`, `counts.ts`), помечает
 * их устаревшими. Экспорт — для ленивых модулей, которым нужен сам ответ (файл экспорта заметки и
 * его `Content-Disposition`, M8.6). */
export async function request(method: string, path: string, r: Req = {}): Promise<Response> {
  const headers: Record<string, string> = { ...r.headers };
  let body: BodyInit | undefined;
  if (r.body instanceof FormData) {
    // Content-Type с boundary ставит браузер
    body = r.body;
  } else if (r.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(r.body);
  }
  if (r.user) headers[USER_HEADER] = r.user;
  const resp = await send(method, path, { headers, body, signal: r.signal });
  if (changesCounts(method, path)) notifyEntriesChanged(r.user);
  return resp;
}

/** JSON-запрос к API (`request` + разбор тела; 204 — `undefined`). Экспорт — для модулей
 * разделов в своих файлах (`code.ts`, M5.6): один источник CSRF и разбора problem+json. */
export async function call<T>(
  method: string,
  path: string,
  body?: unknown,
  user?: string,
  signal?: AbortSignal,
): Promise<T> {
  const resp = await request(method, path, { body, user, signal });
  if (resp.status === 204) return undefined as T;
  return (await resp.json()) as T;
}

/** Вход в WebUI: сессия вкладки и кто вошёл (`signIn`, `session.ts`); остальные вкладки узнают о
 * входе по каналу `zam-session`. */
export const login = (loginName: string, password: string): Promise<Me> => signIn(loginName, password);

/** Выход: сессия на сервере закрыта, вкладка забывает CSRF, остальные вкладки узнают по каналу. */
export async function logout(): Promise<void> {
  try {
    await call<void>('POST', 'auth/logout');
  } finally {
    forget();
  }
}

/** Сессия администратора (разделы «Пользователи», «Настройки», полный «Индекс»). */
export const isAdminSession = (m: Me): boolean => m.kind !== 'user';

/** Текущий вход с принятием его CSRF-токена (`current`, `session.ts`). Восстановление входа при
 * старте — `restore`: `null` только на 401, сеть и 5xx — исключение (M8.10 §17.6б п. 6). */
export const me = (): Promise<Me> => current();
export const listUsers = () => call<User[]>('GET', 'admin/users');
export const listTokens = (userId: string) =>
  call<TokenInfo[]>('GET', `admin/users/${userId}/tokens`);
export const createUser = (name: string) =>
  call<{ user: User; token: IssuedToken }>('POST', 'admin/users', { name });
/** Выпуск токена пользователю `userId`; `scope` — область (M8.2), `null` — «всё» (поле не
 * уходит). */
export const issueToken = (userId: string, name: string, access: Access, scope: TokenScopeReq | null = null) =>
  call<IssuedToken>('POST', `admin/users/${userId}/tokens`, scope ? { name, access, scope } : { name, access });
export const revokeToken = (id: string) => call<void>('DELETE', `admin/tokens/${id}`);
/** Администратор задаёт пароль входа в WebUI (≥ 10 символов, смена при первом входе). */
export const setUserPassword = (userId: string, password: string) =>
  call<User>('POST', `admin/users/${userId}/password`, { password });
/** Администратор закрывает вход пользователя в WebUI. */
export const clearUserPassword = (userId: string) =>
  call<void>('DELETE', `admin/users/${userId}/password`);

// ---- свой аккаунт (сессия пользователя или администратора, §11.4) ----

/** Смена своего пароля: `old` — текущий, `new` — не короче 10 символов. */
export const changePassword = (old: string, next: string) =>
  call<void>('POST', 'auth/password', { old, new: next });
export const listOwnTokens = () => call<TokenInfo[]>('GET', 'auth/tokens');
/** Выпуск своего токена; `scope` — область (M8.2), `null` — «всё» (поле не уходит). */
export const issueOwnToken = (name: string, access: Access, scope: TokenScopeReq | null = null) =>
  call<IssuedToken>('POST', 'auth/tokens', scope ? { name, access, scope } : { name, access });
export const revokeOwnToken = (id: string) => call<void>('DELETE', `auth/tokens/${q(id)}`);

// ---- пространства и узлы (администратор — от имени пользователя `user`) ----

export type SpaceKind = 'rules' | 'human' | 'knowledge' | 'solution' | 'team';

export interface Space {
  id: string;
  kind: SpaceKind;
  agent_solution_id: string | null;
  name: string;
  /** Роль пользователя (`GET /spaces`): `personal` — фиксированное, `owner` — своё решение,
   * `member` — чужое решение из базы владельца (§11.6). */
  role?: 'personal' | 'owner' | 'member' | 'team';
  team_role?: 'none' | 'read' | 'write' | 'moderate';
  /** Своё решение с одобренными участниками. */
  shared?: boolean;
  /** Режим участника чужого решения. */
  access?: Access;
  /** Владелец чужого решения. */
  owner?: UserRef | null;
}

export interface UserRef {
  id: string;
  name: string | null;
}

export type NodeKind = 'note' | 'folder';

/** `pending` | `indexed` | `failed` | `excluded`. */
export type IndexState = string;

export interface NodeInfo {
  id: string;
  space_id: string;
  parent_id: string | null;
  kind: NodeKind;
  name: string;
  path: string;
  current_rev: number;
  content_hash: string | null;
  frontmatter: Record<string, unknown> | null;
  l0: string | null;
  l0_source: string | null;
  index_state: IndexState;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  has_children: boolean;
}

export interface OutlineItem {
  level: number;
  title: string;
  anchor: string;
  path: string[];
}

export interface RenderedNode {
  html: string;
  toc: OutlineItem[];
  warnings: string[];
  rev: number;
}

/** Ссылка на пространство в API и в адресе страницы: вид фиксированного, GUID решения или id. */
export function spaceRef(s: Space): string {
  if (s.kind !== 'solution') return s.kind;
  return s.agent_solution_id ?? s.id;
}

/** Пространство соответствует ссылке `ref` (форма ссылки — как у `spaceRef`, либо id). */
export function spaceMatches(s: Space, ref: string): boolean {
  const r = ref.toLowerCase();
  return spaceRef(s).toLowerCase() === r || s.id.toLowerCase() === r;
}

const q = encodeURIComponent;

export const listSpaces = (user: string) =>
  call<{
    user: { id: string; name: string };
    access: string;
    spaces: Space[];
    /** Ожидающие запросы доступа к решениям пользователя. */
    access_requests_pending: number;
  }>(
    'GET',
    'spaces',
    undefined,
    user,
  );
export const listChildren = (user: string, space: string, path: string) =>
  call<{ space: Space; items: NodeInfo[] }>(
    'GET',
    `spaces/${q(space)}/tree?path=${q(path)}&depth=1`,
    undefined,
    user,
  );
/** Число записей разделов пространства (`GET /spaces/{space}/counts`, M7.2 §5.3 п. 1). */
export interface SpaceCounts {
  /** Журнал WebUI вида пространства → живые записи без корзины, все статусы; `code` — файлы карты
   * кода, `vault` — записи Vault зрителя. Токену — без `reports`. */
  journals: Partial<Record<string, number>>;
  /** Вопросы `open`; задачи `open`, `in_progress`, `blocked`. */
  open: { questions: number; tasks: number };
  /** Живые заметки без папок. */
  notes: number;
  /** Шаги планов — подзадачи `part_of` среди `journals.tasks` (без них — задачи верхнего уровня
   * доски, `top_level=1`); признак `space_counts_steps` (M7.3 §6.14 п. 10). Старый сервер поля не
   * отдаёт. */
  task_steps?: number;
}
export const spaceCounts = (user: string, space: string) =>
  call<SpaceCounts>('GET', `spaces/${q(space)}/counts`, undefined, user);
export const getNode = (user: string, id: string) =>
  call<{ node: NodeInfo; content: string | null; rev: number }>(
    'GET',
    `nodes/${q(id)}?format=json`,
    undefined,
    user,
  );
export const getNodeHtml = (user: string, id: string) =>
  call<RenderedNode>('GET', `nodes/${q(id)}?format=html`, undefined, user);
export const createNode = (
  user: string,
  req: { space: string; path: string; kind: NodeKind; content?: string },
) => call<NodeInfo>('POST', 'nodes', req, user);
export const moveNode = (user: string, id: string, path: string) =>
  call<NodeInfo>('POST', `nodes/${q(id)}/move`, { path }, user);
export const deleteNode = (user: string, id: string) =>
  call<void>('DELETE', `nodes/${q(id)}`, undefined, user);
export const restoreNode = (user: string, id: string) =>
  call<NodeInfo>('POST', `nodes/${q(id)}/restore`, undefined, user);
/** Перенос правила (M9.1, правила проекта §9): заметка Rules → правило проекта своего решения
 * `solution` или правило проекта → Rules; `path` — путь правила в цели (без него — прежний). Новая
 * заметка — в ответе, источник — в корзине. Только человек; путь занят — 409 `code: path_taken`. */
export const ruleMove = (user: string, id: string, body: { to: 'all' | 'project'; solution?: string; path?: string }) =>
  call<{ node: NodeInfo; from: string }>('POST', `nodes/${q(id)}/rule-move`, body, user);
export const listTrash = (user: string, space?: string) =>
  call<{ items: NodeInfo[] }>(
    'GET',
    space ? `trash?space=${q(space)}` : 'trash',
    undefined,
    user,
  );

// ---- правка, история, вложения, поиск ----

/** Ответ 409 на замену: текущая ревизия и дифф от моей базовой к ней. */
export interface Conflict {
  current_rev: number;
  diff: string;
}

/** Конфликт ревизий из ошибки `PUT` (409 с `current_rev`); иначе `null`. */
export function conflictOf(e: unknown): Conflict | null {
  if (!(e instanceof ApiError) || e.status !== 409 || !e.problem) return null;
  const rev = e.problem.current_rev;
  if (typeof rev !== 'number') return null;
  const diff = e.problem.diff;
  return { current_rev: rev, diff: typeof diff === 'string' ? diff : '' };
}

/** Ответ 422 «нужна причина смены certainty» (§7.5): сохранить с сообщением ревизии. */
export const needsCertaintyReason = (e: unknown): boolean =>
  e instanceof ApiError &&
  e.status === 422 &&
  e.problem?.type === '/problems/certainty' &&
  e.problem?.code === 'reason-required';

/** `PUT /nodes/{id}` с `If-Match: <rev>`: замена текста целиком; `message` — сообщение ревизии
 * (обязательно при смене `certainty:` во frontmatter). */
export const replaceNode = async (
  user: string,
  id: string,
  rev: number,
  content: string,
  message?: string,
) =>
  (await (
    await request('PUT', `nodes/${q(id)}`, {
      body: message ? { content, message } : { content },
      user,
      headers: { 'If-Match': `"${rev}"` },
    })
  ).json()) as NodeInfo;

export interface Preview {
  html: string;
  toc: OutlineItem[];
  warnings: string[];
}

/** Предпросмотр редактора: рендер в контексте заметки (вики-ссылки, вложения). */
export const renderPreview = (user: string, md: string, baseNode: string) =>
  call<Preview>('POST', 'render', { md, base_node: baseNode }, user);

export interface UploadedBlob {
  sha256: string;
  link: string;
  mime: string;
  size: number;
}

/** `POST /blobs`: поле `node` строго перед `file` (так читает сервер). */
export function uploadBlob(user: string, node: string, file: File): Promise<UploadedBlob> {
  const form = new FormData();
  form.append('node', node);
  form.append('file', file, file.name);
  return request('POST', 'blobs', { body: form, user }).then((r) => r.json() as Promise<UploadedBlob>);
}

// ---- вложения заметки и превью документов (M5) ----

/** Состояние извлечения текста вложения: `unsupported` — вид без извлечения (картинка, архив). */
export type ExtractState = 'pending' | 'done' | 'failed' | 'unsupported';

/** Вложение заметки (`GET /nodes/{id}/attachments`). */
export interface Attachment {
  id: string;
  sha256: string;
  filename: string;
  mime: string;
  size: number;
  extract_state: ExtractState;
  /** Код причины неудачи (`parse_timeout`, `parse_error: xml (word/document.xml)`…), не путь. */
  extract_error: string | null;
  /** Текста нет (скан): нужно распознавание. */
  ocr_needed: boolean;
  ocr_state?: 'pending' | 'running' | 'done' | 'partial' | 'failed' | 'unavailable' | null;
  ocr_error?: string | null;
  ocr_pages?: { total: number; done: number; empty: number; failed: number };
  /**
   * Разобран не полностью: не уложился в срок (M8.10 §5.3, признак `docs_retry`; у старого
   * сервера поля нет).
   */
  extract_partial?: boolean;
  /** Ссылка для Markdown (`_attachments/<sha>/<имя>`). */
  link: string;
  created_at: string;
}

export const listAttachments = (user: string, node: string) =>
  call<Attachment[]>('GET', `nodes/${q(node)}/attachments`, undefined, user);

/** Итог «Разобрать снова» (`POST /spaces/{space}/attachments/retry`, M8.10 §5.3). */
export interface RetryReport {
  queued: number;
  /** Поставленных по причине: `parse_timeout`, `parse_crash`, `parse_oom`, `blob_missing`,
   * `partial`, `parse_error`, `unsupported`. */
  by_reason: Record<string, number>;
  /** Не поставленные из `ids`: `not_found`, `too_large`, `blob_missing`, `pending`, `done` или
   * иной код неудачи. */
  skipped: { id: string; reason: string }[];
}

/**
 * «Разобрать снова» (признак `docs_retry`): документы `ids` пространства `space` (без `ids` —
 * все сбои и частичные пространства) снова в очереди на разбор. Право записи в пространство.
 */
export const retryAttachments = (user: string, space: string, ids?: string[], ocr = false) =>
  call<RetryReport>(
    'POST',
    `spaces/${q(space)}/attachments/retry`,
    { ...(ids ? { ids } : {}), ...(ocr ? { ocr: true } : {}) },
    user,
  );

export interface OcrPage {
  page: number;
  source: 'text' | 'ocr' | 'none';
  state: 'done' | 'empty' | 'pending' | 'failed';
  confidence: number | null;
  angle: number;
  reason?: string | null;
  text?: string;
}

export const attachmentPages = (user: string, space: string, doc: string, offset = 0, limit = 500) =>
  call<{ total: number; pages: OcrPage[] }>(
    'GET',
    `spaces/${q(space)}/attachments/${q(doc)}/pages?offset=${offset}&limit=${limit}`,
    undefined,
    user,
  );

export const attachmentPage = (user: string, space: string, doc: string, page: number) =>
  call<OcrPage>('GET', `spaces/${q(space)}/attachments/${q(doc)}/pages/${page}`, undefined, user);

/** Открепление вложения от заметки (право записи). */
export const detachAttachment = (user: string, node: string, sha: string, filename: string) =>
  call<void>('DELETE', `nodes/${q(node)}/attachments/${q(sha)}/${q(filename)}`, undefined, user);

/**
 * Адрес файла вложения (для `<img>` и ссылки «Скачать»): у администратора пользователь —
 * параметром `user` (заголовок выбора пользователя у `<img>` не передать).
 */
export const blobUrl = (user: string, sha: string, filename: string) =>
  `api/v1/blobs/${q(sha)}/${q(filename)}?user=${q(user)}`;

/**
 * Адрес архива экспорта пространства (M6 §12б.5): zip с заметками, вложениями, журналами,
 * связями и историей; браузер скачивает его по ссылке (cookie сессии), у администратора
 * пользователь — параметром `user`, как у вложений.
 */
export const exportUrl = (user: string, space: string) =>
  `api/v1/spaces/${q(space)}/export?user=${q(user)}`;

/**
 * Проверка экспорта перед скачиванием (`probe=true` → 204): права и свободный слот. Ошибку
 * скачивания по ссылке браузер не показывает — её показывает дерево по ответу проверки.
 */
export const exportProbe = (user: string, space: string) =>
  call<void>('GET', `spaces/${q(space)}/export?probe=true`, undefined, user);

// ---- импорт архива пространства (M6 §12б.5; WebUI — M7.2, спецификация M7 §5.7) ----

/** Флаги импорта (диалог `ImportDialog`). */
export interface ImportOptions {
  /** «Это мой архив (перенос с другого сервера)»: id и аксиомы как есть. */
  own: boolean;
  /** Элемент уже есть и отличается: в конфликты или новой ревизией. */
  onConflict: 'skip' | 'revision';
  /** «Аксиомы чужого архива»: `demote` — понизить до theorem, `keep` — оставить. */
  axioms: 'demote' | 'keep';
  /** «Проверить без записи». */
  dryRun: boolean;
}

/** Задание импорта принято (202): id и путь опроса от `api/v1`. */
export interface ImportStarted {
  job: string;
  status: string;
}

/** Этап задания: приём тела, очередь записи, проверка архива, вложения, запись, итог. */
export type ImportStage = 'receiving' | 'queued' | 'validating' | 'extracting' | 'writing' | 'done' | 'failed';

/** Конфликт итога: элемент (id записи или путь заметки) и причина (`changed`, `path-taken`,
 * `report-immutable`, `term-conflict`, `release-version`, `report-space`, `invalid`). */
export interface ImportConflict {
  id?: string;
  path?: string;
  reason: string;
}

/** Итог импорта (`zam_store::import::ImportReport`): списки — не длиннее 1000, полные длины — в
 * `*_total`. */
export interface ImportReport {
  created: number;
  revised: number;
  skipped: number;
  conflicts: ImportConflict[];
  demoted_axioms: number;
  id_remapped: number;
  remapped: { from: string; to: string }[];
  unresolved: string[];
  links_skipped: number;
  warnings: string[];
  dry_run: boolean;
  archive_fingerprint: string;
  own: boolean;
  conflicts_total: number;
  unresolved_total: number;
  warnings_total: number;
  remapped_total: number;
}

/** Состояние задания (`GET /spaces/{space}/imports/{job}`); итог живёт на сервере час (ТЗ
 * §16.4). */
export interface ImportJob {
  job: string;
  state: 'running' | 'done' | 'failed';
  stage: ImportStage;
  /** Место в очереди записи — пока этап `queued`. */
  queue: number | null;
  dry_run: boolean;
  progress: { total: number; done: number };
  report: ImportReport | null;
  /** problem+json ошибки задания с `status`. */
  error: Record<string, unknown> | null;
}

/**
 * Отправка архива `file` в пространство `space` пользователя `user` (`POST /spaces/{space}/import`
 * → 202 и задание). Тело — сам файл (`Content-Type: application/zip`, `X-Zam-Expected-Bytes` — его
 * размер) через `XMLHttpRequest`: у `fetch` нет хода отправки (`onprogress(sent, total)`). CSRF и
 * выбор пользователя — как у `request`, отказ — `ApiError` тем же разбором (`apiError`) с
 * `Retry-After`. `axioms: 'demote'` — параметр не передаётся: сервер понижает аксиомы только у
 * чужого архива, у своего (по описи или `own`) оставляет как есть (ТЗ §16.4); явный
 * `axioms=demote` понизил бы и свои. Ответ 202 числа разделов не меняет — их помечает итог
 * задания (`importJob`, пре-флайт N33). `signal` прерывает отправку до ответа (`x.abort()`):
 * промис отклоняется `DOMException` `AbortError` «отправка прервана» (`isImportAborted`), сервер
 * снимает резерв задания и пишет аудит `space.import.done` с `reason: client` — задания нет.
 * Перед отправкой CSRF вкладки сверяется с сервером (`refreshCsrf`: обрыв большого тела прячет
 * отказ CSRF); отказ 403 `/problems/csrf` (вход сменился в другой вкладке) — CSRF вкладки
 * восстанавливается и архив уходит ещё раз, ровно один, ход — заново (`withCsrfRetry`, M8.10
 * §17.6б п. 3).
 */
export function importArchive(
  user: string,
  space: string,
  file: File,
  o: ImportOptions,
  onprogress: (sent: number, total: number) => void,
  signal?: AbortSignal,
): Promise<ImportStarted> {
  const p = new URLSearchParams({ own: String(o.own), on_conflict: o.onConflict });
  if (o.axioms === 'keep') p.set('axioms', 'keep');
  p.set('dry_run', String(o.dryRun));
  const aborted = () => new DOMException('отправка прервана', 'AbortError');
  return refreshCsrf().then(() => withCsrfRetry(() => sendArchive(user, space, file, p, onprogress, aborted, signal)));
}

/** Одна отправка архива `importArchive` (заголовок CSRF — текущий токен вкладки). */
function sendArchive(
  user: string,
  space: string,
  file: File,
  p: URLSearchParams,
  onprogress: (sent: number, total: number) => void,
  aborted: () => DOMException,
  signal?: AbortSignal,
): Promise<ImportStarted> {
  if (signal?.aborted) return Promise.reject(aborted());
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    const stop = () => x.abort();
    signal?.addEventListener('abort', stop, { once: true });
    x.onloadend = () => signal?.removeEventListener('abort', stop);
    x.onabort = () => reject(aborted());
    x.open('POST', `api/v1/spaces/${q(space)}/import?${p}`);
    x.setRequestHeader('Content-Type', 'application/zip');
    x.setRequestHeader('X-Zam-Expected-Bytes', String(file.size));
    const csrf = csrfToken();
    if (csrf) x.setRequestHeader('X-CSRF-Token', csrf);
    if (user) x.setRequestHeader(USER_HEADER, user);
    x.upload.onprogress = (e) => onprogress(e.loaded, e.lengthComputable ? e.total : file.size);
    x.onload = () => {
      if (x.status < 200 || x.status >= 300) {
        reject(apiError(x.status, x.statusText, x.responseText, x.getResponseHeader('Retry-After')));
        return;
      }
      try {
        resolve(JSON.parse(x.responseText) as ImportStarted);
      } catch {
        reject(new ApiError(x.status, 'ответ сервера — не JSON'));
      }
    };
    // отказ до тела сервер дочитывает не больше 16 МиБ и 5 с — у большого архива соединение
    // рвётся без ответа (как у `zam import`, подсказка — та же)
    x.onerror = () =>
      reject(
        new Error(
          'сервер прервал приём архива или нет связи; частые причины — архив больше import.max_bytes сервера или сервер занят',
        ),
      );
    x.send(file);
  });
}

/** Заголовки CSRF и выбора пользователя — как у `request` — для `XMLHttpRequest` ленивых окон с
 * ходом отправки (анализ документов импорта, M8.6). */
export const xhrHeaders = (user: string): Record<string, string> => ({
  ...(csrfToken() && { 'X-CSRF-Token': csrfToken() }),
  ...(user && { [USER_HEADER]: user }),
});

/** Отправку прервали (`importArchive` с `signal`). */
export const isImportAborted = (e: unknown): boolean => e instanceof DOMException && e.name === 'AbortError';

/** Состояние задания импорта; итог без `dry_run` (готово или ошибка — запись могла начаться)
 * помечает числа разделов пользователя устаревшими — та же точка, что у `request` (пре-флайт
 * N33). */
export async function importJob(user: string, space: string, job: string): Promise<ImportJob> {
  const j = await call<ImportJob>('GET', `spaces/${q(space)}/imports/${q(job)}`, undefined, user);
  if (j.state !== 'running' && !j.dry_run) notifyEntriesChanged(user);
  return j;
}

/** Байты файла вложения (просмотрщики PDF и DOCX разбирают его в браузере). */
export const blobBytes = async (user: string, sha: string, filename: string): Promise<ArrayBuffer> =>
  (await request('GET', `blobs/${q(sha)}/${q(filename)}`, { user })).arrayBuffer();

/** Лист книги в превью: номер в порядке книги, имя через сканер секретов, номер `sheet:#N`. */
export interface PreviewSheetRef {
  no: number;
  name: string;
  secret: boolean;
  /** Номер листа в `locator` вида `sheet:#N` (только если в книге есть лист с секретом). */
  ref_no: number | null;
}

/** Страница листа (`GET /previews/{sha}?kind=sheet`). */
export interface SheetPreview {
  kind: 'sheet';
  sheet: number;
  name: string;
  sheets: PreviewSheetRef[];
  /** Шапка — первая непустая строка листа. */
  header: string[];
  /** Строки окна; пустая строка — пустой массив. */
  rows: string[][];
  /** Номер строки листа (с 1) первой строки `rows`. */
  first_row: number;
  /** Строк данных под шапкой. */
  total_rows: number;
  cols: number;
  warnings: string[];
}

export const previewSheet = (user: string, sha: string, sheet: number, from: number, rows: number) =>
  call<SheetPreview>(
    'GET',
    `previews/${q(sha)}?kind=sheet&sheet=${sheet}&from=${from}&rows=${rows}`,
    undefined,
    user,
  );

export interface PreviewSlide {
  slide: number;
  title: string;
  text: string;
  notes: string;
}

/** Текст документа (`kind=text`): слайды PPTX или HTML подсветки (только `<span class>`). */
export type TextPreview =
  | { kind: 'text'; format: 'slides'; slides: PreviewSlide[]; warnings: string[] }
  | {
      kind: 'text';
      format: 'html';
      syntax: string | null;
      html: string;
      highlighted: boolean;
      highlight_skipped: string | null;
      truncated: boolean;
    };

export const previewText = (user: string, sha: string) =>
  call<TextPreview>('GET', `previews/${q(sha)}?kind=text`, undefined, user);

export interface RevisionInfo {
  rev: number;
  content_hash: string;
  size: number;
  /** `human` | `agent` | `system`. */
  author_kind: string;
  token_id: string | null;
  session_id: string | null;
  machine: string | null;
  message: string | null;
  ts: string;
}

export const listRevisions = (user: string, id: string) =>
  call<RevisionInfo[]>('GET', `nodes/${q(id)}/revisions`, undefined, user);

/** Унифицированный дифф `from → to` (текст). */
export const getDiff = async (user: string, id: string, from: number, to: number) =>
  (await request('GET', `nodes/${q(id)}/diff?from=${from}&to=${to}`, { user })).text();

export const revertNode = (user: string, id: string, rev: number) =>
  call<NodeInfo>('POST', `nodes/${q(id)}/revert`, { rev }, user);

export const getOutline = (user: string, id: string) =>
  call<OutlineItem[]>('GET', `nodes/${q(id)}/outline`, undefined, user);

export interface SearchItem {
  /** У заметки; у записи журнала — `entry_id`. */
  node_id?: string;
  entry_id?: string;
  /** `note`, `attachment` или вид записи (`insight`, `changelog`, `release`, `report`…). */
  kind?: string;
  /** Статус insight. */
  status?: EntryStatus | null;
  /** `data.kind` insight. */
  insight_kind?: string | null;
  certainty?: Certainty | null;
  /** Заголовок записи. */
  title?: string;
  space: Space | null;
  path: string;
  heading_path: string;
  rev: number;
  /** Пути файлов, чьи ссылки записи устарели (M4.5 §6): «возможно устарело». */
  stale_refs?: string[];
  /** Совпадения обрамлены U+E000 … U+E001. */
  snippet: string;
  score: number;
  /** Каналы, нашедшие элемент: `vector`, `fts`, `trigram`. */
  sources: string[];
  /** Фрагмент вложения (`kind: attachment`): `a:<chunk>`, документ, файл и место в нём. */
  id?: string;
  attachment_id?: string;
  file?: string;
  blob_sha256?: string;
  /** `page:12`, `sheet:Итоги!A1:F40` (`sheet:#N!…` для листа с секретом), `slide:3`, `para:40`. */
  locator?: string | null;
  /** Подпись места: `стр. 12`, `лист «Итоги» A1:F40`, `слайд 3`, `абз. 40`. */
  locator_text?: string | null;
  /** У отчёта (`kind: report`): дата создания. */
  created_at?: string;
}

export interface SearchResult {
  items: SearchItem[];
  /** Векторный канал выключен: выдача только полнотекстовая. */
  degraded: boolean;
  /** Причина деградации (`no_model`, `qdrant_down`, …) или `null`. */
  degraded_reason: string | null;
  /** Та же причина по-русски (словарь сервера). */
  degraded_text?: string | null;
  /** Предупреждения (пока только о реранке). */
  warnings: string[];
}

/** Гибридный поиск по пространствам пользователя (Human — только сессии WebUI, своей базы).
 * `signal` отменяет устаревший запрос (новый ввод, закрытие окна). */
export const search = (user: string, query: string, spaces: string[], signal?: AbortSignal) =>
  call<SearchResult>(
    'POST',
    'search',
    {
      query,
      scope: { spaces, include_human: true },
      mode: 'brief',
      top_k: 20,
      // brief: путь, заголовок и сниппет (≤ 160 символов) — до ~600 символов на
      // элемент; 4000 токенов × 4 символа с запасом вмещают все top_k
      budget_tokens: 4000,
      format: 'json',
    },
    user,
    signal,
  );

// ---- векторный индекс (администратор) ----

export interface ReindexOutcome {
  user: string | null;
  space: string | null;
  full: boolean;
  finished_at: string;
  result?: {
    users: number;
    nodes: number;
    points: number;
    folders: number;
    misses: number;
    folder_misses: number;
    jobs: number;
    gc_deleted: number;
    recreated: boolean;
    failed_users: { user_id: string; error: string }[];
    elapsed_ms: number;
  };
  error?: string;
}

/** Ответ `GET /index/status` (crates/zam-server/src/api/index.rs). */
export interface IndexStatus {
  /** `text` — причина по-русски, `hint` — что сделать (команды в обратных кавычках). */
  vector: { available: boolean; reason: string | null; text?: string | null; hint: string | null };
  /** `kind`: `cpu` | `cuda` | `null` (модель не загружена). */
  device: { kind: string | null; reason: string };
  model: { id: string | null; dim: number; collection_model: string | null; error: string | null };
  qdrant: {
    /** `off` | `starting` | `ready` | `restarting` | `broken` | `external`. */
    state: string;
    version: string | null;
    rss_bytes: number | null;
    points: number | null;
    restarts: number;
    /** Записей точек, не подтверждённых в WAL Qdrant (`null` — external, записей не было). */
    wal_pending_ops: number | null;
    error: string | null;
  };
  queue: { queued: number; running: number; failed: number; oldest: string | null };
  ocr?: {
    state: 'ready' | 'disabled' | 'unavailable';
    reason: string | null;
    model: string | null;
    queue_docs: number;
    queue_pages: number;
    pages_done: number;
    pages_failed: number;
    avg_page_ms: number;
    jobs: { queued: number; running: number; pages_left: number };
  };
  failed_items: {
    /** Id задания: у одного узла неудавшихся заданий может быть несколько. */
    id: number;
    user_id: string;
    /**
     * Узел: цель-узел или заметка-владелец документа вложения (её `path`). Нет у записи журнала и
     * у документа, чья заметка удалена насовсем.
     */
    node_id?: string;
    /** Цель — запись журнала (пути нет). */
    entry_id?: string;
    /** Цель — документ вложения (M8.10 §5.3: «Разобрать снова» по `ids`); путь — заметки. */
    attachment_id?: string;
    /** Код причины неудачи документа вложения (`parse_timeout`, `too_large`…). */
    reason?: string | null;
    /** Пространство и путь узла; `null` — узел удалён насовсем. */
    space_id: string | null;
    path: string | null;
    /** Узел в корзине (время удаления); `null` — жив или удалён насовсем. */
    deleted_at: string | null;
    op: string;
    error: string;
    attempts: number;
    updated_at: string;
  }[];
  reindex: { running: boolean; queued: boolean; last: ReindexOutcome | null };
  /** Базы, пропущенные пересборкой коллекции (повтор — reindex). */
  rebuild_skipped: { user_id: string; error: string; attempts: number }[];
  /** Базы пользователей, которые не открылись (повреждены или недоступны). */
  unavailable_dbs: { user_id: string; error: string }[];
  /** Видимые базы: ход фоновой перенарезки после смены настроек нарезки (`null` — не идёт) и
   * Rules базы (M6 §8; старый сервер — без поля). */
  dbs: { user_id: string; rechunk: Rechunk | null; rules?: RulesStatus | null }[];
  /** Rules пользователя запроса (токен, пользователь, администратор с `X-Zam-User`); у
   * администратора по всем базам — `null` (Rules каждой — в `dbs`). */
  rules?: RulesStatus | null;
  /** Копии сервера (M6 §12б.4): последняя готовая копия каталога копий, расписание и
   * `no_recent_backup`; WebUI показывает с M7.2 (блок «Копии» на «Индексе»). */
  backup?: BackupStatus | null;
}

/** Перенарезка базы (§8.2): `reason` — `params` | `algorithm` | `tokenizer` | `unknown`;
 * `changed` — ключи `[index]`, `algorithm` или `tokenizer`; `done` из `total` записей. */
export interface Rechunk {
  reason: string;
  changed: string[];
  total: number;
  done: number;
}

/** Администратору — все базы; пользователю — только своя (`dbs` из одной базы). */
export const indexStatus = () => call<IndexStatus>('GET', 'index/status');
/** Лёгкий статус для баннера: только ход перенарезки баз. */
export const rechunkStatus = () => call<{ dbs: IndexStatus['dbs'] }>('GET', 'index/status?only=rechunk');

/** `POST /admin/reindex`: без `full` — из кэша embeddings, с `full` — перечанковка и инференс. */
export const reindex = (full: boolean) =>
  call<{ job_count: number; unavailable_dbs: { user_id: string; error: string }[] }>(
    'POST',
    'admin/reindex',
    { full },
  );

// ---- копии сервера и аудит (администратор, M7.2: спецификация M7 §5.6) ----

/** Поле `backup` статуса (`GET /index/status`, `?only=backup`): время последней готовой копии,
 * расписание и `no_recent_backup` (копии нет или она старше `[backup] warn_days`). Путей нет. */
export interface BackupStatus {
  last_at: string | null;
  schedule: 'off' | 'daily';
  warning: 'no_recent_backup' | null;
}

/** Кто снимает копию: страница «Копии», автокопия по расписанию или копия перед обновлением
 * сервера (M8.9 §5.3 п. 2). */
export type BackupBy = 'webui' | 'schedule' | 'update';

/** Кем снята готовая копия — поле `by` описи (M8.10 §11 M7): кто держал замок копии в процессе
 * сервера (`BackupBy`) или `zam-server backup` из консоли. */
export type CopyBy = BackupBy | 'console';

/** Итог копии без пути: имя каталога копии и числа отчёта. */
export interface BackupReport {
  name: string;
  dbs: number;
  blobs: number;
  /** Блобов связано жёсткой ссылкой с предыдущей копией и скопировано. */
  linked: number;
  copied: number;
  bytes: number;
  ms: number;
  drift: string[];
}

/** Готовая копия каталога копий — по описи (`bytes` — сумма размеров описи). */
export interface BackupCopy {
  name: string;
  created_at: string;
  server_version: string;
  bytes: number;
  files: number;
  dbs: number;
  blobs: number;
  drift: string[];
  /** Кем снята; опись без поля (копии до 0.0.35-m8.10) — `null`. */
  by?: CopyBy | null;
}

/** `GET /admin/backups`: `dir` — каталог копий (только администратору), `at` — `HH:MM` UTC;
 * `items` — новые первыми. */
export interface Backups extends BackupStatus {
  dir: string;
  at: string;
  keep: number;
  warn_days: number;
  running: { started_at: string; by: BackupBy } | null;
  last_run: {
    finished_at: string;
    by?: BackupBy;
    ok: boolean;
    error: string | null;
    report: BackupReport | null;
  } | null;
  items: BackupCopy[];
}

export const listBackups = () => call<Backups>('GET', 'admin/backups');
/** Копия в процессе сервера: 202 `{started_at}`; идёт другая — 409 `/problems/backup-running`
 * с `running` в problem. */
export const startBackup = () => call<{ started_at: string }>('POST', 'admin/backups');
/** Удаление готовой копии по имени: 204; не копия каталога копий — 404. */
export const deleteBackup = (name: string) => call<void>('DELETE', `admin/backups/${q(name)}`);
/** Вид очистки истории (M8.2 §2): версии заметок, записей журналов и Vault, счётчики показов,
 * корзина, журнал аудита (вся системная база). */
export type PurgeKind = 'revisions' | 'entry_revisions' | 'vault_revisions' | 'usage' | 'trash' | 'audit';

/** Что очищать: пользователь (`null` — все), виды и одно условие — `before` (RFC 3339) или
 * `keep_last`. */
export interface PurgeRequest {
  user: string | null;
  kinds: PurgeKind[];
  before?: string;
  keep_last?: number;
}

/** Числа очистки базы пользователя по таблицам (`trash_*` — объекты, прочие — строки). */
export interface PurgeDetail {
  revisions: number;
  entry_revisions: number;
  vault_revisions: number;
  usage: number;
  usage_opened: number;
  trash_nodes: number;
  trash_entries: number;
  trash_vault: number;
}

/** Предпросмотр (`dry_run: true`) или итог очистки: `totals` и `users[].counts` — по выбранным
 * видам; `system` — журнал аудита (нет вида — `null`). */
export interface PurgeResult {
  dry_run: boolean;
  user: string | null;
  kinds: PurgeKind[];
  before: string | null;
  keep_last: number | null;
  totals: Partial<Record<PurgeKind, number>>;
  users: { user: string; login: string; counts: Partial<Record<PurgeKind, number>>; detail: PurgeDetail; error: string | null }[];
  system: { audit: number | null; error: string | null } | null;
}

/** `GET /admin/purge`: идущая очистка (`done` — удалено к этому моменту) и последний итог. */
export interface PurgeState {
  running: { started_at: string; request: PurgeRequest; done: number } | null;
  last_run: { started_at: string; finished_at: string; ok: boolean; error: string | null; ms: number; result: PurgeResult } | null;
}

/** Предпросмотр очистки: числа без изменений. */
export const purgePreview = (r: PurgeRequest) => call<PurgeResult>('POST', 'admin/purge', { ...r, dry_run: true });
/** Очистка заданием сервера: 202 `{started_at}`; идёт другая — 409 `/problems/purge-running`. */
export const startPurge = (r: PurgeRequest) => call<{ started_at: string }>('POST', 'admin/purge', { ...r, dry_run: false });
export const purgeState = () => call<PurgeState>('GET', 'admin/purge');
/** Лёгкий статус копий для плашки `no_recent_backup` (только `{backup}`). */
export const backupStatus = () => call<{ backup: BackupStatus }>('GET', 'index/status?only=backup');

// ---- обновление сервера (администратор, M8.9: спецификация §5.4, `docs/api-compat.md`) ----

/** Состояние задачи обновления (`status.json`); итоговые — `done`, `rolled_back`, `failed`. */
export type UpdateJobState =
  | 'backup'
  | 'requested'
  | 'downloading'
  | 'verifying'
  | 'stopping'
  | 'installing'
  | 'starting'
  | 'done'
  | 'rolling_back'
  | 'rolled_back'
  | 'failed';

/** Ход задачи обновления (`<data_dir>/update/status.json`): `message` — пояснение шага (у
 * `requested` — имя копии перед обновлением), `error` — причина `failed` и `rolled_back`,
 * `backup` — имя копии каталога данных перед обновлением (нет поля — копии не было). */
export interface UpdateJob {
  job: string;
  from: string;
  to: string;
  state: UpdateJobState;
  started_at: string;
  updated_at: string;
  message: string | null;
  error: string | null;
  backup?: string | null;
}

/** Режим запуска (§5.1): `can_apply = false` — кнопки нет, `reason` — почему и что сделать. */
export interface UpdateMode {
  kind: 'systemd' | 'windows' | 'console';
  service: string | null;
  can_apply: boolean;
  reason: string | null;
}

/** Последняя проверка выпусков: `next_at` — следующая фоновая (`null` — не идёт). */
export interface UpdateCheck {
  enabled: boolean;
  checked_at: string | null;
  next_at: string | null;
  error: string | null;
}

/** Доступный выпуск: `notes` — текст выпуска (Markdown GitHub, чужое содержимое — только
 * текстом). */
export interface UpdateRelease {
  version: string;
  published_at: string | null;
  html_url: string;
  notes: string;
  asset: { name: string; size: number };
}

/** Клиент `zam` машины в последнем учтённом запросе (§6.1; только в памяти сервера). */
export interface ClientSeen {
  machine: string;
  version: string;
  platform: string;
  last_seen: string;
}

/** `GET /admin/update`: версия, платформа и сборка сервера, режим, проверка выпусков, доступная
 * версия, выпуск без комплекта своей платформы (`newer_missing` — чего в нём нет: `no_asset` —
 * архива, `no_sums` — `SHA256SUMS`; M8.10), ход задачи и клиенты (недавние первыми). */
export interface UpdateView {
  current: string;
  platform: string;
  flavor: string;
  mode: UpdateMode;
  check: UpdateCheck;
  available: UpdateRelease | null;
  newer_without_asset: string | null;
  newer_missing?: 'no_asset' | 'no_sums' | null;
  job: UpdateJob | null;
  clients: ClientSeen[];
}

/** Вид страницы «Обновление»; `signal` — срок опроса (`UPDATE_REQUEST_MS`, `lib/update.ts`). */
export const getUpdate = (signal?: AbortSignal) => call<UpdateView>('GET', 'admin/update', undefined, undefined, signal);
/** Проверить выпуски сейчас: чаще раза в 60 с — 429 (`Retry-After`, `code`
 * `update_check_recent`); идёт другая проверка (фоновая) и не кончилась за 5 с — тоже 429, `code`
 * `update_check_running`; проверка выключена — 409 `/problems/update-check-disabled`. */
export const checkUpdate = () => call<UpdateView>('POST', 'admin/update/check');
/** Обновить до доступной версии: 202 `{job}`; отказы — 400 (версия не та), 409 (`update-running`,
 * `update-unavailable`, `backup-running` — причина в `detail`), 503 (сервер останавливается). */
export const applyUpdate = (version: string) => call<{ job: UpdateJob }>('POST', 'admin/update/apply', { version });

/** Событие журнала аудита (`GET /admin/audit`); `details` — JSON события. */
export interface AuditRow {
  id: number;
  ts: string;
  actor: string;
  user_id: string | null;
  action: string;
  target: string | null;
  ip: string | null;
  details: unknown;
}

/** Фильтры журнала аудита — на сервере (M7.4 §7.6 п. 1, признак `audit_filters`): `action` —
 * точно (`user.password.set`) или префиксом (`user.*`), `user` — id пользователя события,
 * `since`/`until` — RFC 3339 (`until` исключительно); пустое — без фильтра. */
export interface AuditFilter {
  action?: string;
  user?: string;
  since?: string;
  until?: string;
}

/** Страница аудита: события новые первыми, по 100 (сервер по умолчанию отдаёт 50); `before` —
 * `next` прошлой страницы (с теми же фильтрами), `next` — `null` на последней. */
export const AUDIT_PAGE = 100;
export const listAudit = (f: AuditFilter = {}, before?: number) => {
  const p = new URLSearchParams({ limit: String(AUDIT_PAGE) });
  if (before !== undefined) p.set('before', String(before));
  for (const k of ['action', 'user', 'since', 'until'] as const) {
    const v = f[k]?.trim();
    if (v) p.set(k, v);
  }
  return call<{ items: AuditRow[]; next: number | null }>('GET', `admin/audit?${p}`);
};

// ---- журналы решения: Changelog, Releases, Insights (§7.2–7.5) ----

/** Эпистемический статус (§7.5): `axiom` ставит и меняет только человек. */
export type Certainty = 'axiom' | 'theorem' | 'hypothesis';
/** Вид записи (спецификация M4.5 §1.3): с M4.5 — термин словаря, задача, вопрос; с M5.5 —
 * отчёт (`report`, только WebUI); с M5.7 — идея (`idea`, ссылка `w:`). */
export type EntryKind = 'changelog' | 'release' | 'report' | 'insight' | 'term' | 'task' | 'question' | 'idea';
/** Статус по виду: insight/term — `active…retracted` (у term без `revisit`), task —
 * `open…dropped`, question — `open`, `answered`, `obsolete`, idea — `new`, `proposed`,
 * `accepted`, `deferred`, `declined`, `done` (M5.7 §5) и `returned` — «На доработку» после
 * разбора агентом (M6.5 §4). */
export type EntryStatus =
  | 'active'
  | 'revisit'
  | 'superseded'
  | 'retracted'
  | 'open'
  | 'in_progress'
  | 'blocked'
  | 'done'
  | 'dropped'
  | 'answered'
  | 'obsolete'
  | 'new'
  | 'proposed'
  | 'accepted'
  | 'deferred'
  | 'declined'
  | 'returned';
export type TriggerType = 'file_glob' | 'command_regex' | 'error_regex' | 'keyword';

export interface AuthorView {
  /** `human` | `agent` | `system`. */
  kind: string;
  user_id: string | null;
  token_id: string | null;
  session_id: string | null;
  machine: string | null;
}

export interface Trigger {
  id: string;
  type: TriggerType;
  pattern: string;
  tools: string[] | null;
  created_at: string;
}

/** Новый триггер (набор в `PATCH` заменяется целиком). */
export interface NewTrigger {
  type: TriggerType;
  pattern: string;
  tools?: string[] | null;
}

/** Доказательство `theorem` (`data.evidence`). */
export interface Evidence {
  checked: string;
  method: string;
  result: string;
}

export interface Entry {
  id: string;
  space_id: string;
  kind: EntryKind;
  title: string;
  body: string;
  data: Record<string, unknown>;
  tags: string[];
  area: string | null;
  status: EntryStatus | null;
  certainty: Certainty | null;
  supersedes_id: string | null;
  superseded_by_id: string | null;
  retract_reason: string | null;
  rev: number;
  author: AuthorView;
  index_state: IndexState;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  /** У insight в `GET`/`PATCH`. */
  triggers?: Trigger[];
  /** У insight в `GET /entries/{id}` и в списке: показы подсказками и оценки (§10.5). */
  usage?: UsageCounts;
  /** У задачи `done`: минуты от `started_at` до `done_at` (`null` — старта не было). */
  duration_min?: number | null;
  /** У идеи в `GET /entries/{id}` и в ленте: задача из «начать» или разбора `plan` (удалённая —
   * `deleted`, M5.7 §7.1). */
  task?: { id: string; status?: EntryStatus; title?: string; deleted?: boolean };
  /** У идеи в `GET /entries/{id}`: последний вопрос-предложение. */
  question?: { id: string; status?: EntryStatus; deleted?: boolean };
  /** У идеи с разборами в `GET /entries/{id}`: имена пользователей разборов `{<by_user>: <имя>}`
   * — подпись «чей агент разбирал» (M6.5 §7 «Общие решения»). */
  reviewers?: Record<string, string>;
  /** У задачи из идеи (запись и лента, M6.5 §9): первая идея плана; `ideas` — все её идеи. */
  idea?: TaskIdea;
  ideas?: TaskIdea[];
  /** У задачи (запись, лента, эхо; M7 §5.4 п. 2): родитель подзадачи `part_of` со сводкой его
   * подзадач; `null` — задача верхнего уровня. */
  parent?: TaskParent | null;
  /** У общей задачи: сводка прямых подзадач (подзадач нет — поля нет); строки `items` — только в
   * `GET /entries/{id}`. */
  subtasks?: SubtaskSummary;
  /** У задачи: наибольшее `updated_at` задачи и её прямых подзадач. */
  last_activity_at?: string;
  /** У задачи «в работе» без живого захвата, не менявшейся (с подзадачами) 12 ч; иначе поля нет. */
  stale?: true;
}

/** Сводка прямых подзадач общей задачи (M7 §5.4 п. 2): прогресс — `done/(total − dropped)`
 * (`taskProgress.ts`). */
export interface SubtaskSummary {
  total: number;
  done: number;
  dropped: number;
  open: number;
  in_progress: number;
  blocked: number;
  /** Только `GET /entries/{id}`: строки подзадач в порядке шагов (порядок связей), до 200. */
  items?: SubtaskItem[];
  /** Рядом с `items`: подзадач больше 200. */
  truncated?: boolean;
}

/** Строка подзадачи карточки общей задачи; `claimed` — живой захват агентом. */
export interface SubtaskItem {
  id: string;
  title: string;
  status: EntryStatus | null;
  updated_at: string;
  claimed: { agent: string | null; until: string } | null;
}

/** Родитель подзадачи и сводка его подзадач («Часть: k:<id> «…» (8/13)» без второго запроса). */
export interface TaskParent {
  id: string;
  title: string;
  status: EntryStatus | null;
  subtasks: Pick<SubtaskSummary, 'total' | 'done' | 'dropped'>;
}

/** Идея задачи плана (поле `idea` задачи); `space_id` — пространство идеи (у идеи Knowledge
 * задача «начать» бывает в решении). */
export interface TaskIdea {
  id: string;
  title: string;
  status: EntryStatus | null;
  space_id: string;
}

/** Исход разбора идеи агентом (M6.5 §5). */
export type ReviewOutcome = 'plan' | 'return' | 'decline' | 'done';

/** Разбор идеи агентом — `data.review` и элементы `data.reviews` (новые первыми, до 10). */
export interface IdeaReview {
  outcome: ReviewOutcome;
  /** Разбор для человека (Markdown; WebUI показывает текстом с переносами). */
  summary: string;
  /** Что дописать (у `return`). */
  missing?: string;
  /** На что опирался: `k:…`, `n:…`, `i:…`, `file:…`, `commit:…`. */
  basis: string[];
  /** Похожие идеи `w:…`. */
  similar: string[];
  /** Задача плана `k:<id>` (у `plan`). */
  task?: string;
  /** Пользователь, от имени которого разбирал агент. */
  by_user: string;
  session?: string;
  at: string;
}

export interface EntryQuery {
  kind?: EntryKind;
  status?: EntryStatus[];
  certainty?: Certainty[];
  area?: string;
  tag?: string;
  /** `data.kind`: вид changelog или insight (фильтр на сервере, курсор его учитывает). */
  dataKind?: string;
  /** Решения по `data.decision.decided_by` (M4.5 §5). */
  decidedBy?: 'human' | 'agent';
  /** Только `kind: idea`: происхождение `data.origin` (M5.7 §7.1). */
  origin?: 'human' | 'agent';
  /** Только `kind: idea`: `data.priority`. */
  priority?: 'low' | 'normal' | 'high';
  /** Только `kind: task`: задачи из идей (пункты плана, M6.5 §9). */
  fromIdea?: boolean;
  /** Только `kind: task`: без подзадач — верхний уровень доски (`top_level=1`, M7 §5.4 п. 3). */
  topLevel?: boolean;
  /** Только `kind: task`: прямые подзадачи задачи `<id>` в порядке шагов (курсор — позиция). */
  parent?: string;
  /** Корзина вида `kind` (`deleted=only`, M7 §5.9 п. 3): удалённые записи, новые удаления первыми;
   * права — как у восстановления (`ro` — 403). */
  deleted?: boolean;
  /** Только `kind: insight`: «шумные» (`noisy=1`, M7.3 §6.6 п. 3) — показано ≥ 10 и ни одного
   * открытия за окно `max(now − 30 сут, opened_since)`, «полезно» нет за всё время; в ответе —
   * `opened_since`. */
  noisy?: boolean;
  cursor?: string | null;
  limit?: number;
}

/** Лента записей пространства (новые — первыми; `parent` — в порядке шагов; корзина — по времени
 * удаления), курсор — `next_cursor`. */
export function listEntries(user: string, space: string, f: EntryQuery) {
  const p = new URLSearchParams();
  if (f.kind) p.set('kind', f.kind);
  if (f.status?.length) p.set('status', f.status.join(','));
  if (f.certainty?.length) p.set('certainty', f.certainty.join(','));
  if (f.area) p.set('area', f.area);
  if (f.tag) p.set('tag', f.tag);
  if (f.dataKind) p.set('data_kind', f.dataKind);
  if (f.decidedBy) p.set('decided_by', f.decidedBy);
  if (f.origin) p.set('origin', f.origin);
  if (f.priority) p.set('priority', f.priority);
  if (f.fromIdea) p.set('from_idea', '1');
  if (f.topLevel) p.set('top_level', '1');
  if (f.parent) p.set('parent', f.parent);
  if (f.deleted) p.set('deleted', 'only');
  if (f.noisy) p.set('noisy', '1');
  if (f.cursor) p.set('cursor', f.cursor);
  if (f.limit) p.set('limit', String(f.limit));
  // `opened_since` — только у ленты `noisy=1`: начало учёта открытий (`null` — неизвестно)
  return call<{ items: Entry[]; next_cursor: string | null; opened_since?: string | null }>(
    'GET',
    `spaces/${q(space)}/entries?${p}`,
    undefined,
    user,
  );
}

/** Число живых записей вида по статусам с фильтрами ленты (`GET …/entries/counts`, M6.5 §9):
 * все статусы вида, нулевые тоже; `topLevel` — задачи без подзадач (вкладки доски, M7 §5.5
 * п. 4). */
export function entryCounts(
  user: string,
  space: string,
  f: Pick<EntryQuery, 'kind' | 'area' | 'tag' | 'origin' | 'priority' | 'fromIdea' | 'topLevel'> & { kind: EntryKind },
) {
  const p = new URLSearchParams({ kind: f.kind });
  if (f.area) p.set('area', f.area);
  if (f.tag) p.set('tag', f.tag);
  if (f.origin) p.set('origin', f.origin);
  if (f.priority) p.set('priority', f.priority);
  if (f.fromIdea) p.set('from_idea', '1');
  if (f.topLevel) p.set('top_level', '1');
  return call<Partial<Record<EntryStatus, number>>>('GET', `spaces/${q(space)}/entries/counts?${p}`, undefined, user);
}

export const getEntry = (user: string, id: string) =>
  call<Entry>('GET', `entries/${q(id)}`, undefined, user);

export interface EntryPatch {
  title?: string;
  body?: string;
  /** Дописать в конец тела (новая ревизия; M7.7 — «Дописать» карточки записи). */
  append_body?: string;
  data?: Record<string, unknown>;
  tags?: string[];
  /** Область; `null` — снять. */
  area?: string | null;
  status?: EntryStatus;
  /** Задача: что делать дальше; пустая строка снимает. */
  next_step?: string;
  /** Задача: что мешает; пустая строка снимает. */
  blocked_by?: string;
  triggers?: NewTrigger[];
  /** `null` — снять статус. */
  certainty?: Certainty | null;
  reason?: string;
  message?: string;
}

/** `If-Match: "<rev>"` ревизии записи (§11.3). */
const ifMatch = (rev?: number): Record<string, string> =>
  rev === undefined ? {} : { 'If-Match': `"${rev}"` };

/** `PATCH /entries/{id}` с `If-Match: <rev>` (обязателен, §11.3): `rev` — ревизия из
 * `GET /entries/{id}`; запись изменилась — 409 с `rev` текущей. */
export const patchEntry = async (user: string, id: string, rev: number, patch: EntryPatch) =>
  (await (
    await request('PATCH', `entries/${q(id)}`, { body: patch, user, headers: ifMatch(rev) })
  ).json()) as Entry;

/** Новая запись журнала (`kind`: term, task, question, …); сервер добавляет `warnings`/`dedup`. */
export const createEntry = async (user: string, space: string, body: Record<string, unknown>) =>
  (await (
    await request('POST', `spaces/${q(space)}/entries`, { body, user })
  ).json()) as Entry & { warnings?: string[] };

/** Новый insight человека из WebUI (M7.3, §6.14 п. 7): как у агента, автор — человек сессии.
 * Дубль — 409 `/problems/possible-duplicate` с кандидатами (`duplicateCandidates`); `force` —
 * «Записать всё равно». Надёжность по умолчанию не указана. */
export interface NewInsight {
  title: string;
  body: string;
  /** `data.kind`: `gotcha`, `failure`, `discovery`, `decision`, `experiment`, `pattern`. */
  kind: string;
  area?: string;
  certainty?: Certainty;
  force?: boolean;
}

export const createInsight = (user: string, space: string, n: NewInsight) =>
  createEntry(user, space, {
    kind: 'insight',
    title: n.title,
    body: n.body,
    data: { kind: n.kind },
    ...(n.area ? { area: n.area } : {}),
    ...(n.certainty ? { certainty: n.certainty } : {}),
    ...(n.force ? { force: true } : {}),
  });

/** Кандидат-дубль 409 `/problems/possible-duplicate` (`DedupCandidate` сервера): `reason` —
 * `title` (тот же заголовок) или `vector` (близкий текст, `score` — косинус). */
export interface DuplicateCandidate {
  id: string;
  title: string;
  status: EntryStatus;
  certainty: Certainty | null;
  reason: string;
  score?: number | null;
}

/** Кандидаты-дубли из 409 `/problems/possible-duplicate`; иначе — `null` (не дубль). */
export function duplicateCandidates(e: unknown): DuplicateCandidate[] | null {
  if (!(e instanceof ApiError) || e.status !== 409 || e.problem?.type !== '/problems/possible-duplicate') return null;
  const c = e.problem.candidates;
  return Array.isArray(c) ? (c as DuplicateCandidate[]) : [];
}

// ---- отчёты (M5.5): только чтение, удаление и восстановление — владельцу решения ----

/** Файл отчёта (`entry_attachments`); `url` — адрес для `<img>` и «Скачать» (собирает сервер). */
export interface EntryAttachment {
  entry_id: string;
  sha256: string;
  filename: string;
  mime: string;
  size: number;
  created_at: string;
  url: string;
}

/**
 * Элемент ленты отчётов: без `body` (тело — страница отчёта), миниатюра — первая картинка.
 * `thumb_url` — серверное превью PNG (`/previews/{sha256}?kind=thumb`, M6) растровой картинки;
 * `null` — SVG: лента показывает сам файл (`url`).
 */
export interface ReportItem extends Omit<Entry, 'body'> {
  first_image: (EntryAttachment & { thumb_url?: string | null }) | null;
}

/** Страница отчёта `GET /entries/{id}?format=html`. */
export interface ReportHtml {
  entry: Entry;
  html: string;
  toc: OutlineItem[];
  warnings: string[];
  files: EntryAttachment[];
}

export interface ReportQuery {
  tag?: string;
  area?: string;
  cursor?: string | null;
  /** Корзина (`deleted=only`): только владельцу решения. */
  deleted?: boolean;
  limit?: number;
}

/** Лента отчётов решения (новые — первыми; в корзине — по времени удаления), курсор —
 * `next_cursor`. */
export function listReports(user: string, space: string, f: ReportQuery) {
  const p = new URLSearchParams({ kind: 'report' });
  if (f.tag) p.set('tag', f.tag);
  if (f.area) p.set('area', f.area);
  if (f.cursor) p.set('cursor', f.cursor);
  if (f.deleted) p.set('deleted', 'only');
  if (f.limit) p.set('limit', String(f.limit));
  return call<{ items: ReportItem[]; next_cursor: string | null }>(
    'GET',
    `spaces/${q(space)}/entries?${p}`,
    undefined,
    user,
  );
}

/** Поиск отчётов решения по заголовку и тексту: `POST /search` с `kinds: [report]` (FTS). */
export const searchReports = (user: string, space: string, query: string, area?: string) =>
  call<SearchResult>(
    'POST',
    'search',
    {
      query,
      scope: { spaces: [space], ...(area ? { area } : {}) },
      filters: { kinds: ['report'] },
      mode: 'brief',
      top_k: 50,
      budget_tokens: 8000,
      format: 'json',
    },
    user,
  );

export const getReportHtml = (user: string, id: string) =>
  call<ReportHtml>('GET', `entries/${q(id)}?format=html`, undefined, user);

/** `DELETE /entries/{id}` с `If-Match` ревизии (в корзину; отчёт — только владелец решения). */
export const deleteEntry = async (user: string, id: string, rev: number): Promise<void> => {
  await request('DELETE', `entries/${q(id)}`, { user, headers: ifMatch(rev) });
};

/** Восстановление записи из корзины. */
export const restoreEntry = (user: string, id: string) =>
  call<Entry>('POST', `entries/${q(id)}/restore`, undefined, user);

// ---- словарь, задачи, вопросы (M4.5 §2–4) ----

export interface GlossaryItem {
  id: string;
  title: string;
  aliases: string[];
  definition: string;
}

/** Действующие термины пространства (по имени). */
export const getGlossary = (user: string, space: string) =>
  call<{ version: number; items: GlossaryItem[] }>('GET', `spaces/${q(space)}/glossary`, undefined, user);

/** Занятые имена из 409 `/problems/term-conflict`. */
export function termConflicts(e: unknown): { id: string; title: string; matched: string }[] {
  if (!(e instanceof ApiError) || e.status !== 409 || e.problem?.type !== '/problems/term-conflict') return [];
  const c = e.problem.conflicts;
  return Array.isArray(c) ? (c as { id: string; title: string; matched: string }[]) : [];
}

/** Снять захват задачи (человек в WebUI снимает и чужой, M4.5 §3). */
export const releaseTask = (user: string, id: string) =>
  call<Entry>('POST', `entries/${q(id)}/release`, undefined, user);

/** Ответ человека на вопрос; из WebUI — всегда `channel: webui`. Создаёт решение (`decision_id`).
 * У вопроса-предложения идеи (`data.idea`) `option` обязателен, `horizon` — только у `defer`; в
 * ответе — ещё идея и задача «начать» (M5.7 §5.3). */
export const answerQuestion = (
  user: string,
  id: string,
  a: { text?: string; option?: string; horizon?: string },
) =>
  call<{ entry: Entry; decision: Entry; decision_id: string; idea?: Entry; task?: Entry }>(
    'POST',
    `entries/${q(id)}/answer`,
    { ...a, channel: 'webui' },
    user,
  );

/** 409 «вопрос уже отвечен» с `decision_id` первого ответа. */
export const answeredDecision = (e: unknown): string | null =>
  e instanceof ApiError && e.status === 409 && e.problem?.type === '/problems/already-answered'
    ? typeof e.problem.decision_id === 'string'
      ? e.problem.decision_id
      : ''
    : null;

// ---- идеи (M5.7 §5): решение человека и «принять как свою»; propose — действие агента ----

export type IdeaDecision = 'accept' | 'defer' | 'decline' | 'reopen';

/** `POST /entries/{id}/decide` из WebUI (`by: human`, `channel: webui` ставит сервер). `horizon` —
 * только у `defer` (дата UTC позже сегодняшней), `reason` — у `decline`, обязателен у `reopen`,
 * `space` — пространство задачи `accept` (идея Knowledge). Открытый вопрос-предложение сервер
 * отвечает в той же транзакции. */
export const decideIdea = (
  user: string,
  id: string,
  decision: IdeaDecision,
  opts: { horizon?: string; reason?: string; space?: string } = {},
) =>
  call<{ entry: Entry; task?: Entry; question?: Entry }>(
    'POST',
    `entries/${q(id)}/decide`,
    { decision, ...opts },
    user,
  );

/** «Принять как свою»: идея «от агента» → `origin: human` (только человек в WebUI). */
export const adoptIdea = (user: string, id: string) =>
  call<Entry>('POST', `entries/${q(id)}/adopt`, undefined, user);

/** Поиск идей пространства по заголовку и тексту: `POST /search` `kinds: [idea]`. Идеи — по
 * одному разу в порядке выдачи (`brief` — элемент на чанк: идея с совпадениями в нескольких
 * местах пришла бы несколько раз). */
export const searchIdeas = async (user: string, space: string, query: string, status: EntryStatus[]): Promise<SearchItem[]> => {
  const r = await call<SearchResult>(
    'POST',
    'search',
    {
      query,
      scope: { spaces: [space] },
      filters: { kinds: ['idea'], ...(status.length ? { status } : {}) },
      mode: 'brief',
      top_k: 50,
      budget_tokens: 8000,
      format: 'json',
    },
    user,
  );
  const seen = new Set<string>();
  return r.items.filter((x) => x.kind === 'idea' && !!x.entry_id && !seen.has(x.entry_id) && !!seen.add(x.entry_id));
};

// ---- ссылки знаний на файлы (M4.5 §6) ----

export interface FileRefPath {
  path: string;
  items: { id: string; kind: string; title: string; state: string }[];
}

/** Индекс ссылок на файлы решения `solution` (GUID): до 5 записей на путь. */
export const fileRefIndex = (user: string, solution: string) =>
  call<{ refs: FileRefPath[] }>('GET', `file-refs?solution=${q(solution)}`, undefined, user);

export interface InsightDraft {
  title: string;
  body: string;
  data: Record<string, unknown>;
  tags?: string[];
  area?: string | null;
  certainty?: Certainty;
  message?: string;
}

/** Замещение insight: старая запись — `superseded`, ничего не удаляется; `rev` старой
 * (`If-Match`) необязателен, при наличии сервер его проверяет. */
export const supersedeEntry = async (user: string, id: string, draft: InsightDraft, rev?: number) =>
  (await (
    await request('POST', `entries/${q(id)}/supersede`, { body: draft, user, headers: ifMatch(rev) })
  ).json()) as { entry: Entry; superseded: Entry };

export const retractEntry = async (user: string, id: string, reason: string, rev?: number) =>
  (await (
    await request('POST', `entries/${q(id)}/retract`, { body: { reason }, user, headers: ifMatch(rev) })
  ).json()) as Entry;

export interface ReleaseCompare {
  from: Entry | null;
  to: Entry;
  /** Записи changelog интервала по `data.kind`. */
  changelog: Record<string, Entry[]>;
  truncated: boolean;
  notes_diff: string;
  commits: { sha: string; subject?: string | null }[];
}

/** Сравнение релиза с предыдущим (`withId` не задан) или с релизом `withId`. */
export const compareRelease = (user: string, id: string, withId?: string) =>
  call<ReleaseCompare>(
    'GET',
    `releases/${q(id)}/compare${withId ? `?with=${q(withId)}` : ''}`,
    undefined,
    user,
  );

// ---- граф: исходящие и обратные ссылки (§8.5) ----

export interface EdgeView {
  id: string;
  /** `n:<id>` | `e:<id>`. */
  src: string;
  src_space: string;
  /** `null` — неразрешённая ссылка (ключ в `dst_raw`). */
  dst: string | null;
  dst_space: string | null;
  dst_raw: string | null;
  dst_anchor: string | null;
  type: string;
  /** `wikilink` | `frontmatter` | `explicit` | `system`. */
  origin: string;
  created_at: string;
}

export interface GraphNode {
  ref: string;
  space_id: string;
  title: string;
  path: string | null;
  status: EntryStatus | null;
  certainty: Certainty | null;
  deleted: boolean;
}

export interface EdgeList {
  items: EdgeView[];
  nodes: GraphNode[];
}

export const nodeLinks = (user: string, id: string) =>
  call<EdgeList>('GET', `nodes/${q(id)}/links`, undefined, user);
export const nodeBacklinks = (user: string, id: string) =>
  call<EdgeList>('GET', `nodes/${q(id)}/backlinks`, undefined, user);
export const entryLinks = (user: string, id: string) =>
  call<EdgeList>('GET', `entries/${q(id)}/links`, undefined, user);
export const entryBacklinks = (user: string, id: string) =>
  call<EdgeList>('GET', `entries/${q(id)}/backlinks`, undefined, user);

/** Явная связь `src —type→ dst` (`POST /edges`; узлы — `n:<id>`, `e:<id>`) — 201 ребро (M7.7,
 * «Связать с записью…»). */
export const createEdge = (user: string, src: string, type: string, dst: string) =>
  call<EdgeView>('POST', 'edges', { src, type, dst }, user);
/** Удалить явную связь (204); связь из текста или замещения — 422. */
export const deleteEdge = (user: string, id: string) => call<void>('DELETE', `edges/${q(id)}`, undefined, user);

/** Записи журнала по заголовку и тексту во всех пространствах `spaces` (окно «Связать с
 * записью…», M7.7): `POST /search` — insight и термины, по одному разу на запись в порядке
 * выдачи; у каждой — её пространство (`space`). */
export const searchRecords = async (user: string, query: string, spaces: string[]): Promise<SearchItem[]> => {
  const r = await call<SearchResult>(
    'POST',
    'search',
    {
      query,
      scope: { spaces, include_human: true },
      filters: { kinds: ['insight', 'term'], status: ['active', 'revisit'] },
      mode: 'brief',
      top_k: 30,
      budget_tokens: 6000,
      format: 'json',
    },
    user,
  );
  const seen = new Set<string>();
  return r.items.filter((x) => !!x.entry_id && !seen.has(x.entry_id) && !!seen.add(x.entry_id));
};

/** Подграф вокруг узла или записи (M7.2, локальный граф §5.10): узлы — ближние к началу первыми. */
export interface Graph {
  nodes: GraphNode[];
  /** Рёбра между узлами подграфа (`dst` у них не `null`). */
  edges: EdgeView[];
  /** Подграф обрезан пределами сервера (500 узлов, 2000 рёбер). */
  truncated: boolean;
}

/** `GET /graph?node=|entry=&depth=&types=`: `depth` шагов (1..3, по умолчанию 1) в обе стороны по
 * рёбрам типов `types` (пусто — любые). */
export function graph(
  user: string,
  o: ({ node: string } | { entry: string }) & { depth?: number; types?: string[] },
): Promise<Graph> {
  const p = new URLSearchParams('node' in o ? { node: o.node } : { entry: o.entry });
  if (o.depth) p.set('depth', String(o.depth));
  if (o.types?.length) p.set('types', o.types.join(','));
  return call<Graph>('GET', `graph?${p}`, undefined, user);
}

// ---- Vault (§7.6): значения не кэшируются и не логируются ----

export interface VaultItem {
  id: string;
  /** `knowledge` или GUID решения. */
  space: string;
  agent_solution_id: string | null;
  title: string;
  data: {
    type: string;
    username?: string;
    url?: string;
    description?: string;
    /** Окружение (`host`, `environment`, M4.5 §8): открытые поля. */
    purpose?: string;
    address?: string;
    limits?: string;
    notes?: string;
  };
  /** Есть ли значение (по шифротексту, без расшифровки): у окружения без значения — `false`. */
  has_value?: boolean;
  rev: number;
  author: AuthorView;
  created_at: string;
  updated_at: string;
}

/** Список метаданных; при заблокированном Vault — `locked: true` и `reason` (значений нет). */
export interface VaultList {
  items: VaultItem[];
  locked?: boolean;
  reason?: string;
}

export const listVault = (user: string, space: string) =>
  call<VaultList>('GET', `spaces/${q(space)}/vault`, undefined, user);

/** Значение секрета: ответ `no-store`, раскрытие записывается в аудит. */
export async function revealVault(user: string, id: string): Promise<string | null> {
  const r = await call<{ secret?: unknown }>('GET', `vault/${q(id)}?reveal=1`, undefined, user);
  // у записей окружения значение необязательно: `secret: null` — значения нет
  if (r.secret === null) return null;
  if (typeof r.secret !== 'string') throw new ApiError(500, 'сервер не вернул значение');
  return r.secret;
}

/** Открытые поля записи Vault (`data`): тип и поля, которые видны без значения. */
export type VaultData = VaultItem['data'];

/** Метаданные записи Vault без значения (свежая ревизия после 409). */
export const getVault = (user: string, id: string) => call<VaultItem>('GET', `vault/${q(id)}`, undefined, user);

/** Новая запись Vault в области `space` (M7.6, решение 167): `secret` обязателен, кроме типов
 * `host` и `environment`; имя занято — 409. */
export const createVault = (user: string, space: string, body: { title: string; data: VaultData; secret?: string }) =>
  call<VaultItem>('POST', `spaces/${q(space)}/vault`, body, user);

/** Правка записи Vault с `If-Match` ревизии: без `secret` сервер сохраняет прежнее значение
 * (перешифровывает под новую ревизию); запись изменилась или имя занято — 409. */
export const patchVault = async (
  user: string,
  id: string,
  rev: number,
  body: { title?: string; data?: VaultData; secret?: string },
) => (await (await request('PATCH', `vault/${q(id)}`, { body, user, headers: ifMatch(rev) })).json()) as VaultItem;

/** Удаление записи Vault (мягкое; аудит `vault.delete`). */
export const deleteVault = (user: string, id: string) => call<void>('DELETE', `vault/${q(id)}`, undefined, user);

// ---- решения и совместный доступ (§11.6) ----

export interface SolutionItem {
  agent_solution_id: string;
  name: string;
  space_id: string;
  owner: UserRef;
  /** Отношение пользователя запроса: `owner` | `member` | `admin`. */
  role: string;
  access: string | null;
  created_at: string;
}

export type AccessState = 'pending' | 'approved' | 'rejected' | 'revoked';

export interface AccessEntry {
  user_id: string;
  user_name: string;
  access: Access;
  state: AccessState;
  requested_at: string;
  decided_at: string | null;
  decided_by: string | null;
}

export const listSolutions = () => call<SolutionItem[]>('GET', 'solutions');
export const solutionAccess = (guid: string) =>
  call<{ agent_solution_id: string; owner: UserRef; members: AccessEntry[]; pending: number }>(
    'GET',
    `solutions/${q(guid)}/access`,
  );
export const approveAccess = (guid: string, user: string, access: Access) =>
  call<AccessEntry>('POST', `solutions/${q(guid)}/access/${q(user)}/approve`, { access });
/** Только смена режима одобренного участника: не одобренный — 409 (отозванного снова не
 * одобряет). */
export const changeAccessMode = (guid: string, user: string, access: Access) =>
  call<AccessEntry>('POST', `solutions/${q(guid)}/access/${q(user)}/mode`, { access });
export const rejectAccess = (guid: string, user: string, reason: string) =>
  call<AccessEntry>(
    'POST',
    `solutions/${q(guid)}/access/${q(user)}/reject`,
    reason ? { reason } : {},
  );
export const revokeAccess = (guid: string, user: string) =>
  call<AccessEntry>('POST', `solutions/${q(guid)}/access/${q(user)}/revoke`);

// ---- настройки сервера (администратор) ----

/** Агент со своим шаблоном блока (§15.5): Claude Code, AGENTS.md (Codex, Cursor и др.), Codex с
 * хуками. */
export type TemplateAgent = 'claude' | 'agents' | 'codex';
/** Агент «Подключения агента»: шаблонные и Kimi Code (M8: блок — шаблон Codex, хуки Kimi). */
export type AgentKind = TemplateAgent | 'kimi';
export type Lang = 'ru' | 'en';
/** Агенты шаблонов блока («Настройки → Шаблон инструкции»). */
export const AGENT_KINDS: TemplateAgent[] = ['claude', 'agents', 'codex'];
/** Агенты страницы «Подключение агента»: Kimi Code — с признаком сервера `agent_kimi`. */
export const SETUP_AGENT_KINDS: AgentKind[] = ['claude', 'agents', 'codex', 'kimi'];
export const LANGS: Lang[] = ['ru', 'en'];

export interface Settings {
  rules: { agent_write: boolean };
  /** Умолчание справки локальной модели у пользователей без своего выбора (M8.10 §17.5, признак
   * `preprocess_server_default`); сервер старше поля не шлёт. */
  preprocess?: { default_enabled: boolean };
  /** Умолчание администратора «включать посредник памяти при подключении проекта» — `zam init` без
   * `--proxy` (M9.1 §6.1, признак `memory_proxy`); сервер без признака поля не шлёт. */
  proxy?: { default_enabled: boolean };
  team?: {
    rev: number;
    fields: {
      share_max_bytes: {
        value: number;
        file: number;
        source: 'webui' | 'config';
        applies: 'next_call';
        min: number;
        max: number;
      };
    };
  };
  /** Шаблоны блока инструкции: ключ `<agent>.<lang>`, `custom` — свой (не по умолчанию). */
  agent_setup: { version: number; templates: Record<string, { text: string; custom: boolean }> };
}

export const getSettings = () => call<Settings>('GET', 'admin/settings');
export const setAgentWrite = (on: boolean) =>
  call<Settings>('PATCH', 'admin/settings', { rules: { agent_write: on } });
/** Умолчание справки локальной модели у пользователей (M8.10 §17.5). */
export const setPreprocessDefault = (on: boolean) =>
  call<Settings>('PATCH', 'admin/settings', { preprocess: { default_enabled: on } });
/** Умолчание посредника памяти при подключении проекта (M9.1 §6.1). */
export const setProxyDefault = (on: boolean) =>
  call<Settings>('PATCH', 'admin/settings', { proxy: { default_enabled: on } });
export const setTeamShareLimit = (rev: number, value: number | null) =>
  call<Settings>('PATCH', 'admin/settings', { team: { rev, values: { share_max_bytes: value } } });
/** Сохранить шаблон (`text`) или сбросить к умолчанию (`null`); версия растёт, если текст
 * изменился. */
export const saveTemplate = (key: string, text: string | null) =>
  call<Settings>('PATCH', 'admin/settings', { agent_setup: { templates: { [key]: text } } });

export interface TemplatePreview {
  block: string;
  tokens: number;
  warnings: string[];
  version: number;
  /** Версия после сохранения (равна `version`, если текст не меняется). */
  version_next: number;
}

/** Предпросмотр несохранённого шаблона (с примером решения). */
export const previewTemplate = (agent: TemplateAgent, lang: Lang, template: string) =>
  call<TemplatePreview>('POST', 'admin/agent-setup/preview', { agent, lang, template });

// ---- подключение агента (§15.5) ----

export interface AgentSetupQuery {
  agent: AgentKind;
  /** `auto` — агент создаст сам (`zam init`), `new` — новый GUID, иначе GUID решения. */
  solution: string;
  name?: string;
  mcp: boolean;
  hooks: boolean;
  /** `undefined` — по настройке сервера `rules.agent_write`. */
  rulesWrite?: boolean;
  lang: Lang;
  /** `--token '<токен>'` в `init_cmd`: заглушку подставляет браузер (`withToken`). Открытый
   * текст токена WebUI серверу в адресе не передаёт (журналы прокси). */
  tokenPlaceholder?: boolean;
  /** Задание агенту на перенос проекта (`migration_prompt`, признак `agent_setup_migrate`). */
  migrate?: boolean;
  /** «Подключить локально» (признак `agent_setup_local`): флаги `zam init` без следа в
   * репозитории, у AGENTS.md и Codex — блок без адреса. */
  local?: boolean;
}

export interface AgentSetup {
  version: number;
  agent: AgentKind;
  lang: Lang;
  url: string;
  block: string;
  tokens: number;
  tokens_exact: boolean;
  warnings: string[];
  template_custom: boolean;
  solution?: { agent_solution_id: string; name: string };
  solution_toml?: string;
  mcp_json?: unknown;
  claude_settings?: unknown;
  codex_hooks?: unknown;
  /** Kimi Code (M8): фрагмент `.kimi-code/mcp.json` проекта. */
  kimi_mcp_json?: unknown;
  /** Kimi Code (M8): `[[hooks]]` пользовательского `~/.kimi-code/config.toml` (текст TOML). */
  kimi_config?: string;
  install: { windows: string; linux: string };
  init_cmd: { linux: string; windows: string };
  /** С `migrate=true` (M7.6 §9.1): задание агенту на перенос проекта; токена в нём нет. */
  migration_prompt?: string;
  /** Умолчание администратора для `zam init` без `--proxy` (M9.1 §6.1, признак `memory_proxy`). */
  proxy?: { default_enabled: boolean };
}

/** `GET /agent-setup`; администратор — для пользователя `user` (`X-Zam-User`). */
export function agentSetup(f: AgentSetupQuery, user?: string) {
  const p = new URLSearchParams({
    agent: f.agent,
    solution: f.solution,
    mcp: String(f.mcp),
    hooks: String(f.hooks),
    lang: f.lang,
  });
  if (f.name) p.set('name', f.name);
  if (f.rulesWrite !== undefined) p.set('rules_write', String(f.rulesWrite));
  if (f.tokenPlaceholder) p.set('token_placeholder', 'true');
  if (f.migrate) p.set('migrate', 'true');
  if (f.local) p.set('local', 'true');
  return call<AgentSetup>('GET', `agent-setup?${p}`, undefined, user);
}

/** Версия работающего сервера из `/health` (без аутентификации) — подпись под названием в шапке
 * (просьба владельца 2026-11-30); пусто — если сервер её не отдал. */
export async function serverVersion(): Promise<string> {
  const h = await call<{ version?: string }>('GET', 'health');
  return typeof h.version === 'string' ? h.version : '';
}

/** Признак `/health.features` (без аутентификации): что умеет сервер (`docs/api-compat.md`). */
export async function serverFeatures(): Promise<string[]> {
  const h = await call<{ features?: string[] }>('GET', 'health');
  return h.features ?? [];
}

/** Заглушка токена сервера в кавычках оболочки (`'<токен>'`, POSIX shell и PowerShell). */
const TOKEN_SLOT = "'<токен>'";

/** Ответ `/agent-setup` с открытым токеном вместо заглушки — только в командах установки и
 * `zam init` (в блоке и `.mcp.json` — stdio `zam mcp` — токена нет). Токен — `zam_` и base62:
 * идёт без кавычек — одинаково для sh, PowerShell и cmd.exe (cmd одинарные кавычки не снимает,
 * `'zam_…'` дошёл бы до `zam` вместе с ними). */
export function withToken(s: AgentSetup, token: string): AgentSetup {
  if (!/^zam_[0-9A-Za-z]+$/.test(token)) return s;
  const put = (t: string) => t.split(TOKEN_SLOT).join(token);
  return {
    ...s,
    install: { windows: put(s.install.windows), linux: s.install.linux },
    init_cmd: { linux: put(s.init_cmd.linux), windows: put(s.init_cmd.windows) },
  };
}

// ---- настройки пользователя: типы подсказок хуков (§10.3, R5) ----

export type HookKind =
  | 'session_start'
  | 'prompt'
  | 'pre_tool'
  | 'post_tool'
  | 'checkpoint'
  | 'subagent_start'
  | 'file_context'
  | 'session_journal'
  | 'recovery'
  | 'code_map';
export const HOOK_KINDS: HookKind[] = [
  'session_start',
  'prompt',
  'pre_tool',
  'post_tool',
  'checkpoint',
  'subagent_start',
  'file_context',
  'session_journal',
  'recovery',
  'code_map',
];
export type HookFlags = Record<HookKind, boolean>;

/** Режим идей (M6.5 §7): `review` — новые идеи человека разбирает агент, `propose` — агент
 * предлагает их вопросом, решает человек (M5.7). */
export type IdeasMode = 'review' | 'propose';

/** Настройки пользователя: типы подсказок хуков, проактивность идей (`ideas.proactive`, M5.7 §8)
 * и режим идей (`ideas.mode`, M6.5 §7). */
export interface UserSettings {
  hooks: HookFlags;
  ideas: { proactive: boolean; mode?: IdeasMode };
  /** Пороги Rules (признак `rules_thresholds`): предупреждение `rules_heavy` при числе правил
   * больше `warn_count` или их L1 больше `warn_tokens`; дайджест выдаёт до `deliver_max` правил
   * (`max(20, warn_count)`). Старый сервер поля не шлёт. */
  rules?: RulesSettings;
  /** Исполнитель внутренних работ (M7.3 §6.1 п. 2; страница «Внутренние работы», `worksApi.ts`). */
  works?: WorksSettings;
  /** Справка к запросу агента — локальный препроцессинг (M8.4 §11; вкладка «Локальные модели»,
   * разбор — `preprocess.ts`). Сервер старше 0.0.25-m8.4 поля не шлёт. */
  preprocess?: PreprocessSettings;
  /** Подключения моделей и модель у каждой задачи (M8.10 §17.6г, признак `local_models`; разбор —
   * `parseModels` из `localModels.ts`). Сервер без признака поля не шлёт. */
  models?: unknown;
}

/** Свои настройки (`own`) или пользователя `userId` (администратор). */
const settingsPath = (userId: string | null) =>
  userId ? `admin/users/${q(userId)}/settings` : 'auth/settings';
export const getUserSettings = (userId: string | null) =>
  call<UserSettings>('GET', settingsPath(userId));
export const setUserHooks = (userId: string | null, hooks: Partial<HookFlags>) =>
  call<UserSettings>('PATCH', settingsPath(userId), { hooks });
/** Настройки идей: меняются только переданные поля (`proactive`, `mode`). */
export const setUserIdeas = (userId: string | null, ideas: { proactive?: boolean; mode?: IdeasMode }) =>
  call<UserSettings>('PATCH', settingsPath(userId), { ideas });

export interface RulesSettings {
  warn_count: number;
  warn_tokens: number;
  deliver_max: number;
  /** Предел токенов раздела Rules дайджеста: `max(4000, warn_tokens)` (аудит 2, B10). */
  deliver_tokens?: number;
}

/** Допустимые пороги Rules (как на сервере): число правил и сумма L1, токенов. */
export const RULES_WARN_RANGE = { count: [1, 100], tokens: [100, 50000] } as const;

const rulesChanged = new Set<() => void>();

/** Подписка на смену порогов Rules (плашка «Правил много» в дереве). Возвращает отписку. */
export function onRulesSettingsChanged(cb: () => void): () => void {
  rulesChanged.add(cb);
  return () => rulesChanged.delete(cb);
}

/** Пороги Rules: меняются только переданные поля; успех — подписчикам
 * [`onRulesSettingsChanged`]. */
export async function setUserRules(
  userId: string | null,
  rules: { warn_count?: number; warn_tokens?: number },
): Promise<UserSettings> {
  const r = await call<UserSettings>('PATCH', settingsPath(userId), { rules });
  for (const cb of rulesChanged) cb();
  return r;
}

// ---- кэш выжимок (§9.4, §15.4) ----

export interface CacheSource {
  /** `n:<id>` | `e:<id>`. */
  id: string;
  rev: number;
  section: string | null;
}

export interface CacheStale {
  target: string;
  section?: string;
  /** `changed` | `deleted` | `superseded` | `retracted` | `new_sources`. */
  reason: string;
}

export interface CacheItem {
  id: string;
  ref: string;
  query: string;
  summary: string;
  tokens: number;
  state: 'valid' | 'stale';
  stale: CacheStale[];
  sources: CacheSource[];
  author_user_id: string;
  author: string | null;
  session_id: string | null;
  machine: string | null;
  area: string | null;
  created_at: string;
  last_used_at: string;
  hits: number;
  promoted_to: string | null;
  space_id: string;
  space?: string;
  agent_solution_id?: string;
  /** Ответ `promote`: созданная заметка или запись. */
  promoted?: unknown;
}

export interface CacheQuery {
  q?: string;
  solution?: string;
  state?: 'valid' | 'stale';
  author?: string;
  limit?: number;
}

/** Выжимки личной базы или решения `solution`; администратор — пользователя `user`. */
export function listCache(f: CacheQuery, user?: string) {
  const p = new URLSearchParams();
  if (f.q) p.set('q', f.q);
  if (f.solution) p.set('solution', f.solution);
  if (f.state) p.set('state', f.state);
  if (f.author) p.set('author', f.author);
  if (f.limit) p.set('limit', String(f.limit));
  return call<{ items: CacheItem[] }>('GET', `cache?${p}`, undefined, user);
}
export const getCache = (id: string, user?: string) =>
  call<CacheItem>('GET', `cache/${q(id)}`, undefined, user);
export const deleteCache = (id: string, user?: string) =>
  call<void>('DELETE', `cache/${q(id)}`, undefined, user);
/** «Превратить в заметку» (`path` — по умолчанию `Выжимки/<запрос>`) или в insight. */
export const promoteCache = (
  id: string,
  to: { as: 'note'; path?: string } | { as: 'insight'; kind?: string },
  user?: string,
) => call<CacheItem>('POST', `cache/${q(id)}/promote`, to, user);

// ---- сессии агентов и выданное им (M4.5 §9.5, M6 §8) ----

/** Выданное сессии по событию: `reread_calls` — вызовов с пометкой «уже выдавалось» (M6 §7.3;
 * у `read` — REST и CLI, у `mcp_read` — чтения из MCP); нет поля — 0. */
export interface TokenStat {
  calls: number;
  tokens: number;
  reread_calls?: number;
}

/** Сессия агента (`GET /sessions`, `GET /sessions/{id}`). `tokens` — по событию
 * (`session_start`, `recovery`, `rules` — резерв Rules этих событий, `project_rules` — резерв
 * правил проекта, M9.1, `prompt`, `post_tool`,
 * `brief`, `pre_tool`, `post_tool_local`, `subagent_local`, `search`, `read`, `mcp`, `mcp_read` —
 * чтения из MCP с токенами 0: их токены — в `mcp`). */
export interface SessionItem {
  id: string;
  agent: string | null;
  solution: string | null;
  area: string | null;
  machine: string | null;
  parent_id: string | null;
  agent_type: string | null;
  started_at: string;
  last_seen_at: string;
  ended_at: string | null;
  memory_writes: number;
  seen_epoch: number;
  /** Контрольная группа агентного A/B (M6 §12). */
  holdout?: boolean;
  tokens?: Record<string, TokenStat>;
  /** Момент снимка сессии (M6 §8а), если он есть: сам снимок — [`sessionSnapshot`]. */
  snapshot_at?: string;
}

/** Снимок сессии (M6 §8а, `GET /sessions/{id}/snapshot`): извлечён из журнала агента клиентом
 * `zam` после маскировки секретов. Текст полей — как прислал агент: выводится только как текст. */
export interface SessionSnapshot {
  session_id: string;
  taken_at: string;
  trigger: string;
  agent: string | null;
  status: 'complete' | 'partial';
  skipped: number;
  bytes: number;
  data: {
    compact_summary?: string;
    prompts: string[];
    files: string[];
    commands: { cmd: string; failed?: boolean }[];
    /** Итог субагента (M8.8) — только у снимка сессии субагента. */
    subagent?: SubagentData;
  };
}

/** Итог субагента в снимке его сессии (M8.8 §2.3, признак `subagent_handoff`): тип, задача,
 * последнее сообщение (длинное — начало и конец), прочитанные файлы, записи памяти (`i:`/`c:`/…),
 * точные факты; изменённые файлы и команды — в общих полях снимка. Текст — из журнала агента:
 * выводится только как текст. */
export interface SubagentData {
  agent_type?: string;
  task?: string;
  /** Заголовок задачи — `description` вызова делегирования (M8.8.3); у прежних снимков нет. */
  title?: string;
  result?: string;
  files_read: string[];
  entries: string[];
  facts: string[];
  /** Вызовов инструментов субагента по журналу. */
  actions?: number;
  /** Откуда итог: хук `SubagentStop` или результат инструмента делегирования у родителя. */
  source: string;
}

/** Снимок сессии `id`; администратор — пользователя `user`. */
export const sessionSnapshot = (id: string, user?: string) =>
  call<SessionSnapshot>('GET', `sessions/${encodeURIComponent(id)}/snapshot`, undefined, user);

/** Сессия-потомок с итогом субагента (`GET /sessions/{id}/subagents`, M8.8 §6). */
export interface SubagentItem extends SessionItem {
  snapshot: SessionSnapshot;
}

/** Итоги субагентов сессии `id` — её потомки (и их субагенты) со снимком итога, свежие первыми,
 * до `limit` (1–500); администратор — пользователя `user`. */
export const sessionSubagents = (id: string, limit: number, user?: string) =>
  call<{ items: SubagentItem[] }>('GET', `sessions/${encodeURIComponent(id)}/subagents?limit=${limit}`, undefined, user);

/** Сессия `id` с выданным по событию (`GET /sessions/{id}`; `snapshot_at` в ответе нет);
 * администратор — пользователя `user`. */
export const getSession = (id: string, user?: string) =>
  call<SessionItem>('GET', `sessions/${encodeURIComponent(id)}`, undefined, user);

/** Свои сессии, свежие первыми, с выданным по событию; `parent` — только субагенты этой сессии и
 * их субагенты (M7 §5.8 п. 1); администратор — пользователя `user`. */
export function listSessions(f: { solution?: string; limit?: number; parent?: string }, user?: string) {
  const p = new URLSearchParams({ tokens: 'true' });
  if (f.solution) p.set('solution', f.solution);
  if (f.limit) p.set('limit', String(f.limit));
  if (f.parent) p.set('parent', f.parent);
  return call<{ items: SessionItem[] }>('GET', `sessions?${p}`, undefined, user);
}

/** Выданное без явной сессии за сутки UTC `day` по событию (M6 §7.1): MCP по HTTP без привязки
 * к сессии агента. */
export interface UnattributedRow {
  day: string;
  event: string;
  calls: number;
  tokens: number;
}

/** Выдача без сессии за `days` суток (1..=366), свежие сутки первыми; администратор —
 * пользователя `user`. */
export const unattributed = (days: number, user?: string) =>
  call<{ items: UnattributedRow[] }>('GET', `sessions/unattributed?days=${days}`, undefined, user);

// ---- посредник памяти (M9.1 §6, §8.3; признак `memory_proxy`) ----
// Подписи, разбор и суммы — `proxy.ts`; страницы — «Решения → Контекст агентов» (`ProxyModes`) и
// расход моделей на «Сессиях» (`ModelUsage`), обе ленивыми чанками.

/** Режим контекста проекта у посредника: «Обычный», «Сжатие по лимиту токенов», «Чистая память». */
export type ProxyMode = 'normal' | 'limit' | 'memory';
/** Агент посредника (имя хука). */
export type ProxyAgent = 'claude-code' | 'codex' | 'kimi-code';

/** Общий выбор решения — тело `PUT /solutions/{guid}/proxy`: режим для всех агентов,
 * замены по агентам и лимит режима `limit` по агентам. */
export interface ProjectModes {
  default: ProxyMode;
  agents: Partial<Record<ProxyAgent, ProxyMode>>;
  limit_tokens: Partial<Record<ProxyAgent, number>>;
}

/** Ответ `GET /proxy/settings` и `PUT /solutions/{guid}/proxy`: сохранённый выбор, действующий
 * режим каждого агента (`modes`), режимы этой версии сервера (`available`) и число изменений
 * выбора (`rev`). */
export interface ProxySettings extends ProjectModes {
  solution: string;
  modes: Record<ProxyAgent, ProxyMode>;
  available: ProxyMode[];
  rev: number;
}

/** Расход токенов запроса или суммы запросов; поля, которых нет у провайдера, — 0. */
export interface Usage {
  input_fresh: number;
  cache_read: number;
  cache_write_5m: number;
  cache_write_1h: number;
  output: number;
  reasoning: number;
}

/** Строка `GET /usage/models`: сумма группы (`key` — день, модель, GUID решения или `""` — «вне
 * проекта», id сессии) по агенту. У `GET /sessions/{id}/usage` `key` — модель (`""` — неизвестна). */
export interface UsageAgg {
  key: string;
  agent: string;
  requests: number;
  errors: number;
  usage: Usage;
}

/** Вызов инструмента в шаге: `args` — текст для чтения (не JSON), результат — начало и конец. */
export interface ProxyCall {
  name: string;
  args: string;
  result_head: string;
  result_tail: string;
  result_len: number;
  result_sha16: string;
  is_error: boolean;
}

/** Шаг сессии посредника (`GET /sessions/{id}/steps`): один запрос агента к модели. Тексты — от
 * агента, замаскированы: выводятся только как текст. */
export interface ProxyStep {
  seq: number;
  agent: string;
  /** `main`, `subagent`, `auxiliary`, `compaction` или незнакомый — как есть. */
  class: string;
  sub_id: string | null;
  turn_key: string | null;
  mode: ProxyMode;
  model: string | null;
  started_at: string;
  ms: number;
  status: number;
  partial: boolean;
  prompt: string | null;
  calls: ProxyCall[];
  answer: string | null;
  history_reset: boolean;
  usage: Usage;
  quota: Record<string, string>;
}

/** Общие режимы контекста решения `guid` (разбор — `parseProxySettings`). */
export const getProxySettings = (guid: string) =>
  call<unknown>('GET', `proxy/settings?solution=${q(guid)}`);

/** Сохранить общий выбор решения `guid` — только сессией WebUI (токен — 403). Тело
 * строгое (сервер отвергает незнакомые поля): из `m` уходят только `default`, `agents`,
 * `limit_tokens`, даже если передан весь ответ `GET`. Ответ — как у `getProxySettings`. */
export const putProxySettings = (guid: string, m: ProjectModes) =>
  call<unknown>('PUT', `solutions/${q(guid)}/proxy`, {
    default: m.default,
    agents: m.agents,
    limit_tokens: m.limit_tokens,
  });

/** Условие `GET /usage/models`: дни UTC `yyyy-MM-dd` включительно (без `to` — сегодня, без `from` —
 * 7 дней по `to`), агент, решение (`""` — «вне проекта»), группа (по умолчанию `day`). */
export interface UsageQuery {
  from?: string;
  to?: string;
  agent?: string;
  solution?: string;
  group?: 'day' | 'model' | 'solution' | 'session';
}

/** Расход моделей агентов по группам; администратор — пользователя `user`. */
export function getModelUsage(f: UsageQuery, user?: string) {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(f)) if (v !== undefined) p.set(k, v);
  return call<{ from: string; to: string; group: string; items: UsageAgg[] }>('GET', `usage/models?${p}`, undefined, user);
}

/** Шаги сессии `id` с номером больше `since` по возрастанию, до `limit` (1–64, по умолчанию 64);
 * администратор — пользователя `user`. */
export function getSessionSteps(id: string, since?: number, limit?: number, user?: string) {
  const p = new URLSearchParams();
  if (since !== undefined) p.set('since_seq', String(since));
  if (limit !== undefined) p.set('limit', String(limit));
  return call<{ items: ProxyStep[] }>('GET', `sessions/${q(id)}/steps?${p}`, undefined, user);
}

/** Точный расход всех шагов сессии по модели и агенту; администратор — пользователя `user`. */
export const getSessionUsage = (id: string, user?: string) =>
  call<{ items: UsageAgg[] }>('GET', `sessions/${q(id)}/usage`, undefined, user);

/** Rules пользователя (`GET /index/status?only=rules`, M6 §8): `warning` — `rules_heavy` при
 * числе правил больше `warn_count` или L1 в сумме больше `warn_tokens` (пороги пользователя,
 * признак `rules_thresholds`; старый сервер полей не шлёт — пороги 10 и 1500). */
export interface RulesStatus {
  solution: string | null;
  count: number;
  l1_tokens: number;
  warn_count?: number;
  warn_tokens?: number;
  warning: 'rules_heavy' | null;
  /** Правила проекта решения запроса (M9.1, правила проекта §7.3; признак `project_rules`): те же
   * поля по каталогу `rules/` решения, порог — отдельно; `null` — решения нет в запросе или к нему
   * нет доступа. Старый сервер поля не шлёт. */
  project?: RulesStatus | null;
}

/** Пороги Rules по умолчанию (M6 §8): настройка без сохранённого значения. */
export const RULES_WARN_DEFAULT = { count: 10, tokens: 1500 } as const;

/** Rules пользователя; `solution` (GUID) — ещё правила проекта этого решения в `rules.project`
 * (M9.1 §7.3: параметр запроса, заголовок решения WebUI не шлёт). */
export const rulesStatus = (user?: string, solution?: string) =>
  call<{ rules: RulesStatus | null }>(
    'GET',
    `index/status?only=rules${solution ? `&solution=${q(solution)}` : ''}`,
    undefined,
    user,
  );

/** Плашка `rules_heavy`: `what` — чьи правила, `where` — чьи сессии. */
const heavyText = (r: RulesStatus, what: string, where: string): string =>
  `${what} много: ${r.count}, L1 в сумме ≈ ${r.l1_tokens} токенов — дайджест каждой сессии${where} ` +
  `выдаёт их сверх бюджета. Порог — ${r.warn_count ?? RULES_WARN_DEFAULT.count} правил или ` +
  `${r.warn_tokens ?? RULES_WARN_DEFAULT.tokens} токенов: объедините или сократите правила ` +
  'либо поднимите порог.';

/** Текст плашки `rules_heavy` (ссылка «Настройки» на пороги — рядом, в разметке). */
export const rulesHeavyText = (r: RulesStatus): string => heavyText(r, 'Правил', '');

/** Текст плашки «много правил» у строки «Rules» решения (M9.1, правила проекта §10.1). */
export const projectRulesHeavyText = (r: RulesStatus): string => heavyText(r, 'Правил проекта', ' проекта');

/** Адрес порогов Rules на странице «Подключение агента»; `user` — чужой пользователь
 * (администратор открывает плашку другого пользователя, аудит 2, B14), без него — свой. */
export const rulesSettingsHref = (user?: string | null): string =>
  `#/agent-setup${user ? `?user=${encodeURIComponent(user)}` : ''}#rules`;

// ---- оценки и показы записей (§10.5) ----

export interface UsageCounts {
  shown: number;
  /** Сессий, открывших запись после её подсказки (M7.3 §6.6, признак `usage_opened`). */
  opened: number;
  useful: number;
  useless: number;
}

/** Оценка полезности записи; из WebUI сервер пишет источник `webui`. */
export const entryFeedback = (user: string, id: string, value: 'useful' | 'useless') =>
  call<void>('POST', `entries/${q(id)}/feedback`, { value }, user);

// ---- кандидаты в Rules: число для дерева и шапки (M7.3 §6.7 п. 5) ----
// Остальной REST страниц «Внутренние работы», «Проверка памяти» и «Кандидаты в Rules» —
// `worksApi.ts` (ленивый чанк страниц); здесь — только то, что нужно оболочке при старте.

/** Открытые предложения своего пользователя (`GET /proposals/counts`): кандидаты в Rules и, с
 * M7.5 (§8.8 п. 1), кандидаты уборки (у сервера 0.0.17 `tidy` нет). */
export interface ProposalCounts {
  rules: number;
  tidy?: number;
  team?: number;
}

/** Числа открытых предложений (метка дерева «кандидаты: N» — `rules`; «Предложения N» в шапке —
 * сумма, `proposalsOpen`). */
export const proposalCounts = () => call<ProposalCounts>('GET', 'proposals/counts');

// ---- понятные сообщения об ошибках (RFC 9457) ----

const CERTAINTY_TEXT: Record<string, string> = {
  'evidence-required':
    'Для theorem нужно доказательство: что проверено, каким методом и с каким результатом.',
  'reason-required': 'Укажите причину смены статуса надёжности.',
};

const ACCESS_TEXT: Record<string, string> = {
  pending: 'запрос доступа к решению ждёт подтверждения владельца',
  rejected: 'запрос доступа к решению отклонён владельцем',
  revoked: 'доступ к решению отозван владельцем',
};

/** Ошибка → текст для человека: сбой связи (`messageOf` → `netErrorText`: нет ответа, истёк срок
 * — M8.10 §11, D62) и известные `type`/`code` problem+json — по-русски. */
export function errorText(e: unknown): string {
  if (!(e instanceof ApiError)) return messageOf(e);
  const p = e.problem;
  const type = typeof p?.type === 'string' ? p.type : '';
  const code = typeof p?.code === 'string' ? p.code : '';
  if (type === '/problems/certainty' && CERTAINTY_TEXT[code]) return CERTAINTY_TEXT[code];
  if (type === '/problems/solution-access') {
    const st = typeof p?.state === 'string' ? p.state : '';
    return `Нет доступа: ${ACCESS_TEXT[st] ?? 'доступа к решению нет'}.`;
  }
  // вход в браузере сменился, повтор не помог (`send`, M8.10 §17.6б п. 3): текст сервера
  if (type === CSRF_PROBLEM) return e.message;
  if (type === '/problems/vault-locked') return e.message;
  if (type === '/problems/term-conflict') return e.message;
  if (type === '/problems/task-claimed') return 'Задача захвачена другой сессией.';
  if (type === '/problems/already-answered') return 'Вопрос уже отвечен.';
  if (type === '/problems/idempotency-mismatch')
    return `Повтор запроса с тем же ключом, но другим содержимым: ${e.message}`;
  if (type === '/problems/possible-duplicate') return `Похоже на уже записанный insight: ${e.message}`;
  if (e.status === 409 && typeof p?.rev === 'number')
    return `Запись изменилась (сейчас ревизия ${p.rev}): перечитайте и повторите.`;
  if (e.status === 404) return 'Не найдено: запись удалена или недоступна.';
  if (e.status === 403) return `Недостаточно прав: ${e.message}`;
  return e.message;
}

/** 409 устаревшей ревизии записи журнала (§11.3): в problem — `rev` текущей. */
export const isStaleEntry = (e: unknown): boolean =>
  e instanceof ApiError && e.status === 409 && typeof e.problem?.rev === 'number';

/** 503 `/problems/vault-locked`. */
export const isVaultLocked = (e: unknown): boolean =>
  e instanceof ApiError && e.status === 503 && e.problem?.type === '/problems/vault-locked';
