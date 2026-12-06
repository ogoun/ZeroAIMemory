<script lang="ts">
  // Окно подключения модели (M7.3 §6.9 п. 1, правило Б; M7.6 §9.2 п. 6, решения 166–169) — одно
  // для подключения внутренних работ (`works.model`, страница «Внутренние работы») и своего
  // подключения локального препроцессинга запроса (`preprocess.model`, «Подключение агента», M8.4
  // §2): вынесено из «Внутренних работ», поля и проверки — те же. Владелец открывает окно `show()`,
  // сохраняет подключение (`save` — свой `PATCH`, итог — текстом, ошибка — исключением) и
  // проверяет его (`test` — свой `POST …/model/test`).
  // - «Протокол» — OpenAI-совместимый или Anthropic Messages (у Anthropic «Поле предела» скрыто,
  //   рецепты и подсказка адреса — свои). Запись личного Vault — по id (`v:<id>`); в выборе —
  //   только записи с адресом API (`http(s)://`), пункт «<имя> — <адрес>»; адрес выбранной записи,
  //   его класс (LAN, вне LAN, петля) и куда уйдёт запрос — под выбором до сохранения, адрес без
  //   /v1 — предупреждение с «Исправить адрес».
  // - «Новая запись…», «Изменить запись», «Исправить адрес» — окно записи Vault `VaultForm`
  //   (ленивый чанк) поверх окна; после сохранения запись выбрана; свой новый адрес записи
  //   сохранённого подключения подтверждается при сохранении (`confirm_url`, решение 167).
  // - «Проверить подключение»: набранное, но не сохранённое (или подключения ещё нет), сначала
  //   сохраняется — сервер проверяет сохранённое.
  import FormDialog from './FormDialog.svelte';
  import type { VaultItem } from '../lib/api';
  import { messageOf } from '../lib/apiError';
  import { isDirty } from '../lib/formDraft';
  import type { ModelConn, ModelConnBody } from '../lib/worksApi';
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
    /** Сохранённое подключение: поля окна при открытии; по нему же — «своя» ли запись Vault. */
    current: ModelConn | null;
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
    /** Сохранить подключение: итог для человека; `null` — сессия истекла (тихо); отказ —
     * исключением с текстом для окна. */
    save: (body: ModelConnBody) => Promise<string | null>;
    /** Проверить сохранённое подключение: итог строкой. */
    test: () => Promise<{ text: string; ok: boolean }>;
    /** Список записей Vault — заново (после окна записи). */
    reloadVault: () => Promise<void>;
    /** Окно закрыто сохранением — итог на страницу. */
    onsaved?: (notice: string) => void;
    onexpired: () => void;
  }

  let {
    current,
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
  /** Поля при открытии окна (или после сохранения в окне) — с ними сравнивается набранное. */
  let base = $state.raw<Fields>({});
  const fieldsNow = (): Fields => ({ proto: fProto, vault: fVault, model: fModel, auth: fAuth, max: fMax, field: fField, extra: fExtra, confirm: fConfirm });
  const connDirty = () => open && isDirty(fieldsNow(), base);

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

  /** Открыть окно с полями сохранённого подключения. */
  export function show() {
    const m = current;
    const id = m?.vault.replace(/^v:/, '') ?? '';
    fProto = protocolOf(m?.protocol);
    fVault = id || choices[0]?.id || '';
    fModel = m?.model ?? '';
    fAuth = m?.auth ?? 'key';
    fMax = m?.max_tokens ?? 4000;
    fField = m?.token_field ?? 'auto';
    fExtra = bodyExtraText(m?.body_extra);
    fConfirm = '';
    base = fieldsNow();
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

  /** Сохранить подключение; `close` — закрыть окно после удачи (отказ — исключением для окна). */
  async function saveConn(close: boolean): Promise<boolean> {
    dlgError = '';
    dlgNotice = '';
    let text: string | null;
    try {
      text = await save(connBody());
    } catch (e) {
      const msg = messageOf(e, String(e));
      if (close) throw new Error(msg);
      dlgError = msg;
      return false;
    }
    if (text === null) return false;
    fConfirm = '';
    base = fieldsNow();
    if (close) {
      open = false;
      onsaved?.(text);
    } else dlgNotice = text;
    return true;
  }

  function addRecipe(v: Record<string, unknown>) {
    const t = withRecipe(fExtra, v);
    if (t !== null) fExtra = t;
  }

  /** «Проверить подключение» в окне: набранное сначала сохраняется (проверяется сохранённое). */
  async function testInDialog() {
    dlgTesting = true;
    try {
      // набранное не сохранено или подключения ещё нет — сначала сохранить (сервер проверяет
      // сохранённое)
      if ((!current || isDirty(fieldsNow(), base)) && !(await saveConn(false))) return;
      dlgError = '';
      const r = await test();
      if (r.ok) dlgNotice = `${dlgNotice ? `${dlgNotice} ` : ''}${r.text}`;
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
  description="Адрес API модели и ключ доступа — запись {whose}; ключ в окне не показывается."
  submit="Сохранить"
  wide
  busy={dlgTesting}
  error={dlgError}
  notice={dlgNotice}
  dirty={connDirty}
  onsubmit={async () => {
    await saveConn(true);
  }}
  onclose={() => (open = false)}
>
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
      <select bind:value={fVault} data-autofocus aria-describedby="{idPrefix}-vault-note {idPrefix}-addr">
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
    <!-- без сохранённого подключения проверять нечего: сначала сохранить (сервер проверяет
         сохранённое) -->
    <button type="button" disabled={dlgTesting || !choices.length} onclick={testInDialog}>
      {open && (!current || isDirty(fieldsNow(), base)) ? 'Сохранить и проверить' : 'Проверить подключение'}
    </button>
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
