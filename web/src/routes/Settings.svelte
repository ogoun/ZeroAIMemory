<script lang="ts">
  // Администрирование → «Настройки»: rules.agent_write — разрешить запись в Rules и в правила
  // проекта (папка rules/ решения, M9.1) по токенам rw (агентам); «Шаблон инструкции» (§15.5) —
  // правка блока для CLAUDE.md / AGENTS.md с предпросмотром (`POST /admin/agent-setup/preview`),
  // сбросом к умолчанию и номером версии.
  // Изменения записываются в аудит (settings.update). M8.10 §17.5 (признак
  // `preprocess_server_default`): флажок «Справка локальной модели у пользователей по умолчанию»
  // (`preprocess.default_enabled`) — действует у тех, кто не выбрал сам; без признака его нет.
  // M9.1 §6.1, §6.3 (признак `memory_proxy`): флажок «Посредник памяти: включать при подключении
  // проекта» (`proxy.default_enabled`) — умолчание `zam init` без `--proxy`; без признака его нет.
  // Признак — тем же запросом `/health`, что и у справки (без второго запроса)
  // **[решение исполнителя M9.1]**.
  //
  // M7.3 (спецификация §6.14, правила А и Д): шаблон — поле на виду, правится на месте; набранное
  // (в поле и в черновиках других агентов и языков) — в стеке проверок ухода: уход по адресу
  // спрашивает один раз, закрытие вкладки — `beforeunload`. «Сбросить к умолчанию» необратим (свой
  // текст шаблона уходит) — окно-подтверждение `danger`, фокус на «Отмена».
  import { onMount, untrack } from 'svelte';
  import Prompt, { type Ask } from '../components/Prompt.svelte';
  import {
    AGENT_KINDS,
    ApiError,
    LANGS,
    errorText,
    getSettings,
    previewTemplate,
    saveTemplate,
    setAgentWrite,
    setPreprocessDefault,
    setProxyDefault,
    setTeamShareLimit,
    serverFeatures,
    type TemplateAgent,
    type Lang,
    type Settings,
    type TemplatePreview,
  } from '../lib/api';
  import { guardLeave } from '../lib/leaveEdit';

  let { onexpired }: { onexpired: () => void } = $props();

  let settings = $state<Settings | null>(null);
  let error = $state('');
  let busy = $state(false);
  let saved = $state('');
  /** Сервер с умолчанием справки локальной модели (`preprocess_server_default`, M8.10 §17.5). */
  let preServerOk = $state(false);
  let preSaved = $state('');
  /** Сервер с посредником памяти (`memory_proxy`, M9.1 §6.1). */
  let proxyOk = $state(false);
  let proxySaved = $state('');
  let teamLimit = $state('');
  let teamLimitDirty = $state(false);
  let teamSaved = $state('');

  $effect(() => {
    const value = settings?.team?.fields.share_max_bytes.value;
    if (value !== undefined && !teamLimitDirty) teamLimit = String(value);
  });

  async function saveTeamLimit(reset = false) {
    const team = settings?.team;
    if (!team) return;
    const value = Number(teamLimit);
    if (!reset && (!Number.isSafeInteger(value) || value < 0 || value > team.fields.share_max_bytes.max)) {
      error = `Размер — целое число байт от 0 до ${team.fields.share_max_bytes.max}.`;
      return;
    }
    busy = true;
    error = '';
    teamSaved = '';
    try {
      settings = await setTeamShareLimit(team.rev, reset ? null : value);
      teamLimitDirty = false;
      teamLimit = String(settings.team?.fields.share_max_bytes.value ?? 0);
      teamSaved = reset ? 'Предел возвращён к значению файла конфигурации.' : 'Предел сохранён и действует со следующего переноса.';
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = errorText(e);
  }

  async function load() {
    error = '';
    try {
      settings = await getSettings();
    } catch (e) {
      fail(e);
    }
  }

  const TOGGLES = {
    rules: {
      save: setAgentWrite,
      on: 'Запись в Rules по токенам rw разрешена.',
      off: 'Запись в Rules — только из WebUI.',
    },
    preprocess: {
      save: setPreprocessDefault,
      on: 'Справка локальной модели по умолчанию включена.',
      off: 'Справка локальной модели по умолчанию выключена.',
    },
    proxy: {
      save: setProxyDefault,
      on: 'Посредник памяти включается при подключении проекта.',
      off: 'Посредник памяти не включается при подключении проекта.',
    },
  };
  type ToggleKind = keyof typeof TOGGLES;

  function toggleNotice(kind: ToggleKind, text: string) {
    if (kind === 'rules') saved = text;
    else if (kind === 'preprocess') preSaved = text;
    else proxySaved = text;
  }

  async function toggle(e: Event, kind: ToggleKind) {
    const on = (e.currentTarget as HTMLInputElement).checked;
    busy = true;
    error = '';
    toggleNotice(kind, '');
    try {
      settings = await TOGGLES[kind].save(on);
      toggleNotice(kind, on ? TOGGLES[kind].on : TOGGLES[kind].off);
    } catch (err) {
      fail(err);
      await load();
    } finally {
      busy = false;
    }
  }

  // ---- шаблон инструкции ----

  const AGENT_TITLE: Record<TemplateAgent, string> = { claude: 'Claude Code', agents: 'AGENTS.md', codex: 'Codex' };
  let tplAgent = $state<TemplateAgent>('claude');
  let tplLang = $state<Lang>('ru');
  let tplKey = $derived(`${tplAgent}.${tplLang}`);
  let draft = $state('');
  /** Ключ, текст которого сейчас в поле (смена ключа — новый текст). */
  let draftKey = $state('');
  /** Несохранённые черновики других шаблонов (в памяти страницы): смена агента или языка их не
   * теряет. */
  let drafts: Record<string, string> = {};
  let preview = $state<TemplatePreview | null>(null);
  let previewError = $state('');
  let tplError = $state('');
  let tplSaved = $state('');
  let tplBusy = $state(false);

  let current = $derived(settings?.agent_setup.templates[tplKey] ?? null);
  let dirty = $derived(!!current && draft !== current.text);
  let ask = $state<Ask | null>(null);

  /** Несохранённое шаблонов: текст в поле или черновик другого агента или языка. */
  const unsavedTpl = (): boolean => dirty || Object.keys(drafts).length > 0;

  // шаблон на виду — в стеке проверок ухода (§6.14 п. 4); согласие уйти — черновики отпущены
  onMount(() =>
    guardLeave(unsavedTpl, () => {
      drafts = {};
      if (current) draft = current.text;
    }),
  );

  /** «Сбросить к умолчанию» — подтверждение: свой текст шаблона и несохранённая правка уходят. */
  function askReset() {
    const key = `${AGENT_TITLE[tplAgent]} · ${tplLang}`;
    tplError = '';
    tplSaved = '';
    ask = {
      title: 'Сбросить шаблон к умолчанию?',
      message:
        `Свой текст шаблона «${key}» заменится текстом по умолчанию${dirty ? ', несохранённая правка в поле пропадёт' : ''}; ` +
        'версия блока вырастет, агенты получат напоминание обновить блок.',
      confirm: 'Сбросить',
      danger: true,
      run: async () => {
        await saveTpl(null);
        // отказ — одной строкой в окне (окно открыто), не ещё и на странице: иначе программа
        // чтения прочла бы его дважды
        if (tplError) {
          const m = tplError;
          tplError = '';
          throw new Error(m);
        }
      },
      refocus: () => document.querySelector('[aria-label="Текст шаблона"]'),
    };
  }

  $effect(() => {
    // новый шаблон в поле: при первой загрузке и при смене агента или языка
    const c = current;
    if (c && draftKey !== tplKey) {
      const prev = draftKey;
      untrack(() => {
        const old = prev ? settings?.agent_setup.templates[prev] : null;
        if (prev && old && draft !== old.text) drafts[prev] = draft;
        else if (prev) delete drafts[prev];
      });
      draft = drafts[tplKey] ?? c.text;
      draftKey = tplKey;
      tplSaved = '';
      tplError = '';
    }
  });

  let pseq = 0;
  $effect(() => {
    const text = draft;
    const [a, l] = [tplAgent, tplLang];
    if (!current) return;
    const t = setTimeout(async () => {
      const n = ++pseq;
      try {
        const p = await previewTemplate(a, l, text);
        if (n !== pseq) return;
        preview = p;
        previewError = '';
      } catch (e) {
        if (n !== pseq) return;
        if (e instanceof ApiError && e.status === 401) return onexpired();
        preview = null;
        previewError = errorText(e);
      }
    }, 300);
    return () => clearTimeout(t);
  });

  async function saveTpl(text: string | null) {
    tplBusy = true;
    tplError = '';
    tplSaved = '';
    const before = settings?.agent_setup.version;
    try {
      settings = await saveTemplate(tplKey, text);
      const c = settings.agent_setup.templates[tplKey];
      draft = c.text;
      delete drafts[tplKey];
      const v = settings.agent_setup.version;
      tplSaved =
        v === before
          ? 'Текст не изменился — версия прежняя.'
          : text === null
            ? `Шаблон сброшен к умолчанию, версия блока — v${v}.`
            : `Шаблон сохранён, версия блока — v${v}.`;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      tplError = errorText(e);
    } finally {
      tplBusy = false;
    }
  }

  load();
  serverFeatures().then(
    (f) => {
      preServerOk = f.includes('preprocess_server_default');
      proxyOk = f.includes('memory_proxy');
    },
    () => {
      preServerOk = false;
      proxyOk = false;
    },
  );
</script>

<section class="panel">
  <h2>Настройки</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if settings}
    <label class="opt">
      <input type="checkbox" checked={settings.rules.agent_write} disabled={busy} onchange={(e) => toggle(e, 'rules')} />
      <span>
        <strong>Агенты могут писать в Rules</strong> <code>rules.agent_write</code>
        <span class="muted small">
          Выключено — общие правила (Rules) и правила проекта (папка rules/ решения) меняют
          только люди в WebUI (администратор и пользователь в своей памяти и в решениях с правом
          записи), запись по любому токену отклоняется (403). Включено — писать в них могут и
          токены rw.
        </span>
      </span>
    </label>
    {#if saved}<p class="muted" role="status">{saved}</p>{/if}
    {#if preServerOk && settings.preprocess}
      <label class="opt pre-default">
        <input
          type="checkbox"
          checked={settings.preprocess.default_enabled}
          disabled={busy}
          aria-describedby="pre-default-note"
          onchange={(e) => toggle(e, 'preprocess')}
        />
        <span>
          <strong>Справка локальной модели у пользователей по умолчанию</strong>
          <code>preprocess.default_enabled</code>
          <span class="muted small" id="pre-default-note" data-testid="pre-default-note">
            Действует у тех, кто не выбрал сам. Каждый меняет у себя: <a href={'#/models'}>Локальные модели</a> →
            «Справка к запросу агента». Без выбранной модели справка не действует.
          </span>
        </span>
      </label>
      {#if preSaved}<p class="muted" role="status">{preSaved}</p>{/if}
    {/if}
    {#if proxyOk && settings.proxy}
      <label class="opt pre-default">
        <input
          type="checkbox"
          checked={settings.proxy.default_enabled}
          disabled={busy}
          aria-describedby="proxy-default-note"
          onchange={(e) => toggle(e, 'proxy')}
        />
        <span>
          <strong>Посредник памяти: включать при подключении проекта</strong>
          <code>proxy.default_enabled</code>
          <span class="muted small" id="proxy-default-note" data-testid="proxy-default-note">
            Действует у <code>zam init</code> без <code>--proxy</code>: подключение проекта включает посредник памяти
            для подключаемых агентов на машине пользователя. Явный выбор — <code>zam init --proxy on</code> или
            <code>off</code>; выключить — <code>zam proxy disable</code>.
          </span>
        </span>
      </label>
      {#if proxySaved}<p class="muted" role="status">{proxySaved}</p>{/if}
    {/if}
    {#if settings.team}
      <section class="team-limit" aria-labelledby="team-limit-h">
        <h3 id="team-limit-h">Общая память команды</h3>
        <label for="team-share-limit">Файлы одного переноса в общее, не больше (байт)</label>
        <input
          id="team-share-limit"
          type="number"
          min="0"
          max={settings.team.fields.share_max_bytes.max}
          step="1"
          bind:value={teamLimit}
          disabled={busy}
          oninput={() => (teamLimitDirty = true)}
        />
        <p class="muted small">
          {settings.team.fields.share_max_bytes.source === 'webui'
            ? 'Задано здесь; сильнее файла конфигурации.'
            : `Из файла конфигурации: ${settings.team.fields.share_max_bytes.file} байт.`}
          Действует со следующего предложения или подтверждения. 0 — переносятся только заметки без файлов.
        </p>
        <div class="row">
          <button class="primary" disabled={busy} onclick={() => saveTeamLimit()}>Сохранить предел</button>
          <button disabled={busy || settings.team.fields.share_max_bytes.source !== 'webui'} onclick={() => saveTeamLimit(true)}>Вернуть к файлу</button>
        </div>
        {#if teamSaved}<p class="muted" role="status">{teamSaved}</p>{/if}
      </section>
    {/if}
  {:else if !error}
    <p class="muted">Загрузка…</p>
  {/if}
</section>

{#if settings}
  <section class="panel tpl" style="margin-top: 16px;" aria-label="Шаблон инструкции">
    <h2>Шаблон инструкции</h2>
    <p class="muted small">
      Блок для CLAUDE.md / AGENTS.md (§14.2). Подстановки: <code>{'{url}'}</code> — адрес сервера (обязательна),
      <code>{'{solution}'}</code> — решение, <code>{'{rules}'}</code> — можно ли агенту писать в Rules. Маркеры
      <code>&lt;!-- zeroaimemory:… --&gt;</code> добавляет сервер. Версия блока одна на сервер и растёт при каждом
      сохранении, которое меняет текст; агенты с устаревшим блоком получают напоминание. Kimi Code берёт шаблон
      Codex: у них общий AGENTS.md.
    </p>
    <div class="row">
      <span>Версия блока: <b data-testid="tpl-version">v{settings.agent_setup.version}</b></span>
      <select bind:value={tplAgent} aria-label="Агент шаблона">
        {#each AGENT_KINDS as a (a)}<option value={a}>{AGENT_TITLE[a]}</option>{/each}
      </select>
      <select bind:value={tplLang} aria-label="Язык шаблона">
        {#each LANGS as l (l)}<option value={l}>{l}</option>{/each}
      </select>
      <span class="muted small">{current?.custom ? 'свой шаблон' : 'шаблон по умолчанию'}</span>
    </div>
    <textarea bind:value={draft} rows="12" spellcheck="false" aria-label="Текст шаблона"></textarea>
    <div class="row">
      <button class="primary" disabled={tplBusy || !dirty || !!previewError} onclick={() => saveTpl(draft)}>Сохранить</button>
      <button disabled={tplBusy || !current?.custom} onclick={askReset}>Сбросить к умолчанию</button>
      {#if dirty}<span class="muted small">есть несохранённые изменения</span>{/if}
    </div>
    {#if tplError}<p class="error" role="alert">{tplError}</p>{/if}
    {#if tplSaved}<p class="muted" role="status">{tplSaved}</p>{/if}
    <h3>Предпросмотр</h3>
    {#if previewError}
      <p class="error" role="alert">{previewError}</p>
    {:else if preview}
      <p class="muted small">
        {preview.tokens} токенов · после сохранения — v{preview.version_next} · пример решения
      </p>
      {#each preview.warnings as w (w)}<p class="warn" role="alert">{w}</p>{/each}
      <pre data-testid="tpl-preview">{preview.block}</pre>
    {/if}
  </section>
{/if}

<Prompt bind:ask />

<style>
  .opt {
    display: flex;
    gap: 10px;
    align-items: flex-start;
  }
  .opt input {
    margin-top: 4px;
  }
  .opt > span {
    display: grid;
    gap: 2px;
  }
  .pre-default {
    margin-top: 16px;
  }
  .team-limit {
    margin-top: 20px;
    display: grid;
    gap: 8px;
    max-width: 680px;
  }
  .small {
    font-size: 12px;
  }
  .tpl textarea {
    width: 100%;
    margin: 8px 0;
    font: 12.5px/1.45 ui-monospace, Consolas, monospace;
    box-sizing: border-box;
  }
  .tpl h3 {
    margin: 12px 0 4px;
    font-size: 14px;
  }
  .tpl pre {
    margin: 0;
    padding: 10px 12px;
    overflow: auto;
    background: var(--hover);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: 12.5px/1.45 ui-monospace, Consolas, monospace;
  }
</style>
