<script lang="ts" module>
  import { localTime } from '../lib/time';
  import type { NodeInfo } from '../lib/api';

  /** Изменение узла из дерева — для Shell (открытый документ мог исчезнуть или переехать). */
  export type TreeChange = { kind: 'moved' | 'removed' | 'restored'; user: string; node: NodeInfo };
  /** Что раскрыть и выделить: узел `path` пространства `space` пользователя `user`. */
  export type Reveal = { user: string; space: string; path: string };
  /** Что перечитать: пространства `spaces` (id) пользователя `user` и его корзину — после переноса
   * правила со страницы заметки (M9.1, правила проекта §10.3). */
  export type TreeRefresh = { user: string; spaces: string[] };
</script>

<script lang="ts">
  import { tick, untrack, type Component } from 'svelte';
  import ContextMenu, { type MenuItem } from './ContextMenu.svelte';
  import Prompt, { type Ask } from './Prompt.svelte';
  import { askProjectTrash, watchProjects } from '../lib/projectTrash';
  import {
    ApiError,
    createNode,
    deleteNode,
    exportProbe,
    exportUrl,
    listChildren,
    listSpaces,
    listTrash,
    messageOf,
    moveNode,
    restoreNode,
    rulesHeavyText,
    rulesSettingsHref,
    onRulesSettingsChanged,
    projectRulesHeavyText,
    rulesStatus,
    spaceMatches,
    spaceRef,
    type NodeKind,
    type RulesStatus,
    type Space,
    type User,
  } from '../lib/api';
  import { JOURNAL_TITLE, journalsOf } from '../lib/journals';
  import { go, href, routeUser, type Journal, type Route } from '../lib/router';
  import { NOTES_HINT, countDescription, countHint, formatCount, notesLabel, openLabel } from '../lib/counts';
  import { counts, proposalCounts } from '../lib/counts.svelte';
  import IndexBadge from './IndexBadge.svelte';
  import LazyFail from './LazyFail.svelte';
  import { viewport } from '../lib/viewport.svelte';
  import { canWrite, spaceRights } from '../lib/spaceAccess.svelte';
  import { hasFeature } from '../lib/features.svelte';
  import { PROJECT_RULES_DIR, isProjectRulePath, rootWithoutRules } from '../lib/projectRules';

  interface Props {
    /** Пользователи; свой — первым. */
    users: User[];
    ownId: string;
    onproject?: (user:string, space:Space)=>void;
    admin?: boolean;
    /** Заголовок корня: «Пользователи» у администратора, у пользователя — его память. */
    heading?: string;
    route: Route;
    reveal: Reveal | null;
    /** Изменение со страницы заметки: перечитать пространства и корзину. */
    refresh?: TreeRefresh | null;
    onchange: (c: TreeChange) => void;
    onexpired: () => void;
  }

  let { users, ownId, onproject, admin = false, heading = 'Пользователи', route, reveal, refresh = null, onchange, onexpired }: Props = $props();
  const searchCache = {history:new Map<string, unknown>(), withoutHuman:new Set<string>()};
  export function newNote(uid: string,space: Space) {
    askCreate({uid,space,node:null},'','note');
  }
  export function openSearch(user:string, project?:Space, journal=false, initial=''){
    dialogScope = {user,project,journal,initial};
  }
  let dialogScope = $state<{ user: string; project?: Space; journal?: boolean; initial?:string } | null>(null);

  // Ключи состояния: `u|<user>` — пространства пользователя, `sol|<user>` — группа решений,
  // `s|<user>|<ref>` — корень пространства, `n|<user>|<ref>|<path>` — папка, `t|<user>` — корзина.
  const kUser = (u: string) => `u|${u}`;
  const kSol = (u: string) => `sol|${u}`;
  const kSpace = (u: string, ref: string) => `s|${u}|${ref}`;
  const kNode = (u: string, ref: string, path: string) => `n|${u}|${ref}|${path}`;
  const kTrash = (u: string) => `t|${u}`;

  let open = $state<Record<string, boolean>>({});
  let spaces = $state<Record<string, Space[]>>({});
  /** Ожидающие запросы доступа к решениям пользователя. */
  let pending = $state<Record<string, number>>({});
  let kids = $state<Record<string, NodeInfo[]>>({});
  let trash = $state<Record<string, NodeInfo[]>>({});
  let busy = $state<Record<string, boolean>>({});
  let errs = $state<Record<string, string>>({});
  /** Rules пользователя (`rules_heavy` — плашка у пространства Rules, M6 §8). */
  let rules = $state<Record<string, RulesStatus | null>>({});
  /** Правила проекта решений (`rules.project`; плашка у строки «Rules» решения, M9.1 §10.1); ключ
   * — `kProj`, нет ключа — не загружены. */
  let projRules = $state<Record<string, RulesStatus | null>>({});
  const kProj = (u: string, guid: string) => `${u}|${guid}`;

  /** Открытых кандидатов в Rules своего пользователя (кэш `proposals/counts`, общий с шапкой). */
  const candidatesOf = (uid: string): number => (uid === ownId ? (proposalCounts.get(uid, 'rules')?.rules ?? 0) : 0);

  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let ask = $state<Ask | null>(null);

  const FIXED_ORDER = ['rules', 'human', 'knowledge'];
  const fixedSpaces = (list: Space[]) =>
    list
      .filter((s) => s.kind !== 'solution')
      .sort((a, b) => FIXED_ORDER.indexOf(a.kind) - FIXED_ORDER.indexOf(b.kind));
  const solutions = (list: Space[]) =>
    list.filter((s) => s.kind === 'solution').sort((a, b) => a.name.localeCompare(b.name));

  const parentPath = (p: string) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
  const lastSegment = (p: string) => p.slice(p.lastIndexOf('/') + 1);

  /** Пользователь корзины — тот, в чьём контексте открыт интерфейс. */
  let trashUser = $derived(routeUser(route) ?? ownId);
  let trashUserName = $derived(users.find((u) => u.id === trashUser)?.name ?? '');

  function fail(key: string, e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    errs[key] = messageOf(e);
  }

  /** Запуск действия из окна: потеря сессии — на экран входа, остальное — текстом в окне. */
  async function guarded(fn: () => Promise<void>) {
    try {
      await fn();
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      throw e;
    }
  }

  async function loadSpaces(uid: string, force = false) {
    const k = kUser(uid);
    if (spaces[uid] && !force) return;
    busy[k] = true;
    delete errs[k];
    try {
      const r = await listSpaces(uid);
      spaceRights.remember(uid, r);
      spaces[uid] = r.spaces;
      pending[uid] = r.access_requests_pending ?? 0;
      void loadRules(uid);
    } catch (e) {
      fail(k, e);
    } finally {
      busy[k] = false;
    }
  }

  $effect(() => watchProjects((uid, guid, restored) => {
    if (!restored) {
      spaces[uid] = (spaces[uid] ?? []).filter((s) => s.agent_solution_id !== guid);
      if ('space' in route && route.space === guid) go({ name: admin ? 'solutions' : 'mysolutions' });
    }
    if (open[kUser(uid)] || spaces[uid]) void loadSpaces(uid, true);
  }));

  /** Rules пользователя для плашки `rules_heavy`; сбой (старый сервер без `only=rules`) — без
   * плашки: дерево от неё не зависит. */
  async function loadRules(uid: string) {
    try {
      rules[uid] = (await rulesStatus(uid)).rules;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      rules[uid] = null;
    }
  }

  /** Правила проекта решения `guid` для плашки «много правил» строки «Rules»; сбой — без плашки. */
  async function loadProjectRules(uid: string, guid: string) {
    const k = kProj(uid, guid);
    projRules[k] ??= null;
    try {
      projRules[k] = (await rulesStatus(uid, guid)).rules?.project ?? null;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      projRules[k] = null;
    }
  }

  async function loadKids(uid: string, ref: string, path: string) {
    const k = path ? kNode(uid, ref, path) : kSpace(uid, ref);
    busy[k] = true;
    delete errs[k];
    try {
      kids[k] = (await listChildren(uid, ref, path)).items;
    } catch (e) {
      // папки `rules` решения нет (M9.1 §10.1): правил проекта нет — «Пусто», не ошибка; у старого
      // сервера (без признака `project_rules`) `rules` — обычная папка, её 404 — ошибка
      const none =
        hasFeature('project_rules') &&
        path === PROJECT_RULES_DIR &&
        e instanceof ApiError &&
        e.status === 404 &&
        spaces[uid]?.some((s) => s.kind === 'solution' && spaceRef(s) === ref);
      if (none) kids[k] = [];
      else fail(k, e);
    } finally {
      busy[k] = false;
    }
  }

  async function loadTrash(uid: string) {
    const k = kTrash(uid);
    busy[k] = true;
    delete errs[k];
    try {
      trash[uid] = (await listTrash(uid)).items;
    } catch (e) {
      fail(k, e);
    } finally {
      busy[k] = false;
    }
  }

  async function toggle(key: string, load: () => Promise<void>, loaded: boolean) {
    open[key] = !open[key];
    if (open[key] && !loaded) await load();
  }

  /** Раскрытие и сворачивание пространства; раскрытие перечитывает числа разделов (§5.3 п. 3):
   * запись агента видна без перезагрузки страницы. */
  function toggleSpace(uid: string, ref: string) {
    const k = kSpace(uid, ref);
    void toggle(k, () => loadKids(uid, ref, ''), !!kids[k]);
    if (open[k]) {
      counts.invalidate(uid, ref);
      // и плашку правил проекта решения (её загрузит эффект ниже)
      delete projRules[kProj(uid, ref)];
    }
  }

  /** Id описания числа в дереве (`aria-describedby`): пользователь, пространство, журнал. */
  const countId = (uid: string, ref: string, j = '') => `tree-count-${uid}-${ref}${j ? `-${j}` : ''}`;

  /** Перечитывает раскрытые уровни пространства после изменения; `paths` — изменённые узлы (нет —
   * неизвестно какие). */
  async function refreshSpace(uid: string, ref: string, paths?: string[]) {
    const root = kSpace(uid, ref);
    const prefix = `n|${uid}|${ref}|`;
    const loads: Promise<void>[] = [];
    for (const k of Object.keys(kids)) {
      if (k === root || k.startsWith(prefix)) delete kids[k];
    }
    if (open[root]) loads.push(loadKids(uid, ref, ''));
    for (const k of Object.keys(open)) {
      if (open[k] && k.startsWith(prefix)) loads.push(loadKids(uid, ref, k.slice(prefix.length)));
    }
    // создание, перемещение, удаление и восстановление в Rules меняют плашку `rules_heavy`
    if (spaces[uid]?.some((s) => s.kind === 'rules' && spaceRef(s) === ref)) loads.push(loadRules(uid));
    // запись в `rules/…` решения — плашку его правил проекта (M9.1 §10.1)
    if (kProj(uid, ref) in projRules && (!paths || paths.some(isProjectRulePath))) loads.push(loadProjectRules(uid, ref));
    await Promise.all(loads);
  }

  async function refreshTrash(uid: string) {
    if (open[kTrash(uid)]) await loadTrash(uid);
    else delete trash[uid];
  }

  // Пороги Rules сменили («Подключение агента») — плашки перечитываются (и правил проекта: порог
  // общий, считается отдельно).
  $effect(() =>
    onRulesSettingsChanged(() => {
      for (const uid of Object.keys(rules)) void loadRules(uid);
      for (const k of Object.keys(projRules)) {
        const [uid, guid] = k.split('|');
        void loadProjectRules(uid, guid);
      }
    }),
  );

  // Плашка правил проекта (M9.1 §10.1): статус раскрытого решения — у сервера с правилами проекта;
  // без признака запросов нет.
  $effect(() => {
    if (!hasFeature('project_rules')) return;
    for (const [uid, list] of Object.entries(spaces)) {
      for (const s of list) {
        const guid = s.kind === 'solution' ? s.agent_solution_id : null;
        if (guid && open[kSpace(uid, guid)])
          untrack(() => {
            if (!(kProj(uid, guid) in projRules)) void loadProjectRules(uid, guid);
          });
      }
    }
  });

  // Перенос правила со страницы заметки (M9.1 §10.3): оба пространства и корзина перечитываются.
  $effect(() => {
    const r = refresh;
    if (r) untrack(() => void refreshFrom(r));
  });

  async function refreshFrom(r: TreeRefresh) {
    const list = (spaces[r.user] ?? []).filter((s) => r.spaces.includes(s.id));
    await Promise.all([...list.map((s) => refreshSpace(r.user, spaceRef(s))), refreshTrash(r.user)]);
  }

  // Свой пользователь раскрыт сразу.
  $effect(() => {
    const own = ownId;
    untrack(() => {
      if (open[kUser(own)] === undefined) {
        open[kUser(own)] = true;
        loadSpaces(own);
      }
    });
  });

  // Раскрытие предков открытого документа.
  $effect(() => {
    const r = reveal;
    if (r) untrack(() => doReveal(r));
  });

  async function doReveal(r: Reveal) {
    open[kUser(r.user)] = true;
    await loadSpaces(r.user);
    const s = spaces[r.user]?.find((x) => spaceMatches(x, r.space));
    if (!s) return;
    const ref = spaceRef(s);
    if (s.kind === 'solution') open[kSol(r.user)] = true;
    open[kSpace(r.user, ref)] = true;
    if (!kids[kSpace(r.user, ref)]) await loadKids(r.user, ref, '');
    const segs = r.path.split('/');
    for (let i = 1; i < segs.length; i++) {
      const p = segs.slice(0, i).join('/');
      const k = kNode(r.user, ref, p);
      open[k] = true;
      if (!kids[k]) await loadKids(r.user, ref, p);
    }
    await tick();
    document
      .querySelector('.tree [aria-current="page"]')
      ?.scrollIntoView({ block: 'nearest' });
  }

  // ---- контекстное меню и действия ----

  /** Цель меню: узел пространства, корень (`node: null`) или строка «Rules» решения (`rules`). */
  type Target = { uid: string; space: Space; node: NodeInfo | null; rules?: boolean };

  // признаки сервера (M8.6): пункты «Импорт…» и «Экспорт…» — только у сервера, который их умеет;
  // `/health` — при показе дерева, к первому меню ответ уже есть
  void hasFeature('doc_import');

  function itemsFor(t: Target): MenuItem[] {
    // строка «Rules» решения (M9.1 §10.1): «Новое правило» — `rules/<имя>`, папку заводит сервер; у
    // участника `ro` меню нет
    if (t.rules) {
      return canWrite(t.uid, spaceRef(t.space))
        ? [{ label: 'Новое правило', action: () => askCreate(t, PROJECT_RULES_DIR, 'note', 'Новое правило') }]
        : [];
    }
    const base = t.node ? (t.node.kind === 'folder' ? t.node.path : parentPath(t.node.path)) : '';
    const node = t.node;
    // экспорт заметки (M8.6) — чтение: есть и у участника `ro`
    const exp: MenuItem[] =
      node?.kind === 'note' && hasFeature('note_export')
        ? [{ label: 'Экспорт…', action: () => void openDialog(t, () => import('./NoteExportDialog.svelte'), { node: node.id, path: node.path }) }]
        : [];
    // участник `ro` (M7.7 §13.6): без записи — у пространства только «Экспорт (.zip)», у заметки —
    // «Экспорт…», у папки меню нет
    if (!canWrite(t.uid, spaceRef(t.space))) {
      return node ? exp : [{ label: 'Экспорт (.zip)', action: () => void exportSpace(t) }];
    }
    const items: MenuItem[] = [
      { label: 'Новая заметка', action: () => askCreate(t, base, 'note') },
      { label: 'Новая папка', action: () => askCreate(t, base, 'folder') },
    ];
    // импорт документов (M8.6 §1): у папки — в неё, у заметки — в её папку, у корня — в корень;
    // право — как у «Новая заметка»
    const imp: MenuItem[] = hasFeature('doc_import') ? [{ label: 'Импорт…', action: () => openDocImport(t, base) }] : [];
    if (node) {
      items.push(
        { label: 'Переименовать/переместить', action: () => askMove(t, node) },
        ...imp,
        ...exp,
        { label: 'Удалить', danger: true, action: () => askDelete(t, node) },
      );
    } else {
      items.push(...imp, { label: 'Экспорт (.zip)', action: () => void exportSpace(t) });
      // импорт архива (§5.7 п. 1): свои пространства, у администратора — любого пользователя; в
      // решение у участника — нет (сервер ответил бы 403: импорт пишет от имени владельца базы)
      if (t.space.role !== 'member') items.push({ label: 'Импорт архива (.zip)…', action: () => openImport(t) });
      const guid = t.space.agent_solution_id;
      if (guid && t.space.kind === 'solution' && t.space.role !== 'member' && hasFeature('solution_trash')) {
        items.push({
          label: 'Удалить проект…',
          danger: true,
          action: () => {
            ask = askProjectTrash(t.uid, guid, t.space.id, t.space.name, false);
          },
        });
      }
    }
    return items;
  }

  // ---- окна пунктов меню — ленивые чанки: импорт архива `ImportDialog` (M7.2, §5.7), импорт
  // документов `DocImportDialog` и экспорт заметки `NoteExportDialog` (M8.6) ----

  /** Открытое окно: компонент и его свойства. */
  let dialog = $state.raw<{ c: Component<any>; props: Record<string, unknown> } | null>(null);
  /** Чанк окна не загрузился: текст под строкой пространства (`LazyFail`, §5.1 п. 9). */
  let importFail = $state<{ key: string; error: unknown } | null>(null);
  /** Итог закрытого окна (отправка прервана) — строкой под пространством до следующего импорта. */
  let importNote = $state<{ key: string; text: string } | null>(null);
  const kImport = (u: string, ref: string) => `i|${u}|${ref}`;

  /** Окно `load` для пространства цели; общие свойства — пользователь, пространство, закрытие. */
  async function openDialog(t: Target, load: () => Promise<{ default: Component<any> }>, props: Record<string, unknown>) {
    const ref = spaceRef(t.space);
    importFail = null;
    importNote = null;
    try {
      const c = (await load()).default;
      dialog = {
        c,
        props: {
          user: t.uid,
          space: ref,
          spaceName: t.space.name,
          userName: t.uid === ownId ? '' : (users.find((u) => u.id === t.uid)?.name ?? t.uid),
          onclose: () => (dialog = null),
          onexpired,
          ...props,
        },
      };
    } catch (e) {
      importFail = { key: kImport(t.uid, ref), error: e };
    }
  }

  function openImport(t: Target) {
    const ref = spaceRef(t.space);
    // итог без `dry_run`: заметки и вложенные уровни пространства перечитываются; числа разделов
    // помечает устаревшими `importJob` (api.ts)
    void openDialog(t, () => import('./ImportDialog.svelte'), {
      onclose: (note?: string) => {
        if (note) importNote = { key: kImport(t.uid, ref), text: note };
        dialog = null;
      },
      ondone: () => void refreshSpace(t.uid, ref),
    });
  }

  /** Импорт документов в папку `folder`: заметки созданы — папка раскрыта, уровни перечитаны. */
  function openDocImport(t: Target, folder: string) {
    const ref = spaceRef(t.space);
    void openDialog(t, () => import('./DocImportDialog.svelte'), {
      folder,
      ondone: () => {
        open[kSpace(t.uid, ref)] = true;
        for (let p = folder; p; p = parentPath(p)) open[kNode(t.uid, ref, p)] = true;
        void refreshSpace(t.uid, ref, [folder]);
      },
    });
  }

  const kExport = (u: string, ref: string) => `x|${u}|${ref}`;

  /** Экспорт пространства: проверка (права, занятость сервера) с ошибкой текстом под строкой
   * пространства, затем скачивание по ссылке — архив идёт браузером на диск, не в память. */
  async function exportSpace(t: Target) {
    const ref = spaceRef(t.space);
    const k = kExport(t.uid, ref);
    delete errs[k];
    try {
      await exportProbe(t.uid, ref);
      download(exportUrl(t.uid, ref));
    } catch (e) {
      fail(k, e);
    }
  }

  /** Скачивание по ссылке (архив экспорта): имя файла даёт `Content-Disposition` сервера. */
  function download(url: string) {
    const a = document.createElement('a');
    a.href = url;
    a.download = '';
    document.body.append(a);
    a.click();
    a.remove();
  }

  function menuAt(e: MouseEvent, t: Target) {
    const items = itemsFor(t);
    // действий нет (узел пространства участника `ro`) — меню браузера, как вне дерева
    if (!items.length) return;
    e.preventDefault();
    e.stopPropagation();
    menu = { x: e.clientX, y: e.clientY, items };
  }

  function menuBelow(e: MouseEvent, t: Target) {
    e.stopPropagation();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = { x: r.left, y: r.bottom + 2, items: itemsFor(t) };
  }

  function askCreate(t: Target, base: string, kind: NodeKind, title = kind === 'note' ? 'Новая заметка' : 'Новая папка') {
    const ref = spaceRef(t.space);
    const where = base ? `${t.space.name} / ${base}` : t.space.name;
    ask = {
      title,
      message: `В «${where}». Через «/» можно указать вложенный путь.`,
      label: 'Имя',
      placeholder: kind === 'note' ? 'Например, Установка' : 'Например, Инструменты',
      confirm: 'Создать',
      run: (name) =>
        guarded(async () => {
          const path = base ? `${base}/${name}` : name;
          const n = await createNode(t.uid, {
            space: ref,
            path,
            kind,
            content: kind === 'note' ? `# ${lastSegment(name)}\n` : undefined,
          });
          open[kSpace(t.uid, ref)] = true;
          for (let p = parentPath(n.path); p; p = parentPath(p)) open[kNode(t.uid, ref, p)] = true;
          if (kind === 'folder') open[kNode(t.uid, ref, n.path)] = true;
          await refreshSpace(t.uid, ref, [n.path]);
          if (kind === 'note') go({ name: 'node', user: t.uid, space: ref, node: n.id, anchor: null });
        }),
    };
  }

  function askMove(t: Target, node: NodeInfo) {
    const ref = spaceRef(t.space);
    ask = {
      title: 'Переименовать или переместить',
      message: `Новый путь в пространстве «${t.space.name}».`,
      label: 'Путь',
      value: node.path,
      confirm: 'Сохранить',
      run: (path) =>
        guarded(async () => {
          if (path === node.path) return;
          const moved = await moveNode(t.uid, node.id, path);
          for (let p = parentPath(moved.path); p; p = parentPath(p)) open[kNode(t.uid, ref, p)] = true;
          await refreshSpace(t.uid, ref, [node.path, moved.path]);
          onchange({ kind: 'moved', user: t.uid, node: moved });
        }),
    };
  }

  function askDelete(t: Target, node: NodeInfo) {
    const ref = spaceRef(t.space);
    const what = node.kind === 'folder' ? 'Папка вместе с содержимым' : 'Заметка';
    ask = {
      title: 'Удалить?',
      message: `${what} «${node.path}» будет перемещена в корзину; её можно восстановить.`,
      confirm: 'Удалить',
      danger: true,
      run: () =>
        guarded(async () => {
          await deleteNode(t.uid, node.id);
          await refreshSpace(t.uid, ref, [node.path]);
          await refreshTrash(t.uid);
          onchange({ kind: 'removed', user: t.uid, node });
        }),
    };
  }

  async function restore(uid: string, node: NodeInfo) {
    const k = kTrash(uid);
    delete errs[k];
    try {
      const n = await restoreNode(uid, node.id);
      await loadTrash(uid);
      await loadSpaces(uid);
      const s = spaces[uid]?.find((x) => x.id === n.space_id);
      if (s) await refreshSpace(uid, spaceRef(s), [n.path]);
      onchange({ kind: 'restored', user: uid, node: n });
    } catch (e) {
      fail(k, e);
    }
  }

  const spaceName = (uid: string, id: string) =>
    spaces[uid]?.find((s) => s.id === id)?.name ?? '';

  const fmtTime = (ts: string | null) => (ts ? localTime(ts) : '');

  const isSelected = (uid: string, id: string) =>
    route.name === 'node' && route.user === uid && route.node === id;

  const isJournal = (uid: string, ref: string, j: Journal) =>
    route.name === 'journal' && route.user === uid && route.space === ref && route.journal === j;

  /** Метка роли решения: своё (общее — с участниками) или чужое с режимом и владельцем. */
  function roleTags(s: Space): { text: string; title: string }[] {
    if (s.kind !== 'solution') return [];
    if (s.role === 'team') {
      return [{ text: s.team_role === 'moderate' ? 'модерируете' : s.team_role === 'write' ? 'предлагаете' : 'читаете', title: 'Ваша роль в общей памяти команды' }];
    }
    if (s.role === 'member') {
      const owner = s.owner?.name ?? s.owner?.id ?? '?';
      const access = s.access ?? '?';
      return [{ text: `участник ${access} · ${owner}`, title: `Чужое решение: владелец ${owner}, доступ ${access}` }];
    }
    const tags = [{ text: 'владелец', title: 'Своё решение' }];
    if (s.shared) tags.push({ text: 'общее', title: 'У решения есть одобренные участники' });
    return tags;
  }
</script>

{#snippet chevron(isOpen: boolean)}
  <svg class="chev" class:open={isOpen} viewBox="0 0 16 16" aria-hidden="true">
    <path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
  </svg>
{/snippet}

{#snippet icon(kind: string)}
  <svg class="ico" viewBox="0 0 16 16" aria-hidden="true">
    {#if kind === 'folder'}
      <path d="M1.5 4.5a1 1 0 0 1 1-1h3.6l1.4 1.5h6a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z" fill="none" stroke="currentColor" stroke-width="1.2" />
    {:else if kind === 'note'}
      <path d="M3.5 1.5h6l3 3v10h-9z M9.5 1.5v3h3 M5.5 8h5 M5.5 10.5h5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'user'}
      <circle cx="8" cy="5.5" r="2.8" fill="none" stroke="currentColor" stroke-width="1.2" />
      <path d="M2.5 14c.6-3 2.8-4.5 5.5-4.5s4.9 1.5 5.5 4.5" fill="none" stroke="currentColor" stroke-width="1.2" />
    {:else if kind === 'trash'}
      <path d="M2.5 4h11 M6 4V2.5h4V4 M4 4l.7 10h6.6L12 4" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'chats'}
      <path d="M2 2.5h12v8H8L4 14v-3.5H2z M5 5.5h6 M5 8h4" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'solutions'}
      <path d="M2 3.5h5v4H2z M9 3.5h5v4H9z M2 9.5h5v4H2z M9 9.5h5v4H9z" fill="none" stroke="currentColor" stroke-width="1.2" />
    {:else if kind === 'human'}
      <path d="M8 14s-5.5-3.2-5.5-7.2A3 3 0 0 1 8 5a3 3 0 0 1 5.5 1.8C13.5 10.8 8 14 8 14z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'j-changelog'}
      <path d="M3 3.5h10 M3 6.5h10 M3 9.5h7 M3 12.5h5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" />
    {:else if kind === 'j-releases'}
      <path d="M2.5 8.2L8 2.5h5.5V8L8 13.5z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" /><circle cx="10.6" cy="5.4" r="1" fill="currentColor" />
    {:else if kind === 'j-reports'}
      <path d="M3 2.5h10v11H3z M5.5 11V8.5 M8 11V5.5 M10.5 11V7.5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round" />
    {:else if kind === 'j-code'}
      <path d="M5.5 4.5L2 8l3.5 3.5 M10.5 4.5L14 8l-3.5 3.5 M9 3l-2 10" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" />
    {:else if kind === 'j-insights'}
      <path d="M8 1.8a4.2 4.2 0 0 0-2.4 7.6V11h4.8V9.4A4.2 4.2 0 0 0 8 1.8z M6 13.3h4" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round" />
    {:else if kind === 'j-glossary'}
      <path d="M3.5 2.5h8a1 1 0 0 1 1 1v9.5h-8a1 1 0 0 1-1-1z M5.5 5.5h4 M5.5 8h4" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round" />
    {:else if kind === 'j-tasks'}
      <path d="M2.5 4l1.4 1.4L6 3.3 M2.5 9l1.4 1.4L6 8.3 M8 4.5h5.5 M8 9.5h5.5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" />
    {:else if kind === 'j-ideas'}
      <path d="M8 2.2l1.6 3.4 3.7.5-2.7 2.6.7 3.7L8 10.6l-3.3 1.8.7-3.7-2.7-2.6 3.7-.5z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'j-questions'}
      <path d="M5.8 5.6a2.3 2.3 0 1 1 3.2 2.1c-.7.3-1 .8-1 1.5 M8 12.2v.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
    {:else if kind === 'j-vault'}
      <path d="M3.5 7h9v6.5h-9z M5.5 7V5a2.5 2.5 0 0 1 5 0v2" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {:else if kind === 'rules'}
      <path d="M3 2.5h10v11H3z M5.5 5.5h5 M5.5 8h5 M5.5 10.5h3" fill="none" stroke="currentColor" stroke-width="1.2" />
    {:else}
      <path d="M8 1.8l5.5 3v6.4L8 14.2l-5.5-3V4.8z M2.5 4.8L8 8l5.5-3.2 M8 8v6.2" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
    {/if}
  </svg>
{/snippet}

{#snippet status(key: string)}
  {#if busy[key]}<div class="tree-note muted">Загрузка…</div>{/if}
  {#if errs[key]}<div class="tree-note error" role="alert">{errs[key]}</div>{/if}
{/snippet}

{#snippet nodeList(uid: string, space: Space, key: string, depth: number)}
  <!-- корень решения — без папки `rules`: она строкой «Rules» решения (M9.1 §10.1) -->
  {@const list = kids[key] && space.kind === 'solution' && key.startsWith('s|') && hasFeature('project_rules') ? rootWithoutRules(kids[key]) : kids[key]}
  {@render status(key)}
  {#if list?.length === 0}
    <div class="tree-note muted" style:--depth={depth}>Пусто</div>
  {/if}
  <ul>
    {#each list ?? [] as n (n.id)}
      {@const ref = spaceRef(space)}
      {@const k = kNode(uid, ref, n.path)}
      {@const expandable = n.kind === 'folder' || n.has_children}
      {@const target = { uid, space, node: n }}
      <li>
        <div
          class="tree-row"
          class:selected={isSelected(uid, n.id)}
          style:--depth={depth}
          oncontextmenu={(e) => menuAt(e, target)}
          role="presentation"
        >
          {#if expandable}
            <button
              type="button"
              class="twisty"
              aria-expanded={!!open[k]}
              aria-label={open[k] ? `Свернуть ${n.name}` : `Развернуть ${n.name}`}
              onclick={() => toggle(k, () => loadKids(uid, ref, n.path), !!kids[k])}
            >
              {@render chevron(!!open[k])}
            </button>
          {:else}
            <span class="twisty"></span>
          {/if}
          {#if n.kind === 'note'}
            <a
              class="label"
              href={href({ name: 'node', user: uid, space: ref, node: n.id, anchor: null })}
              aria-current={isSelected(uid, n.id) ? 'page' : undefined}
              title={n.path}
            >
              {@render icon('note')}<span class="name">{n.name}</span>
            </a>
            <IndexBadge state={n.index_state} />
          {:else}
            <button
              type="button"
              class="label"
              title={n.path}
              onclick={() => toggle(k, () => loadKids(uid, ref, n.path), !!kids[k])}
            >
              {@render icon('folder')}<span class="name">{n.name}</span>
            </button>
          {/if}
          {#if canWrite(uid, ref) || (n.kind === 'note' && hasFeature('note_export'))}
            <button type="button" class="more" aria-label="Действия: {n.name}" onclick={(e) => menuBelow(e, target)}>⋯</button>
          {/if}
        </div>
        {#if expandable && open[k]}
          {@render nodeList(uid, space, k, depth + 1)}
        {/if}
      </li>
    {/each}
  </ul>
{/snippet}

<!-- бейджи-ссылки дерева: «кандидаты: N» у своих Rules (M7.3 §6.7 п. 5; число — кэш «Кандидаты N»
     шапки) и «запросы: N» у решений. Плашка всегда компактная; на касании ссылка — своей строкой
     под именем и с целью 44 px (прозрачная ссылка вокруг плашки): в строке высокий бейдж сжимал имя
     — «Rules» до «R» (ревью r1 задачи 8, I3) -->
{#snippet candidatesBadge(uid: string)}
  {@const pc = candidatesOf(uid)}
  {#if pc > 0}
    <a class="badge-link" href={href({ name: 'proposals', proposal: null })} title="Кандидаты в Rules ждут решения"
      ><span class="tag pending">кандидаты: {formatCount(pc)}</span></a
    >
  {/if}
{/snippet}

{#snippet requestsBadge(uid: string)}
  <a class="badge-link" href={href({ name: 'solutions' })} title="Запросы доступа к решениям ждут решения"
    ><span class="tag pending">запросы: {pending[uid]}</span></a
  >
{/snippet}

<!-- строка «Rules» решения (M9.1, правила проекта §10.1): правила проекта — узлы под `rules`,
     первым пунктом под решением, своим и чужим; папки нет — «Пусто»; меню — «Новое правило» при праве
     записи; плашка «много правил» — по `rules.project` статуса решения -->
{#snippet projectRules(uid: string, s: Space, depth: number)}
  {@const ref = spaceRef(s)}
  {@const k = kNode(uid, ref, PROJECT_RULES_DIR)}
  {@const pr = projRules[kProj(uid, ref)]}
  {@const target = { uid, space: s, node: null, rules: true }}
  <ul aria-label="Правила проекта: {s.name}">
    <li>
      <div class="tree-row" style:--depth={depth} oncontextmenu={(e) => menuAt(e, target)} role="presentation">
        <button
          type="button"
          class="twisty"
          aria-expanded={!!open[k]}
          aria-label={open[k] ? 'Свернуть Rules' : 'Развернуть Rules'}
          onclick={() => toggle(k, () => loadKids(uid, ref, PROJECT_RULES_DIR), !!kids[k])}
        >
          {@render chevron(!!open[k])}
        </button>
        <button
          type="button"
          class="label"
          title="Правила проекта: в начале каждой сессии этого проекта"
          onclick={() => toggle(k, () => loadKids(uid, ref, PROJECT_RULES_DIR), !!kids[k])}
        >
          {@render icon('rules')}<span class="name">Rules</span>
          {#if pr?.warning === 'rules_heavy'}<span class="tag heavy" title={projectRulesHeavyText(pr)}>много правил</span>{/if}
        </button>
        {#if canWrite(uid, ref)}
          <button type="button" class="more" aria-label="Действия: Rules {s.name}" onclick={(e) => menuBelow(e, target)}>⋯</button>
        {/if}
      </div>
      {#if open[k]}
        {#if pr?.warning === 'rules_heavy'}
          <div class="tree-note heavy" role="note" style:--depth={depth + 1}>
            {projectRulesHeavyText(pr)} <a href={rulesSettingsHref(uid === ownId ? null : uid)}>Настройки</a>
          </div>
        {/if}
        {@render nodeList(uid, s, k, depth + 1)}
      {/if}
    </li>
  </ul>
{/snippet}

{#snippet searchRow(user: string, depth: number, project?: Space)}
  <div class="tree-row" style:--depth={depth}>
    <span class="twisty"></span>
    <button type="button" class="label memory-link" aria-haspopup="dialog"
      aria-label={project ? 'Поиск в проекте' + ' · ' + project.name : 'Поиск по всей памяти'}
      onclick={() => (dialogScope = { user, project })}>
      <svg class="ico" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
        stroke-width="2" stroke-linecap="round" aria-hidden="true">
        <circle cx="10.5" cy="10.5" r="7" /><path d="m16 16 5 5" />
      </svg>
      <span class="name">Поиск</span>
    </button>
  </div>
{/snippet}

{#snippet spaceRow(uid: string, s: Space, depth: number)}
  {@const ref = spaceRef(s)}
  {@const k = kSpace(uid, ref)}
  {@const target = { uid, space: s, node: null }}
  {@const c = counts.get(uid, ref, !!open[k])}
  <!-- числа разделов (§5.3 п. 2): свёрнутое пространство — уже загруженные, раскрытое — загружает;
       число — отдельный элемент вне имени кнопки и ссылки, для чтения с экрана — описание (N3) -->
  <li>
    <div class="tree-row space" style:--depth={depth} oncontextmenu={(e) => menuAt(e, target)} role="presentation">
      <button
        type="button"
        class="twisty"
        aria-expanded={!!open[k]}
        aria-label={open[k] ? `Свернуть ${s.name}` : `Развернуть ${s.name}`}
        onclick={() => toggleSpace(uid, ref)}
      >
        {@render chevron(!!open[k])}
      </button>
      <button
        type="button"
        class="label"
        aria-describedby={c ? countId(uid, ref) : undefined}
        onclick={() => {
          toggleSpace(uid, ref);
          if(open[k] && s.kind==='solution') onproject?.(uid,s);
        }}
      >
        {@render icon(s.kind)}<span class="name">{s.name}</span>
        {#each roleTags(s) as t (t.text)}<span class="tag role" title={t.title}>{t.text}</span>{/each}
        {#if s.kind === 'rules' && rules[uid]?.warning === 'rules_heavy'}
          <span class="tag heavy" title={rulesHeavyText(rules[uid]!)}>много правил</span>
        {/if}
      </button>
      {#if s.kind === 'rules' && uid === ownId && !viewport.coarse}
        {@render candidatesBadge(uid)}
      {/if}
      {#if c}
        <span class="num" class:zero={c.notes === 0} data-count="notes" aria-hidden="true" title={NOTES_HINT}>{formatCount(c.notes)}</span>
        <span id={countId(uid, ref)} hidden>{notesLabel(c.notes)}</span>
      {/if}
      <button type="button" class="more" aria-label="Действия: {s.name}" onclick={(e) => menuBelow(e, target)}>⋯</button>
    </div>
    {#if s.kind === 'rules' && uid === ownId && viewport.coarse && candidatesOf(uid) > 0}
      <!-- касание: бейдж — своей строкой под именем (в строке он сжимал «Rules» до «R», ревью
           r1) -->
      <div class="tree-badges" style:--depth={depth}>{@render candidatesBadge(uid)}</div>
    {/if}
    {@render status(kExport(uid, ref))}
    {#if importNote?.key === kImport(uid, ref)}
      <div class="tree-note muted" role="status" style:--depth={depth}>{importNote.text}</div>
    {/if}
    {#if importFail?.key === kImport(uid, ref)}
      <div class="tree-note" style:--depth={depth}>
        <LazyFail error={importFail.error} label="Окно не загрузилось">
          <button type="button" onclick={() => (importFail = null)}>Закрыть</button>
        </LazyFail>
      </div>
    {/if}
    {#if open[k]}
      {@const js = journalsOf(s.kind)}
      {#if s.kind === 'solution'}
        {@render searchRow(uid, depth + 1, s)}
        {#if uid === ownId && s.agent_solution_id}
          <div class="tree-row" style:--depth={depth + 1}>
            <span class="twisty"></span>
            <button type="button" class="label memory-link" aria-haspopup="dialog"
              aria-label={'В работе' + ' · ' + s.name} onclick={() => (dialogScope = { user: uid, project: s, journal: true })}>
              {@render icon('j-tasks')}
              <span class="name">В работе</span>
            </button>
          </div>
        {/if}
      {/if}
      {#if s.kind === 'rules' && rules[uid]?.warning === 'rules_heavy'}
        <div class="tree-note heavy" role="note" style:--depth={depth + 1}>
          {rulesHeavyText(rules[uid]!)} <a href={rulesSettingsHref(uid === ownId ? null : uid)}>Настройки</a>
        </div>
      {/if}
      {#if s.kind === 'solution' && hasFeature('project_rules')}
        {@render projectRules(uid, s, depth + 1)}
      {/if}
      {#if js.length}
        <ul class="journals" aria-label="Журналы: {s.name}">
          {#each js as j (j)}
            {@const n = c?.journals[j]}
            {@const oq = j === 'questions' ? (c?.open.questions ?? 0) : 0}
            {@const steps = j === 'tasks' ? (c?.task_steps ?? 0) : 0}
            <li>
              <div class="tree-row" class:selected={isJournal(uid, ref, j)} style:--depth={depth + 1}>
                <span class="twisty"></span>
                <a
                  class="label journal"
                  href={href({ name: 'journal', user: uid, space: ref, journal: j, entry: null })}
                  aria-current={isJournal(uid, ref, j) ? 'page' : undefined}
                  aria-describedby={n !== undefined ? countId(uid, ref, j) : undefined}
                >
                  {@render icon(`j-${j}`)}<span class="name">{JOURNAL_TITLE[j]}</span>
                </a>
                {#if n !== undefined}
                  {#if oq > 0}<span class="tag open" aria-hidden="true">{openLabel(oq)}</span>{/if}
                  <span class="num" class:zero={n === 0} data-count={j} aria-hidden="true" title={countHint(j, n, steps)}>{formatCount(n)}</span>
                  <span id={countId(uid, ref, j)} hidden>{countDescription(j, n, oq, steps)}</span>
                {/if}
              </div>
            </li>
          {/each}
        </ul>
      {/if}
      {@render nodeList(uid, s, k, depth + 1)}
    {/if}
  </li>
{/snippet}

<nav class="tree" aria-label="Дерево заметок">
  <div class="tree-heading">{heading}</div>
  <ul>
    <li>{@render searchRow(ownId, 0)}</li>
    {#each users as u (u.id)}
      {@const k = kUser(u.id)}
      <li>
        <div class="tree-row user" style:--depth={0}>
          <button
            type="button"
            class="twisty"
            aria-expanded={!!open[k]}
            aria-label={open[k] ? `Свернуть ${u.name}` : `Развернуть ${u.name}`}
            onclick={() => toggle(k, () => loadSpaces(u.id), !!spaces[u.id])}
          >
            {@render chevron(!!open[k])}
          </button>
          <button type="button" class="label" onclick={() => toggle(k, () => loadSpaces(u.id), !!spaces[u.id])}>
            {@render icon('user')}<span class="name">{u.name}</span>
            {#if u.id === ownId}<span class="tag">вы</span>{/if}
            {#if u.disabled_at}<span class="tag">отключён</span>{/if}
          </button>
        </div>
        {#if open[k]}
          {@render status(k)}
          {#if spaces[u.id]}
            <ul>
              {#each fixedSpaces(spaces[u.id]) as s (s.id)}
                {@render spaceRow(u.id, s, 1)}
              {/each}
              <li>
                <div class="tree-row" style:--depth={1}>
                  <button
                    type="button"
                    class="twisty"
                    aria-expanded={!!open[kSol(u.id)]}
                    aria-label={open[kSol(u.id)] ? 'Свернуть Solutions' : 'Развернуть Solutions'}
                    onclick={() => (open[kSol(u.id)] = !open[kSol(u.id)])}
                  >
                    {@render chevron(!!open[kSol(u.id)])}
                  </button>
                  <button type="button" class="label" onclick={() => (open[kSol(u.id)] = !open[kSol(u.id)])}>
                    {@render icon('solutions')}<span class="name">Solutions</span>
                    <span class="count">{solutions(spaces[u.id]).length}</span>
                  </button>
                  {#if pending[u.id] && !viewport.coarse}{@render requestsBadge(u.id)}{/if}
                </div>
                {#if pending[u.id] && viewport.coarse}
                  <div class="tree-badges" style:--depth={1}>{@render requestsBadge(u.id)}</div>
                {/if}
                {#if open[kSol(u.id)]}
                  {#if solutions(spaces[u.id]).length === 0}
                    <div class="tree-note muted" style:--depth={2}>Решений пока нет</div>
                  {/if}
                  <ul>
                    {#each solutions(spaces[u.id]) as s (s.id)}
                      {@render spaceRow(u.id, s, 2)}
                    {/each}
                  </ul>
                {/if}
              </li>
              <li>
                <div class="tree-row" style:--depth={1}>
                  <button type="button" class="label" aria-expanded={!!open['chats:' + u.id]}
                    onclick={() => (open['chats:' + u.id] = !open['chats:' + u.id])}>
                    {@render chevron(!!open['chats:' + u.id])}
                    {@render icon('chats')}<span class="name">Чаты агентов</span>
                  </button>
                </div>
                {#if open['chats:' + u.id]}
                  {#await import('./AgentChats.svelte')}
                    <div class="tree-note muted" style:--depth={2}>Загрузка…</div>
                  {:then panel}
                    <panel.default user={u.id} {onexpired} />
                  {:catch}
                    <div class="tree-note error" style:--depth={2}>Обновите страницу</div>
                  {/await}
                {/if}
              </li>
            </ul>
          {/if}
        {/if}
      </li>
    {/each}
  </ul>

  <div class="tree-trash">
    {#if trashUser}
      {@const k = kTrash(trashUser)}
      <div class="tree-row" style:--depth={0}>
        <button
          type="button"
          class="twisty"
          aria-expanded={!!open[k]}
          aria-label={open[k] ? 'Свернуть корзину' : 'Развернуть корзину'}
          onclick={() => toggle(k, () => loadTrash(trashUser), !!trash[trashUser])}
        >
          {@render chevron(!!open[k])}
        </button>
        <button type="button" class="label" onclick={() => toggle(k, () => loadTrash(trashUser), !!trash[trashUser])}>
          {@render icon('trash')}<span class="name">Корзина</span>
          <span class="tag">{trashUserName}</span>
        </button>
      </div>
      {#if open[k]}
        {@render status(k)}
        {#if trash[trashUser]?.length === 0}
          <div class="tree-note muted" style:--depth={1}>Корзина пуста</div>
        {/if}
        <ul class="trash-list">
          {#each trash[trashUser] ?? [] as n (n.id)}
            <li class="trash-item">
              <div class="trash-text">
                <span class="name">{@render icon(n.kind)} {n.path}</span>
                <span class="muted small">{spaceName(trashUser, n.space_id)} · {fmtTime(n.deleted_at)}</span>
              </div>
              <button type="button" class="small-btn" onclick={() => restore(trashUser, n)}>Восстановить</button>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
</nav>

{#if dialogScope}
  {#await import('./MemoryDialog.svelte') then module}
    <module.default cache={searchCache} {...dialogScope} {onexpired} onclose={() => (dialogScope = null)} />
  {:catch error}
    <LazyFail {error} label="Окно не загрузилось">
      <button type="button" onclick={() => (dialogScope = null)}>Закрыть</button>
    </LazyFail>
  {/await}
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}
<Prompt bind:ask />
{#if dialog}
  {@const Dialog = dialog.c}
  <Dialog {...dialog.props} />
{/if}

<style>
  .tree {
    font-size: 14px;
    user-select: none;
  }
  .tree ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .tree-heading {
    padding: 4px 10px 6px;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .tree-row {
    --depth: 0;
    display: flex;
    align-items: center;
    gap: 2px;
    min-height: 30px;
    padding: 0 4px 0 calc(4px + var(--depth) * 14px);
    border-radius: 6px;
  }
  .tree-row:hover {
    background: var(--hover);
  }
  .tree-row.selected {
    background: var(--selected);
  }
  .tree-row.space .name {
    font-weight: 500;
  }
  .twisty {
    flex: none;
    display: inline-grid;
    place-items: center;
    width: 22px;
    height: 22px;
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--muted);
  }
  .chev {
    width: 14px;
    height: 14px;
    transition: transform 0.12s;
  }
  .chev.open {
    transform: rotate(90deg);
  }
  .label {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 2px;
    border: 0;
    background: transparent;
    color: var(--text);
    text-decoration: none;
    text-align: left;
    cursor: pointer;
  }
  .label .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .label.memory-link {
    color: var(--accent);
    font-weight: 600;
  }
  .ico {
    flex: none;
    width: 16px;
    height: 16px;
    color: var(--muted);
  }
  .tag,
  .count {
    flex: none;
    font-size: 11px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    color: var(--muted);
  }
  .tag.role {
    color: var(--text);
  }
  .tag.heavy,
  .tree-note.heavy {
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .tag.pending {
    background: var(--accent);
    color: var(--accent-text);
  }
  .badge-link {
    flex: none;
    display: inline-flex;
    align-items: center;
    text-decoration: none;
  }
  /* числа разделов (§5.3 п. 2): справа в строке; ноль — приглушённо, цветом `--muted` без
     прозрачности: контраст на `--panel` 4,98 : 1 (светлая тема) и 6,27 : 1 (тёмная), WCAG AA ≥ 4,5
     (ревью r1, M2). На подсвеченной и выбранной строке светлой темы `--muted` даёт 4,50 и 4,26 —
     там ноль цветом текста, как прочие числа. «Открыто N» — акцентом, как «запросы: N» */
  .num {
    flex: none;
    padding: 0 4px;
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    color: var(--text);
  }
  .num.zero {
    color: var(--muted);
  }
  .tree-row:hover .num,
  .tree-row.selected .num {
    color: var(--text);
  }
  .tag.open {
    background: var(--accent);
    color: var(--accent-text);
  }
  .label.journal .name {
    color: var(--muted);
  }
  .tree-row.selected .label.journal .name {
    color: var(--text);
  }
  .more {
    flex: none;
    width: 26px;
    height: 24px;
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--muted);
    opacity: 0;
    line-height: 1;
  }
  .tree-row:hover .more,
  .tree-row.selected .more,
  .more:focus-visible {
    opacity: 1;
  }
  @media (hover: none) {
    .more {
      opacity: 1;
    }
  }
  .tree-note {
    --depth: 0;
    padding: 2px 8px 2px calc(30px + var(--depth) * 14px);
    font-size: 13px;
  }
  .tree-note.error {
    color: var(--danger);
  }
  .tree-trash {
    margin-top: 16px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
  }
  .trash-list {
    display: grid;
    gap: 4px;
    padding: 4px 4px 4px 28px !important;
  }
  .trash-item {
    display: flex;
    align-items: center;
    gap: 8px;
    justify-content: space-between;
  }
  .trash-text {
    min-width: 0;
    display: grid;
  }
  .trash-text .name {
    display: flex;
    align-items: center;
    gap: 4px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .small {
    font-size: 12px;
  }
  .small-btn {
    flex: none;
    padding: 2px 8px;
    font-size: 12px;
  }
  /* сенсорный ввод (M7.2, §5.1 п. 2): строка, раскрывашка, ссылка и «⋯» — не меньше 44 × 44 px,
     между ними в строке — `--touch-gap` (8 px); строки одна под другой — без зазора, как списки */
  @media (pointer: coarse), (max-width: 719px) {
    .tree-row {
      min-height: 44px;
      gap: var(--touch-gap);
    }
    .twisty,
    .more {
      flex: 0 0 44px;
      width: 44px;
      height: 44px;
    }
    .label {
      min-height: 44px;
    }
    /* бейдж-ссылка — своей строкой под именем (`.tree-badges`): цель касания 44 × 44 — сама ссылка,
       плашка внутри — компактная */
    .tree-badges {
      display: flex;
      align-items: center;
      padding: 0 4px 0 calc(58px + var(--depth) * 14px);
    }
    .badge-link {
      min-height: 44px;
      min-width: 44px;
    }
    .tree-note {
      padding-left: calc(58px + var(--depth) * 14px);
    }
  }
</style>
