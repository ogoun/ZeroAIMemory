<script lang="ts">
  // Оболочка после входа: шапка, дерево слева, справа — документ, стартовый экран пользователя
  // или администрирование. У пользователя (не администратора, §15.1) нет разделов
  // «Пользователи», «Администрирование», «Настройки» и полного «Индекса»: есть «Мои решения»,
  // «Аккаунт» и баннер перенарезки своей базы. «Администрирование» с M7.2 (§5.6) — ещё «Копии» и
  // «Аудит» (ленивые чанки) и плашка `no_recent_backup` над его страницами; с M7.6 (§9.9) —
  // «Внутренние работы» сервера (ленивый чанк): настройки `[works]` и пределы пользователей; с M8.9
  // (§7) — «Обновление» рядом с «Копии» (ленивый чанк) с отметкой, если доступна новая версия
  // сервера (`update.svelte.ts`: один запрос при загрузке оболочки администратора). «Подключение
  // агента», «Кэш выжимок» и «Сессии» (M6 §8) — у обоих (страницы грузятся лениво, §15.4; сбой
  // загрузки — `LazyFail`). С M8.10 «Индекс», «Настройки» и «Пользователи» администратора — тоже
  // ленивыми чанками (статический старт — только то, что нужно обоим; окно входа — статическое).
  // Классы ширины (M7.2, §5.1, `layout.ts`): телефон — ☰, заголовок раздела, поиск и меню
  // аккаунта в шапке, разделы и дерево — в выдвижной панели; планшет — разделы в шапке короткими
  // подписями, дерево — в панели; настольный — дерево постоянное (260 px до 1279, 300 px дальше).
  // M7.3 (§6.9): разделы «Проверка» (точка при открытой регрессии ночной проверки) и «Кандидаты N»
  // (открытые кандидаты в Rules; с M7.5 §8.8 п. 1 — «Предложения N»: кандидаты в Rules и уборки
  // вместе, `proposalsOpen`); «Внутренние работы» — в меню аккаунта телефона и рядом с логином
  // на планшете и компьютере (меню аккаунта там нет, §5.1 п. 3), с точкой, пока исполнитель на
  // паузе; три страницы — ленивыми чанками. Полоса разделов шапки (ревью r1 задачи 8, I2) — без
  // прокрутки и обрезки: по замеру скрытой копии — полные подписи, если помещаются все разделы,
  // иначе короткие, а что не помещается и так — в меню «Ещё ▾» (`NavMore`, признаки скрытых
  // разделов — и на кнопке); ширина полосы — остаток шапки, замер — при каждом изменении её или
  // содержимого (`ResizeObserver`).
  import { onMount, tick, untrack } from 'svelte';
  import DocView from '../components/DocView.svelte';
  import AccountMenu from '../components/AccountMenu.svelte';
  import LazyFail from '../components/LazyFail.svelte';
  import NavMore from '../components/NavMore.svelte';
  import Search from '../components/Search.svelte';
  import Tree, { type Reveal, type TreeChange, type TreeRefresh } from '../components/Tree.svelte';
  import VaultView from '../components/VaultView.svelte';
  import RechunkBanner from '../components/RechunkBanner.svelte';
  import BackupBanner from '../components/BackupBanner.svelte';
  import Account from './Account.svelte';
  import {
    ApiError,
    errorText,
    isAdminSession,
    listSpaces,
    listUsers,
    messageOf,
    serverVersion,
    spaceMatches,
    spaceRef,
    type Me,
    type NodeInfo,
    type Space,
    type User,
  } from '../lib/api';
  import { attention, refreshAttention } from '../lib/attention.svelte';
  import { countDescription, countHint, formatCount, openLabel, proposalsOpen } from '../lib/counts';
  import { counts, proposalCounts } from '../lib/counts.svelte';
  import { JOURNAL_TITLE, journalsOf } from '../lib/journals';
  import { current, go, href, listen, routeUser, type Route } from '../lib/router';
  import { revealSelected, viewport } from '../lib/viewport.svelte';
  import { refreshUpdate, updateMark } from '../lib/update.svelte';
  // права в пространствах (M7.7 §13.6): реестр страницы и метка «только чтение» участника `ro`
  import { readOnlyHint } from '../lib/spaceAccess';
  import { rightIn, spaceRights } from '../lib/spaceAccess.svelte';
  import { teamInfo, type TeamInfo } from '../lib/teamApi';

  let { me, onlogout, onexpired }: { me: Me; onlogout: () => void; onexpired: () => void } = $props();

  /** Сессия администратора: разделы управления сервисом и все пользователи. */
  let admin = $derived(isAdminSession(me));
  // новый вход — права в пространствах с чистого листа (до дочерних компонентов: они его наполняют)
  spaceRights.clear();

  let route = $state<Route>(current());
  let users = $state<User[]>([]);
  let usersError = $state('');
  let teamState = $state<TeamInfo | null>(null);
  let drawer = $state(false);
  let opened = $state<{ user: string; node: NodeInfo } | null>(null);
  let reveal = $state<Reveal | null>(null);
  /** Что перечитать дереву после изменения со страницы заметки (перенос правила, M9.1 §10.3). */
  let tree = $state<ReturnType<typeof Tree>>();
  let selectedSpace=$state<{user:string;ref:string}>();
  function openProject(user:string,s:Space){
    selectedSpace={user,ref:s.agent_solution_id??s.id};
    if(route.name!=='home'||user!==route.user)go({name:'home',user});
  }
  let treeRefresh = $state<TreeRefresh | null>(null);
  let reloadKey = $state(0);
  /** Телефон и планшет: дерево — выдвижная панель (скрытая недоступна с клавиатуры). */
  let narrow = $derived(viewport.current !== 'desktop');
  /** Телефон: разделы — в панели, логин и «Выйти» — в меню аккаунта. */
  let phone = $derived(viewport.current === 'phone');
  /** Счётчик событий маршрута (повторный переход к тому же якорю тоже прокручивает). */
  let nav = $state(0);
  let searchOpen = $state(false);
  let toggleEl = $state<HTMLButtonElement | null>(null);
  let sidebarEl = $state<HTMLElement | null>(null);

  async function loadUsers() {
    usersError = '';
    if (!admin) {
      // пользователь видит только себя: список пользователей — администраторский маршрут
      users = [
        {
          id: me.user_id,
          name: me.name,
          is_admin: false,
          created_at: '',
          disabled_at: null,
          tokens: 0,
          has_password: true,
          must_change_password: false,
        },
      ];
      return;
    }
    try {
      const all = await listUsers();
      // свой пользователь — первым, остальные по имени
      users = [
        ...all.filter((u) => u.id === me.user_id),
        ...all.filter((u) => u.id !== me.user_id).sort((a, b) => a.name.localeCompare(b.name)),
      ];
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      usersError = messageOf(e);
    }
  }

  function normalize(r: Route) {
    // пустой адрес — свой пользователь; разделы администратора пользователю недоступны
    if ((r.name === 'home' && !r.user) || (!admin && (isAdmin(r) || r.name === 'index'))) {
      go({ name: 'home', user: me.user_id }, { replace: true });
      return false;
    }
    return true;
  }

  /** Версия сервера под названием в шапке; не пришла — подписи нет. */
  let version = $state('');

  onMount(() => {
    serverVersion().then((v) => (version = v), () => {});
    // пустой адрес заменяется адресом своего пользователя; маршрут — всегда по итогу
    normalize(current());
    route = current();
    loadUsers();
    teamInfo().then((v) => (teamState = v.enabled && v.role !== 'none' ? v : null), () => {});
    // точки «Проверка» и «Внутренние работы» (M7.3 §6.9): статус проверки и пауза исполнителя
    void refreshAttention();
    // отметка «Обновление» (M8.9 §7): доступна новая версия сервера — один раз, без опроса
    if (admin) void refreshUpdate();
    return listen((r) => {
      if (!normalize(r)) return;
      const wasAdmin = isAdmin(route);
      route = r;
      nav++;
      drawer = false;
      // после администрирования список пользователей мог измениться
      if (wasAdmin && !isAdmin(r)) loadUsers();
    });
  });

  const FOCUSABLE = 'a[href], button:not([disabled]), input, select, textarea, [tabindex]:not([tabindex="-1"])';

  // Панель открылась — фокус в неё (первый пункт); закрылась (☰, фон, Esc, переход) — на ☰, если
  // фокус был в панели или потерян.
  let drawerShown = false;
  $effect(() => {
    const d = drawer;
    untrack(() => {
      if (d === drawerShown) return;
      drawerShown = d;
      if (d) {
        tick().then(() => sidebarEl?.querySelector<HTMLElement>(FOCUSABLE)?.focus({ preventScroll: true }));
      } else {
        const a = document.activeElement;
        if (!a || a === document.body || sidebarEl?.contains(a)) toggleEl?.focus({ preventScroll: true });
      }
    });
  });

  // Смена класса ширины (поворот, изменение окна) закрывает панель: на настольном её нет, а
  // «Разделы» уходят из панели в шапку (или обратно) — фокус с исчезнувшей ссылки переходит на ☰
  // (эффект выше). Меню аккаунта есть только на телефоне и закрывается само вместе с ним.
  let widthShown = viewport.current;
  $effect(() => {
    const c = viewport.current;
    untrack(() => {
      if (c === widthShown) return;
      widthShown = c;
      drawer = false;
    });
  });

  /** Щелчок по ссылке панели закрывает её, даже если адрес не меняется (текущий пункт). */
  function onsidebarclick(e: MouseEvent) {
    if (narrow && drawer && e.target instanceof Element && e.target.closest('a[href]')) drawer = false;
  }

  function onloaded(n: NodeInfo) {
    if (route.name !== 'node') return;
    opened = { user: route.user, node: n };
    reveal = { user: route.user, space: route.space, path: n.path };
  }

  function onchange(c: TreeChange) {
    const o = opened;
    if (!o || o.user !== c.user || route.name !== 'node') return;
    const inside =
      o.node.id === c.node.id ||
      (o.node.space_id === c.node.space_id && o.node.path.startsWith(`${c.node.path}/`));
    if (!inside) return;
    if (c.kind === 'removed') {
      opened = null;
      go({ name: 'home', user: c.user });
    } else {
      reloadKey++;
    }
  }

  /** Разделы администрирования (подменю «Пользователи», «Решения», «Настройки», «Внутренние
   * работы», «Копии», «Обновление», «Аудит», «Очистка»). */
  const isAdmin = (r: Route) =>
    r.name === 'admin' ||
    r.name === 'solutions' ||
    r.name === 'settings' ||
    r.name === 'adminworks' ||
    r.name === 'adminteam' ||
    r.name === 'backups' ||
    r.name === 'update' ||
    r.name === 'audit' ||
    r.name === 'purge';

  // Пространство открытого журнала: имя и вид — для заголовка и вкладок журналов.
  let journalSpaces = $state<{ user: string; spaces: Space[] } | null>(null);
  let journalError = $state('');
  $effect(() => {
    const r = route;
    // вне журналов кэш сбрасывается: роли и решения могли измениться
    if (r.name !== 'journal') {
      if (untrack(() => journalSpaces) !== null) journalSpaces = null;
      return;
    }
    if (untrack(() => journalSpaces?.user) === r.user) return;
    const u = r.user;
    journalError = '';
    listSpaces(u)
      .then((x) => {
        spaceRights.remember(u, x);
        journalSpaces = { user: u, spaces: x.spaces };
      })
      .catch((e) => {
        if (e instanceof ApiError && e.status === 401) return onexpired();
        journalError = errorText(e);
      });
  });
  /** Пространства пользователя журнала загружены. */
  let journalLoaded = $derived(route.name === 'journal' && journalSpaces?.user === route.user);
  let journalSpace = $derived.by(() => {
    const r = route;
    if (r.name !== 'journal' || journalSpaces?.user !== r.user) return null;
    return journalSpaces.spaces.find((s) => spaceMatches(s, r.space)) ?? null;
  });
  /** Право сессии в пространстве открытого журнала (M7.7 §13.6): у `ro` — метка «только чтение». */
  let journalRight = $derived(route.name === 'journal' && journalSpace ? rightIn(route.user, route.space) : null);
  /** Открытый журнал «пользователь | пространство | журнал» (без записи: карточка числа не
   * меняет). */
  let journalKey = $derived(
    route.name === 'journal' && journalSpace ? `${route.user}|${spaceRef(journalSpace)}|${route.journal}` : '',
  );
  // открытие журнала перечитывает числа полосы (§5.3 п. 3): запись агента видна без перезагрузки
  $effect(() => {
    const [u, ref] = journalKey.split('|');
    if (ref) untrack(() => counts.invalidate(u, ref));
  });
  /** Числа разделов пространства открытого журнала (ключ — как в дереве: `spaceRef`). */
  let journalCounts = $derived(
    route.name === 'journal' && journalSpace ? counts.get(route.user, spaceRef(journalSpace)) : null,
  );
  /** Измеренная рамка числа (и «без ответа N») каждого журнала полосы: ссылка оставляет под неё
   * поле. */
  let stripOver = $state<Record<string, DOMRectReadOnly | undefined>>({});

  /** Пользователь, в заметках которого ищет Ctrl+K: открытый, иначе свой. */
  let searchUser = $derived(routeUser(route) ?? me.user_id);

  function onkeydown(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      searchOpen = true;
      return;
    }
    if (e.key !== 'Escape' || e.defaultPrevented || searchOpen) return;
    // Esc окна и меню (`role="dialog"`, `role="menu"`; меню аккаунта отмечает свой Esc
    // обработанным) закрывает их, а не панель
    if (e.target instanceof Element && e.target.closest('[role="dialog"], [role="menu"]')) return;
    // Esc закрыл панель — обработан: слой ниже (панель карточки доски, JournalSplit) его не берёт
    if (drawer) {
      drawer = false;
      e.preventDefault();
    }
  }

  /** Открытых предложений своего пользователя («Предложения N»: кандидаты в Rules, §6.7 п. 5, и
   * уборки, M7.5 §8.8 п. 1). */
  let candidates = $derived(proposalsOpen(proposalCounts.get(me.user_id, 'rules')));

  // ---- разделы шапки: подписи и меню «Ещё» по замеру (ревью r1, I2) ----

  /** Раздел шапки: `short` — короткая подпись (имя ссылки — всегда полное `label`). */
  type Section = { key: string; to: Route; label: string; short?: string; current: boolean };

  let sectionList = $derived.by((): Section[] => {
    const r = route;
    type SimpleRoute = Extract<Route, { name: 'team' | 'index' | 'mysolutions' | 'account' | 'agentsetup' | 'models' | 'cache' | 'sessions' | 'check' }>;
    function section(key: SimpleRoute['name'], label: string, short?: string): Section {
      return { key, to: { name: key }, label, short, current: r.name === key };
    }
    const list: Section[] = [{ key: 'home', to: { name: 'home', user: me.user_id }, label: 'Заметки', current: !!routeUser(r) }];
    if (teamState) list.push(section('team', teamState.name, 'Команда'));
    if (admin) {
      list.push(
        section('index', 'Индекс'),
        { key: 'admin', to: { name: 'admin' }, label: 'Администрирование', short: 'Админ', current: isAdmin(r) },
      );
    } else {
      list.push(
        section('mysolutions', 'Мои решения', 'Решения'),
        section('account', 'Аккаунт'),
      );
    }
    list.push(
      section('agentsetup', 'Подключение агента', 'Агент'),
      // M8.10 §17.6г п. 7: подключения моделей и модель у каждой задачи — сразу после «Подключения агента»
      section('models', 'Локальные модели', 'Модели'),
      section('cache', 'Кэш выжимок', 'Кэш'),
      section('sessions', 'Сессии'),
      section('check', 'Проверка'),
      { key: 'proposals', to: { name: 'proposals', proposal: null }, label: 'Предложения', current: r.name === 'proposals' },
    );
    return list;
  });

  /** На телефоне показываем полную подпись раздела, даже если его ссылка в меню. */
  let sectionTitle = $derived.by(() => {
    if (route.name === 'check') return 'Проверка памяти';
    if (route.name === 'works') return 'Внутренние работы';
    if (route.name === 'account') return 'Аккаунт';
    if (route.name === 'team') return teamState?.name ?? 'Команда';
    return sectionList.find((item) => item.current)?.label ?? 'Заметки';
  });

  /** Точка у подписи раздела: «Проверка» — регрессия ночной проверки (§6.9 п. 2),
   * «Администрирование» — доступна новая версия сервера (M8.9 §7, как у «Обновления» подменю). */
  const hasDot = (key: string): boolean => (key === 'check' && attention.regression) || (key === 'admin' && !!updateMark.available);

  /** Описание признака раздела (точка, число) для чтения с экрана — id скрытого текста. */
  const describedOf = (key: string): string | undefined =>
    key === 'check' && attention.regression
      ? 'nav-check-dot'
      : key === 'admin' && updateMark.available
        ? 'nav-admin-dot'
        : key === 'proposals' && candidates
          ? 'nav-candidates'
          : undefined;

  let navEl = $state<HTMLElement | null>(null);
  let measureEl = $state<HTMLElement | null>(null);
  /** Подписи полосы: полные — если помещаются все разделы. */
  let shortLabels = $state(false);
  /** Разделов в полосе; остальные — в «Ещё». */
  let fit = $state(Infinity);

  /** Виды кнопки «Ещё» в копии для замера: [точка, число]. */
  const MORE_VARIANTS: [boolean, boolean][] = [
    [false, false],
    [true, false],
    [false, true],
    [true, true],
  ];

  /** Замер: ширины пунктов скрытой копии (полные и короткие подписи, кнопка «Ещё») против ширины
   * полосы; ширина «Ещё» — с признаками только тех разделов, что уходят в меню. Запас 1 px — на
   * дробные ширины. */
  function fitSections() {
    const nav = navEl;
    const m = measureEl;
    if (!nav || !m) return;
    const avail = nav.clientWidth - 1;
    const gap = parseFloat(getComputedStyle(nav).columnGap) || 0;
    const width = (e: Element | null) => e?.getBoundingClientRect().width ?? 0;
    const widths = (sel: string) => [...m.querySelectorAll<HTMLElement>(sel)].map(width);
    const full = widths('[data-full]');
    const shortEls = [...m.querySelectorAll<HTMLElement>('[data-short]')];
    const short = shortEls.map(width);
    const keys = shortEls.map((e) => e.dataset.key ?? '');
    /** «Ещё» для разделов с `k`-го: точка — если среди них раздел с точкой, число — «Кандидаты». */
    const more = (k: number) => {
      const hidden = keys.slice(k);
      const dot = hidden.some(hasDot) ? 1 : 0;
      const num = hidden.includes('proposals') ? 1 : 0;
      return width(m.querySelector(`[data-more="${dot}${num}"]`));
    };
    const total = (ws: number[]) => ws.reduce((a, b) => a + b, 0) + gap * Math.max(0, ws.length - 1);
    if (total(full) <= avail) {
      shortLabels = false;
      fit = Infinity;
      return;
    }
    shortLabels = true;
    if (total(short) <= avail) {
      fit = Infinity;
      return;
    }
    // больше всего разделов в полосе: `k` пунктов, `k` зазоров (последний — перед «Ещё») и «Ещё»
    // с признаками оставшихся
    let k = short.length - 1;
    while (k > 0 && total(short.slice(0, k)) + gap + more(k) > avail) k--;
    fit = k;
  }

  $effect(() => {
    const nav = navEl;
    const m = measureEl;
    if (!nav || !m) return;
    const ro = new ResizeObserver(() => fitSections());
    ro.observe(nav);
    ro.observe(m);
    return () => ro.disconnect();
  });

  let shownSections = $derived(sectionList.slice(0, fit));
  let moreSections = $derived(sectionList.slice(fit));
  /** Признаки скрытых в «Ещё» разделов — на кнопке. */
  let moreDot = $derived(moreSections.some((x) => hasDot(x.key)));
  /** Точка «Ещё» — тревога (регрессия скрытой «Проверки»); иначе — цвет доступной версии. */
  let moreAlarm = $derived(attention.regression && moreSections.some((x) => x.key === 'check'));
  /** Описания точек скрытых в «Ещё» разделов. */
  let moreDotIds = $derived(moreSections.map((x) => (hasDot(x.key) ? describedOf(x.key) : undefined)).filter(Boolean));
  let moreNum = $derived(moreSections.some((x) => x.key === 'proposals') ? candidates : 0);

  /** Имена пользователей для баннера перенарезки администратора. */
  let userNames = $derived(Object.fromEntries(users.map((u) => [u.id, u.name])));

  let userName = $derived.by(() => {
    const r = route;
    const u = routeUser(r);
    return u ? (users.find((x) => x.id === u)?.name ?? '') : '';
  });
</script>

<svelte:window {onkeydown} />

<!-- Признаки раздела у подписи: точка при открытой регрессии (§6.9 п. 2), точка доступной версии
     сервера у «Администрирования» (M8.9 §7) и число открытых кандидатов (п. 3) — вне имени ссылки
     (описание — `aria-describedby`); у замера — без testid -->
{#snippet sectionBadges(key: string, measure: boolean)}
  {#if key === 'check' && attention.regression}<span class="dot" aria-hidden="true" data-testid={measure ? undefined : 'check-dot'}
    ></span>{/if}
  {#if key === 'admin' && updateMark.available}<span
      class="dot update-dot"
      aria-hidden="true"
      data-testid={measure ? undefined : 'admin-dot'}
    ></span>{/if}
  {#if key === 'proposals' && candidates}<span class="nav-num" aria-hidden="true" data-testid={measure ? undefined : 'candidates-count'}
      >{formatCount(candidates)}</span
    >{/if}
{/snippet}

<!-- Ссылка раздела: в полосе — короткая или полная подпись (имя — всегда полное), в меню «Ещё» и в
     панели телефона — полная -->
{#snippet sectionLink(x: Section, menuitem: boolean)}
  <a
    class={menuitem ? 'menu-item' : 'item'}
    href={href(x.to)}
    role={menuitem ? 'menuitem' : undefined}
    tabindex={menuitem ? -1 : undefined}
    aria-current={x.current ? 'page' : undefined}
    aria-label={x.short && !menuitem ? x.label : undefined}
    aria-describedby={describedOf(x.key)}
    >{#if x.short && !menuitem}<span class="long">{x.label}</span><span class="short" aria-hidden="true">{x.short}</span
      >{:else}{x.label}{/if}{@render sectionBadges(x.key, false)}</a
  >
{/snippet}

<!-- Разделы: в шапке (подписи и «Ещё» — по замеру) или строками в панели телефона -->
{#snippet sections(rows: boolean)}
  <nav class="topnav" class:rows class:short-labels={!rows && shortLabels} aria-label="Разделы" bind:this={navEl}>
    {#each rows ? sectionList : shownSections as x (x.key)}{@render sectionLink(x, false)}{/each}
    {#if !rows && moreSections.length}
      <NavMore current={moreSections.some((x) => x.current)} describedby={[...moreDotIds, moreNum && 'nav-candidates'].filter(Boolean).join(' ') || undefined} closeKey={`${nav}|${fit}`}>
        {#snippet badges()}
          {#if moreDot}<span class="dot" class:update-dot={!moreAlarm} aria-hidden="true" data-testid="more-dot"></span>{/if}
          {#if moreNum}<span class="nav-num" aria-hidden="true" data-testid="more-count">{formatCount(moreNum)}</span>{/if}
        {/snippet}
        {#each moreSections as x (x.key)}{@render sectionLink(x, true)}{/each}
      </NavMore>
    {/if}
    {#if attention.regression}<span id="nav-check-dot" hidden>ночная проверка: ухудшение поиска</span>{/if}
    {#if admin && updateMark.available}<span id="nav-admin-dot" hidden>доступна версия сервера {updateMark.available}</span>{/if}
    {#if candidates}<span id="nav-candidates" hidden>предложений ждут решения: {formatCount(candidates)}</span>{/if}
  </nav>
  {#if !rows}
    <!-- скрытая копия для замера: все разделы полными и короткими подписями и кнопка «Ещё» в
         четырёх видах — без признаков, с точкой, с числом, с обоими (ширина — по признакам тех
         разделов, что уходят в меню; ревью r2, N4) — те же правила стиля, что у полосы -->
    <div class="nav-measure" aria-hidden="true" inert>
      <div class="topnav" bind:this={measureEl}>
        {#each sectionList as x (x.key)}<span class="item" data-full>{x.label}{@render sectionBadges(x.key, true)}</span>{/each}
        {#each sectionList as x (x.key)}<span class="item short-item" data-short data-key={x.key}
            >{x.short ?? x.label}{@render sectionBadges(x.key, true)}</span
          >{/each}
        {#each MORE_VARIANTS as [dot, num] (`${dot}${num}`)}
          <span class="item nav-more-btn" data-more="{+dot}{+num}"
            >Ещё<span class="caret">▾</span>{#if dot}<span class="dot"></span>{/if}{#if num && candidates}<span
                class="nav-num">{formatCount(candidates)}</span
              >{/if}</span
          >
        {/each}
      </div>
    </div>
  {/if}
{/snippet}

<!-- «Внутренние работы» с точкой паузы исполнителя (§6.2 п. 5): у логина (планшет — «Работы») -->
{#snippet worksLink()}
  <a
    class="works-link"
    href={href({ name: 'works' })}
    aria-current={route.name === 'works' ? 'page' : undefined}
    aria-label="Внутренние работы"
    aria-describedby={attention.pause ? 'works-dot' : undefined}
    title="Внутренние работы"
    >Работы{#if attention.pause}<span
        class="dot"
        aria-hidden="true"
        data-testid="works-dot"
      ></span>{/if}</a
  >
  {#if attention.pause}<span id="works-dot" hidden>исполнитель внутренних работ на паузе</span>{/if}
{/snippet}

<div class="shell" class:drawer-open={drawer}>
  <header class="topbar">
    <button
      type="button"
      class="drawer-toggle"
      bind:this={toggleEl}
      aria-label={drawer ? 'Скрыть дерево' : 'Показать дерево'}
      aria-expanded={drawer}
      aria-controls="sidebar"
      onclick={() => (drawer = !drawer)}
    >
      <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M3 5h14M3 10h14M3 15h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" /></svg>
    </button>
    <a class="brand" href={href({ name: 'home', user: me.user_id })}>
      <span class="brand-name">ZeroAIMemory</span>
      {#if version}<span class="brand-version" title="Версия сервера">{version}</span>{/if}
    </a>
    {#if phone}
      <span class="section-title">{sectionTitle}</span>
    {:else}
      {@render sections(false)}
    {/if}
    <button type="button" class="search-btn" onclick={() => (searchOpen = true)} title="Поиск (Ctrl+K)" aria-label="Поиск">
      <svg viewBox="0 0 20 20" aria-hidden="true"><circle cx="8.5" cy="8.5" r="5.5" fill="none" stroke="currentColor" stroke-width="1.8" /><path d="M13 13l4 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" /></svg>
      <span class="search-label">Поиск</span><kbd>Ctrl K</kbd>
    </button>
    <zero-appearance></zero-appearance>
    {#if phone}
      <!-- меню аккаунта телефона: логин и «Выйти» (§5.1 п. 3) -->
      <AccountMenu login={me.login} {onlogout} closeKey={nav} paused={!!attention.pause} />
    {:else}
      <span class="who">
        {@render worksLink()}
        <span class="muted login">{me.login}</span>
        <button type="button" onclick={onlogout}>Выйти</button>
      </span>
    {/if}
  </header>

  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
  <aside id="sidebar" class="sidebar" bind:this={sidebarEl} inert={narrow && !drawer} onclick={onsidebarclick}>
    {#if phone}
      <div class="drawer-heading" aria-hidden="true">Разделы</div>
      {@render sections(true)}
    {/if}
    {#if usersError}<p class="error" role="alert">{usersError}</p>{/if}
    {#if users.length}
      <Tree bind:this={tree} onproject={openProject} {users} {admin} ownId={me.user_id} heading={admin ? 'Пользователи' : 'Моя память'} {route} {reveal} refresh={treeRefresh} {onchange} {onexpired} />
    {/if}
  </aside>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="scrim" onclick={() => (drawer = false)}></div>

  <main class="content">
    <!-- перенарезка: у пользователя — своя база, у администратора — все (на «Индексе» — его
         статус) -->
    {#if !admin}
      <RechunkBanner userId={me.user_id} {onexpired} />
    {:else if route.name !== 'index'}
      <RechunkBanner names={userNames} {onexpired} />
    {/if}
    {#if isAdmin(route) && admin}
      <div class="admin">
        <nav class="subnav strip" aria-label="Администрирование" use:revealSelected={route.name}>
          <a href={href({ name: 'admin' })} aria-current={route.name === 'admin' ? 'page' : undefined}>Пользователи</a>
          <a href={href({ name: 'solutions' })} aria-current={route.name === 'solutions' ? 'page' : undefined}>Решения</a>
          <a href={href({ name: 'adminteam' })} aria-current={route.name === 'adminteam' ? 'page' : undefined}>Команда</a>
          <a href={href({ name: 'settings' })} aria-current={route.name === 'settings' ? 'page' : undefined}>Настройки</a>
          <a href={href({ name: 'adminworks' })} aria-current={route.name === 'adminworks' ? 'page' : undefined}>Внутренние работы</a>
          <a href={href({ name: 'backups' })} aria-current={route.name === 'backups' ? 'page' : undefined}>Копии</a>
          <!-- отметка — вне имени ссылки (описание — `aria-describedby`, как точки шапки) -->
          <a
            href={href({ name: 'update' })}
            aria-current={route.name === 'update' ? 'page' : undefined}
            aria-describedby={updateMark.available ? 'nav-update-dot' : undefined}
            >Обновление{#if updateMark.available}<span class="dot update-dot" aria-hidden="true" data-testid="update-dot"></span>{/if}</a
          >
          <a href={href({ name: 'audit' })} aria-current={route.name === 'audit' ? 'page' : undefined}>Аудит</a>
          <a href={href({ name: 'purge' })} aria-current={route.name === 'purge' ? 'page' : undefined}>Очистка</a>
          {#if updateMark.available}<span id="nav-update-dot" hidden>доступна версия {updateMark.available}</span>{/if}
        </nav>
        <!-- плашка `no_recent_backup` (§5.6 п. 3): на «Копиях» то же — текстом страницы -->
        {#if route.name !== 'backups'}<BackupBanner key={nav} {onexpired} />{/if}
        {#if route.name === 'solutions'}
          {#await import('./Solutions.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Solutions }}
            <Solutions {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'settings'}
          <!-- страницы только администратора — ленивыми чанками, как соседние (M8.10, рецензия D
               Important 2: статический старт без них) -->
          {#await import('./Settings.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Settings }}
            <Settings {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'adminteam'}
          {#await import('./Team.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Team }}
            <Team admin {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'adminworks'}
          <!-- настройки сервера внутренних работ и пределы пользователей (M7.6 §9.9) — ленивый
               чанк -->
          {#await import('./AdminWorks.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: AdminWorks }}
            <AdminWorks {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'backups'}
          {#await import('./Backups.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Backups }}
            <Backups {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'update'}
          <!-- обновление сервера (M8.9 §7) — ленивый чанк -->
          {#await import('./Update.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Update }}
            <Update {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'audit'}
          {#await import('./Audit.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Audit }}
            <Audit {users} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if route.name === 'purge'}
          <!-- очистка истории (M8.2 §2.4) — ленивый чанк -->
          {#await import('./Purge.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Purge }}
            <Purge {users} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else}
          {#await import('./Users.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: Users }}
            <Users onExpired={onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {/if}
      </div>
    {:else if route.name === 'journal'}
      {@const r = route}
      <div class="journal-page">
        <header class="journal-head">
          <div class="crumbs muted">
            {userName ? `${userName} / ` : ''}{journalSpace?.name ?? r.space}
            {#if journalSpace?.role === 'member' && journalRight === 'ro'}
              <!-- участник `ro` (M7.7 §13.6): действий записи нет, подсказка — у кого просить
                   запись -->
              <span class="tag ro" data-testid="read-only" title={readOnlyHint(journalSpace.owner?.name)}
                >только чтение · владелец {journalSpace.owner?.name ?? '?'}</span
              >
            {:else if journalSpace?.role === 'member'}
              <span class="tag">участник {journalSpace.access} · владелец {journalSpace.owner?.name ?? '?'}</span>
            {/if}
          </div>
          <h1>{JOURNAL_TITLE[r.journal]}</h1>
          <!-- полоса журналов: одна строка с прокруткой на телефоне и планшете (§5.1 п. 4) -->
          <nav
            class="subnav strip"
            aria-label="Журналы пространства"
            use:revealSelected={`${r.journal}|${journalSpace?.kind ?? ''}`}
          >
            {#each journalsOf(journalSpace?.kind ?? '') as j (j)}
              {@const n = journalCounts?.journals[j]}
              {@const oq = j === 'questions' ? (journalCounts?.open.questions ?? 0) : 0}
              {@const steps = j === 'tasks' ? (journalCounts?.task_steps ?? 0) : 0}
              {@const ow = stripOver[j]?.width}
              {@const w = n === undefined ? undefined : ow ? `${ow}px` : `${formatCount(n).length}ch`}
              <!-- число и «без ответа N» — отдельный элемент поверх правого поля ссылки (вне её
                   имени и текста, N3): место под него ссылка оставляет полем по его измеренной
                   ширине, перенос строки их не разделяет -->
              <a
                href={href({ name: 'journal', user: r.user, space: r.space, journal: j, entry: null })}
                class:counted={n !== undefined}
                style:--num-w={w}
                aria-describedby={n !== undefined ? `strip-count-${j}` : undefined}
                aria-current={r.journal === j ? 'page' : undefined}>{JOURNAL_TITLE[j]}</a
              >
              {#if n !== undefined}
                <span class="strip-over" style:--num-w={w} bind:contentRect={stripOver[j]} aria-hidden="true">
                  <span class="strip-num" class:zero={n === 0} data-count={j} title={countHint(j, n, steps)}>{formatCount(n)}</span>
                  {#if oq > 0}<span class="tag open">{openLabel(oq)}</span>{/if}
                </span>
                <span id="strip-count-{j}" hidden>{countDescription(j, n, oq, steps)}</span>
              {/if}
            {/each}
          </nav>
        </header>
        {#if journalError}
          <p class="error" role="alert">{journalError}</p>
        {:else if !journalLoaded}
          <p class="muted">Загрузка…</p>
        {:else if !journalSpace}
          <p class="error" role="alert">Пространство «{r.space}» не найдено или недоступно.</p>
        {:else if !journalsOf(journalSpace.kind).includes(r.journal)}
          <p class="warn" role="alert">
            У пространства «{journalSpace.name}» нет журнала {JOURNAL_TITLE[r.journal]}: журналы ведутся в
            решениях (Changelog, Releases, Отчёты, Код, Insights, Словарь, Задачи, Идеи, Вопросы, Vault) и в
            Knowledge (Insights, Словарь, Задачи, Идеи, Вопросы, Vault).
          </p>
        {:else if r.journal === 'changelog'}
          <!-- журналы — ленивыми чанками (M7.3, ревью r2 задачи 10a, N2): стартовая загрузка их не
               несёт -->
          {#await import('../components/ChangelogView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: ChangelogView }}
            <ChangelogView user={r.user} space={r.space} entry={r.entry} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'releases'}
          <!-- Releases — ленивым чанком -->
          {#await import('../components/ReleasesView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: ReleasesView }}
            <ReleasesView user={r.user} space={r.space} entry={r.entry} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'reports'}
          <!-- отчёты — ленивым чанком (страница, лента, корзина); удаляет только владелец
               решения -->
          {#await import('../components/ReportsView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: ReportsView }}
            <ReportsView
              user={r.user}
              space={r.space}
              project={journalSpace.name}
              entry={r.entry}
              owner={journalSpace.role === 'owner' && r.user === me.user_id}
              {onexpired}
            />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'code'}
          <!-- карта кода решения — ленивым чанком (M5.6); очищает только владелец решения -->
          {#await import('../components/CodeView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: CodeView }}
            <CodeView
              user={r.user}
              space={r.space}
              entry={r.entry}
              owner={journalSpace.role === 'owner' && r.user === me.user_id}
              {onexpired}
            />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'insights'}
          {#await import('../components/InsightsView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: InsightsView }}
            <InsightsView user={r.user} space={r.space} entry={r.entry} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'glossary'}
          <!-- Словарь — ленивым чанком -->
          {#await import('../components/GlossaryView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: GlossaryView }}
            <GlossaryView user={r.user} space={r.space} entry={r.entry} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'tasks'}
          {#await import('../components/TasksView.svelte') then view}
            <view.default user={r.user} space={r.space} entry={r.entry} {onexpired} />
          {:catch}<p role="alert">Не удалось открыть обзор проекта.</p>{/await}
        {:else if r.journal === 'ideas'}
          <!-- идеи — ленивым чанком (M5.7); пространства — для выбора решения задачи идеи
               Knowledge -->
          {#await import('../components/IdeasView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: IdeasView }}
            <IdeasView user={r.user} space={r.space} entry={r.entry} spaces={journalSpaces?.spaces ?? []} viewer={me.user_id} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else if r.journal === 'questions'}
          <!-- Вопросы — ленивым чанком -->
          {#await import('../components/QuestionsView.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: QuestionsView }}
            <QuestionsView user={r.user} space={r.space} entry={r.entry} spaces={journalSpaces?.spaces ?? []} {onexpired} />
          {:catch e}
            <LazyFail error={e} />
          {/await}
        {:else}
          <VaultView user={r.user} space={r.space} {onexpired} />
        {/if}
      </div>
    {:else if route.name === 'index' && admin}
      <div class="admin">
        {#await import('./IndexStatus.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: IndexStatus }}
          <IndexStatus {users} self={me.user_id} {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'account'}
      <div class="admin">
        <Account {me} {onexpired} />
      </div>
    {:else if route.name === 'agentsetup'}
      <div class="admin">
        {#await import('./AgentSetup.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: AgentSetup }}
          <AgentSetup {me} {users} {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'models'}
      <!-- «Локальные модели» (M8.10 §17.6г п. 7) — ленивым чанком; пользователь страницы
           (администратор, `?user=`) сменился — страница заново, как «Внутренние работы» -->
      <div class="admin">
        {#await import('./LocalModels.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: LocalModels }}
          {#key route.user ?? ''}
            <LocalModels {me} {users} user={route.user ?? null} {onexpired} />
          {/key}
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'cache'}
      <div class="admin">
        {#await import('./Cache.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Cache }}
          <Cache {me} {users} {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'source'}
      {#await import('../components/SourceLink.svelte') then source}
        <source.default user={me.user_id} ref={route.ref} {onexpired} />
      {/await}
    {:else if route.name === 'sessions'}
      <!-- «список — карточка», как журналы: ширина страницы журнала (M7.2 §5.8 п. 3) -->
      <div class="journal-page">
        {#await import('../components/SessionsView.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: SessionsView }}
          <SessionsView {me} {users} {onexpired} session={route.session ?? null} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'works'}
      <!-- «Внутренние работы», «Проверка памяти», «Кандидаты в Rules» (M7.3 §6.9) — ленивыми
           чанками -->
      <div class="admin">
        {#await import('./Works.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Works }}
          <!-- пользователь страницы (администратор, `?user=`, M7.4 §7.7 п. 2) сменился — страница
               заново: ответы прежнего пользователя не смешиваются с новым -->
          {#key route.user ?? ''}
            <Works {me} {users} user={route.user ?? null} {onexpired} />
          {/key}
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'check'}
      <div class="admin">
        {#await import('./Check.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Check }}
          <Check {me} {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'team'}
      <div class="admin">
        {#await import('./Team.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Team }}
          <Team {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'proposals'}
      <!-- «список — карточка», как журналы: ширина страницы журнала -->
      <div class="journal-page">
        {#await import('./Proposals.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Proposals }}
          <Proposals {me} proposal={route.proposal} {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'mysolutions'}
      <div class="admin">
        {#await import('./Solutions.svelte')}
          <p class="muted">Загрузка…</p>
        {:then { default: Solutions }}
          <Solutions mine {onexpired} />
        {:catch e}
          <LazyFail error={e} />
        {/await}
      </div>
    {:else if route.name === 'attachment'}
      {@const r = route}
      {#await import('../components/AttachmentView.svelte')}
        <p class="muted">Загрузка…</p>
      {:then { default: AttachmentView }}
        <AttachmentView
          user={r.user}
          space={r.space}
          node={r.node}
          sha={r.sha}
          file={r.file}
          locator={r.locator}
          {onexpired}
        />
      {:catch e}
        <LazyFail error={e} />
      {/await}
    {:else if route.name === 'node'}
      <DocView
        user={route.user}
        space={route.space}
        node={route.node}
        anchor={route.anchor}
        {reloadKey}
        {nav}
        {onloaded}
        onmoved={(r) => (treeRefresh = r)}
        {onexpired}
      />
    {:else}
      <section class="welcome">
        <h1>{userName || 'Заметки'}</h1>
        {#await import('../components/StartPage.svelte') then page}
          {#key searchUser}
            <page.default user={searchUser} selected={selectedSpace?.user===searchUser?selectedSpace.ref:''}
              {onexpired} disabled={!tree} oncreate={s=>{if(narrow)drawer=true;tree?.newNote(searchUser,s)}}
              onsearch={(s,journal)=>tree?.openSearch(searchUser,s,journal)} />
          {/key}
        {:catch}<p role="alert">Не удалось открыть обзор проекта.</p>{/await}
      </section>
    {/if}
  </main>
</div>

<Search onask={q=>tree?.openSearch(searchUser,undefined,false,q)} bind:open={searchOpen} user={searchUser} {onexpired} />

<style>
  /* Ширины — из web/src/lib/layout.ts: 1280 (дерево 300 → 260), 1024 (дерево — панель, разделы
     короткими подписями), 720 (телефон: разделы — в панели), 420 (без названия). */
  .shell {
    min-height: var(--app-h);
    display: grid;
    grid-template-columns: 300px minmax(0, 1fr);
    grid-template-rows: var(--header-h) 1fr;
    grid-template-areas:
      'top top'
      'side main';
  }
  .topbar {
    grid-area: top;
    position: sticky;
    top: 0;
    z-index: 30;
    display: flex;
    align-items: center;
    gap: 16px;
    padding: var(--safe-top) max(16px, var(--safe-right)) 0 max(16px, var(--safe-left));
    background: var(--panel);
    border-bottom: 1px solid var(--border);
  }
  .brand {
    flex: none;
    display: flex;
    flex-direction: column;
    line-height: 1.15;
    font-weight: 650;
    color: var(--text);
    text-decoration: none;
  }
  .brand-version {
    font-size: 11px;
    font-weight: 400;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }
  .section-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }
  /* полоса разделов — остаток шапки (`flex: 1`); что не помещается — в «Ещё» по замеру, поэтому
     без прокрутки; `overflow-x: clip` — страховка до первого замера (меню «Ещё» — `fixed`, не
     обрезается), кольцо фокуса крайних пунктов — в поле `overflow-clip-margin` */
  .topnav {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    overflow-x: clip;
    overflow-clip-margin: 4px;
  }
  .topnav .item,
  .topnav :global(.nav-more-btn) {
    flex: none;
    display: inline-flex;
    align-items: center;
    padding: 6px 10px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    font: inherit;
    line-height: inherit;
    color: var(--muted);
    text-decoration: none;
    white-space: nowrap;
  }
  .topnav a.item:hover,
  .topnav :global(.nav-more-btn:hover) {
    background: var(--hover);
  }
  .topnav .short {
    display: none;
  }
  .topnav.short-labels .long {
    display: none;
  }
  .topnav.short-labels .short {
    display: inline;
  }
  .topnav a.item[aria-current='page'],
  .topnav :global(.nav-more-btn.current) {
    color: var(--text);
    background: var(--selected);
  }
  .topnav :global(.caret) {
    margin-left: 4px;
    font-size: 0.8em;
  }
  /* скрытая копия полосы для замера: размеры — по своему содержимому, места в шапке не занимает
     и страницу не раздвигает */
  .nav-measure {
    position: absolute;
    top: 0;
    left: 0;
    width: 0;
    height: 0;
    overflow: hidden;
    visibility: hidden;
    pointer-events: none;
  }
  .nav-measure .topnav {
    flex: none;
    width: max-content;
    overflow: visible;
  }
  /* пункты меню «Ещё» — полные подписи с признаками, строками */
  .menu-item {
    display: flex;
    align-items: center;
    min-height: 36px;
    padding: 0 12px;
    border-radius: 6px;
    color: var(--text);
    text-decoration: none;
    white-space: nowrap;
  }
  .menu-item:hover,
  .menu-item:focus-visible {
    background: var(--hover);
  }
  .menu-item[aria-current='page'] {
    background: var(--selected);
  }
  /* разделы строками по 44 px — в панели телефона */
  .topnav.rows {
    display: grid;
    gap: 2px;
    overflow: visible;
    margin: 0 0 12px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--border);
  }
  .topnav.rows a {
    display: flex;
    align-items: center;
    min-height: 44px;
    padding: 0 12px;
    color: var(--text);
  }
  .drawer-heading {
    padding: 4px 10px 6px;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .search-btn {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 4px 10px;
    color: var(--muted);
  }
  .search-btn svg {
    width: 16px;
    height: 16px;
  }
  .search-btn kbd {
    font: 11px ui-monospace, Consolas, monospace;
    padding: 1px 4px;
    border: 1px solid var(--border);
    border-radius: 4px;
  }
  .who {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  /* «Внутренние работы» у логина (M7.3 §6.9 п. 1) — подписью «Работы» (имя ссылки — полное): шапка
     с разделами «Проверка» и «Кандидаты» иначе не помещается и на 1440 px */
  .works-link {
    display: inline-flex;
    align-items: center;
    padding: 6px 8px;
    border-radius: 6px;
    color: var(--muted);
    text-decoration: none;
    white-space: nowrap;
  }
  .works-link:hover {
    background: var(--hover);
  }
  .works-link[aria-current='page'] {
    color: var(--text);
    background: var(--selected);
  }
  /* точка внимания (регрессия, пауза) и число кандидатов — у подписи раздела */
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    margin-left: 5px;
    border-radius: 50%;
    background: var(--danger);
    vertical-align: middle;
  }
  /* доступная версия — не тревога: цвет акцента [решение исполнителя M8.9] */
  .update-dot {
    background: var(--accent);
  }
  .nav-num {
    margin-left: 5px;
    padding: 0 6px;
    border-radius: 8px;
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    background: var(--accent);
    color: var(--accent-text);
  }
  .drawer-toggle {
    flex: none;
    display: none;
    place-items: center;
    padding: 6px;
    border: 0;
    background: transparent;
  }
  .drawer-toggle svg {
    display: block;
    width: 20px;
    height: 20px;
  }
  .sidebar {
    grid-area: side;
    position: sticky;
    top: var(--header-h);
    height: calc(var(--app-h) - var(--header-h));
    overflow: auto;
    overscroll-behavior: contain;
    padding: 12px 8px calc(24px + var(--safe-bottom)) max(8px, var(--safe-left));
    background: var(--panel);
    border-right: 1px solid var(--border);
  }
  .scrim {
    display: none;
  }
  .content {
    grid-area: main;
    min-width: 0;
    padding: 24px max(32px, var(--safe-right)) calc(64px + var(--safe-bottom)) 32px;
  }
  .admin {
    max-width: 880px;
    margin: 0 auto;
  }
  .journal-page {
    max-width: 1100px;
    margin: 0 auto;
  }
  .journal-head {
    margin-bottom: 16px;
  }
  .journal-head h1 {
    margin: 2px 0 8px;
  }
  .crumbs {
    font-size: 13px;
  }
  .tag {
    margin-left: 6px;
    font-size: 11px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
  }
  /* метка участника в строке пути — целиком на одной строке (на телефоне переносится вся) */
  .crumbs .tag {
    display: inline-block;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    vertical-align: bottom;
  }
  .tag.ro {
    cursor: help;
  }
  /* полоса журналов и подменю администрирования (раскладка — `.strip`, app.css); линия под
     пунктами — тенью: при прокрутке полосы подчёркивание выбранного не обрезается */
  .subnav {
    margin-bottom: 16px;
    box-shadow: inset 0 -1px var(--border);
  }
  .subnav a {
    padding: 6px 12px;
    color: var(--muted);
    text-decoration: none;
    border-bottom: 2px solid transparent;
  }
  .subnav a[aria-current='page'] {
    color: var(--text);
    border-bottom-color: var(--accent);
  }
  /* числа полосы журналов (§5.3 п. 2) — с «открыто N» у «Вопросов» одним элементом поверх правого
     поля своей ссылки: ссылка оставляет под него место (`--num-w` — измеренная ширина элемента, до
     замера — число знаков × 1ch), элемент сдвинут влево на поле, свою ширину и зазор полосы (2 px,
     `.strip` в app.css) — в ряду он места не занимает: перенос строки на настольном не отрывает ни
     число, ни метку от журнала (ревью r1, M3), щелчок по ним попадает в ссылку */
  .subnav a.counted {
    padding-right: calc(18px + var(--num-w));
  }
  .strip-over {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin: 0 12px 0 calc(-12px - var(--num-w) - 2px);
    align-self: center;
    pointer-events: none;
    scroll-snap-align: none;
  }
  /* ноль — `--muted` без прозрачности: на `--bg` 4,64 : 1 (светлая) и 6,98 : 1 (тёмная), WCAG AA
     (ревью r1, M2); прочие числа — цветом текста */
  .strip-num {
    font-variant-numeric: tabular-nums;
    color: var(--text);
  }
  .strip-num.zero {
    color: var(--muted);
  }
  .strip-over .tag.open {
    margin-left: 0;
    background: var(--accent);
    color: var(--accent-text);
  }
  .welcome {
    max-width: 1000px;
    margin: clamp(8px,3vh,36px) auto;
    text-align: center;
  }

  @media (pointer: coarse) {
    /* разделы шапки в ряд — с зазором между целями (`--touch-gap`, app.css) */
    .topnav:not(.rows) {
      gap: var(--touch-gap);
    }
    /* строки «Разделов» панели — свои правила (44 px, по левому краю) */
    .topnav:not(.rows) .item,
    .topnav:not(.rows) :global(.nav-more-btn) {
      justify-content: center;
      min-height: 44px;
      min-width: 44px;
    }
    .menu-item {
      min-height: 44px;
    }
    .drawer-toggle,
    .search-btn,
    .works-link {
      min-width: 44px;
      min-height: 44px;
    }
    /* зазор полосы при касании — `--touch-gap` */
    .strip-over {
      margin-left: calc(-12px - var(--num-w) - var(--touch-gap));
    }
  }

  /* настольный до 1279: дерево уже, подсказка Ctrl K — только в title */
  @media (max-width: 1279px) {
    .shell {
      grid-template-columns: 260px minmax(0, 1fr);
    }
    .topbar {
      gap: 12px;
    }
    .search-btn kbd,
    .search-label {
      display: none;
    }
  }

  /* планшет и телефон: дерево — выдвижная панель, разделы в шапке — короткими подписями */
  @media (max-width: 1023px) {
    .shell {
      grid-template-columns: minmax(0, 1fr);
      grid-template-areas:
        'top'
        'main';
    }
    .topbar {
      gap: 8px;
      padding-left: max(8px, var(--safe-left));
      padding-right: max(8px, var(--safe-right));
    }
    .drawer-toggle {
      display: grid;
    }
    .topnav:not(.rows) .item,
    .topnav:not(.rows) :global(.nav-more-btn) {
      padding: 6px;
      font-size: 14px;
    }
    .login {
      display: none;
    }
    .sidebar {
      position: fixed;
      top: var(--header-h);
      left: 0;
      bottom: 0;
      z-index: 25;
      width: min(320px, 86vw);
      height: auto;
      transform: translateX(-100%);
      transition: transform 0.18s ease-out;
      box-shadow: none;
    }
    .drawer-open .sidebar {
      transform: none;
      box-shadow: 0 0 32px rgb(0 0 0 / 0.25);
    }
    .drawer-open .scrim {
      display: block;
      position: fixed;
      inset: var(--header-h) 0 0 0;
      z-index: 24;
      background: rgb(0 0 0 / 0.35);
    }
    .content {
      padding: 20px max(20px, var(--safe-right)) calc(56px + var(--safe-bottom)) max(20px, var(--safe-left));
    }
  }
  @media (max-width: 719px) {
    .content {
      padding: 16px max(14px, var(--safe-right)) calc(48px + var(--safe-bottom)) max(14px, var(--safe-left));
    }
  }
  @media (max-width: 419px) {
    .brand {
      display: none;
    }
  }
</style>
