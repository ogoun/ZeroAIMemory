<script lang="ts">
  // Импорт документов в заметки (M8.6, спецификация §1, §2, §4; ленивый чанк — открывает пункт
  // «Импорт…» меню дерева у папки, заметки (её папка) и корня пространства). Каркас — общий
  // `FormDialog`: шапка с «✕», «Импорт (N)» и «Отмена»; на телефоне — во весь экран.
  // - Место назначения — строкой под заголовком («Куда: Knowledge: /Проекты»).
  // - Файлы — перетаскиванием (на всё окно браузера, пока окно открыто: файл, брошенный мимо области,
  //   не уводит со страницы) или кнопкой выбора (несколько файлов, повторное добавление; тот же файл
  //   второй раз не добавляется, в окне — не больше 50, папки пропускаются с пояснением).
  // - Каждый файл сразу уходит на анализ (`POST …/docs/import/preview`, по одному на запрос, по два
  //   одновременно — `docImport.ts`): ход отправки, затем «анализ…»; итог — поле заголовка
  //   (предзаполнено из документа или имени файла, правится), раскрываемое начало Markdown,
  //   предупреждения; или причина отказа; сбой сети или занятость — «Повторить». «✕» убирает файл
  //   (идущая отправка прерывается).
  // - «Импорт (N)» — после анализа всех файлов; пустой или повторяющийся заголовок — ошибка у поля и
  //   фокус на нём. Импорт — `POST …/docs/import/commit` по токенам анализа, флажок «Сохранить
  //   исходный файл вложением»; созданные заметки уходят из списка в итог (ссылки — переход к заметке
  //   с закрытием окна), ошибки — у своих файлов (поправить заголовок и импортировать ещё раз — файл
  //   анализируется заново). Устаревший анализ (404) — повторный анализ и импорт один раз сами.
  // - Пока идёт импорт, окно не закрывается (Esc, «✕», «Отмена», фон, «Назад»); с файлами, которые
  //   ещё можно импортировать (в анализе, готовы, сбой с «Повторить»), закрытие сначала спрашивает
  //   (несохранённое `FormDialog`); остались только отказы — закрывается сразу.
  // - Ход анализа, импорта и итог — живая область `role="status"` (есть в DOM заранее).
  import { onDestroy, tick } from 'svelte';
  import FormDialog from './FormDialog.svelte';
  import { ApiError, call, errorText, isCsrfProblem, refreshCsrf, withCsrfRetry, xhrHeaders } from '../lib/api';
  import { apiError } from '../lib/apiError';
  import { bytesText } from '../lib/backups';
  import { formatCount } from '../lib/counts';
  import { go, href } from '../lib/router';
  import {
    ACCEPT,
    EXPIRED_TEXT,
    FORMATS_HINT,
    PARALLEL,
    addNotice,
    analysisText,
    applyCommit,
    applyPreview,
    commitFailText,
    commitGroups,
    destText,
    failGroup,
    failItem,
    fileId,
    kindLabel,
    newItem,
    parseCommit,
    parsePreview,
    pickFiles,
    previewFailText,
    progressText,
    readyItems,
    requeue,
    resultText,
    titleErrors,
    totalText,
    type Created,
    type Item,
  } from '../lib/docImport';

  interface Props {
    /** id пользователя пространства (`X-Zam-User` администратора). */
    user: string;
    /** Ссылка пространства (`spaceRef`). */
    space: string;
    spaceName: string;
    /** Папка назначения (путь в пространстве; корень — пусто). */
    folder: string;
    /** Имя пользователя — у администратора в чужом пространстве; своё — пусто. */
    userName?: string;
    onclose: () => void;
    /** Заметки созданы: перечитать дерево. */
    ondone: () => void;
    onexpired: () => void;
  }

  let { user, space, spaceName, folder, userName = '', onclose, ondone, onexpired }: Props = $props();

  const uid = $props.id();
  const q = encodeURIComponent;

  let items = $state<Item[]>([]);
  let created = $state<Created[]>([]);
  let attach = $state(true);
  /** Файлы тащат над окном браузера: подсветка области. */
  let over = $state(false);
  /** Пояснение к последнему добавлению (повторы, предел, папки). */
  let notice = $state('');
  let error = $state('');
  let committing = $state(false);
  /** Ход импорта: сделано из всего. */
  let doneN = $state(0);
  let totalN = $state(0);
  /** Итог последнего импорта (живая область и строка над итогом). */
  let summary = $state('');

  let input = $state<HTMLInputElement | null>(null);
  let pickBtn = $state<HTMLButtonElement | null>(null);
  let listEl = $state<HTMLUListElement | null>(null);

  /** Файлы строк (вне состояния: `File` не нужен разметке). */
  const files = new Map<number, File>();
  const ids = new Map<number, string>();
  /** Идущие отправки анализа — «✕» и закрытие окна их прерывают. */
  const xhrs = new Map<number, XMLHttpRequest>();
  let seq = 0;
  let alive = true;
  onDestroy(() => {
    alive = false;
    for (const x of xhrs.values()) x.abort();
  });

  let ready = $derived(readyItems(items).length);
  let analyzing = $derived(items.some((x) => x.state === 'wait' || x.state === 'send'));
  let bad = $derived(titleErrors(items));
  /** Всё, что можно, импортировано (в списке остались только отказы): основная кнопка — «Готово». */
  let finished = $derived(created.length > 0 && items.every((x) => x.state === 'refused'));
  let status = $derived(
    committing ? `Импорт: ${formatCount(doneN)} из ${formatCount(totalN)}` : analysisText(items) || summary,
  );

  // ---- анализ ----

  const isAbort = (e: unknown) => e instanceof DOMException && e.name === 'AbortError';
  const detailOf = (e: unknown) => (e instanceof ApiError && typeof e.problem?.detail === 'string' ? e.problem.detail : '');
  const typeOf = (e: unknown) => (e instanceof ApiError && typeof e.problem?.type === 'string' ? e.problem.type : '');
  const has = (it: Item) => items.some((x) => x.key === it.key);

  /** Сверка CSRF вкладки на пакет анализа (`refreshCsrf`: обрыв большого тела прячет отказ CSRF,
   * M8.10, рецензия D Minor 1) — одна на отправки, идущие разом; пакет кончился (`pump`) или
   * сверка не удалась — следующая отправка сверит заново. */
  let fresh: Promise<void> | null = null;
  const freshCsrf = (): Promise<void> =>
    (fresh ??= refreshCsrf().catch((e: unknown) => {
      fresh = null;
      throw e;
    }));

  /** Один файл — на анализ (`XMLHttpRequest`: ход отправки); ответ — JSON. Перед ним — сверка
   * CSRF пакета (`freshCsrf`); отказ 403 `/problems/csrf` (вход сменился в другой вкладке) — CSRF
   * вкладки восстанавливается и файл уходит ещё раз, ровно один, ход — заново (`withCsrfRetry`,
   * M8.10 §17.6б п. 3). */
  const upload = async (it: Item, f: File): Promise<unknown> => {
    await freshCsrf();
    return withCsrfRetry(() => uploadOnce(it, f));
  };

  /** Одна отправка файла на анализ (заголовки CSRF и пользователя — текущие). */
  function uploadOnce(it: Item, f: File): Promise<unknown> {
    it.sent = 0;
    return new Promise((resolve, reject) => {
      const x = new XMLHttpRequest();
      xhrs.set(it.key, x);
      x.open('POST', `api/v1/spaces/${q(space)}/docs/import/preview`);
      for (const [k, v] of Object.entries(xhrHeaders(user))) x.setRequestHeader(k, v);
      // байты тела multipart — с заголовками части; ход — долей размера файла
      x.upload.onprogress = (e) => (it.sent = e.lengthComputable ? Math.floor((e.loaded / e.total) * it.size) : Math.min(e.loaded, it.size));
      // тело ушло целиком — дальше анализ на сервере («анализ…»), даже если хода не было
      x.upload.onload = () => (it.sent = it.size);
      x.onloadend = () => xhrs.delete(it.key);
      x.onabort = () => reject(new DOMException('отправка прервана', 'AbortError'));
      x.onerror = () => reject(new ApiError(0, ''));
      x.onload = () => {
        if (x.status < 200 || x.status >= 300) {
          reject(apiError(x.status, x.statusText, x.responseText, x.getResponseHeader('Retry-After')));
          return;
        }
        try {
          resolve(JSON.parse(x.responseText));
        } catch {
          reject(new Error('ответ сервера — не JSON'));
        }
      };
      const form = new FormData();
      form.append('file', f, f.name);
      x.send(form);
    });
  }

  async function analyze(it: Item) {
    const f = files.get(it.key);
    if (!f) return;
    it.state = 'send';
    it.sent = 0;
    it.error = '';
    try {
      const r = parsePreview(await upload(it, f));
      if (!alive || !has(it)) return;
      const pf = r.files.find((x) => x.i === 0) ?? r.files[0];
      if (!pf) throw new Error('сервер не вернул итог по файлу');
      applyPreview(it, pf, r.token);
    } catch (e) {
      if (!alive || isAbort(e) || !has(it)) return;
      if (e instanceof ApiError && e.status === 401) return onexpired();
      if (e instanceof ApiError) {
        const t = previewFailText(e.status, detailOf(e), typeOf(e));
        failItem(it, t.text, t.retry);
      } else failItem(it, errorText(e), true);
    }
  }

  let active = 0;
  let idle: (() => void)[] = [];

  /** Очередь анализа: не больше `PARALLEL` отправок; очередь пуста — ждущие `drained` дальше. */
  function pump() {
    while (alive && active < PARALLEL) {
      const it = items.find((x) => x.state === 'wait');
      if (!it) break;
      active++;
      void analyze(it).finally(() => {
        active--;
        pump();
      });
    }
    if (!active) {
      fresh = null;
      for (const f of idle.splice(0)) f();
    }
  }

  /** Дождаться конца анализа (повторный анализ перед импортом). */
  const drained = () =>
    new Promise<void>((r) => {
      idle.push(r);
      pump();
    });

  // ---- список ----

  function add(list: File[], dirs = 0) {
    if (committing) return;
    const r = pickFiles(
      items.map((x) => ids.get(x.key) ?? ''),
      list,
    );
    notice = addNotice(r, dirs);
    for (const n of r.take) {
      const f = list[n];
      const key = ++seq;
      files.set(key, f);
      ids.set(key, fileId(f));
      items.push(newItem(key, f));
    }
    if (r.take.length) {
      error = '';
      summary = '';
    }
    pump();
  }

  async function remove(it: Item) {
    const at = items.findIndex((x) => x.key === it.key);
    xhrs.get(it.key)?.abort();
    files.delete(it.key);
    ids.delete(it.key);
    items = items.filter((x) => x.key !== it.key);
    notice = '';
    // фокус — на «✕» следующей строки (или прежней последней), список пуст — на выбор файлов
    await tick();
    const rest = listEl?.querySelectorAll<HTMLButtonElement>('button.x') ?? [];
    (rest[Math.min(at, rest.length - 1)] ?? pickBtn)?.focus();
  }

  function retry(it: Item) {
    // повтор — действие человека: сверка CSRF заново (обрыв без ответа мог быть устаревшим токеном)
    fresh = null;
    requeue(it);
    pump();
  }

  // ---- перетаскивание: всё окно браузера, пока открыто окно импорта ----

  let depth = 0;
  const withFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');

  function ondragenter(e: DragEvent) {
    if (!withFiles(e)) return;
    e.preventDefault();
    depth++;
    over = true;
  }
  function ondragover(e: DragEvent) {
    if (!withFiles(e)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = committing ? 'none' : 'copy';
    over = true;
  }
  function ondragleave(e: DragEvent) {
    if (!withFiles(e)) return;
    depth = e.relatedTarget ? Math.max(0, depth - 1) : 0;
    if (!depth) over = false;
  }
  function ondrop(e: DragEvent) {
    if (!withFiles(e)) return;
    e.preventDefault();
    depth = 0;
    over = false;
    const dt = e.dataTransfer;
    if (!dt || committing) return;
    // папку браузер отдаёт «файлом», который не прочитать: пропускается с пояснением
    let dirs = 0;
    const list: File[] = [];
    const its = [...dt.items].filter((i) => i.kind === 'file');
    for (const i of its) {
      const f = i.getAsFile();
      if (i.webkitGetAsEntry?.()?.isDirectory) dirs++;
      else if (f) list.push(f);
    }
    if (!its.length) list.push(...dt.files);
    add(list, dirs);
  }

  // ---- импорт ----

  /** Импорт: строки `ready` по токенам; созданные — в итог, ошибки — у строк. */
  async function submit() {
    if (finished) return close();
    error = '';
    if (bad.size) {
      error = `Проверьте заголовки: ${formatCount(bad.size)} — пустые или повторяются.`;
      await tick();
      listEl?.querySelector<HTMLInputElement>('input[aria-invalid="true"]')?.focus();
      return;
    }
    const start = readyItems(items);
    for (const it of start) it.error = '';
    committing = true;
    summary = '';
    doneN = 0;
    totalN = start.length;
    let made = 0;
    let todo = new Set(start.map((x) => x.key));
    try {
      // второй круг — только файлы с устаревшим анализом (404): анализ заново и импорт
      rounds: for (let round = 0; round < 2 && todo.size && alive; round++) {
        const mine = () => items.filter((x) => todo.has(x.key));
        const stale = mine().filter((x) => x.state === 'ready' && !x.token);
        if (stale.length) {
          stale.forEach(requeue);
          await drained();
          if (!alive) return;
        }
        const expired = new Set<number>();
        for (const g of commitGroups(mine(), folder, attach)) {
          try {
            const r = parseCommit(await call('POST', `spaces/${q(space)}/docs/import/commit`, g.body, user));
            if (!alive) return;
            const c = applyCommit(items, g.keys, r);
            const keys = new Set(c.map((x) => x.key));
            items = items.filter((x) => !keys.has(x.key));
            created.push(...c);
            made += c.length;
          } catch (e) {
            if (!alive) return;
            if (e instanceof ApiError && e.status === 401) return onexpired();
            const st = e instanceof ApiError ? e.status : 0;
            if (st === 404 && round === 0) {
              for (const k of g.keys) expired.add(k);
              failGroup(items, g.keys, '');
              continue;
            }
            failGroup(items, g.keys, st === 404 ? EXPIRED_TEXT : commitFailText(st, detailOf(e), typeOf(e)));
            // отказ CSRF (повтор `send` не помог) — не нехватка прав: текст сервера у файлов
            if (st === 403 && !isCsrfProblem(e)) {
              error = 'Импорт не выполнен: нет права записи в это пространство.';
              break rounds;
            }
          }
          doneN += g.keys.length;
        }
        todo = expired;
      }
    } finally {
      committing = false;
    }
    if (!alive) return;
    const failed = start.length - made;
    summary = resultText(made, failed);
    if (made) ondone();
    // осталась ошибка — фокус на поле её файла
    await tick();
    if (failed) listEl?.querySelector<HTMLInputElement>('li[data-error] input[type="text"]')?.focus();
  }

  /** Закрыть окно: во время импорта — нет (кнопки и «Назад» до него не доходят, это — страховка). */
  function close() {
    if (committing) return;
    onclose();
  }

  /** Ссылка на созданную заметку: переход и закрытие окна (без модификаторов — в этой вкладке). */
  function openNote(e: MouseEvent, c: Created) {
    if (e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    const before = location.hash;
    go({ name: 'node', user, space, node: c.id, anchor: null });
    // переход не отменён проверкой ухода — окно закрывается
    if (location.hash !== before) close();
  }

  const subject = $derived(`Куда: ${destText(spaceName, folder)}${userName ? ` · пользователь ${userName}` : ''}`);
</script>

<svelte:window {ondragenter} {ondragover} {ondragleave} {ondrop} />

<FormDialog
  open
  wide
  title="Импорт документов"
  {subject}
  description="Каждый документ станет заметкой Markdown в этой папке; заголовок — её имя. Файлы анализируются на сервере, заметки создаются по кнопке «Импорт»."
  submit={finished ? 'Готово' : ready ? `Импорт (${formatCount(ready)})` : 'Импорт'}
  busy={committing}
  canSubmit={finished || (ready > 0 && !analyzing)}
  dirty={() => items.some((x) => x.state !== 'refused' && (x.state !== 'failed' || x.retry))}
  {error}
  onsubmit={submit}
  onclose={close}
>
  <fieldset class="plain" disabled={committing}>
    <!-- область перетаскивания: щелчок мимо кнопки тоже открывает выбор (клавиатура — кнопка) -->
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div
      class="drop"
      class:over
      class:compact={items.length > 0}
      data-testid="doc-drop"
      onclick={(e) => {
        if (e.target === e.currentTarget || !(e.target as Element).closest('button')) input?.click();
      }}
    >
      <svg class="drop-ico" viewBox="0 0 24 24" aria-hidden="true">
        <path d="M12 15V4 M7.5 8.5L12 4l4.5 4.5 M4 15v3.5A1.5 1.5 0 0 0 5.5 20h13a1.5 1.5 0 0 0 1.5-1.5V15" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
      <p class="drop-main">
        Перетащите файлы сюда или
        <button type="button" class="pick" bind:this={pickBtn} data-autofocus onclick={() => input?.click()}>выберите на диске</button>
      </p>
      <p class="small drop-hint" class:muted={!over}>{over ? 'Отпустите — файлы добавятся к списку' : FORMATS_HINT}</p>
      <input
        bind:this={input}
        type="file"
        multiple
        accept={ACCEPT}
        hidden
        onchange={(e) => {
          add([...(e.currentTarget.files ?? [])]);
          e.currentTarget.value = '';
        }}
      />
    </div>
    {#if notice}<p class="muted small notice">{notice}</p>{/if}

    {#if items.length}
      <div class="list-head">
        <span class="muted small">{totalText(items)}</span>
      </div>
      <ul class="files" bind:this={listEl} aria-label="Файлы для импорта">
        {#each items as it (it.key)}
          {@const err = bad.get(it.key) ?? ''}
          {@const note = err || (it.error ? `Не импортирован: ${it.error}` : '')}
          <li class="file" data-state={it.state} data-error={it.error ? '' : undefined}>
            <!-- имя, затем размер · вид и итог анализа (на узком экране — второй строкой); «✕» — справа -->
            <div class="head">
              <div class="id">
                <span class="name" title={it.name}>{it.name}</span>
                <span class="sub">
                  <span class="meta muted">{bytesText(it.size)} · {kindLabel(it.kind, it.name)}</span>
                  {#if it.state === 'ready'}
                    <span class="state ok">{it.recognize ? 'будет распознан при импорте' : 'можно импортировать'}</span>
                  {:else if it.state === 'refused'}
                    <span class="state no">нельзя импортировать</span>
                  {:else if it.state === 'failed'}
                    <span class="state no">анализ не удался</span>
                  {/if}
                </span>
              </div>
              <button type="button" class="x" aria-label="Убрать {it.name}" title="Убрать из списка" onclick={() => remove(it)}>✕</button>
            </div>
            {#if it.state === 'wait' || it.state === 'send'}
              <div class="prog">
                <!-- отправка — доля байт, анализ на сервере и очередь — без значения (неопределённый ход) -->
                {#if it.state === 'send' && it.sent < it.size}
                  <progress max={Math.max(it.size, 1)} value={it.sent} aria-label="Отправка {it.name}"></progress>
                {:else}
                  <progress aria-label="Анализ {it.name}"></progress>
                {/if}
                <span class="muted small">{progressText(it)}</span>
              </div>
            {:else if it.state === 'ready'}
              <label class="title">
                <span class="title-label">Заголовок <span class="muted small">· {it.fromDoc ? 'из документа' : 'из имени файла'}</span></span>
                <input
                  type="text"
                  bind:value={it.title}
                  oninput={() => (it.edited = true)}
                  aria-invalid={note ? 'true' : undefined}
                  aria-describedby={note ? `${uid}-e${it.key}` : undefined}
                  autocomplete="off"
                  spellcheck="false"
                />
              </label>
              {#if note}<p class="error small field-err" id="{uid}-e{it.key}">{note}</p>{/if}
              {#if it.warnings.length}
                <ul class="warns warn small" aria-label="Предупреждения: {it.name}">
                  {#each it.warnings as w, n (n)}<li>{w}</li>{/each}
                </ul>
              {/if}
              {#if it.preview}
                <details class="peek">
                  <summary>Начало текста{it.chars ? ` · всего ${formatCount(it.chars)} знаков` : ''}</summary>
                  <pre>{it.preview}</pre>
                </details>
              {/if}
            {:else if it.state === 'refused'}
              <p class="reason small">Причина: {it.reason}</p>
            {:else}
              <div class="row reason-row">
                <p class="error small">{it.reason}</p>
                {#if it.retry}<button type="button" class="small-btn" onclick={() => retry(it)}>Повторить</button>{/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      <label class="check inline">
        <input type="checkbox" bind:checked={attach} />
        <span>Сохранить исходный файл вложением <span class="muted small">— ссылка «Исходный файл» в конце заметки</span></span>
      </label>
    {/if}
  </fieldset>

  <!-- ход анализа и импорта, итог — живая область, есть в DOM заранее -->
  <div class="status" role="status" data-testid="doc-import-status">
    {#if status}<p class:muted={status !== summary}>{status}</p>{/if}
  </div>
  {#if committing}
    <progress class="commit" max={Math.max(totalN, 1)} value={doneN} aria-label="Импорт"></progress>
  {/if}

  {#if created.length}
    <section class="done" aria-labelledby="{uid}-done">
      <h3 id="{uid}-done">Созданные заметки — {formatCount(created.length)}</h3>
      <ul>
        {#each created as c (c.key)}
          <li>
            <a href={href({ name: 'node', user, space, node: c.id, anchor: null })} onclick={(e) => openNote(e, c)}>{c.title}</a>
            <span class="muted small path">{c.path}</span>
          </li>
        {/each}
      </ul>
    </section>
  {/if}
</FormDialog>

<style>
  .plain {
    display: grid;
    gap: 10px;
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  .small {
    font-size: 13px;
  }
  /* область перетаскивания: пунктир, при перетаскивании файлов над окном — акцент */
  .drop {
    display: grid;
    justify-items: center;
    gap: 4px;
    padding: 20px 16px;
    border: 2px dashed var(--border);
    border-radius: 10px;
    text-align: center;
    cursor: pointer;
    transition:
      border-color 0.12s,
      background-color 0.12s;
  }
  .drop:hover {
    border-color: var(--muted);
  }
  .drop.over {
    border-color: var(--accent);
    background: var(--selected);
  }
  .drop.compact {
    padding: 10px 12px;
  }
  .drop.compact .drop-ico {
    display: none;
  }
  .drop-ico {
    width: 28px;
    height: 28px;
    color: var(--muted);
  }
  .drop.over .drop-ico,
  .drop.over .drop-hint {
    color: var(--accent);
  }
  .drop p {
    margin: 0;
  }
  .drop-main {
    font-weight: 500;
  }
  /* «выберите на диске» — ссылкой внутри фразы */
  .pick {
    padding: 0 2px;
    border: 0;
    background: transparent;
    color: var(--accent);
    font-weight: 500;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .notice {
    margin: 0;
  }
  .list-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .files {
    display: grid;
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .file {
    display: grid;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--panel);
  }
  .file[data-state='refused'],
  .file[data-state='failed'] {
    background: var(--bg);
  }
  .head {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }
  .id {
    flex: 1;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 8px;
    min-width: 0;
    min-height: 26px;
  }
  .sub {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 8px;
  }
  .name {
    flex: 1 1 12em;
    min-width: 0;
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta {
    font-size: 12px;
    white-space: nowrap;
  }
  .state {
    font-size: 11px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    white-space: nowrap;
  }
  .state.ok {
    color: var(--callout-tip);
  }
  .state.no {
    color: var(--danger);
  }
  .x {
    flex: none;
    padding: 0 8px;
    border-color: transparent;
    background: transparent;
    color: var(--muted);
    line-height: 1.6;
  }
  .x:hover {
    color: var(--text);
    background: var(--hover);
  }
  .prog {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .prog progress {
    flex: 1;
    min-width: 0;
  }
  .title-label {
    font-size: 13px;
  }
  .field-err,
  .reason {
    margin: 0;
  }
  .reason {
    color: var(--danger);
  }
  .reason-row p {
    margin: 0;
    flex: 1;
  }
  .warns {
    margin: 0;
    padding: 4px 10px 4px 26px;
  }
  .peek summary {
    font-size: 13px;
    color: var(--muted);
    cursor: pointer;
  }
  .peek pre {
    margin: 6px 0 0;
    max-height: 220px;
    overflow: auto;
    padding: 8px 10px;
    border-radius: 6px;
    background: var(--code-bg);
    font: 12px/1.5 ui-monospace, Consolas, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .check {
    display: inline-flex;
    align-items: flex-start;
    gap: 8px;
  }
  .check input {
    margin-top: 4px;
  }
  .status p {
    margin: 0;
  }
  progress.commit {
    width: 100%;
  }
  .done {
    padding-top: 8px;
    border-top: 1px solid var(--border);
  }
  .done h3 {
    margin: 0 0 6px;
    font-size: 15px;
    font-weight: 600;
  }
  .done ul {
    margin: 0;
    padding-left: 18px;
    display: grid;
    gap: 2px;
  }
  .done .path {
    margin-left: 6px;
  }
  /* сенсорный ввод (§5.1 п. 2): «✕», «выберите на диске», флажок — цели не меньше 44 px */
  @media (pointer: coarse) {
    .x {
      min-width: 44px;
      min-height: 44px;
    }
    .pick,
    .check {
      min-height: 44px;
    }
  }
</style>
