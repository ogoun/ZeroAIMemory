// Импорт документов в заметки (M8.6, спецификация `docs/specs/2026-12-01-m8.6-doc-import-export.md`
// §1, §2, §4): логика окна `DocImportDialog` без DOM — разбор ответов preview и commit, строки списка
// файлов и их состояния, проверка заголовков, сбор тел commit по токенам анализа, тексты видов,
// причин отказа, предупреждений и ошибок HTTP. Размер — общее правило `bytesText` (`backups.ts`).
//
// Анализ — по одному файлу на запрос preview **[решение исполнителя M8.6]**: строка получает итог,
// как только готов её файл (заголовки первых правятся, пока анализируются остальные); отказ по
// размеру (413) и сбой сети касаются одного файла, а не пакета; предел тела запроса сервера не
// зависит от числа файлов. Предел пакета (50 файлов, §2) держит окно. Импорт — по токену: файлы
// одного анализа уходят одним commit; после commit токен израсходован (временные файлы сервер
// удаляет), поэтому неудавшийся файл (имя занято) перед повтором анализируется заново — по тому
// же `File` из памяти окна, с заголовком, который правил человек.
//
// Модуль без runtime-импортов, кроме `.ts`: его читает `node --test` (`web/test/docImport.test.ts`).
import { bytesText } from './backups.ts';
import { formatCount } from './counts.ts';
import { plural } from './plural.ts';
import { CSRF_PROBLEM } from './session.ts';

/** Файлов в окне — не больше (пакет, спецификация §2). */
export const MAX_FILES = 50;
/** Одновременных запросов анализа. */
export const PARALLEL = 2;

/** Расширения из таблицы форматов (§2) — фильтр окна выбора файлов; перетаскивание принимает любые
 * файлы, причину отказа скажет сервер. */
export const ACCEPT =
  '.md,.markdown,.txt,.text,.log,.docx,.docm,.doc,.odt,.rtf,.html,.htm,.xhtml,.pdf,.pptx,.xlsx,.xlsm,.xls,.ods,.csv,.tsv,.epub';

/** Подсказка под областью перетаскивания (§2). */
export const FORMATS_HINT =
  'PDF, Word (.docx, .doc), OpenDocument (.odt), RTF, HTML, Markdown, текст, PowerPoint (.pptx), таблицы (.xlsx, .xls, .ods, .csv), EPUB — до 50 файлов за раз';

// ---- ответы API (§4) ----

/** Файл ответа preview. */
export interface PreviewFile {
  i: number;
  name: string;
  size: number;
  kind: string;
  ok: boolean;
  reason: string;
  title: string;
  title_source: 'document' | 'filename';
  chars: number;
  preview: string;
  warnings: string[];
  recognize: boolean;
}

/** Ответ `POST /spaces/{space}/docs/import/preview`. */
export interface PreviewResult {
  token: string;
  expires_at: string;
  files: PreviewFile[];
}

/** Тело `POST /spaces/{space}/docs/import/commit`. */
export interface CommitBody {
  token: string;
  folder: string;
  attach_original: boolean;
  items: { i: number; title: string; recognize?: boolean }[];
}

/** Ответ commit: созданные заметки и ошибки по файлам (частичный успех допустим). */
export interface CommitResult {
  created: { i: number; id: string; path: string }[];
  errors: { i: number; reason: string }[];
}

const obj = (v: unknown): Record<string, unknown> => (v && typeof v === 'object' ? (v as Record<string, unknown>) : {});
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
const isInt = (v: unknown): v is number => typeof v === 'number' && Number.isInteger(v) && v >= 0;

/** Разбор ответа preview: поля по контракту, неизвестные пропускаются (`docs/api-compat.md`); без
 * токена или списка файлов — исключение (ответ не от этого маршрута). */
export function parsePreview(v: unknown): PreviewResult {
  const o = obj(v);
  if (!str(o.token) || !Array.isArray(o.files)) throw new Error('ответ анализа не по контракту: нет token или files');
  const files = o.files.flatMap((x): PreviewFile[] => {
    const f = obj(x);
    if (!isInt(f.i)) return [];
    return [
      {
        i: f.i,
        name: str(f.name),
        size: num(f.size),
        kind: str(f.kind),
        ok: f.ok === true,
        reason: str(f.reason),
        title: str(f.title),
        title_source: f.title_source === 'document' ? 'document' : 'filename',
        chars: num(f.chars),
        preview: str(f.preview),
        warnings: Array.isArray(f.warnings) ? f.warnings.filter((w): w is string => typeof w === 'string' && w !== '') : [],
        recognize: f.recognize === true,
      },
    ];
  });
  return { token: str(o.token), expires_at: str(o.expires_at), files };
}

/** Разбор ответа commit (записи без `i` пропускаются). */
export function parseCommit(v: unknown): CommitResult {
  const o = obj(v);
  const list = (x: unknown) => (Array.isArray(x) ? x.map(obj).filter((r) => isInt(r.i)) : []);
  return {
    created: list(o.created).map((r) => ({ i: r.i as number, id: str(r.id), path: str(r.path) })),
    errors: list(o.errors).map((r) => ({ i: r.i as number, reason: str(r.reason) })),
  };
}

// ---- строки списка ----

/** Состояние строки: `wait` — в очереди анализа, `send` — отправка и анализ на сервере, `ready` —
 * можно импортировать, `refused` — нельзя (причина сервера), `failed` — анализ не удался (сеть,
 * предел, права): причина, повтор — если имеет смысл. */
export type ItemState = 'wait' | 'send' | 'ready' | 'refused' | 'failed';

export interface Item {
  /** Номер строки в окне (ключ списка и `File` в памяти окна). */
  key: number;
  name: string;
  size: number;
  /** Вид: до ответа — по расширению, после — `kind` сервера. */
  kind: string;
  state: ItemState;
  /** Отправлено байт (`send`). */
  sent: number;
  /** Токен анализа; `null` — анализа нет или он израсходован commit (нужен повторный анализ). */
  token: string | null;
  /** Номер файла в анализе (`i`). */
  i: number;
  title: string;
  /** Человек правил заголовок: повторный анализ его не заменяет. */
  edited: boolean;
  /** Заголовок взят из документа (иначе — из имени файла). */
  fromDoc: boolean;
  chars: number;
  /** Начало Markdown (`preview`). */
  preview: string;
  warnings: string[];
  /** Скан или изображение: вместо готового Markdown запускается OCR. */
  recognize: boolean;
  /** Причина отказа (`refused`) или сбоя анализа (`failed`) — текстом для человека. */
  reason: string;
  /** Сбой анализа, который имеет смысл повторить (сеть, занятость сервера). */
  retry: boolean;
  /** Ошибка импорта этого файла (commit): заметка не создана, строка остаётся. */
  error: string;
}

/** Созданная заметка (итог окна): ссылка на неё. */
export interface Created {
  key: number;
  id: string;
  path: string;
  title: string;
}

/** Файл в памяти окна (`File`: имя, размер, время изменения). */
export interface FileLike {
  name: string;
  size: number;
  lastModified?: number;
}

/** Один и тот же файл, добавленный повторно: имя, размер и время изменения. */
export const fileId = (f: FileLike): string => `${f.name}\u0000${f.size}\u0000${f.lastModified ?? 0}`;

/** Расширение имени файла (без точки, строчными). */
export const extOf = (name: string): string => {
  const dot = name.lastIndexOf('.');
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : '';
};

/** Имя файла без расширения — заголовок, если сервер его не предложил. */
export const baseTitle = (name: string): string => {
  const dot = name.lastIndexOf('.');
  return (dot > 0 ? name.slice(0, dot) : name).trim();
};

/** Вид по расширению (до ответа сервера). */
const EXT_KIND: Record<string, string> = {
  md: 'markdown',
  markdown: 'markdown',
  txt: 'text',
  text: 'text',
  log: 'text',
  docx: 'docx',
  docm: 'docx',
  doc: 'doc',
  odt: 'odt',
  rtf: 'rtf',
  html: 'html',
  htm: 'html',
  xhtml: 'html',
  pdf: 'pdf',
  pptx: 'pptx',
  xlsx: 'xlsx',
  xlsm: 'xlsx',
  xls: 'xls',
  ods: 'ods',
  csv: 'csv',
  tsv: 'csv',
  epub: 'epub',
};

const KIND_LABEL: Record<string, string> = {
  markdown: 'Markdown',
  text: 'Текст',
  docx: 'Word',
  doc: 'Word 97–2003',
  odt: 'OpenDocument',
  rtf: 'RTF',
  html: 'HTML',
  pdf: 'PDF',
  pptx: 'PowerPoint',
  xlsx: 'Таблица Excel',
  xls: 'Таблица Excel 97–2003',
  ods: 'Таблица OpenDocument',
  csv: 'Таблица CSV',
  sheet: 'Таблица',
  epub: 'Электронная книга',
  code: 'Код или настройки',
  image: 'Изображение',
  audio: 'Аудио',
  video: 'Видео',
  archive: 'Архив',
  binary: 'Двоичный файл',
  unknown: 'Не распознан',
};

/** Вид для человека: `kind` сервера (или по расширению); незнакомый вид — как пришёл. */
export function kindLabel(kind: string, name: string): string {
  const k = kind.toLowerCase();
  const e = extOf(name);
  // «unknown» сервер ставит и файлам, отклонённым до разбора (размер, пакет), — тогда вид по расширению.
  if (k === 'unknown' && EXT_KIND[e]) return KIND_LABEL[EXT_KIND[e]];
  if (KIND_LABEL[k]) return KIND_LABEL[k];
  if (k) return kind;
  return KIND_LABEL[EXT_KIND[e] ?? ''] ?? (e ? e.toUpperCase() : 'Без расширения');
}

/** Новая строка: в очереди анализа. */
export function newItem(key: number, f: FileLike): Item {
  return {
    key,
    name: f.name,
    size: f.size,
    kind: EXT_KIND[extOf(f.name)] ?? '',
    state: 'wait',
    sent: 0,
    token: null,
    i: 0,
    title: '',
    edited: false,
    fromDoc: false,
    chars: 0,
    preview: '',
    warnings: [],
    recognize: false,
    reason: '',
    retry: false,
    error: '',
  };
}

/** Итог анализа файла в строку. Заголовок, который правил человек, повторный анализ не меняет. */
export function applyPreview(it: Item, f: PreviewFile, token: string): void {
  it.kind = f.kind || it.kind;
  it.token = token;
  it.i = f.i;
  it.sent = it.size;
  it.retry = false;
  if (!f.ok) {
    it.state = 'refused';
    it.reason = reasonText(f.reason);
    it.token = null;
    return;
  }
  it.state = 'ready';
  it.reason = '';
  if (!it.edited) {
    it.title = f.title.trim() || baseTitle(f.name || it.name);
    it.fromDoc = f.title_source === 'document' && f.title.trim() !== '';
  }
  it.chars = f.chars;
  it.preview = f.preview;
  it.warnings = f.warnings.map(warningText);
  it.recognize = f.recognize;
}

/** Сбой анализа. */
export function failItem(it: Item, reason: string, retry: boolean): void {
  it.state = 'failed';
  it.reason = reason;
  it.retry = retry;
  it.token = null;
}

/** Повторный анализ (кнопка «Повторить», израсходованный или устаревший токен). */
export function requeue(it: Item): void {
  it.state = 'wait';
  it.sent = 0;
  it.token = null;
  it.reason = '';
  it.retry = false;
}

/** Итог добавления файлов: сколько принято и почему не все. */
export interface AddResult {
  /** Файлы, которые встают в список (по порядку). */
  take: number[];
  dup: number;
  over: number;
}

/**
 * Какие из `files` добавить к списку `have` (идентификаторы `fileId` уже добавленных): повтор того
 * же файла не добавляется, сверх `MAX_FILES` в окне — тоже.
 */
export function pickFiles(have: string[], files: FileLike[], max: number = MAX_FILES): AddResult {
  const seen = new Set(have);
  const take: number[] = [];
  let dup = 0;
  let over = 0;
  files.forEach((f, n) => {
    const id = fileId(f);
    if (seen.has(id)) dup++;
    else if (seen.size >= max) over++;
    else {
      seen.add(id);
      take.push(n);
    }
  });
  return { take, dup, over };
}

const files = (n: number) => `${formatCount(n)} ${plural(n, 'файл', 'файла', 'файлов')}`;

/** Пояснение к добавлению: повторы, предел окна, папки (их перетаскивание не добавляет). */
export function addNotice(r: { dup: number; over: number }, dirs = 0): string {
  const out: string[] = [];
  if (r.over) out.push(`не добавлено ${files(r.over)}: за раз — не больше ${MAX_FILES}`);
  if (r.dup) out.push(`${files(r.dup)} уже в списке`);
  if (dirs) out.push(`${formatCount(dirs)} ${plural(dirs, 'папка пропущена', 'папки пропущены', 'папок пропущено')} — выберите файлы внутри`);
  if (!out.length) return '';
  const s = out.join('; ');
  return s[0].toUpperCase() + s.slice(1) + '.';
}

/** Ход строки: «в очереди», «отправка 45 %», «анализ…». */
export function progressText(it: Item): string {
  if (it.state === 'wait') return 'в очереди';
  if (it.sent < it.size) return `отправка ${Math.floor((it.sent / Math.max(it.size, 1)) * 100)} %`;
  return 'анализ…';
}

/** Число и объём файлов: «3 файла · 12,4 МБ». */
export const totalText = (list: FileLike[]): string => `${files(list.length)} · ${bytesText(list.reduce((s, f) => s + f.size, 0))}`;

/** Сводка хода анализа для живой области: «Анализ: 2 из 5 файлов». */
export function analysisText(items: Item[]): string {
  const busy = items.filter((x) => x.state === 'wait' || x.state === 'send').length;
  if (!busy) return '';
  const total = items.length;
  // «из» — родительный падеж: из 1 файла, из 3 файлов, из 21 файла
  return `Анализ: ${formatCount(total - busy)} из ${formatCount(total)} ${plural(total, 'файла', 'файлов', 'файлов')}`;
}

/** Заголовок для сравнения: без краёв, пробелы — одним. */
const norm = (t: string) => t.trim().replace(/\s+/g, ' ');

/**
 * Ошибки заголовков строк `ready` (ключ строки → текст): пустой — «Укажите заголовок»; совпадает
 * с заголовком другого файла — заметки с одним именем в одной папке не создать (сервер отказал бы
 * второму файлу «заметка с таким именем уже есть»).
 */
export function titleErrors(items: Item[]): Map<number, string> {
  const out = new Map<number, string>();
  const count = new Map<string, number>();
  const ready = items.filter((x) => x.state === 'ready');
  for (const it of ready) {
    const t = norm(it.title);
    if (t) count.set(t, (count.get(t) ?? 0) + 1);
  }
  for (const it of ready) {
    const t = norm(it.title);
    if (!t) out.set(it.key, 'Укажите заголовок: без него заметку не создать.');
    else if ((count.get(t) ?? 0) > 1) out.set(it.key, 'Такой же заголовок у другого файла: заметки с одним именем в папке не создать.');
  }
  return out;
}

/** Строки к импорту (кнопка «Импорт (N)»). */
export const readyItems = (items: Item[]): Item[] => items.filter((x) => x.state === 'ready');

/** Строки, которые нужно проанализировать заново перед commit (токен израсходован или устарел). */
export const staleItems = (items: Item[]): Item[] => items.filter((x) => x.state === 'ready' && !x.token);

/** Тела commit по токенам анализа: строки `ready` с токеном, заголовок — без краёв. */
export function commitGroups(items: Item[], folder: string, attach: boolean): { keys: number[]; body: CommitBody }[] {
  const by = new Map<string, Item[]>();
  for (const it of items) {
    if (it.state !== 'ready' || !it.token) continue;
    const g = by.get(it.token);
    if (g) g.push(it);
    else by.set(it.token, [it]);
  }
  return [...by].map(([token, g]) => ({
    keys: g.map((x) => x.key),
    body: {
      token,
      folder,
      attach_original: attach,
      items: g.map((x) => ({ i: x.i, title: norm(x.title), ...(x.recognize && { recognize: true }) })),
    },
  }));
}

/**
 * Итог commit группы `keys` в строки: созданные — в итог окна (строки уходят из списка), ошибки —
 * у своих строк; токен группы израсходован у всех её строк. Возвращает созданные.
 */
export function applyCommit(items: Item[], keys: number[], r: CommitResult): Created[] {
  const group = items.filter((x) => keys.includes(x.key));
  const created: Created[] = [];
  for (const it of group) {
    const c = r.created.find((x) => x.i === it.i);
    const e = r.errors.find((x) => x.i === it.i);
    it.token = null;
    if (c) created.push({ key: it.key, id: c.id, path: c.path, title: norm(it.title) });
    else it.error = e ? reasonText(e.reason) : 'сервер не сообщил итог по этому файлу — импортируйте его ещё раз';
  }
  return created;
}

/** Ошибка commit целой группы (сеть, сервер): у всех её строк, токен — заново. */
export function failGroup(items: Item[], keys: number[], text: string): void {
  for (const it of items) {
    if (!keys.includes(it.key)) continue;
    it.error = text;
    it.token = null;
  }
}

// ---- тексты ----

/** Причины отказа кодами (если сервер шлёт код, а не текст). Незнакомая причина — как пришла. */
const REASON: Record<string, string> = {
  image: 'изображение: распознавание текста (OCR) пока не поддерживается',
  ocr_needed: 'скан без текстового слоя — нужно распознавание текста (OCR), оно пока не поддерживается',
  scan: 'скан без текстового слоя — нужно распознавание текста (OCR), оно пока не поддерживается',
  audio: 'аудио не импортируется',
  video: 'видео не импортируется',
  media: 'аудио и видео не импортируются',
  archive: 'архив: для архива памяти — «Импорт архива (.zip)» в меню пространства',
  executable: 'исполняемый файл не импортируется',
  binary: 'двоичный файл: текста нет',
  unknown: 'формат не распознан',
  unsupported: 'формат не распознан',
  encrypted: 'документ защищён паролем или зашифрован',
  password: 'документ защищён паролем или зашифрован',
  empty: 'пустой документ: текста нет',
  too_large: 'файл больше предела размера сервера (limits.blob_max_bytes)',
  parse_error: 'документ повреждён или не разбирается',
  name_taken: 'заметка с таким именем уже есть — измените заголовок',
  conflict: 'заметка с таким именем уже есть — измените заголовок',
};

/** Причина отказа или ошибки файла для человека. */
export function reasonText(reason: string): string {
  const r = reason.trim();
  return REASON[r] ?? (r || 'причина не указана');
}

/** Предупреждения кодами (если сервер шлёт код); незнакомое — как пришло. */
const WARNING: Record<string, string> = {
  formatting_lost: 'форматирование не сохраняется',
  no_formatting: 'форматирование не сохраняется',
  truncated: 'текст обрезан по пределу',
  table_truncated: 'таблица обрезана по пределу строк и столбцов',
  images_skipped: 'картинки документа не переносятся',
  encoding_guessed: 'кодировка определена по эвристике — проверьте текст',
};

export const warningText = (w: string): string => WARNING[w.trim()] ?? w;

/** Отказ CSRF без текста сервера (сервер текст шлёт всегда — запасной). */
const CSRF_FALLBACK = 'вход в этом браузере сменился — обновите страницу';

/** Отказ анализа файла по коду ответа (`status` 0 — нет ответа) и типу problem `type`: текст и
 * стоит ли повторять. Отказ CSRF (вход сменился в другой вкладке, повтор отправки не помог —
 * M8.10 §17.6б п. 3) — текст сервера и повтор, а не «нет права записи». */
export function previewFailText(status: number, detail: string, type = ''): { text: string; retry: boolean } {
  if (type === CSRF_PROBLEM) return { text: detail || CSRF_FALLBACK, retry: true };
  switch (status) {
    case 0:
      return { text: detail || 'нет связи с сервером или он прервал приём файла', retry: true };
    case 403:
      return { text: 'нет права записи в это пространство', retry: false };
    case 404:
      return { text: 'пространство не найдено — обновите дерево', retry: false };
    case 408:
      return { text: 'отправка слишком медленная — повторите', retry: true };
    case 413:
      return { text: 'файл больше предела размера сервера (limits.blob_max_bytes)', retry: false };
    case 415:
      return { text: 'формат не принят сервером', retry: false };
    case 429:
    case 503:
      return { text: 'сервер занят — повторите позже', retry: true };
    case 507:
      return { text: 'мало места на сервере', retry: false };
  }
  return { text: detail ? reasonText(detail) : `ошибка сервера (${status})`, retry: status >= 500 };
}

/** Текст устаревшего анализа (commit — 404, после повторного анализа — снова). */
export const EXPIRED_TEXT = 'анализ устарел — добавьте файлы снова';

/** Отказ commit группы по коду ответа и типу problem `type` (кроме 401 и 404 — их окно
 * обрабатывает само); отказ CSRF — текст сервера, не «нет права записи». */
export function commitFailText(status: number, detail: string, type = ''): string {
  if (type === CSRF_PROBLEM) return detail || CSRF_FALLBACK;
  switch (status) {
    case 0:
      return 'нет связи с сервером — импортируйте ещё раз';
    case 403:
      return 'нет права записи в это пространство';
    case 404:
      return EXPIRED_TEXT;
    case 413:
      return 'запрос больше предела сервера';
    case 429:
    case 503:
      return 'сервер занят — импортируйте ещё раз позже';
    case 507:
      return 'мало места на сервере';
  }
  return detail ? reasonText(detail) : `ошибка сервера (${status})`;
}

/** Итог импорта для живой области и строки итога. */
export function resultText(created: number, failed: number): string {
  const head = created ? `Создано: ${formatCount(created)} ${plural(created, 'заметка', 'заметки', 'заметок')}` : 'Заметки не созданы';
  return failed ? `${head}; не удалось: ${files(failed)} — причины у файлов в списке.` : `${head}.`;
}

/** Место назначения строкой: «Knowledge: /Проекты/Отчёты». */
export const destText = (spaceName: string, folder: string): string => `${spaceName}: /${folder}`;
