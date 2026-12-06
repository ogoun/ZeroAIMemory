<script lang="ts">
  // «Подключение агента» (§15.5): готовый текст для CLAUDE.md / AGENTS.md и фрагменты
  // настроек по `GET /agent-setup`. Администратор выбирает любого пользователя, пользователь —
  // только себя. Токен можно выпустить тут же: его открытый текст попадает только в команды
  // установки и `zam init` (в блоке и `.mcp.json` его нет: MCP — stdio `zam mcp`, M6) и только в браузере —
  // вместо заглушки сервера `'<токен>'`, серверу в адресе он не уходит. Страница открывается
  // сразу после создания пользователя или выпуска токена (lib/agentSetup.ts). Здесь же —
  // типы подсказок хуков пользователя на сервере (`hooks.<тип>`, §10.3, R5), проактивность идей
  // (`ideas.proactive`, M5.7 §8: раздел дайджеста об идеях и подсказки идей) и режим идей
  // (`ideas.mode`, M6.5 §7: «Идеи: разбирать сам / предлагать мне»). Галочка «Подключить с
  // переносом данных» (M7.6 §9.1) — задание агенту на перенос проекта от сервера
  // (`migration_prompt`); сервер без признака `agent_setup_migrate` — галочка выключена с пояснением.
  // Выпуск токена (решения координатора 141–142): «Название токена» заполнено «<агент> · <решение> ·
  // <дата>», пока его не правили; выпущенный здесь токен можно тут же отозвать — команды
  // возвращаются к заглушке. Галочка «Подключить локально» (M7.6 §9.5 п. 3, признак
  // `agent_setup_local`) — подключение без следа в репозитории: у Claude Code блок и адрес — в
  // CLAUDE.local.md, у прочих — блок без адреса; файлы подключения — в .git/info/exclude.
  // Kimi Code (M8, признак `agent_kimi`): блок — в AGENTS.md (шаблон Codex), MCP — в
  // `.kimi-code/mcp.json`, хуки — в пользовательский `~/.kimi-code/config.toml`: они общие для всех
  // проектов пользователя — об этом предупреждение рядом с выбором агента и у фрагмента хуков.
  // Пороги Rules (признак `rules_thresholds`, после аудита 0.0.21-m8): блок «Правила (Rules)»
  // (`#/agent-setup#rules` — сюда ведёт ссылка «Настройки» плашки «Правил много»): число правил и
  // сумма их L1, при которых дерево предупреждает; дайджест выдаёт до `max(20, порог числа)`.
  // Локальный препроцессинг запроса (M8.4 §2, поле `preprocess` настроек — сервер 0.0.25-m8.4 и
  // новее; у старого блока нет): выключатель, подключение — «как у внутренних работ» (`model: null`)
  // или своё (окно `ModelConnDialog`, то же, что у «Внутренних работ»), «Проверить подключение»,
  // бюджет времени (секунды; в API — мс), шагов, размер справки, порог длины запроса; что делает и
  // чем платит — словами, состояние `effective` — словами, облачный адрес — предупреждением; отказ
  // сервера 400/422 — у своего поля (`lib/preprocess.ts`). M8.10 §17.5 (признак
  // `preprocess_server_default`): вместо флажка — три положения «Как на сервере», «Включена»,
  // «Выключена» и подпись действующего значения; без признака — прежний флажок.
  import { onMount, tick } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import ModelConnDialog from '../components/ModelConnDialog.svelte';
  import Prompt, { type Ask } from '../components/Prompt.svelte';
  import TokenNameField from '../components/TokenNameField.svelte';
  import TokenScopeField from '../components/TokenScopeField.svelte';
  import TokenShown from '../components/TokenShown.svelte';
  import {
    ApiError,
    SETUP_AGENT_KINDS,
    HOOK_KINDS,
    agentSetup,
    errorText,
    getUserSettings,
    isAdminSession,
    issueOwnToken,
    issueToken,
    listSolutions,
    listVault,
    revokeOwnToken,
    revokeToken,
    serverFeatures,
    setUserHooks,
    setUserIdeas,
    setUserRules,
    RULES_WARN_DEFAULT,
    RULES_WARN_RANGE,
    type RulesSettings,
    type Access,
    type AgentKind,
    type AgentSetup,
    type HookFlags,
    type HookKind,
    type IdeasMode,
    type IssuedToken,
    type Lang,
    type Me,
    type SolutionItem,
    type TokenScopeReq,
    type User,
    type UserSettings,
    type VaultItem,
    withToken,
  } from '../lib/api';
  import { takeIssued } from '../lib/agentSetup';
  import { compactCard, initCards } from '../lib/initCmd';
  import { copyText } from '../lib/clipboard';
  import { href } from '../lib/router';
  import { defaultTokenName } from '../lib/tokenName';
  import {
    BUDGET_S_RANGE,
    PRE_CHOICES,
    PRE_DEFAULTS,
    PRE_RANGES,
    choiceNotice,
    choiceOf,
    choicePatch,
    connSummary,
    defaultsText,
    effectiveText,
    externalHost,
    fieldError,
    formOf,
    hasChoices,
    msToSeconds,
    nowText,
    numbersPatch,
    parsePreprocess,
    warningHost,
    type PreChoice,
    type PreprocessField,
    type PreprocessForm,
    type PreprocessNumber,
    type PreprocessSettings,
  } from '../lib/preprocess';
  import { connInput, patchPreprocess, testPreprocessModel, type ModelConn, type ModelConnBody } from '../lib/worksApi';
  import { blockedText, testFailText, withSlots } from '../lib/worksText';

  let { me, users, onexpired }: { me: Me; users: User[]; onexpired: () => void } = $props();

  let admin = $derived(isAdminSession(me));
  const handoff = takeIssued();

  const AGENT_TITLE: Record<AgentKind, string> = {
    claude: 'Claude Code (CLAUDE.md)',
    agents: 'AGENTS.md (Codex, Cursor и др.)',
    codex: 'Codex (AGENTS.md и хуки Codex)',
    kimi: 'Kimi Code (AGENTS.md и хуки Kimi)',
  };
  /** Агент в названии токена по умолчанию. */
  const AGENT_SHORT: Record<AgentKind, string> = {
    claude: 'Claude Code',
    agents: 'AGENTS.md',
    codex: 'Codex',
    kimi: 'Kimi Code',
  };
  /** Пояснение к команде с порогом сжатия (M8.5, «Чистый контекст»). */
  const COMPACT_NOTE =
    'Агент сжимает историю у 150 тыс. токенов, а не у края окна: средний контекст шага — в разы меньше, состояние работы после сжатия передаёт память.';
  /** Команды sh и PowerShell различаются (особые символы в адресе) — две строки (lib/initCmd.ts). */
  const COMPACT_TWO_NOTE = 'Первая строка — sh, вторая — PowerShell.';
  const COMPACT_KIMI_NOTE =
    'У Kimi Code порог (max_input_size модели default_model) пишется в ~/.kimi-code/config.toml — он общий для всех проектов пользователя; копия прежнего файла — config.toml.bak-zam.';
  /** Предупреждение у фрагмента хуков Kimi Code (M8). */
  const KIMI_HOOKS_NOTE =
    'Хуки Kimi Code — только пользовательские: zam init пишет их в ~/.kimi-code/config.toml (копия прежнего файла — config.toml.bak-zam), и они общие для всех проектов пользователя. В проекте без памяти (нет .zeroaimemory/ и solution.toml) хуки молчат.';
  const HOOK_TITLE: Record<HookKind, string> = {
    session_start: 'Дайджест при старте сессии (SessionStart)',
    prompt: 'Подсказки к запросу пользователя (UserPromptSubmit)',
    pre_tool: 'Подсказки перед правкой файла и командой (PreToolUse)',
    post_tool: 'Подсказки к ошибке инструмента (PostToolUseFailure)',
    checkpoint: 'Напоминание записать итоги (Stop, PreCompact)',
    subagent_start: 'Бриф субагенту при его запуске (SubagentStart)',
    file_context: 'Знание о файле перед правкой и после чтения (PreToolUse, PostToolUse)',
    session_journal: 'Журнал сессии и подсказки по нему (PostToolUse)',
    recovery: 'Восстановление после сжатия контекста и возобновления (SessionStart)',
    code_map: 'Карта кода: строка в дайджесте, раздел «Код» брифа, фоновая синхронизация',
  };

  /** Пользователь из адреса `#/agent-setup?user=<id>#rules` (ссылка «Настройки» плашки
   * «Правил много» другого пользователя, аудит 2, B14) — только администратору. */
  function userFromHash(): string {
    const q = location.hash.split('?')[1]?.split('#')[0] ?? '';
    return isAdminSession(me) ? (new URLSearchParams(q).get('user') ?? '') : '';
  }

  /** Выбранный пользователь; пусто — свой. */
  let picked = $state(handoff?.user ?? userFromHash());
  let userId = $derived(picked || me.user_id);
  /** Токен для команд установки и `zam init` (только что выпущенный). */
  let issued = $state<IssuedToken | null>(handoff?.token ?? null);
  /** Окно с новым токеном (показывается один раз). */
  let shown = $state<IssuedToken | null>(handoff?.token ?? null);

  let agent = $state<AgentKind>('claude');
  let solMode = $state<'auto' | 'new' | 'existing'>('auto');
  let existing = $state('');
  /** GUID нового решения: выдаёт сервер при первом запросе `solution=new`, дальше — он же. */
  let newGuid = $state('');
  let name = $state('');
  let mcp = $state(true);
  let hooks = $state(true);
  let rulesMode = $state<'server' | 'on' | 'off'>('server');
  let lang = $state<Lang>('ru');
  /** «Подключить с переносом данных»: задание агенту на перенос проекта. */
  let migrate = $state(false);
  /** Сервер умеет задание на перенос (`agent_setup_migrate`); `null` — ещё не узнали. */
  let migrateOk = $state<boolean | null>(null);
  /** «Подключить локально»: без следа в репозитории (`local=true`). */
  let local = $state(false);
  /** Сервер умеет «Подключить локально» (`agent_setup_local`); `null` — ещё не узнали. */
  let localOk = $state<boolean | null>(null);
  /** Ответ на экране получен с `local=true` (подпись блока — по нему, а не по галочке). */
  let shownLocal = $state(false);
  /** Сервер умеет Kimi Code (`agent_kimi`); `null` — ещё не узнали. */
  let kimiOk = $state<boolean | null>(null);
  /** Сервер с «Чистым контекстом» (`fresh_context`, M8.5): команда с порогом сжатия. */
  let freshOk = $state(false);
  /** Сервер с тремя положениями справки (`preprocess_server_default`, M8.10 §17.5). */
  let preServerOk = $state(false);

  let setup = $state<AgentSetup | null>(null);
  let error = $state('');
  let solutions = $state<SolutionItem[]>([]);
  let tokenName = $state('');
  /** Название токена правил человек: значение по умолчанию больше не подставляется. */
  let nameEdited = $state(false);
  let nameError = $state('');
  let nameInput = $state<HTMLInputElement>();
  let tokenAccess = $state<Access>('rw');
  /** Блок «Доступ» (M8.2 §1.5): область выпускаемого токена, `null` — «всё». */
  let tokenScope = $state<TokenScopeReq | null>(null);
  let scopeField = $state<TokenScopeField>();
  let tokError = $state('');
  /** Итог отзыва выпущенного здесь токена. */
  let tokNotice = $state('');
  let ask = $state<Ask | null>(null);
  let flags = $state<HookFlags | null>(null);
  /** `ideas.proactive` пользователя (`null` — ещё не прочитано). */
  let ideasOn = $state<boolean | null>(null);
  /** `ideas.mode` пользователя: `review` — разбирать сам, `propose` — предлагать мне. */
  let ideasMode = $state<IdeasMode>('review');
  let flagsError = $state('');
  /** Пороги Rules пользователя (`null` — не прочитаны или сервер без `rules_thresholds`). */
  let rulesCfg = $state<RulesSettings | null>(null);
  let warnCount = $state<number>(RULES_WARN_DEFAULT.count);
  let warnTokens = $state<number>(RULES_WARN_DEFAULT.tokens);
  let rulesError = $state('');
  let rulesNotice = $state('');
  let rulesBusy = $state(false);
  let rulesDirty = $derived(
    rulesCfg !== null && (warnCount !== rulesCfg.warn_count || warnTokens !== rulesCfg.warn_tokens),
  );
  /** Переход по ссылке «Настройки» плашки (`#…#rules`) — блок прокручивается один раз, когда
   * он уже на странице. */
  let rulesScrolled = false;
  /** Поколение загрузки и правок настроек: ответ для прежнего пользователя (администратор
   * сменил выбор) не попадает в форму нового (аудит 2, B13). */
  let flagsSeq = 0;
  let copied = $state('');
  let copyHint = $state('');

  let self = $derived(userId === me.user_id);
  let userName = $derived(users.find((u) => u.id === userId)?.name ?? me.name);
  /** Решения выбранного пользователя: администратору — его собственные, пользователю — все свои. */
  let userSolutions = $derived(
    admin ? solutions.filter((s) => s.owner.id === userId) : solutions,
  );
  /** Решение в названии токена по умолчанию. */
  let solTitle = $derived(
    name.trim() ||
      (solMode === 'existing' ? userSolutions.find((s) => s.agent_solution_id === existing)?.name : undefined) ||
      'новое решение',
  );
  let tokenDefault = $derived(defaultTokenName(AGENT_SHORT[agent], solTitle, new Date()));

  // название по умолчанию следует за агентом и решением, пока человек его не правил
  $effect(() => {
    if (!nameEdited) tokenName = tokenDefault;
  });

  function fail(e: unknown): string {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return '';
    }
    return errorText(e);
  }

  /** `X-Zam-User` администратора (пользователь действует только за себя). */
  const asUser = () => (admin ? userId : undefined);

  let seq = 0;
  async function load() {
    const n = ++seq;
    const solution =
      solMode === 'auto' ? 'auto' : solMode === 'new' ? newGuid || 'new' : existing || 'auto';
    try {
      const r = await agentSetup(
        {
          agent,
          solution,
          name: solMode === 'auto' ? undefined : name.trim() || undefined,
          mcp,
          hooks: agent !== 'agents' && hooks,
          rulesWrite: rulesMode === 'server' ? undefined : rulesMode === 'on',
          lang,
          tokenPlaceholder: issued !== null,
          migrate: migrate && migrateOk === true,
          local: local && localOk === true,
        },
        asUser(),
      );
      if (n !== seq) return;
      if (solMode === 'new' && !newGuid && r.solution) newGuid = r.solution.agent_solution_id;
      setup = r;
      shownLocal = local && localOk === true;
      error = '';
    } catch (e) {
      if (n === seq) error = fail(e);
    }
  }

  // любые опции — новый фрагмент (с небольшой задержкой при наборе имени)
  $effect(() => {
    void [agent, solMode, existing, name, mcp, hooks, rulesMode, lang, userId, issued, migrate, migrateOk, local, localOk];
    const t = setTimeout(load, 150);
    return () => clearTimeout(t);
  });

  async function loadSolutions() {
    try {
      solutions = await listSolutions();
    } catch (e) {
      error = fail(e);
    }
  }

  async function loadFlags() {
    const my = ++flagsSeq;
    const uid = userId;
    flagsError = '';
    flags = null;
    ideasOn = null;
    // пороги прежнего пользователя не остаются в форме, пока читаются новые (B13)
    rulesCfg = null;
    rulesError = '';
    rulesNotice = '';
    resetPre();
    try {
      const s = await getUserSettings(admin ? uid : null);
      if (my !== flagsSeq) return;
      flags = s.hooks;
      ideasOn = s.ideas?.proactive ?? true;
      ideasMode = s.ideas?.mode === 'propose' ? 'propose' : 'review';
      showRules(s.rules ?? null);
      showPre(s);
    } catch (e) {
      if (my !== flagsSeq) return;
      flagsError = fail(e);
    }
    await scrollToRules();
  }

  /** Прокрутка к блоку порогов по `#rules` — когда блок отрисован (иначе — при следующей
   * загрузке). */
  async function scrollToRules() {
    if (rulesScrolled || !location.hash.endsWith('#rules')) return;
    await tick();
    const el = document.getElementById('setup-rules');
    if (!el) return;
    rulesScrolled = true;
    el.scrollIntoView({ block: 'start' });
    el.querySelector<HTMLInputElement>('input')?.focus({ preventScroll: true });
  }

  // повторный переход по ссылке «Настройки» на открытой странице: пользователь из адреса и
  // новая прокрутка (компонент маршрута не пересоздаётся)
  onMount(() => {
    const onhash = () => {
      if (!location.hash.startsWith('#/agent-setup')) return;
      const u = userFromHash();
      if (u && u !== picked) picked = u;
      rulesScrolled = false;
      void scrollToRules();
    };
    window.addEventListener('hashchange', onhash);
    return () => window.removeEventListener('hashchange', onhash);
  });

  function showRules(r: RulesSettings | null) {
    rulesCfg = r;
    if (r) {
      warnCount = r.warn_count;
      warnTokens = r.warn_tokens;
    }
  }

  async function saveRules(e: SubmitEvent) {
    e.preventDefault();
    if (!rulesCfg) return;
    // только изменённые поля: параллельная правка другого поля не затирается (B13)
    const r: { warn_count?: number; warn_tokens?: number } = {};
    if (warnCount !== rulesCfg.warn_count) r.warn_count = warnCount;
    if (warnTokens !== rulesCfg.warn_tokens) r.warn_tokens = warnTokens;
    await patchRules(r, 'Пороги сохранены');
  }

  async function resetRules() {
    await patchRules(
      { warn_count: RULES_WARN_DEFAULT.count, warn_tokens: RULES_WARN_DEFAULT.tokens },
      'Пороги — по умолчанию',
    );
  }

  async function patchRules(r: { warn_count?: number; warn_tokens?: number }, done: string) {
    // адресат — пользователь формы на момент нажатия; ответ после смены выбора — не в форму
    const my = flagsSeq;
    const uid = userId;
    rulesError = '';
    rulesNotice = '';
    rulesBusy = true;
    try {
      const s = await setUserRules(admin ? uid : null, r);
      if (my !== flagsSeq) return;
      showRules(s.rules ?? null);
      rulesNotice = done;
    } catch (e) {
      if (my !== flagsSeq) return;
      rulesError = fail(e);
    } finally {
      rulesBusy = false;
    }
  }

  // ---- локальный препроцессинг запроса (M8.4 §2) ----

  /** Настройки препроцессинга (`null` — не прочитаны или сервер без `preprocess`). */
  let pre = $state<PreprocessSettings<ModelConn> | null>(null);
  /** Подключение внутренних работ пользователя — вариант «как у внутренних работ». */
  let worksModel = $state<ModelConn | null>(null);
  /** Поля пределов (бюджет — в секундах). */
  let preForm = $state<PreprocessForm>(formOf(PRE_DEFAULTS));
  /** Ошибки по полям (проверка до отправки, 400/422 сервера). */
  let preErrors = $state<Partial<Record<PreprocessField, string>>>({});
  /** Ошибка блока не про поле и итог действия. */
  let preError = $state('');
  let preNotice = $state('');
  let preBusy = $state(false);
  /** Итог «Проверить подключение»: удача — строкой статуса, неудача — ошибкой. */
  let preTestOk = $state('');
  let preTestError = $state('');
  let preTesting = $state(false);
  /** «Своё подключение» выбрано, но ещё не сохранено (пока действует подключение внутренних работ). */
  let ownPick = $state(false);
  /** Адрес записи Vault своего подключения изменён после сохранения (409 `vault_changed`). */
  let preChange = $state<{ was: string; now: string } | null>(null);
  /** Записи личного Vault пользователя для окна подключения (читаются при первом открытии). */
  let preVault = $state<VaultItem[]>([]);
  let preVaultLocked = $state('');
  let preVaultUser = '';
  let preConnDlg = $state<ModelConnDialog>();
  /** Окна-подтверждения: «как у внутренних работ» (своё подключение удалится) и новый адрес. */
  let preDropOpen = $state(false);
  let preConfirmOpen = $state(false);

  /** Пределы набраны иначе, чем сохранены (или с ошибкой). */
  let preDirty = $derived.by(() => {
    if (!pre) return false;
    const r = numbersPatch(preForm, pre);
    return 'errors' in r || Object.keys(r.patch).length > 0;
  });
  /** Сохранённые пределы — умолчания сервера. */
  let preIsDefault = $derived(!!pre && (Object.keys(PRE_DEFAULTS) as PreprocessNumber[]).every((k) => pre![k] === PRE_DEFAULTS[k]));

  /** `?user=` проверки — только чужому пользователю администратора (как у «Внутренних работ»). */
  const preTarget = () => (admin && !self ? userId : null);

  function resetPre() {
    pre = null;
    worksModel = null;
    preErrors = {};
    preError = '';
    preNotice = '';
    preTestOk = '';
    preTestError = '';
    ownPick = false;
    preChange = null;
    preVault = [];
    preVaultLocked = '';
    preVaultUser = '';
  }

  /** Настройки из ответа: `keepForm` — набранные, но не сохранённые пределы не сбрасываются
   * (выключатель и подключение пределов не трогают). */
  function showPre(s: UserSettings, keepForm = false) {
    const keep = keepForm && preDirty;
    pre = parsePreprocess<ModelConn>(s.preprocess);
    worksModel = s.works?.model ?? null;
    if (pre && !keep) preForm = formOf(pre);
    if (pre?.model) ownPick = false;
  }

  /** Отказ сервера → у поля (`preprocess.<поле>: …`, 400/422), иначе — ошибкой блока. */
  function preFail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return;
    }
    const f = e instanceof ApiError && (e.status === 400 || e.status === 422) ? fieldError(e.message) : null;
    // ошибки подключения (`preprocess.model.…`) показывает его окно; здесь — выключатель и пределы
    if (f && f.field !== 'model') preErrors = { ...preErrors, [f.field]: f.text };
    else preError = errorText(e);
  }

  /** 409 «адрес изменён»: был → стал. */
  function changeOf(e: unknown): { was: string; now: string } | null {
    if (!(e instanceof ApiError) || e.status !== 409 || e.problem?.code !== 'vault_changed') return null;
    return { was: String(e.problem.was ?? '?'), now: String(e.problem.now ?? '?') };
  }

  function clearPreMessages() {
    preError = '';
    preNotice = '';
    preTestOk = '';
    preTestError = '';
  }

  /** Ошибку поля снимает правка поля. */
  function clearPreError(k: PreprocessField) {
    if (preErrors[k]) preErrors = { ...preErrors, [k]: undefined };
  }

  /** Выбор не принят: положения справки и прежний флажок — снова по сохранённой настройке.
   * `checked={…}` Svelte 5 идёт через кэширующий `set_checked`, и новый объект `pre` с тем же
   * значением DOM не возвращает (i:01M95GH1FDEPNRRJ0X5QQGKANE) — выставляем узлы явно. */
  function resetPreInputs() {
    if (!pre) return;
    const want = choiceOf(pre);
    const root = document.getElementById('setup-preprocess');
    for (const el of root?.querySelectorAll<HTMLInputElement>('input[name="pre-choice"]') ?? []) {
      el.checked = el.value === want;
    }
    const box = root?.querySelector<HTMLInputElement>('input[name="pre-enabled"]');
    if (box) box.checked = pre.enabled;
  }

  /** Справка локальной модели: три положения (M8.10 §17.5; `server` — `null`, «как на сервере»)
   * и прежний флажок сервера без признака (`on` | `off`) — один обработчик. */
  async function setPreChoice(c: PreChoice) {
    const my = flagsSeq;
    const uid = userId;
    clearPreMessages();
    clearPreError('enabled');
    preBusy = true;
    try {
      const r = await patchPreprocess({ enabled: choicePatch(c) }, admin ? uid : null);
      if (my !== flagsSeq) return;
      showPre(r, true);
      preNotice = choiceNotice(c);
    } catch (e) {
      if (my !== flagsSeq) return;
      preFail(e);
      resetPreInputs();
    } finally {
      preBusy = false;
    }
  }

  async function savePreNumbers(e: SubmitEvent) {
    e.preventDefault();
    if (!pre) return;
    const r = numbersPatch(preForm, pre);
    if ('errors' in r) {
      preErrors = { ...preErrors, ...r.errors };
      await tick();
      document.querySelector<HTMLInputElement>('#setup-preprocess .pre-form [aria-invalid="true"]')?.focus();
      return;
    }
    if (Object.keys(r.patch).length) await patchPreNumbers(r.patch, 'Пределы сохранены.');
  }

  async function resetPreNumbers() {
    await patchPreNumbers({ ...PRE_DEFAULTS }, 'Пределы — по умолчанию.');
  }

  /** Правка пределов: только переданные поля; ошибки — у полей. */
  async function patchPreNumbers(patch: Partial<Record<PreprocessNumber, number>>, done: string) {
    const my = flagsSeq;
    const uid = userId;
    clearPreMessages();
    preErrors = { ...preErrors, budget_ms: undefined, max_steps: undefined, out_tokens: undefined, min_prompt_chars: undefined };
    preBusy = true;
    try {
      const r = await patchPreprocess(patch, admin ? uid : null);
      if (my !== flagsSeq) return;
      showPre(r);
      preNotice = done;
    } catch (e) {
      if (my !== flagsSeq) return;
      preFail(e);
    } finally {
      preBusy = false;
    }
  }

  /** Записи Vault пользователя для окна подключения (как у «Внутренних работ»). */
  async function loadPreVault() {
    const uid = userId;
    try {
      const v = await listVault(uid, 'knowledge');
      if (uid !== userId) return;
      preVault = v.items;
      preVaultLocked = v.locked ? (v.reason ?? 'Vault заблокирован') : '';
      preVaultUser = uid;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      preVault = [];
    }
  }

  async function openPreConn() {
    if (preVaultUser !== userId) await loadPreVault();
    preConnDlg?.show();
  }

  function pickOwnConn() {
    ownPick = true;
    clearPreMessages();
    void openPreConn();
  }

  /** «Как у внутренних работ»: сохранённое своё подключение удаляется — после подтверждения. */
  function pickWorksConn() {
    clearPreMessages();
    if (pre?.model) preDropOpen = true;
    else ownPick = false;
  }

  async function dropOwnConn() {
    const uid = userId;
    try {
      const r = await patchPreprocess({ model: null }, admin ? uid : null);
      showPre(r, true);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      const f = e instanceof ApiError && e.status === 422 ? fieldError(e.message) : null;
      throw new Error(
        f?.field === 'enabled'
          ? 'Нельзя: препроцессинг включён, а у внутренних работ подключения нет — сначала выключите препроцессинг или подключите модель на странице «Внутренние работы».'
          : errorText(e),
      );
    }
    preDropOpen = false;
    preChange = null;
    preNotice = 'Своё подключение удалено: препроцессинг берёт подключение внутренних работ.';
  }

  /** Своё подключение из окна: итог — текстом, отказ — исключением (текст — в окне). */
  async function savePreModel(body: ModelConnBody): Promise<string | null> {
    const uid = userId;
    try {
      const r = await patchPreprocess({ model: body }, admin ? uid : null);
      showPre(r, true);
      preChange = null;
      // подключение есть — прежний отказ включения «нет подключения» больше не про него
      clearPreError('enabled');
      const host = warningHost(r.warnings);
      return `Своё подключение сохранено.${host ? ` Адрес вне локальной сети (${host}): текст памяти будет уходить этому поставщику.` : ''}`;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        onexpired();
        return null;
      }
      const ch = changeOf(e);
      if (ch) {
        preChange = ch;
        throw new Error(
          `Адрес записи изменён после сохранения: был ${ch.was} → стал ${ch.now}. Подтвердите новый адрес («Подтвердить адрес» в блоке) или верните прежний в записи Vault.`,
        );
      }
      throw new Error(errorText(e));
    }
  }

  /** Проверка подключения препроцессинга (своего, без него — внутренних работ); после неё —
   * настройки заново: проверка могла снять паузу подключения внутренних работ. */
  async function runPreTest(): Promise<{ text: string; ok: boolean }> {
    const my = flagsSeq;
    const uid = userId;
    try {
      const r = await testPreprocessModel(preTarget());
      const name = pre?.model?.model ?? worksModel?.model ?? '';
      try {
        const s = await getUserSettings(admin ? uid : null);
        if (my === flagsSeq) showPre(s, true);
      } catch {
        /* состояние обновится при следующей загрузке */
      }
      // M8.10 §3.2: за итогом — слоты сервера модели (у одного слота — совет)
      const text = r.ok ? `Подключение работает: ответ за ${r.ms ?? '?'} мс.` : testFailText(r, name);
      return { text: withSlots(text, r.total_slots), ok: r.ok };
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        onexpired();
        return { text: '', ok: false };
      }
      const ch = changeOf(e);
      if (ch && pre?.model) {
        preChange = ch;
        return {
          text: `Адрес своего подключения изменён: был ${ch.was} → стал ${ch.now}. Если меняли вы — «Подтвердить адрес»; если нет — верните прежний адрес в записи Vault.`,
          ok: false,
        };
      }
      if (ch) {
        return {
          text: `Адрес подключения внутренних работ изменён: был ${ch.was} → стал ${ch.now} — подтвердите его на странице «Внутренние работы».`,
          ok: false,
        };
      }
      return { text: errorText(e), ok: false };
    }
  }

  async function testPre() {
    clearPreMessages();
    preTesting = true;
    const r = await runPreTest();
    preTesting = false;
    if (r.ok) preTestOk = r.text;
    else preTestError = r.text;
  }

  /** «Подтвердить адрес» своего подключения: `confirm_url` = «стал». */
  async function confirmPreAddress() {
    const m = pre?.model;
    const ch = preChange;
    if (!m || !ch) throw new Error('Своего подключения нет: сохраните его заново.');
    try {
      // только поля входа: `pinned`, `host`, `external` ответа сервер в `PATCH` не принимает
      const r = await patchPreprocess({ model: { ...connInput(m), confirm_url: ch.now } }, admin ? userId : null);
      showPre(r, true);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      const again = changeOf(e);
      if (again) {
        preChange = again;
        throw new Error(`Адрес снова изменился: был ${again.was} → стал ${again.now}. Проверьте новый адрес и подтвердите ещё раз.`);
      }
      throw new Error(errorText(e));
    }
    preConfirmOpen = false;
    preChange = null;
    preNotice = `Адрес подтверждён: ${ch.now}.`;
  }

  $effect(() => {
    void userId;
    loadFlags();
  });

  function pickUser(e: Event) {
    const v = (e.currentTarget as HTMLSelectElement).value;
    if (v === userId) return;
    picked = v;
    // токен другого пользователя к новому не подходит; решения — его собственные
    issued = null;
    existing = '';
    newGuid = '';
    if (solMode === 'existing') solMode = 'auto';
  }

  async function setFlag(k: HookKind, on: boolean) {
    flagsError = '';
    try {
      flags = (await setUserHooks(admin ? userId : null, { [k]: on })).hooks;
    } catch (e) {
      flagsError = fail(e);
      await loadFlags();
    }
  }

  async function setIdeas(on: boolean) {
    flagsError = '';
    try {
      ideasOn = (await setUserIdeas(admin ? userId : null, { proactive: on })).ideas.proactive;
    } catch (e) {
      flagsError = fail(e);
      await loadFlags();
    }
  }

  async function setIdeasMode(m: IdeasMode) {
    flagsError = '';
    try {
      const r = await setUserIdeas(admin ? userId : null, { mode: m });
      ideasMode = r.ideas.mode === 'propose' ? 'propose' : 'review';
    } catch (e) {
      flagsError = fail(e);
      await loadFlags();
    }
  }

  async function issue(e: SubmitEvent) {
    e.preventDefault();
    tokError = '';
    tokNotice = '';
    if (!tokenName.trim()) {
      nameError = 'Укажите название токена';
      nameInput?.focus();
      return;
    }
    if (scopeField && !scopeField.check()) return;
    try {
      const t =
        admin && !self
          ? await issueToken(userId, tokenName, tokenAccess, tokenScope)
          : await issueOwnToken(tokenName, tokenAccess, tokenScope);
      scopeField?.reset();
      nameEdited = false;
      tokenName = tokenDefault;
      issued = t;
      shown = t;
    } catch (err) {
      tokError = fail(err);
    }
  }

  /** «Отозвать этот токен» — подтверждение тем же окном, что в «Аккаунте»; ошибка — в окне. После
   * отзыва в командах снова заглушка `<токен>`. */
  function revokeIssued() {
    const t = issued;
    if (!t) return;
    tokError = '';
    tokNotice = '';
    ask = {
      title: 'Отозвать токен?',
      message: `Токен «${t.info.name}» (zam_${t.info.prefix}…) перестанет работать сразу: агенты и CLI с ним потеряют доступ. Вернуть его нельзя — только выпустить новый.`,
      confirm: 'Отозвать',
      danger: true,
      run: async () => {
        try {
          if (admin && t.info.user_id !== me.user_id) await revokeToken(t.info.id);
          else await revokeOwnToken(t.info.id);
        } catch (err) {
          if (err instanceof ApiError && err.status === 401) return onexpired();
          throw new Error(errorText(err));
        }
        if (issued?.info.id === t.info.id) issued = null;
        if (shown?.info.id === t.info.id) shown = null;
        tokNotice = `Токен «${t.info.name}» отозван: в командах снова заглушка <токен>.`;
      },
      // кнопка ушла вместе с отзывом — фокус на итог
      refocus: () => document.querySelector('[data-testid="setup-token-notice"]'),
    };
  }

  const json = (v: unknown) => `${JSON.stringify(v, null, 2)}\n`;

  async function copy(key: string, text: string) {
    copyHint = '';
    copied = '';
    if (await copyText(text)) {
      copied = key;
      return;
    }
    copyHint = key;
  }

  /** Фрагменты по порядку §15.5. */
  let blocks = $derived.by(() => {
    const s = setup && issued ? withToken(setup, issued.plaintext) : setup;
    if (!s) return [];
    const blockFile = s.agent === 'claude' ? (shownLocal ? 'CLAUDE.local.md' : 'CLAUDE.md') : 'AGENTS.md';
    const out: { key: string; title: string; file?: string; text: string; note?: string }[] = [
      { key: 'block', title: 'Текст для ' + blockFile, file: blockFile, text: s.block },
    ];
    if (s.solution_toml)
      out.push({ key: 'toml', title: 'solution.toml', file: '.zeroaimemory/solution.toml', text: s.solution_toml });
    if (s.mcp_json) out.push({ key: 'mcp', title: 'Фрагмент .mcp.json', file: '.mcp.json', text: json(s.mcp_json) });
    if (s.claude_settings)
      out.push({ key: 'hooks', title: 'Хуки Claude Code', file: '.claude/settings.json', text: json(s.claude_settings) });
    if (s.codex_hooks)
      out.push({ key: 'hooks', title: 'Хуки Codex', file: '.codex/hooks.json', text: json(s.codex_hooks) });
    if (s.kimi_mcp_json)
      out.push({ key: 'mcp', title: 'Фрагмент .kimi-code/mcp.json', file: '.kimi-code/mcp.json', text: json(s.kimi_mcp_json) });
    if (s.kimi_config)
      out.push({
        key: 'hooks',
        title: 'Хуки Kimi Code',
        file: '~/.kimi-code/config.toml',
        text: s.kimi_config,
        note: KIMI_HOOKS_NOTE,
      });
    out.push(
      { key: 'install-win', title: 'Установка zam — Windows (PowerShell)', text: s.install.windows },
      { key: 'install-linux', title: 'Установка zam — Linux', text: s.install.linux },
    );
    // строка без особых символов — одна карточка для sh, PowerShell и cmd.exe (lib/initCmd.ts)
    out.push(...initCards(s.init_cmd));
    // M8.5: порог сжатия контекста — та же команда с `--compact auto` (по желанию; без флага
    // `zam init` пороги агента не трогает). У AGENTS.md без хуков порога нет.
    if (s.agent !== 'agents' && freshOk) {
      const c = compactCard(s.init_cmd);
      const note = c.two ? COMPACT_NOTE + ' ' + COMPACT_TWO_NOTE : COMPACT_NOTE;
      out.push({
        key: 'init-compact',
        title: 'zam init с порогом сжатия контекста (по желанию)',
        text: c.text,
        note: s.agent === 'kimi' ? note + ' ' + COMPACT_KIMI_NOTE : note,
      });
    }
    return out;
  });

  /** Текст задания на перенос (только при выбранной галочке и ответе сервера с полем). */
  let migration = $derived(migrate && migrateOk ? (setup?.migration_prompt ?? '') : '');

  onMount(() => {
    loadSolutions();
    serverFeatures()
      .then((f) => {
        migrateOk = f.includes('agent_setup_migrate');
        localOk = f.includes('agent_setup_local');
        kimiOk = f.includes('agent_kimi');
        freshOk = f.includes('fresh_context');
        preServerOk = f.includes('preprocess_server_default');
      })
      .catch(() => {
        migrateOk = false;
        localOk = false;
        kimiOk = false;
        freshOk = false;
        preServerOk = false;
      });
  });
</script>

<section class="panel setup">
  <h2>Подключение агента</h2>
  <p class="muted small">
    Готовый блок инструкции и фрагменты настроек. Токена в блоке и в <code>.mcp.json</code> нет: MCP
    подключается через <code>zam mcp</code>, а он, как <code>zam</code> и хуки, берёт токен из
    <code>~/.zeroaimemory/config.toml</code> (пишет <code>zam init --token</code>) или <code>ZAM_TOKEN</code>.
    Однострочник <code>zam init</code> делает всё сам. Старый <code>.mcp.json</code> с HTTP работает, но без
    учёта сессии — пересоздайте его через <code>zam init</code> или фрагмент ниже.
  </p>

  <div class="form" role="group" aria-label="Параметры подключения">
    {#if admin}
      <label>
        Пользователь
        <select value={userId} onchange={pickUser} aria-label="Пользователь">
          {#each users as u (u.id)}
            <option value={u.id}>{u.name}{u.id === me.user_id ? ' (вы)' : ''}</option>
          {/each}
        </select>
      </label>
    {:else}
      <p class="muted small">Пользователь <b>{me.name}</b>.</p>
    {/if}

    <fieldset>
      <legend>Агент</legend>
      {#each SETUP_AGENT_KINDS as a (a)}
        <label class="opt">
          <input type="radio" name="agent" value={a} bind:group={agent} disabled={a === 'kimi' && kimiOk === false} />
          {AGENT_TITLE[a]}
          {#if a === 'kimi' && kimiOk === false}<span class="muted small">— сервер без Kimi Code: обновите сервер</span>{/if}
        </label>
      {/each}
      {#if agent === 'kimi'}
        <p class="warn small" role="note" data-testid="kimi-note">
          Kimi Code: блок — в AGENTS.md (тот же, что у Codex), MCP — в .kimi-code/mcp.json проекта (Kimi берёт его
          после доверия проекту), хуки — в ~/.kimi-code/config.toml: они общие для всех проектов пользователя.
          Подсказки хуков Kimi показывает со следующим запросом пользователя.
        </p>
      {/if}
    </fieldset>

    <fieldset>
      <legend>Решение</legend>
      <label class="opt"><input type="radio" name="sol" value="auto" bind:group={solMode} /> Агент создаст сам (<code>zam init</code>)</label>
      <label class="opt"><input type="radio" name="sol" value="new" bind:group={solMode} /> Новое (GUID выдаст сервер)</label>
      <label class="opt">
        <input type="radio" name="sol" value="existing" bind:group={solMode} disabled={!userSolutions.length} /> Существующее
      </label>
      {#if solMode === 'existing'}
        <select bind:value={existing} aria-label="Решение">
          <option value="" disabled>— выберите —</option>
          {#each userSolutions as s (s.agent_solution_id)}
            <option value={s.agent_solution_id}>{s.name} · {s.agent_solution_id}{s.role === 'member' ? ' (участник)' : ''}</option>
          {/each}
        </select>
      {/if}
      {#if solMode !== 'auto'}
        <input placeholder={solMode === 'new' ? 'Имя решения' : 'Имя (по умолчанию — из реестра)'} bind:value={name} maxlength="128" aria-label="Имя решения" />
      {/if}
    </fieldset>

    <div class="migrate-opt">
      <label class="opt">
        <input type="checkbox" bind:checked={migrate} disabled={migrateOk !== true} aria-describedby="migrate-note" />
        Подключить с переносом данных
      </label>
      <p class="muted small" id="migrate-note">
        {#if migrateOk === false}
          Сервер старше 0.0.19: задания на перенос нет — обновите сервер.
        {:else}
          Агенту — ещё задание перенести в память всё, что уже наработано по проекту.
        {/if}
      </p>
    </div>

    <div class="migrate-opt">
      <label class="opt">
        <input type="checkbox" bind:checked={local} disabled={localOk !== true} aria-describedby="local-note" />
        Подключить локально
      </label>
      <p class="muted small" id="local-note">
        {#if localOk === false}
          Сервер старше 0.0.19: подключения без следа в репозитории нет — обновите сервер.
        {:else if agent === 'claude'}
          Блок и адрес — в CLAUDE.local.md, файлы подключения — в .git/info/exclude, CLAUDE.md не меняется.
        {:else}
          Блок без адреса сервера, адрес — в ~/.zeroaimemory/config.toml, файлы подключения — в .git/info/exclude.
        {/if}
      </p>
    </div>

    <fieldset>
      <legend>Опции</legend>
      <label class="opt">
        <input type="checkbox" bind:checked={mcp} /> MCP (<code>{agent === 'kimi' ? '.kimi-code/mcp.json' : '.mcp.json'}</code>)
      </label>
      <label class="opt">
        <input type="checkbox" bind:checked={hooks} disabled={agent === 'agents'} /> Хуки
        {#if agent === 'agents'}<span class="muted small">— у AGENTS.md без Codex хуков нет</span>{/if}
      </label>
      <label>
        Запись в Rules
        <select bind:value={rulesMode} aria-label="Запись в Rules">
          <option value="server">по настройке сервера</option>
          <option value="on">разрешена</option>
          <option value="off">запрещена</option>
        </select>
      </label>
      <label>
        Язык инструкции
        <select bind:value={lang} aria-label="Язык инструкции">
          <option value="ru">русский</option>
          <option value="en">English</option>
        </select>
      </label>
    </fieldset>

    <fieldset>
      <legend>Токен</legend>
      {#if issued}
        <div class="row issued">
          <p class="small">
            Новый токен <code>zam_{issued.info.prefix}…</code> ({issued.info.access}) подставлен в команды установки и
            <code>zam init</code>.
          </p>
          <button type="button" class="danger" onclick={revokeIssued}>Отозвать этот токен</button>
        </div>
      {:else}
        <p class="muted small">
          Без нового токена в командах — заглушка <code>&lt;токен&gt;</code>: подставьте свой токен
          {userName}. Выпустить новый:
        </p>
      {/if}
      <p class="small notice" role="status" tabindex="-1" data-testid="setup-token-notice">{tokNotice}</p>
      <form class="token-form" onsubmit={issue} novalidate aria-label="Выпуск токена">
        <TokenNameField
          bind:value={tokenName}
          bind:input={nameInput}
          error={nameError}
          oninput={() => {
            nameEdited = true;
            nameError = '';
          }}
        />
        <TokenScopeField bind:this={scopeField} bind:scope={tokenScope} user={admin && !self ? userId : ''} />
        <div class="row">
          <select bind:value={tokenAccess} aria-label="Режим доступа">
            <option value="rw">rw (чтение и запись)</option>
            <option value="ro">ro (только чтение)</option>
          </select>
          <button class="primary">Выпустить токен</button>
        </div>
      </form>
      {#if tokError}<p class="error" role="alert">{tokError}</p>{/if}
      <!-- тексты ссылок не повторяют пунктов меню («Аккаунт», «Администрирование», «Пользователи»):
           путь — обычным текстом рядом -->
      <p class="muted small">
        Все токены — <a href={href({ name: 'account' })}>«Мои токены»</a> в «Аккаунте»{#if admin}; <a
            href={href({ name: 'admin' })}>токены пользователей</a> — «Администрирование» → «Пользователи»{/if}.
      </p>
    </fieldset>
  </div>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if setup}
    <p class="muted small" data-testid="setup-meta">
      Версия блока v{setup.version}{setup.template_custom ? ' (свой шаблон)' : ''} · {setup.tokens} токенов{setup.tokens_exact ? '' : ' (оценка)'}
      · адрес <code>{setup.url}</code>
      {#if setup.solution} · решение <code>{setup.solution.agent_solution_id}</code>{/if}
    </p>
    {#each setup.warnings as w (w)}<p class="warn" role="alert">{w}</p>{/each}
    {#each blocks as b, i (b.key)}
      <section class="frag" aria-label={b.title}>
        <header class="row">
          <h3>{b.title}</h3>
          {#if b.file}<code class="muted small">{b.file}</code>{/if}
          <button type="button" class="copy" onclick={() => copy(b.key, b.text)}>{copied === b.key ? 'Скопировано' : 'Копировать'}</button>
        </header>
        {#if b.note}<p class="warn small" role="note">{b.note}</p>{/if}
        <pre>{b.text}</pre>
        {#if copied === b.key}<p class="muted small" role="status">Скопировано в буфер обмена.</p>{/if}
        {#if copyHint === b.key}<p class="error small" role="alert">Не удалось скопировать автоматически: выделите текст и нажмите Ctrl+C.</p>{/if}
      </section>
      {#if i === 0 && migration}
        <!-- M7.6 §9.1: задание на перенос — сразу под текстом подключения -->
        <section class="frag migrate" aria-label="Задание агенту на перенос">
          <header class="row">
            <h3>Задание агенту на перенос</h3>
            <button type="button" class="copy" onclick={() => copy('migrate', migration)}>{copied === 'migrate' ? 'Скопировано' : 'Копировать'}</button>
          </header>
          <p class="muted small">
            Дайте агенту в проекте: он подключит проект и перенесёт в память свою память и историю сессий, карту
            кода, решения, ловушки, задачи и термины. Это займёт время и токены; секреты — только в Vault;
            кандидатов в Rules и аксиомы принимаете вы.
          </p>
          <textarea readonly rows="14" spellcheck="false" aria-label="Текст задания на перенос" value={migration}></textarea>
          {#if copied === 'migrate'}<p class="muted small" role="status">Скопировано в буфер обмена.</p>{/if}
          {#if copyHint === 'migrate'}<p class="error small" role="alert">Не удалось скопировать автоматически: выделите текст и нажмите Ctrl+C.</p>{/if}
        </section>
      {/if}
    {/each}
    <p class="small">
      Бинарники <code>zam</code> раздаёт сервер:
      <a href="downloads/zam/windows-x64" download>Windows x64</a> ·
      <a href="downloads/zam/linux-x64" download>Linux x64</a>.
    </p>
  {:else if !error}
    <p class="muted">Загрузка…</p>
  {/if}
</section>

<section class="panel" style="margin-top: 16px;">
  <h2>Подсказки хуков{admin && !self ? ` — ${userName}` : ''}</h2>
  <p class="muted small">
    Какие подсказки хуки показывают агенту. Настройка хранится на сервере и приходит хукам при старте
    сессии; выключить тип можно и в <code>[hooks]</code> файла <code>config.toml</code> клиента — тип
    выключен, если выключен хотя бы где-то. Выключатели касаются только хуков: явный вызов MCP
    <code>memory_recall</code> с <code>event=recovery</code> или <code>event=brief</code> они не гасят
    (<code>hooks.recovery</code> не действует на <code>memory_recall event=recovery</code>), а
    <code>hooks.code_map</code> — на <code>memory_code</code> и <code>zam code</code>.
  </p>
  {#if flagsError}<p class="error" role="alert">{flagsError}</p>{/if}
  {#if flags}
    <div class="flags" role="group" aria-label="Типы подсказок">
      {#each HOOK_KINDS as k (k)}
        <label class="opt">
          <input type="checkbox" checked={flags[k]} onchange={(e) => setFlag(k, e.currentTarget.checked)} />
          {HOOK_TITLE[k]} <code class="muted small">hooks.{k}</code>
        </label>
      {/each}
      {#if ideasOn !== null}
        <label class="opt">
          <input type="checkbox" checked={ideasOn} onchange={(e) => setIdeas(e.currentTarget.checked)} />
          Идеи: раздел дайджеста и подсказки (разбор и предложения) <code class="muted small">ideas.proactive</code>
        </label>
        <div class="opt row" role="radiogroup" aria-label="Идеи: разбирать сам / предлагать мне">
          Идеи:
          {#each [['review', 'разбирать сам'], ['propose', 'предлагать мне']] as const as [m, title] (m)}
            <label class="opt">
              <input type="radio" name="ideas-mode" value={m} checked={ideasMode === m} onchange={() => setIdeasMode(m)} />
              {title}
            </label>
          {/each}
          <code class="muted small">ideas.mode</code>
        </div>
        <p class="muted small">
          «Разбирать сам» — агент сам разбирает новые идеи: вносит в план («Задачи»), возвращает на доработку с
          вопросами или отклоняет с причиной; разбор виден в карточке идеи. «Предлагать мне» — агент предлагает
          идею вопросом, решаете вы. В общем решении действует режим его владельца. Выключенные подсказки
          идей гасят и то и другое.
        </p>
      {/if}
    </div>
  {:else if !flagsError}
    <p class="muted">Загрузка…</p>
  {/if}
  <section class="snapshot-keys" aria-label="Снимок сессии">
    <h3>Снимок сессии</h3>
    <p class="muted small">
      Хуки снимают из журнала агента (без LLM) хвост конспекта сжатия, последние запросы, изменённые
      файлы и команды — на событиях <code>PreCompact</code>, <code>PostCompact</code>,
      <code>SessionStart</code> (compact), <code>Stop</code> и <code>SessionEnd</code>; секреты
      маскируются. Снимок оборванной сессии приходит следующей сессии разделом «Последнее известное
      состояние». Ключи клиента — в <code>[hooks]</code> файла <code>config.toml</code>:
      <code>hooks.session_snapshot</code> (вкл.; выкл. — журнал агента не открывается),
      <code>snapshot_tail_kb</code> (2048 — КиБ хвоста журнала), <code>snapshot_ms</code> (250 — срок
      сборки, 5–5000 мс; на <code>PreCompact</code>, <code>PostCompact</code> и
      <code>SessionEnd</code> — не меньше 1000). Сервер: <code>recall.snapshot_tokens</code> (400; 0 — не показывать),
      <code>[snapshot] keep_days</code> (14). Снимок виден на странице «Сессии».
    </p>
  </section>
</section>

<!-- локальный препроцессинг запроса (M8.4 §2): поле `preprocess` настроек — у сервера 0.0.25-m8.4 и новее -->
{#if pre}
  {@const p = pre}
  {@const own = !!p.model || ownPick}
  {@const ext = externalHost(p, worksModel)}
  {@const noConn = !p.model && !worksModel}
  {@const ownOn = p.enabled && p.enabled_source !== 'server'}
  {@const choice = choiceOf(p)}
  <section class="panel" style="margin-top: 16px;" id="setup-preprocess" aria-labelledby="setup-pre-h">
    <h2 id="setup-pre-h">Локальный препроцессинг запроса{admin && !self ? ` — ${userName}` : ''}</h2>
    <p class="muted small">
      До того как запрос уйдёт агенту, локальная модель сама ищет в памяти нужное — несколько шагов «где искать → поиск →
      чтение» — и кладёт в начало его хода короткую справку из дословных выдержек записей. Агент сразу видит нужные факты и
      тратит меньше своих ходов и платных токенов на поиск по памяти.
    </p>
    <p class="muted small">
      Цена — задержка: агент начинает отвечать позже, но не дольше бюджета времени ниже. Модель недоступна или не уложилась
      — агент получает обычные подсказки к запросу, работа не страдает. Токены модели считаются в пределах внутренних работ.
    </p>
    <p class="muted small">
      Нужен клиент <code>zam</code> 0.0.25 или новее. Хуку запроса (UserPromptSubmit) нужен срок 330 с: <code>zam</code>
      0.0.33 и новее поднимает его в файлах агента сам при старте сессии (действует со следующей сессии агента; копия
      прежнего текста — в <code>.zeroaimemory/cache/backups/</code> проекта, вне git, у Kimi Code —
      <code>config.toml.bak-zam</code> или, если она уже есть, <code>config.toml.bak-zam-&lt;метка&gt;</code>; поднятые
      <code>.claude/settings.json</code> и <code>.codex/hooks.json</code> закоммитьте — новые сроки получат все участники
      проекта); с клиентом
      0.0.25–0.0.32 выполните <code>zam init</code> в проектах заново — он запишет 330 с (сроки хуков он берёт у этого
      сервера). Со старым сроком агент перестанет ждать справку раньше бюджета.
    </p>

    <p class="pre-state" class:on={p.effective.on} role="status" data-testid="pre-effective">
      {effectiveText(p, flags?.prompt ?? true)}
    </p>
    {#if ext}
      <div class="warn small pre-ext" role="note" data-testid="pre-external">
        <b>Подключение вне локальной сети: {ext}.</b> Текст вашей памяти — запрос агенту и найденные записи — уходит этому
        поставщику при каждом обработанном запросе.
      </div>
    {/if}

    {#if hasChoices(p, preServerOk)}
      <fieldset class="pre-field pre-choice" aria-describedby="pre-now">
        <legend>Справка локальной модели <code class="muted small">preprocess.enabled</code></legend>
        {#each PRE_CHOICES as c (c.value)}
          <label class="opt">
            <input
              type="radio"
              name="pre-choice"
              value={c.value}
              checked={choice === c.value}
              disabled={preBusy || (c.value === 'on' && noConn && choice !== 'on')}
              aria-describedby={c.value === 'on' && preErrors.enabled ? 'pre-enabled-err' : c.value === 'on' && noConn ? 'pre-enabled-note' : undefined}
              onchange={() => setPreChoice(c.value)}
            />
            <span>{c.title}</span>
          </label>
        {/each}
        <p class="small" id="pre-now" data-testid="pre-now">{nowText(p)}</p>
        {#if noConn && choice !== 'on'}
          <p class="muted small" id="pre-enabled-note">
            «Включена» — после подключения модели: своего (ниже) или на странице <a href={'#/works'}>Внутренние работы</a>.
          </p>
        {/if}
        {#if preErrors.enabled}<p class="error field-error" id="pre-enabled-err" role="alert">{preErrors.enabled}</p>{/if}
      </fieldset>
    {:else}
      <div class="pre-field">
        <label class="opt">
          <input
            type="checkbox"
            name="pre-enabled"
            checked={p.enabled}
            disabled={preBusy || (!p.enabled && noConn)}
            aria-invalid={preErrors.enabled ? 'true' : undefined}
            aria-describedby={preErrors.enabled ? 'pre-enabled-err' : noConn && !p.enabled ? 'pre-enabled-note' : undefined}
            onchange={(e) => setPreChoice(e.currentTarget.checked ? 'on' : 'off')}
          />
          <span>Включить локальный препроцессинг запроса <code class="muted small">preprocess.enabled</code></span>
        </label>
        {#if noConn && !p.enabled}
          <p class="muted small" id="pre-enabled-note">
            Сначала нужно подключение модели — своё (ниже) или на странице <a href={'#/works'}>Внутренние работы</a>.
          </p>
        {/if}
        {#if preErrors.enabled}<p class="error field-error" id="pre-enabled-err" role="alert">{preErrors.enabled}</p>{/if}
      </div>
    {/if}

    <fieldset class="pre-conn">
      <legend>Подключение модели</legend>
      <label class="opt">
        <input
          type="radio"
          name="pre-conn"
          checked={!own}
          disabled={preBusy || (ownOn && !!p.model && !worksModel)}
          onchange={pickWorksConn}
        />
        <span>
          Как у внутренних работ
          <span class="muted small" data-testid="pre-works-conn">— {worksModel ? connSummary(worksModel) : 'у внутренних работ подключения нет'}</span>
        </span>
      </label>
      <label class="opt">
        <input type="radio" name="pre-conn" checked={own} disabled={preBusy} onchange={pickOwnConn} />
        <span>Своё подключение <span class="muted small">— только для препроцессинга, например быстрая локальная модель</span></span>
      </label>
      {#if own}
        <div class="pre-own">
          {#if p.model}
            <p class="small" data-testid="pre-own-conn">{connSummary(p.model)}</p>
            {#if p.model.blocked}
              <p class="warn small" role="note">Администратор запретил отправку на этот адрес: {blockedText(p.model.blocked)}</p>
            {/if}
          {:else}
            <p class="muted small">Своё подключение ещё не сохранено — пока действует подключение внутренних работ.</p>
          {/if}
          <div class="row">
            <button type="button" class={p.model ? '' : 'primary'} disabled={preBusy} onclick={openPreConn}>
              {p.model ? 'Изменить подключение' : 'Подключить модель'}
            </button>
          </div>
        </div>
      {/if}
      {#if preChange && p.model}
        <div class="warn small row pre-change" role="note" data-testid="pre-change">
          <span>Адрес записи Vault своего подключения изменён: был <code>{preChange.was}</code> → стал <code>{preChange.now}</code>.</span>
          <button type="button" class="small-btn" onclick={() => (preConfirmOpen = true)}>Подтвердить адрес</button>
        </div>
      {/if}
      <div class="row">
        <button type="button" disabled={preBusy || preTesting || noConn} aria-busy={preTesting || undefined} onclick={testPre}>
          {preTesting ? 'Проверка…' : 'Проверить подключение'}
        </button>
        <span class="small notice" role="status">{preTestOk}</span>
      </div>
      {#if preTestError}<p class="error" role="alert">{preTestError}</p>{/if}
    </fieldset>

    <form class="pre-form" onsubmit={savePreNumbers} novalidate aria-label="Пределы препроцессинга">
      <div class="pre-field">
        <label>
          Бюджет времени, секунд
          <input
            id="pre-budget"
            type="number"
            min={BUDGET_S_RANGE[0]}
            max={BUDGET_S_RANGE[1]}
            step="any"
            inputmode="decimal"
            bind:value={preForm.budget_s}
            aria-invalid={preErrors.budget_ms ? 'true' : undefined}
            aria-describedby={preErrors.budget_ms ? 'pre-budget-err pre-budget-hint' : 'pre-budget-hint'}
            oninput={() => clearPreError('budget_ms')}
          />
          <code class="muted small">preprocess.budget_ms</code>
        </label>
        {#if preErrors.budget_ms}<p class="error field-error" id="pre-budget-err" role="alert">{preErrors.budget_ms}</p>{/if}
        <p class="muted small" id="pre-budget-hint">
          {BUDGET_S_RANGE[0]}–{BUDGET_S_RANGE[1]} с, по умолчанию {msToSeconds(PRE_DEFAULTS.budget_ms)}: дольше агент справку не
          ждёт — не уложилась модель, и агент получает обычные подсказки.
        </p>
      </div>
      <div class="pre-field">
        <label>
          Шагов поиска
          <input
            id="pre-steps"
            type="number"
            min={PRE_RANGES.max_steps[0]}
            max={PRE_RANGES.max_steps[1]}
            step="1"
            bind:value={preForm.max_steps}
            aria-invalid={preErrors.max_steps ? 'true' : undefined}
            aria-describedby={preErrors.max_steps ? 'pre-steps-err pre-steps-hint' : 'pre-steps-hint'}
            oninput={() => clearPreError('max_steps')}
          />
          <code class="muted small">preprocess.max_steps</code>
        </label>
        {#if preErrors.max_steps}<p class="error field-error" id="pre-steps-err" role="alert">{preErrors.max_steps}</p>{/if}
        <p class="muted small" id="pre-steps-hint">
          {PRE_RANGES.max_steps[0]}–{PRE_RANGES.max_steps[1]}, по умолчанию {PRE_DEFAULTS.max_steps}: обращений к модели на
          запрос, последнее — выбор выдержек. Больше шагов — точнее, но дольше.
        </p>
      </div>
      <div class="pre-field">
        <label>
          Размер справки, токенов
          <input
            id="pre-tokens"
            type="number"
            min={PRE_RANGES.out_tokens[0]}
            max={PRE_RANGES.out_tokens[1]}
            step="1"
            bind:value={preForm.out_tokens}
            aria-invalid={preErrors.out_tokens ? 'true' : undefined}
            aria-describedby={preErrors.out_tokens ? 'pre-tokens-err pre-tokens-hint' : 'pre-tokens-hint'}
            oninput={() => clearPreError('out_tokens')}
          />
          <code class="muted small">preprocess.out_tokens</code>
        </label>
        {#if preErrors.out_tokens}<p class="error field-error" id="pre-tokens-err" role="alert">{preErrors.out_tokens}</p>{/if}
        <p class="muted small" id="pre-tokens-hint">
          {PRE_RANGES.out_tokens[0]}–{PRE_RANGES.out_tokens[1]}, по умолчанию {PRE_DEFAULTS.out_tokens}: сколько выдержек
          помещается в начало хода агента.
        </p>
      </div>
      <div class="pre-field">
        <label>
          Не обрабатывать запросы короче, символов
          <input
            id="pre-chars"
            type="number"
            min={PRE_RANGES.min_prompt_chars[0]}
            max={PRE_RANGES.min_prompt_chars[1]}
            step="1"
            bind:value={preForm.min_prompt_chars}
            aria-invalid={preErrors.min_prompt_chars ? 'true' : undefined}
            aria-describedby={preErrors.min_prompt_chars ? 'pre-chars-err pre-chars-hint' : 'pre-chars-hint'}
            oninput={() => clearPreError('min_prompt_chars')}
          />
          <code class="muted small">preprocess.min_prompt_chars</code>
        </label>
        {#if preErrors.min_prompt_chars}<p class="error field-error" id="pre-chars-err" role="alert">{preErrors.min_prompt_chars}</p>{/if}
        <p class="muted small" id="pre-chars-hint">
          {PRE_RANGES.min_prompt_chars[0]}–{PRE_RANGES.min_prompt_chars[1]}, по умолчанию {PRE_DEFAULTS.min_prompt_chars}:
          «да», «продолжай» и другие короткие ответы уходят агенту сразу; 0 — обрабатывать все.
        </p>
      </div>
      <div class="rules-actions">
        <button type="submit" disabled={preBusy || !preDirty}>Сохранить</button>
        <button type="button" disabled={preBusy || preIsDefault} onclick={resetPreNumbers}>По умолчанию ({defaultsText()})</button>
      </div>
    </form>
    <p class="small notice" role="status" data-testid="pre-notice">{preNotice}</p>
    {#if preError}<p class="error" role="alert">{preError}</p>{/if}
  </section>

  <ModelConnDialog
    bind:this={preConnDlg}
    title="Своё подключение препроцессинга"
    idPrefix="pre"
    current={p.model}
    vault={preVault}
    vaultLocked={preVaultLocked}
    user={userId}
    whose={admin && !self ? `личного Vault пользователя ${userName}` : 'вашего личного Vault'}
    save={savePreModel}
    test={runPreTest}
    reloadVault={loadPreVault}
    onsaved={(t) => (preNotice = t)}
    {onexpired}
  />
  <FormDialog
    open={preDropOpen}
    confirm
    title="Брать подключение внутренних работ?"
    description="Своё подключение препроцессинга удалится, запросы пойдут модели внутренних работ{worksModel
      ? ` (${connSummary(worksModel)})`
      : ''}. Запись Vault останется; своё подключение можно сохранить заново."
    submit="Брать подключение внутренних работ"
    refocus={() => document.querySelector('[data-testid="pre-notice"]')}
    onsubmit={dropOwnConn}
    onclose={() => {
      preDropOpen = false;
      // выбор не подтверждён: переключатель — снова по сохранённой настройке
      if (pre) pre = { ...pre };
    }}
  />
  <FormDialog
    open={preConfirmOpen}
    confirm
    cautious
    title="Подтвердить новый адрес подключения?"
    description="После подтверждения препроцессинг будет отправлять запросы, найденные записи и ключ на новый адрес. Если адрес меняли не вы — отмените и верните прежний адрес в записи Vault."
    submit="Подтвердить адрес"
    refocus={() => document.querySelector('[data-testid="pre-notice"]')}
    onsubmit={confirmPreAddress}
    onclose={() => (preConfirmOpen = false)}
  >
    {#if preChange}
      <dl class="addr-change" data-testid="pre-confirm-change">
        <dt>Был</dt>
        <dd><code>{preChange.was}</code></dd>
        <dt>Стал</dt>
        <dd><code>{preChange.now}</code></dd>
      </dl>
    {/if}
  </FormDialog>
{/if}

<!-- пороги Rules (признак `rules_thresholds`): сюда ведёт «Настройки» плашки «Правил много» -->
{#if rulesCfg}
  <section class="panel" style="margin-top: 16px;" id="setup-rules" aria-labelledby="setup-rules-h">
    <h2 id="setup-rules-h">Правила (Rules){admin && !self ? ` — ${userName}` : ''}</h2>
    <p class="muted small">
      Правила приходят агенту в начале каждой сессии сверх бюджета дайджеста. Пороги задают, когда дерево
      предупреждает «Правил много». Если модель агента спокойно принимает больший объём (например, локальная
      модель с большим контекстом — 4000 токенов и больше), поднимите их. Дайджест выдаёт до
      {rulesCfg.deliver_max} правил (не меньше 20 и не меньше порога числа) и до {rulesCfg.deliver_tokens ?? 4000}
      токенов (не меньше 4000 и не меньше порога токенов), текст каждого — до 200 токенов; лишние правила
      с конца приоритета агент видит строкой «не показано — правил: N».
    </p>
    {#if rulesError}<p class="error" role="alert">{rulesError}</p>{/if}
    <form class="rules-form" onsubmit={saveRules}>
      <label>
        Предупреждать, если правил больше
        <input
          type="number"
          min={RULES_WARN_RANGE.count[0]}
          max={RULES_WARN_RANGE.count[1]}
          step="1"
          required
          bind:value={warnCount}
        />
        <code class="muted small">rules.warn_count</code>
      </label>
      <label>
        или их текст в сумме больше, токенов
        <input
          type="number"
          min={RULES_WARN_RANGE.tokens[0]}
          max={RULES_WARN_RANGE.tokens[1]}
          step="1"
          required
          bind:value={warnTokens}
        />
        <code class="muted small">rules.warn_tokens</code>
      </label>
      <div class="rules-actions">
        <button type="submit" disabled={rulesBusy || !rulesDirty}>Сохранить</button>
        <button
          type="button"
          disabled={rulesBusy ||
            (rulesCfg.warn_count === RULES_WARN_DEFAULT.count && rulesCfg.warn_tokens === RULES_WARN_DEFAULT.tokens)}
          onclick={resetRules}
        >
          По умолчанию ({RULES_WARN_DEFAULT.count} и {RULES_WARN_DEFAULT.tokens})
        </button>
        <span class="small notice" role="status">{rulesNotice}</span>
      </div>
    </form>
  </section>
{/if}

<!-- M7.3 (§6.9 п. 1): ссылка на исполнителя внутренних работ -->
<section class="panel" style="margin-top: 16px;" aria-labelledby="setup-works-h">
  <h2 id="setup-works-h">Внутренние работы</h2>
  <p class="muted small">
    Пробные вопросы ночной проверки и кандидаты в Rules может делать агент в своей сессии (строка дайджеста
    предложит <code>memory_recall event=work</code>) или подключённая модель; по умолчанию — выкл. Режим, подключение
    модели, очередь и журнал отправок — на странице <a href={'#/works'}>Внутренние работы</a>.
  </p>
</section>

<TokenShown bind:shown />
<Prompt bind:ask />

<style>
  .snapshot-keys h3 {
    margin: 12px 0 0;
    font-size: 14px;
    font-weight: 600;
  }
  .setup h3 {
    margin: 0;
    font-size: 14px;
    font-weight: 600;
  }
  .form {
    display: grid;
    gap: 12px;
    margin: 12px 0;
  }
  fieldset {
    display: grid;
    gap: 6px;
    /* по умолчанию у fieldset `min-inline-size: min-content`: длинный пункт списка (имя решения и
       GUID) раздвигал бы форму шире телефона */
    min-width: 0;
    margin: 0;
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  fieldset select,
  fieldset input:not([type='radio'], [type='checkbox']) {
    max-width: 100%;
  }
  legend {
    padding: 0 4px;
    font-weight: 600;
  }
  label {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .opt input {
    margin: 0;
  }
  .frag {
    margin-top: 14px;
  }
  .frag header {
    margin-bottom: 4px;
  }
  .copy {
    margin-left: auto;
    padding: 2px 10px;
  }
  .token-form {
    display: grid;
    gap: 8px;
  }
  .issued {
    align-items: center;
  }
  .issued p {
    margin: 0;
  }
  .notice:empty {
    margin: 0;
  }
  .migrate-opt {
    display: grid;
    gap: 2px;
    min-width: 0;
  }
  .migrate-opt p {
    margin: 0;
  }
  .migrate p {
    margin: 0 0 6px;
  }
  .migrate textarea {
    display: block;
    box-sizing: border-box;
    width: 100%;
    max-width: 100%;
    max-height: 420px;
    margin: 0;
    padding: 10px 12px;
    overflow: auto;
    resize: vertical;
    background: var(--code-bg, var(--hover));
    color: inherit;
    border: 1px solid var(--border);
    border-radius: 6px;
    font: 12.5px/1.45 ui-monospace, Consolas, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  pre {
    margin: 0;
    padding: 10px 12px;
    overflow: auto;
    max-height: 360px;
    background: var(--code-bg, var(--hover));
    border: 1px solid var(--border);
    border-radius: 6px;
    font: 12.5px/1.45 ui-monospace, Consolas, monospace;
    white-space: pre;
  }
  .flags {
    display: grid;
    gap: 6px;
  }
  .rules-form {
    display: grid;
    gap: 8px;
    margin-top: 8px;
  }
  .rules-form input[type='number'] {
    width: 8em;
  }
  .rules-actions {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  /* локальный препроцессинг запроса (M8.4): поля — как у порогов Rules, подсказка — под полем */
  .pre-state {
    margin: 12px 0 8px;
    padding: 6px 10px;
    border-left: 4px solid var(--border);
    border-radius: 4px;
    background: var(--hover);
    overflow-wrap: anywhere;
  }
  .pre-state.on {
    border-left-color: var(--accent);
  }
  .pre-ext {
    margin: 0 0 8px;
    overflow-wrap: anywhere;
  }
  .pre-field {
    display: grid;
    gap: 2px;
    min-width: 0;
  }
  .pre-field p {
    margin: 0;
  }
  /* подпись выключателя переносится рядом с ним, а не под него (телефон) */
  .pre-field > .opt {
    flex-wrap: nowrap;
    align-items: flex-start;
  }
  .pre-field > .opt input {
    margin-top: 3px;
    flex: none;
  }
  /* три положения справки (M8.10 §17.5) — рамкой, как «Подключение модели» */
  .pre-choice {
    margin: 12px 0 0;
  }
  .pre-conn {
    margin: 12px 0;
  }
  /* подпись варианта переносится рядом с переключателем, а не под него (телефон) */
  .pre-conn .opt {
    flex-wrap: nowrap;
    align-items: flex-start;
  }
  .pre-conn .opt input {
    margin-top: 3px;
    flex: none;
  }
  .pre-conn .opt > span {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .pre-own {
    display: grid;
    gap: 6px;
    margin-left: 24px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .pre-own p,
  .pre-change {
    margin: 0;
  }
  .pre-change {
    overflow-wrap: anywhere;
  }
  .pre-form {
    display: grid;
    gap: 10px;
  }
  .pre-form input[type='number'] {
    width: 8em;
  }
  .field-error {
    margin: 0;
  }
  .addr-change {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 12px;
    margin: 0;
  }
  .addr-change dt {
    color: var(--muted);
  }
  .addr-change dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12px;
  }
</style>
