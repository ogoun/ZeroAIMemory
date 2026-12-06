<script lang="ts">
  // Окно подключения модели (M7.3 §6.9 п. 1, правило Б; M7.6 §9.2 п. 6, решения 166–169). С M8.10
  // (§17.6г п. 7) — окно «Добавить» и «Изменить» вкладки «Локальные модели»: подключение списка
  // `models` с именем (1–60 символов, уникально у пользователя; пусто у нового — по имени модели).
  // Владелец открывает окно `show(подключение | null, задача?)`, сохраняет (`save` — свой `PATCH
  // {models}`, итог — текстом, ошибка — исключением) и проверяет (`test` — `POST /models/test`).
  // - «Протокол» — OpenAI-совместимый или Anthropic Messages (у Anthropic «Поле предела» скрыто,
  //   рецепты и подсказка адреса — свои). Запись личного Vault — по id (`v:<id>`); в выборе —
  //   только записи с адресом API (`http(s)://`), пункт «<имя> — <адрес>»; адрес выбранной записи,
  //   его класс (LAN, вне LAN, петля) и куда уйдёт запрос — под выбором до сохранения, адрес без
  //   /v1 — предупреждение с «Исправить адрес».
  // - «Новая запись…», «Изменить запись», «Исправить адрес» — окно записи Vault `VaultForm`
  //   (ленивый чанк) поверх окна; после сохранения запись выбрана; свой новый адрес записи
  //   сохранённого подключения подтверждается при сохранении (`confirm_url`, решение 167).
  // - «Проверить подключение»: сохранённое без правок — по id; набранное (или новое) — без
  //   сохранения, входом окна (`conn`; сервер проверяет его по нынешнему адресу записи Vault)
  //   [решение исполнителя M8.10]. Задача проверки (полоса слотов) — первая назначенная, иначе
  //   задача строки, откуда открыто окно.
  import FormDialog from './FormDialog.svelte';
  import type { VaultItem } from '../lib/api';
  import { messageOf } from '../lib/apiError';
  import { isDirty } from '../lib/formDraft';
  import {
    NAME_MAX,
    connInput,
    nameError,
    suggestName,
    testTaskOf,
    type ModelConn,
    type ModelConnBody,
    type ModelEntry,
    type ModelTestBody,
  } from '../lib/localModels';
  import {
    PROTOCOLS,
    PROTOCOL_TITLE,
    addressView,
    bodyExtraText,
    isModelUrl,
    parseBodyExtra,
    pathWarning,
    protocolOf,
    reachText,
    recipesOf,
    requestUrlOf,
    vaultAddress,
    vaultChoiceLabel,
    withRecipe,
    type Protocol,
  } from '../lib/worksText';

  interface Props {
    /** Подключения пользователя: имена прочих — проверка уникальности имени до отправки. */
    list: ModelEntry[];
    /** Записи личного Vault пользователя (`knowledge`) и причина блокировки Vault. */
    vault: VaultItem[];
    vaultLocked?: string;
    /** Пользователь, чей Vault (окно записи). */
    user: string;
    /** Чей Vault — в описании окна: «вашего личного Vault», «личного Vault пользователя …». */
    whose?: string;
    title?: string;
    /** Префикс `id` и `data-testid` подписей окна (`works-address`, `pre-address`, …). */
    idPrefix?: string;
    /** Сохранить подключение (`current` — `null` у нового; `task` — задача строки, откуда открыто
     * окно; `fields` — поля подключения изменены, а не только имя): итог для человека; `null` —
     * сессия истекла (тихо); отказ — исключением с текстом для окна. */
    save: (
      current: ModelEntry | null,
      name: string,
      body: ModelConnBody,
      fields: boolean,
      task: string | null,
    ) => Promise<{ text: string; entry: ModelEntry | null } | null>;
    /** Проверить подключение (по id или входом окна): итог строкой. */
    test: (body: ModelTestBody) => Promise<{ text: string; ok: boolean }>;
    /** Список записей Vault — заново (после окна записи). */
    reloadVault: () => Promise<void>;
    /** Окно закрыто сохранением — итог на страницу. */
    onsaved?: (notice: string) => void;
    onexpired: () => void;
  }

  let {
    list,
    vault,
    vaultLocked = '',
    user,
    whose = 'вашего личного Vault',
    title = 'Подключение модели',
    idPrefix = 'works',
    save,
    test,
    reloadVault,
    onsaved,
    onexpired,
  }: Props = $props();

  let open = $state(false);
  /** Сохранённое подключение окна (`null` — новое) и задача строки, откуда открыто окно. */
  let current = $state<ModelEntry | null>(null);
  let task = $state<string | null>(null);
  let fName = $state('');
  let nameErr = $state('');
  let fProto = $state<Protocol>('openai');
  let fVault = $state('');
  let fModel = $state('');
  let fAuth = $state<ModelConn['auth']>('key');
  let fMax = $state(4000);
  let fField = $state<ModelConn['token_field']>('auto');
  let fExtra = $state('');
  /** Адрес записи подключения, который человек сам поменял в окне записи Vault: при сохранении
   * подключения он подтверждается (`confirm_url`) — иначе «адрес изменён» на свою же правку. */
  let fConfirm = $state('');
  let dlgNotice = $state('');
  let dlgError = $state('');
  let dlgTesting = $state(false);
  type Fields = Record<string, unknown>;
  /** Поля подключения и имя при открытии окна — с ними сравнивается набранное. */
  let base = $state.raw<Fields>({});
  let baseName = $state('');
  /** Поля подключения (без имени): по ним — правка «с полями» и проверка по id или входом окна. */
  const connNow = (): Fields => ({ proto: fProto, vault: fVault, model: fModel, auth: fAuth, max: fMax, field: fField, extra: fExtra, confirm: fConfirm });
  const connDirty = () => open && (isDirty(connNow(), base) || fName !== baseName);
  /** Поля подключения набраны иначе, чем сохранены (или подключения ещё нет). */
  const connChanged = () => !current || isDirty(connNow(), base);
  /** Имена прочих подключений. */
  let taken = $derived(list.filter((m) => m.id !== current?.id).map((m) => m.name));

  /** Записи личного Vault с адресом API (`http(s)://…`) — выбор подключения (§6.9 п. 1; решение
   * 166: описания хостов вроде «192.0.2.10 (SSH…)» не показываются). */
  let choices = $derived(vault.filter((v) => isModelUrl(vaultAddress(v.data))));
  let chosen = $derived(vault.find((v) => v.id === fVault) ?? null);
  let chosenAddr = $derived(chosen ? vaultAddress(chosen.data) : '');
  let view = $derived(addressView(chosenAddr));
  /** Куда уйдёт запрос и замечание о пути адреса (решение 168). */
  let reqUrl = $derived(isModelUrl(chosenAddr) ? requestUrlOf(fProto, chosenAddr) : '');
  let pathWarn = $derived(pathWarning(fProto, chosenAddr));
  let extraCheck = $derived(parseBodyExtra(fExtra, fProto));
  let extraError = $derived('error' in extraCheck ? extraCheck.error : '');

  /** Открыть окно: `entry` — сохранённое подключение (`null` — новое); `from` — задача строки,
   * откуда открыто окно (у нового — назначается ей при сохранении). */
  export function show(entry: ModelEntry | null, from: string | null = null) {
    current = entry;
    task = from;
    const m: ModelConn | null = entry;
    fName = entry?.name ?? '';
    nameErr = '';
    const id = m?.vault.replace(/^v:/, '') ?? '';
    fProto = protocolOf(m?.protocol);
    fVault = id || choices[0]?.id || '';
    fModel = m?.model ?? '';
    fAuth = m?.auth ?? 'key';
    fMax = m?.max_tokens ?? 4000;
    fField = m?.token_field ?? 'auto';
    fExtra = bodyExtraText(m?.body_extra);
    fConfirm = '';
    base = connNow();
    baseName = fName;
    dlgNotice = '';
    dlgError = '';
    open = true;
  }

  /** Проверка полей окна; ошибка — исключением (текст — в окне). */
  function connBody(): ModelConnBody {
    if (!fVault) throw new Error('Выберите запись личного Vault с адресом модели.');
    const model = fModel.trim();
    if (!model || model.length > 200) throw new Error('Модель — имя у поставщика, от 1 до 200 символов.');
    const max = Number(fMax);
    if (!Number.isInteger(max) || max < 256 || max > 32000) throw new Error('Предел ответа — от 256 до 32 000 токенов.');
    const extra = parseBodyExtra(fExtra, fProto);
    if ('error' in extra) throw new Error(`body_extra: ${extra.error}`);
    // запись — по id (`v:<id>`), а не по имени: переименованная запись не подменится другой с тем
    // же именем (контракт задачи 2 после ревью r1–r2); у Anthropic предел — всегда max_tokens
    const token_field = fProto === 'anthropic' ? 'auto' : fField;
    // свой новый адрес записи подключения — подтверждён тем, кто его ввёл (решение 167)
    const confirm = fConfirm && fConfirm === chosenAddr ? { confirm_url: fConfirm } : {};
    return { protocol: fProto, vault: `v:${fVault}`, model, auth: fAuth, max_tokens: max, token_field, body_extra: extra.value, ...confirm };
  }

  /** Имя окна: пустое у нового — по имени модели (занятое — с номером); ошибка — текстом окна,
   * поле помечено. Имя по модели в поле не пишется («Проверка» M8.10 цикл 1, e2e
   * `forms_server_error_keeps_input`): после отказа сервера в окне — ровно набранное, и новое имя
   * модели при повторе даёт новое имя подключения, а не прежнее. */
  function nameOf(): string {
    const name = !fName.trim() && !current ? suggestName(fModel, taken) : fName;
    const err = nameError(name, taken);
    nameErr = err ?? '';
    if (err) throw new Error(err);
    return name.trim();
  }

  /** Сохранить подключение и закрыть окно (отказ — исключением для окна). */
  async function saveConn(): Promise<void> {
    dlgError = '';
    dlgNotice = '';
    const name = nameOf();
    const r = await save(current, name, connBody(), connChanged(), task);
    if (r === null) return;
    fConfirm = '';
    open = false;
    onsaved?.(r.text);
  }

  function addRecipe(v: Record<string, unknown>) {
    const t = withRecipe(fExtra, v);
    if (t !== null) fExtra = t;
  }

  /** «Проверить подключение» в окне: сохранённое без правок — по id, набранное — входом окна без
   * сохранения. */
  async function testInDialog() {
    dlgError = '';
    dlgNotice = '';
    let body: ModelTestBody;
    try {
      const t = testTaskOf(current, task);
      body = current && !connChanged() ? { id: current.id, task: t } : { conn: connInput(connBody()), task: t };
    } catch (e) {
      dlgError = messageOf(e, String(e));
      return;
    }
    dlgTesting = true;
    try {
      const r = await test(body);
      if (r.ok) dlgNotice = r.text;
      else dlgError = r.text;
    } finally {
      dlgTesting = false;
    }
  }

  // ---- запись Vault из окна подключения (решение 167): поверх окна подключения ----

  /** Окно записи Vault: создание (`item: null`) или правка; `url` — исправленный адрес. */
  let vform = $state<{ item: VaultItem | null; url?: string } | null>(null);

  /** «Исправить адрес» (решение 168): окно записи с исправленным адресом, значение не трогается. */
  function fixAddress() {
    const w = pathWarn;
    if (chosen && w) vform = { item: chosen, url: w.fixed };
  }

  /** Запись сохранена: список — заново, запись выбрана; без ключа — «без ключа». */
  async function vaultSaved(it: VaultItem, keyless: boolean) {
    const was = vform?.item ? vaultAddress(vform.item.data) : null;
    vform = null;
    await reloadVault();
    fVault = it.id;
    if (keyless) fAuth = 'none';
    dlgError = '';
    const now = vaultAddress(it.data);
    const own = current?.vault === `v:${it.id}`;
    // адрес записи сохранённого подключения поменял сам человек: подтвердится при сохранении
    if (own && was !== null && was !== now) fConfirm = now;
    dlgNotice = `Запись «${it.title}» сохранена и выбрана.${fConfirm ? ' Новый адрес подключения подтвердится при сохранении.' : ''}`;
  }
</script>

<FormDialog
  {open}
  {title}
  description="Имя — для выбора модели у задач. Адрес API модели и ключ доступа — запись {whose}; ключ в окне не показывается."
  submit="Сохранить"
  wide
  busy={dlgTesting}
  error={dlgError}
  notice={dlgNotice}
  dirty={connDirty}
  onsubmit={saveConn}
  onclose={() => (open = false)}
>
  <!-- имя — первым полем: по нему подключение выбирают у задач (§17.6г п. 7) -->
  <label>
    Имя подключения
    <span class="field-note muted" id="{idPrefix}-name-note" aria-hidden="true">
      {current ? 'Как подключение называется в выборе модели у задач' : 'Пусто — по имени модели'}
    </span>
    <!-- `maxlength` считает единицы UTF-16, сервер — символы: предел вдвое, чтобы эмодзи не
         обрезались раньше; символы проверяет `nameError` (рецензия T13д, Minor 9) -->
    <input
      bind:value={fName}
      maxlength={NAME_MAX * 2}
      data-autofocus
      placeholder="например, Qwen в LAN"
      aria-invalid={nameErr ? 'true' : undefined}
      aria-describedby="{idPrefix}-name-note"
      oninput={() => (nameErr = '')}
    />
  </label>
  <label>
    Протокол
    <select bind:value={fProto}>
      {#each PROTOCOLS as p (p)}<option value={p}>{PROTOCOL_TITLE[p]}</option>{/each}
    </select>
  </label>
  {#if choices.length}
    <!-- что выбирать — строкой над выбором (решение 166); адрес выбранной записи, его класс и куда
         уйдёт запрос — подписью (видно до сохранения; описание поля для чтения с экрана —
         `aria-describedby`, в имя поля не входит): поля окна идут плотно -->
    <label>
      Запись Vault
      <span class="field-note muted" id="{idPrefix}-vault-note" aria-hidden="true">
        Запись вашего Vault, где хранятся адрес API модели и ключ доступа. Выберите сервер модели или создайте запись
      </span>
      <span class="field-note" aria-hidden="true" id="{idPrefix}-addr" data-testid="{idPrefix}-address">
        адрес: <code class="path">{chosenAddr || 'нет адреса'}</code>{#if view}<span class="muted">{` — ${reachText(view.reach)}`}</span>{/if}
        {#if view?.problem}<span class="error-text">{view.problem}</span>{/if}
        {#if view?.reach === 'external' && !view.problem}<span class="warn note-ext">Данные памяти уйдут за пределы локальной сети: {view.host}</span>{/if}
        {#if reqUrl}<span class="muted req-url" data-testid="{idPrefix}-request-url">запрос уйдёт на <code class="path">{reqUrl}</code></span>{/if}
      </span>
      <select bind:value={fVault} aria-describedby="{idPrefix}-vault-note {idPrefix}-addr">
        {#each choices as v (v.id)}<option value={v.id}>{vaultChoiceLabel(v.title, vaultAddress(v.data))}</option>{/each}
      </select>
    </label>
  {:else}
    <p class="warn small" role="note">
      {vaultLocked ? `${vaultLocked}. ` : ''}В вашем Vault пока нет записи с адресом API модели. Создайте её здесь: название, адрес
      API и ключ доступа.
    </p>
  {/if}
  <!-- действия с записью — группой под выбором: предупреждение о пути адреса и кнопки окна записи
       Vault (поля окна идут плотно — группа считается полем) -->
  <fieldset class="vault-actions" aria-label="Создать или изменить запись">
    {#if choices.length && pathWarn}
      <div class="warn small row path-warn" role="note" data-testid="{idPrefix}-path-warning">
        <span>{pathWarn.text}</span>
        <button type="button" class="small-btn" onclick={() => fixAddress()}>Исправить адрес</button>
      </div>
    {/if}
    <div class="row">
      <button type="button" class="small-btn" onclick={() => (vform = { item: null })} disabled={!!vaultLocked}>Новая запись…</button>
      {#if chosen}
        <button type="button" class="small-btn" onclick={() => (vform = { item: chosen })} disabled={!!vaultLocked}>Изменить запись</button>
      {/if}
    </div>
  </fieldset>
  <!-- «Имя модели», а не «Модель»: имена записей Vault в выборе выше часто содержат «модель» -->
  <label>
    Имя модели
    <input bind:value={fModel} required maxlength="200" placeholder="как у поставщика, например qwen3-30b-a3b" />
  </label>
  <label>
    Ключ
    <select bind:value={fAuth}>
      <option value="key">значение записи Vault</option>
      <option value="none">без ключа (локальный сервер)</option>
    </select>
  </label>
  <label>
    Предел ответа, токенов
    <input type="number" min="256" max="32000" step="1" bind:value={fMax} />
  </label>
  <!-- у Anthropic Messages предел — всегда max_tokens: поля нет (§9.2 п. 6) -->
  {#if fProto === 'openai'}
    <label>
      Поле предела
      <!-- пояснение — только описание поля (`aria-describedby`), не часть его имени (ревью r2,
           N2) -->
      <span class="field-note muted" id="{idPrefix}-field-note" aria-hidden="true">авто — max_completion_tokens у api.openai.com, max_tokens у прочих</span>
      <select bind:value={fField} aria-describedby="{idPrefix}-field-note">
        <option value="auto">авто</option>
        <option value="max_tokens">max_tokens</option>
        <option value="max_completion_tokens">max_completion_tokens</option>
      </select>
    </label>
  {/if}
  <label>
    body_extra (JSON, необязательно)
    <textarea rows="4" bind:value={fExtra} aria-invalid={!!extraError} spellcheck="false"
      placeholder={fProto === 'anthropic' ? '{"output_config": {"effort": "low"}}' : '{"chat_template_kwargs": {"enable_thinking": false}}'}></textarea>
  </label>
  {#if extraError}<p class="error small" role="alert">{extraError}</p>{/if}
  <div class="row recipes" role="group" aria-label="Рецепты body_extra">
    {#each recipesOf(fProto) as r (r.name)}<button type="button" class="small-btn" onclick={() => addRecipe(r.value)}>{r.title}</button>{/each}
  </div>
  {#snippet extra()}
    <!-- набранное проверяется без сохранения (`conn`), сохранённое без правок — по id -->
    <button type="button" disabled={dlgTesting || !choices.length} onclick={testInDialog}>Проверить подключение</button>
  {/snippet}
</FormDialog>

{#if vform}
  <!-- окно записи Vault поверх окна подключения (решение 167): создать, изменить, исправить
       адрес -->
  {#await import('./VaultForm.svelte') then m}
    <m.default
      open
      {user}
      space="knowledge"
      item={vform.item}
      model={fProto}
      url={vform.url}
      onsaved={vaultSaved}
      onclose={() => (vform = null)}
      {onexpired}
    />
  {:catch}
    <p class="error" role="alert">Форма записи не загрузилась — обновите страницу.</p>
  {/await}
{/if}

<style>
  .small {
    font-size: 13px;
  }
  .path {
    overflow-wrap: anywhere;
  }
  .field-note {
    display: block;
    margin-top: 2px;
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .field-note > span {
    display: block;
  }
  .field-note .muted {
    display: inline;
  }
  /* куда уйдёт запрос — своей строкой под адресом и его классом */
  .field-note .req-url {
    display: block;
  }
  .error-text {
    color: var(--danger);
  }
  .note-ext {
    margin-top: 4px;
    padding: 4px 8px;
  }
  .recipes {
    gap: 6px;
  }
  .vault-actions {
    display: grid;
    gap: 8px;
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
</style>
