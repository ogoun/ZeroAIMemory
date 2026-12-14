<script lang="ts">
  import { localTime } from '../lib/time';
  // Страница «Индекс» (#/admin/index): состояние векторного индекса по GET /index/status
  // (обновление раз в 5 с, пока страница открыта и вкладка видна; при возвращении на
  // вкладку — сразу), причина деградации с действием (тексты — с сервера),
  // повреждённые и исключённые из пересборки базы, неудавшиеся задания и переиндексация
  // (POST /admin/reindex) с подтверждением; баннер перенарезки баз после смены настроек
  // нарезки («Идёт перенарезка: изменились <ключи>, N из M», §8.2) — общий RechunkBanner;
  // плашка `rules_heavy` по базам, где Rules больше 10 или их L1 в сумме больше 1500 токенов
  // (M6 §8: дайджест выдаёт Rules сверх бюджета); блок «Копии» (M7.2, §5.6 п. 3): последняя
  // копия, автокопии и `no_recent_backup` — по полю `backup` того же статуса, без второго опроса.
  // Подтверждение переиндексации — окно на общем каркасе `FormDialog` (M7.3, §6.14 п. 1): порядок
  // кнопок, телефон, фокус (полная — `danger`, фокус на «Отмена»); отказ сервера — в окне, окно
  // открыто. «Разобрать снова» (M8.10 §5.3, признак `docs_retry`) — у строки неудавшегося задания
  // документа вложения своего пользователя (`user_id` = свой) с причиной неудачи, по `ids`; после
  // — «В очереди на разбор» (строка уходит при следующем обновлении) или причина пропуска
  // по-русски. Строка вложения ведёт на заметку-владельца (`node_id`), строка записи журнала —
  // подпись с её id.
  import { onMount } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import RechunkBanner from '../components/RechunkBanner.svelte';
  import { ApiError, errorText, indexStatus, reindex, retryAttachments, rulesHeavyText, type IndexStatus, type User } from '../lib/api';
  import { hasFeature } from '../lib/features.svelte';
  import { skipText } from '../lib/attachments';
  import { bannerText, dateTime, sinceText } from '../lib/backups';
  import { hintParts, reasonText, transient } from '../lib/indexing';
  import { href } from '../lib/router';

  let { users, self = '', onexpired }: { users: User[]; /** Свой пользователь сессии. */ self?: string; onexpired: () => void } =
    $props();

  const REFRESH_MS = 5000;

  let st = $state<IndexStatus | null>(null);
  let error = $state('');
  let updated = $state<Date | null>(null);
  /** Подтверждение переиндексации: `full` — полная, иначе из кэша эмбеддингов. */
  let confirm = $state<{ full: boolean } | null>(null);
  let sending = $state(false);
  let reindexMsg = $state('');
  /** Поколение запроса статуса: ответ устаревшего запроса (таймер до POST) не затирает свежий. */
  let seq = 0;
  /** Итог «Разобрать снова» по id документа вложения (текст вместо кнопки). */
  let retried = $state<Record<string, string>>({});
  let retrying = $state<string | null>(null);

  type Failed = IndexStatus['failed_items'][number];

  /**
   * Кнопка повтора: документ вложения своего пользователя с причиной неудачи (нет причины —
   * документ уже не `failed`: ждёт разбора или разобран), не «файл больше предела разбора».
   */
  const canRetry = (f: Failed) =>
    !!f.attachment_id && !!f.space_id && f.user_id === self && !!f.reason && f.reason !== 'too_large' && hasFeature('docs_retry');

  async function retryDoc(f: Failed) {
    const id = f.attachment_id!;
    retrying = id;
    try {
      const r = await retryAttachments(f.user_id, f.space_id!, [id]);
      const skip = r.skipped.find((x) => x.id === id);
      retried[id] = !skip || skip.reason === 'pending' ? 'В очереди на разбор' : `не поставлен: ${skipText(skip.reason)}`;
    } catch (e) {
      if (expired(e)) return;
      retried[id] = `ошибка: ${errorText(e)}`;
    } finally {
      retrying = null;
    }
  }

  const QDRANT_STATE: Record<string, string> = {
    off: 'не запущен',
    starting: 'запускается',
    ready: 'работает',
    restarting: 'перезапускается',
    broken: 'выключен после сбоев',
    external: 'внешний',
  };

  const userName = (id: string) => users.find((u) => u.id === id)?.name ?? id;

  const fmtTime = (ts: string | null | undefined) =>
    ts ? localTime(ts, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' }) : '—';

  const fmtBytes = (n: number | null) => (n === null ? '—' : `${(n / 1048576).toFixed(0)} МБ`);
  const num = (n: number | null | undefined) => (n === null || n === undefined ? '—' : n.toLocaleString('ru-RU'));

  /** 401 — сессия кончилась (вход поверх оболочки); 403 — настоящий отказ: отказ CSRF повторяет
   * `send` (M8.10 §17.6б п. 3), повторный вход его не лечит — показывается текстом. */
  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  async function load() {
    const my = ++seq;
    try {
      const r = await indexStatus();
      if (my !== seq) return;
      st = r;
      updated = new Date();
      error = '';
    } catch (e) {
      if (my !== seq) return;
      if (expired(e)) return;
      error = errorText(e);
    }
  }

  onMount(() => {
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // следующий запрос — после ответа на предыдущий: медленный сервер не копит запросы;
    // скрытая вкладка не опрашивает сервер
    const tick = async () => {
      clearTimeout(timer);
      timer = undefined;
      await load();
      if (alive && !document.hidden && timer === undefined) timer = setTimeout(tick, REFRESH_MS);
    };
    const onvis = () => {
      if (document.hidden) {
        clearTimeout(timer);
        timer = undefined;
      } else {
        void tick();
      }
    };
    document.addEventListener('visibilitychange', onvis);
    void tick();
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onvis);
    };
  });

  /** «Запустить»: поставлено — окно закрыто, итог строкой; отказ сервера — в окне (исключение). */
  async function run() {
    if (!confirm) return;
    const full = confirm.full;
    sending = true;
    reindexMsg = '';
    try {
      const r = await reindex(full);
      reindexMsg =
        `${full ? 'Полная переиндексация' : 'Переиндексация из embeddings'} поставлена: заметок — ${num(r.job_count)}.` +
        (r.unavailable_dbs.length ? ` Пропущено повреждённых баз: ${r.unavailable_dbs.length}.` : '');
      confirm = null;
      await load();
    } catch (e) {
      if (expired(e)) return;
      throw e instanceof Error ? e : new Error('Ошибка');
    } finally {
      sending = false;
    }
  }

  let busyReindex = $derived(!!st && (st.reindex.running || st.reindex.queued));
  /** Имена пользователей для баннера перенарезки (старый сервер без `dbs` — баннера нет). */
  let userNames = $derived(Object.fromEntries(users.map((u) => [u.id, u.name])));
  /** Базы с `rules_heavy` (M6 §8; старый сервер без `dbs[].rules` — плашки нет). */
  let heavy = $derived((st?.dbs ?? []).filter((d) => d.rules?.warning === 'rules_heavy'));
</script>

<section class="panel index-page">
  <div class="head">
    <h2>Векторный индекс</h2>
    <span class="muted small">
      {#if updated}обновлено {updated.toLocaleTimeString('ru-RU')}{:else}загрузка…{/if}
    </span>
  </div>
  {#if error}<p class="error" role="alert">Не удалось получить состояние: {error}</p>{/if}

  {#if st}
    {#if !st.vector.available && st.vector.reason}
      <div class="alert" class:alert-warn={transient(st.vector.reason)}>
        <p class="alert-title">Векторный поиск недоступен: {reasonText(st.vector.reason, st.vector.text)}</p>
        <p>Поиск работает в режиме полнотекстового (FTS), запись заметок не затронута.</p>
        {#if st.vector.hint}
          <p class="hint">
            Что сделать: {#each hintParts(st.vector.hint) as p, i (i)}{#if p.code}<code class="cmd">{p.t}</code>{:else}{p.t}{/if}{/each}
          </p>
        {/if}
        {#if st.model.error || st.qdrant.error}
          <details>
            <summary>Подробности</summary>
            {#if st.model.error}<p class="detail">Модель: {st.model.error}</p>{/if}
            {#if st.qdrant.error}<p class="detail">Qdrant: {st.qdrant.error}</p>{/if}
          </details>
        {/if}
      </div>
    {:else if st.vector.available}
      <p class="ok">Векторный поиск работает.</p>
    {/if}

    <dl class="grid">
      <div>
        <dt>Модель</dt>
        <dd>
          {#if st.model.id}<code>{st.model.id}</code>, размерность {st.model.dim}{:else}не загружена{/if}
          {#if st.model.collection_model && st.model.collection_model !== st.model.id}
            <div class="muted small">в коллекции: <code>{st.model.collection_model}</code></div>
          {/if}
        </dd>
      </div>
      <div>
        <dt>Устройство</dt>
        <dd>
          {st.device.kind === 'cuda' ? 'GPU (CUDA)' : st.device.kind === 'cpu' ? 'CPU' : '—'}
          {#if st.device.reason && st.device.kind}<div class="muted small">{st.device.reason}</div>{/if}
        </dd>
      </div>
      <div>
        <dt>Qdrant</dt>
        <dd>
          {QDRANT_STATE[st.qdrant.state] ?? st.qdrant.state}{#if st.qdrant.version}, версия {st.qdrant.version}{/if}
          <div class="muted small">
            <span class="kv">точек: {num(st.qdrant.points)}</span> · <span class="kv">память: {fmtBytes(st.qdrant.rss_bytes)}</span> ·
            <span class="kv">перезапусков: {st.qdrant.restarts}</span>
          </div>
        </dd>
      </div>
      <div>
        <dt>Очередь индексации</dt>
        <dd>
          <span class="kv">в очереди: {num(st.queue.queued)}</span> · <span class="kv">в работе: {num(st.queue.running)}</span> ·
          <span class="kv">с ошибкой: {num(st.queue.failed)}</span>
          {#if st.queue.oldest}<div class="muted small">старейшее задание: {fmtTime(st.queue.oldest)}</div>{/if}
        </dd>
      </div>
      {#if st.ocr}
        <div>
          <dt>OCR</dt>
          <dd>
            {st.ocr.state === 'ready' ? 'работает' : st.ocr.state === 'disabled' ? 'выключено' : 'недоступно'}
            {#if st.ocr.model}<div class="muted small">набор: <code>{st.ocr.model}</code></div>{/if}
            <div class="muted small">
              документов в очереди: {st.ocr.queue_docs} · страниц ждёт: {st.ocr.queue_pages} ·
              готово: {st.ocr.pages_done} · ошибок: {st.ocr.pages_failed}
            </div>
            <div class="muted small">
              среднее время страницы: {(st.ocr.avg_page_ms / 1000).toLocaleString('ru-RU', { maximumFractionDigits: 1 })} с ·
              задания вставки: {st.ocr.jobs.queued + st.ocr.jobs.running}, страниц осталось: {st.ocr.jobs.pages_left}
            </div>
            {#if st.ocr.reason && st.ocr.state !== 'ready'}<div class="warn small">{st.ocr.reason}</div>{/if}
          </dd>
        </div>
      {/if}
    </dl>

    {#if st.backup}
      {@const b = st.backup}
      {@const stale = bannerText(b, updated?.getTime() ?? Date.now())}
      <section class="backups" aria-labelledby="index-backups" data-testid="index-backups">
        <h3 id="index-backups">Копии</h3>
        {#if stale}
          <div class="alert alert-warn" role="note" aria-label="Копии сервера">
            <p class="alert-title">{stale} (no_recent_backup)</p>
            <p>
              Снимите копию на странице «Копии» или включите автокопии в конфигурации сервера:
              <code class="cmd">[backup] schedule = "daily"</code>.
            </p>
          </div>
        {/if}
        <p class="small">
          <span>последняя копия: {b.last_at ? `${dateTime(b.last_at)} (${sinceText(b.last_at, updated?.getTime() ?? Date.now())})` : 'нет'}</span>
          · <span class="kv">автокопии: {b.schedule === 'daily' ? 'ежедневно' : 'выключены'}</span>
          · <a href={href({ name: 'backups' })}>Копии</a>
        </p>
      </section>
    {/if}

    <RechunkBanner dbs={st.dbs ?? []} names={userNames} />

    {#if heavy.length}
      <div class="alert alert-warn" role="note" aria-label="Много правил">
        <p class="alert-title">Много правил (rules_heavy): баз — {heavy.length}</p>
        <ul class="dbs">
          {#each heavy as d (d.user_id)}
            <li><b>{userName(d.user_id)}</b> <span class="muted">({d.user_id})</span>: {rulesHeavyText(d.rules!)}</li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if st.unavailable_dbs.length}
      <div class="alert">
        <p class="alert-title">Базы пользователей не открываются: {st.unavailable_dbs.length}</p>
        <p>
          Файл базы повреждён или недоступен: её очередь не учтена в статусе, переиндексация её
          пропустит. Восстановите базу из резервной копии (или копии
          <code>users/&lt;id&gt;.db.bak-v*</code>) и перезапустите сервер — переиндексация из
          кэша поставится сама.
        </p>
        <ul class="dbs">
          {#each st.unavailable_dbs as d (d.user_id)}
            <li><b>{userName(d.user_id)}</b> <span class="muted">({d.user_id})</span>: {d.error}</li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if st.rebuild_skipped.length}
      <div class="alert alert-warn">
        <p class="alert-title">Исключены из пересборки индекса: {st.rebuild_skipped.length}</p>
        <p>
          Эти базы не открылись при пересборке коллекции, их заметки не ищутся векторным поиском.
          Когда база снова откроется (восстановлена из копии), сервер сам переиндексирует её и
          снимет исключение.
        </p>
        <ul class="dbs">
          {#each st.rebuild_skipped as d (d.user_id)}
            <li>
              <b>{userName(d.user_id)}</b> <span class="muted">({d.user_id})</span>: {d.error}
              <span class="muted">— попыток: {d.attempts}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    <h3>Переиндексация</h3>
    <p class="muted small">
      «Из embeddings» — пересборка точек Qdrant из кэша векторов без модели (быстро; нужна
      после смены модели, потери хранилища, восстановления базы). «Полная» — перечанковка всех
      заметок и задания модели для текстов без кэша.
    </p>
    {#if st.reindex.running}
      <p class="warn" role="status">Переиндексация выполняется…</p>
    {:else if st.reindex.queued}
      <p class="warn" role="status">Переиндексация поставлена в очередь…</p>
    {/if}
    <div class="row">
      <button type="button" disabled={busyReindex || sending} onclick={() => (confirm = { full: false })}>
        Переиндексировать из embeddings
      </button>
      <button type="button" class="danger" disabled={busyReindex || sending} onclick={() => (confirm = { full: true })}>
        Полная переиндексация
      </button>
    </div>
    {#if reindexMsg}<p class="ok" role="status" tabindex="-1" data-testid="reindex-status">{reindexMsg}</p>{/if}
    {#if st.reindex.last}
      {@const l = st.reindex.last}
      <p class="small last">
        Последняя: {l.full ? 'полная' : 'из embeddings'}, завершена {fmtTime(l.finished_at)}
        {#if l.result}
          — заметок {num(l.result.nodes)}, точек {num(l.result.points)}, промахов кэша
          {num(l.result.misses)}, заданий {num(l.result.jobs)}, {(l.result.elapsed_ms / 1000).toFixed(1)} с
          {#if l.result.failed_users.length}<span class="error-text">; баз с ошибкой: {l.result.failed_users.length}</span>{/if}
        {:else if l.error}
          — <span class="error-text">ошибка: {l.error}</span>
        {/if}
      </p>
    {/if}

    {#if st.failed_items.length}
      <h3>Неудавшиеся задания</h3>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Пользователь</th><th>Заметка</th><th>Операция</th><th>Ошибка</th><th>Попыток</th><th>Когда</th></tr></thead>
          <tbody>
            {#each st.failed_items as f (`${f.user_id}:${f.id}`)}
              <tr>
                <td>{userName(f.user_id)}</td>
                <td>
                  {#if f.space_id && f.path && f.node_id}
                    <a href={href({ name: 'node', user: f.user_id, space: f.space_id, node: f.node_id, anchor: null })}>{f.path}</a>
                    {#if f.deleted_at}<span class="muted">(в корзине)</span>{/if}
                  {:else if f.entry_id}
                    <span class="muted">запись журнала</span> <code>{f.entry_id}</code>
                    {#if f.deleted_at}<span class="muted">(в корзине)</span>{/if}
                  {:else}
                    <code>{f.node_id ?? f.attachment_id}</code> <span class="muted">(удалена)</span>
                  {/if}
                </td>
                <td>{f.op}</td>
                <td class="err">
                  {f.error}
                  {#if f.attachment_id && retried[f.attachment_id]}
                    <span class="muted retried" role="status">{retried[f.attachment_id]}</span>
                  {:else if canRetry(f)}
                    <button
                      type="button"
                      class="retry"
                      aria-label={`Разобрать снова ${f.path ?? f.attachment_id}`}
                      disabled={retrying === f.attachment_id}
                      onclick={() => retryDoc(f)}>Разобрать снова</button
                    >
                  {/if}
                </td>
                <td>{f.attempts}</td>
                <td>{fmtTime(f.updated_at)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</section>

<!-- подтверждение — окно на общем каркасе (§6.14 п. 1): на телефоне — во всю ширину, не во весь
     экран -->
<FormDialog
  open={confirm !== null}
  confirm
  danger={!!confirm?.full}
  title={confirm?.full ? 'Запустить полную переиндексацию?' : 'Переиндексировать из embeddings?'}
  submit="Запустить"
  busy={sending}
  refocus={() => document.querySelector('[data-testid="reindex-status"]')}
  onsubmit={run}
  onclose={() => (confirm = null)}
>
  <p class="warn">
    {#if confirm?.full}
      Все заметки всех пользователей будут перечанкованы и поставлены в очередь; для текстов без кэша
      работает модель — это может занять долгое время. Векторный поиск на это время может возвращать
      неполные результаты.
    {:else}
      Точки Qdrant всех пользователей будут удалены и записаны заново из кэша эмбеддингов (без модели). На
      время пересборки векторный поиск может возвращать неполные результаты.
    {/if}
  </p>
</FormDialog>

<style>
  .head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  h3 {
    margin: 20px 0 8px;
    font-size: 15px;
    font-weight: 600;
  }
  .small {
    font-size: 13px;
  }
  .alert {
    margin: 12px 0;
    padding: 10px 12px;
    border: 1px solid var(--danger);
    border-left-width: 4px;
    border-radius: 6px;
  }
  .alert.alert-warn {
    border-color: var(--callout-warning);
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .alert p {
    margin: 4px 0;
  }
  .alert-title {
    font-weight: 600;
  }
  .alert details {
    margin-top: 4px;
    font-size: 13px;
  }
  .detail {
    overflow-wrap: anywhere;
  }
  .cmd {
    display: inline-block;
    padding: 1px 6px;
    border-radius: 4px;
    background: var(--code-bg);
    color: var(--text);
  }
  .kv {
    white-space: nowrap;
  }
  .hint {
    overflow-wrap: anywhere;
  }
  .ok {
    margin: 12px 0;
    color: var(--callout-tip);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 12px 24px;
    margin: 16px 0 0;
  }
  .grid dt {
    font-size: 12px;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .grid dd {
    margin: 2px 0 0;
    overflow-wrap: anywhere;
  }
  .dbs {
    margin: 6px 0 0;
    padding-left: 20px;
    overflow-wrap: anywhere;
  }
  .last {
    margin-top: 8px;
  }
  .error-text {
    color: var(--danger);
  }
  .err {
    overflow-wrap: anywhere;
    min-width: 200px;
  }
  .err .retry,
  .err .retried {
    display: block;
    margin-top: 4px;
  }
  .err .retry {
    padding: 2px 10px;
    font-size: 13px;
  }
</style>
