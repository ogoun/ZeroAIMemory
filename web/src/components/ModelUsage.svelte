<script lang="ts">
  // Расход моделей у посредника памяти на «Сессиях» (M9.1 §6.3, §8.3; признак `memory_proxy`;
  // ленивый чанк `SessionsView` — страница без признака его не грузит и запросов не шлёт):
  // - `session` задан — карточка сессии: таблица «Расход модели» по шагам посредника
  //   (`GET /sessions/{id}/steps`, страницами по 64) и точный итог всех шагов
  //   (`GET /sessions/{id}/usage`); шагов нет — раздела нет **[решение исполнителя M9.1]**: у сессии без
  //   посредника он был бы пустым шумом;
  // - `session` пуст — список: «Расход моделей за 7 дней» по агентам и, раскрытием, по проектам
  //   (`GET /usage/models?group=solution`: окно сервера — 7 суток UTC по сегодня, с «вне проекта»).
  // Токены — коротко (`fmtTokens`), точное число — в подсказке. Администратор — пользователя `user`
  // (`X-Zam-User`). Сбой загрузки — строкой с кнопкой «Повторить». Истёкшая сессия — `onexpired`.
  import { untrack } from 'svelte';
  import { ApiError, errorText, getModelUsage, getSessionSteps, getSessionUsage, type ProxyStep, type Usage, type UsageAgg } from '../lib/api';
  import { href } from '../lib/router';
  import { localTime } from '../lib/time';
  import { CLASS_LABEL, agentLabel, cacheWrite, fmtTokens, groupUsage, usageTotals } from '../lib/proxy';

  let {
    session = null,
    user,
    solutions = new Map(),
    onexpired,
  }: { session?: string | null; user?: string; solutions?: Map<string, string>; onexpired: () => void } = $props();

  /** Шагов за запрос (`limit` `GET /sessions/{id}/steps`): ответ из `PAGE` шагов — есть ещё. */
  const PAGE = 64;

  const num = (n: number) => n.toLocaleString('ru-RU');
  /** Проект строки `group=solution`: имя из реестра, `""` — «вне проекта», неизвестный — GUID. */
  const project = (g: string) => (g ? (solutions.get(g) ?? g) : 'вне проекта');

  let error = $state('');

  // ---- шаги сессии ----

  /** Шаги открытой сессии — вместе с её ключом (пользователь и сессия) и признаком «есть ещё». */
  let steps = $state<{ key: string; items: ProxyStep[]; more: boolean } | null>(null);
  /** Точный итог всех шагов — с ключом пользователя и сессии, не зависит от загруженных страниц. */
  let totals = $state<{ key: string; items: UsageAgg[] } | null>(null);
  let busy = $state(false);
  let seq = 0;

  async function loadSteps(id: string, key: string, since?: number) {
    const n = ++seq;
    busy = true;
    error = '';
    try {
      if (since === undefined) {
        const [r, u] = await Promise.all([getSessionSteps(id, undefined, PAGE, user), getSessionUsage(id, user)]);
        if (n !== seq) return;
        totals = { key, items: u.items };
        steps = { key, items: r.items, more: r.items.length === PAGE };
      } else {
        const r = await getSessionSteps(id, since, PAGE, user);
        if (n !== seq) return;
        const before = steps?.key === key ? steps.items : [];
        steps = { key, items: [...before, ...r.items], more: r.items.length === PAGE };
      }
    } catch (e) {
      if (n !== seq) return;
      if (e instanceof ApiError && e.status === 401) return onexpired();
      // сессии уже нет (срок хранения) — раздела нет, как без шагов
      if (e instanceof ApiError && e.status === 404) {
        steps = { key, items: [], more: false };
        totals = null;
      } else error = errorText(e);
    } finally {
      if (n === seq) busy = false;
    }
  }

  /** Следующая страница шагов — после последнего загруженного номера. */
  function more() {
    const s = steps;
    if (session && s?.items.length) void loadSteps(session, s.key, s.items[s.items.length - 1].seq);
  }

  /** Повтор после сбоя: шаги — с места сбоя (первая страница или следующая), 7 дней — заново. */
  function retry() {
    if (!session) return void loadWeek(user);
    const key = `${user ?? ''}\n${session}`;
    if (steps?.key === key && steps.items.length) more();
    else void loadSteps(session, key);
  }

  // ---- 7 дней по агентам и проектам ----

  /** Ответ за 7 дней — вместе с пользователем, для которого он получен. */
  let week = $state<{ user: string | undefined; items: UsageAgg[] } | null>(null);
  let wseq = 0;

  async function loadWeek(u: string | undefined) {
    const n = ++wseq;
    error = '';
    try {
      const r = await getModelUsage({ group: 'solution' }, u);
      if (n === wseq) week = { user: u, items: r.items };
    } catch (e) {
      if (n !== wseq) return;
      if (e instanceof ApiError && e.status === 401) return onexpired();
      error = errorText(e);
    }
  }

  $effect(() => {
    const id = session;
    const u = user;
    untrack(() => {
      if (id) {
        const key = `${u ?? ''}\n${id}`;
        if (steps?.key !== key) {
          steps = null;
          totals = null;
        }
        void loadSteps(id, key);
      } else void loadWeek(u);
    });
  });

  /** Строки 7 дней текущего пользователя (до ответа на нового — `null`). */
  let weekItems = $derived(week && week.user === user ? week.items : null);
  let byAgent = $derived(groupUsage(weekItems ?? [], (r) => r.agent));
  let stepRows = $derived(steps?.key === `${user ?? ''}\n${session}` ? steps.items : []);
  let totalRows = $derived(totals?.key === `${user ?? ''}\n${session}` ? totals.items : null);
</script>

{#snippet tokens(n: number)}
  <td class="n" title={num(n)}>{fmtTokens(n)}</td>
{/snippet}

{#snippet usageCells(u: Usage)}
  {@render tokens(u.input_fresh)}
  {@render tokens(u.cache_read)}
  {@render tokens(cacheWrite(u))}
  {@render tokens(u.output)}
  {@render tokens(u.reasoning)}
{/snippet}

{#snippet failed()}
  {#if error}
    <p class="error" role="alert">{error}</p>
    <button type="button" disabled={busy} onclick={retry}>Повторить</button>
  {/if}
{/snippet}

{#snippet usageHead()}
  <th class="n">Вход</th><th class="n">Из кэша</th><th class="n">В кэш</th><th class="n">Выход</th><th class="n">Рассуждения</th>
{/snippet}

{#if session}
  {@render failed()}
  {#if stepRows.length && steps}
    <section class="usage" aria-label="Расход модели">
      <h3>Расход модели</h3>
      <p class="muted small">
        Шаги посредника памяти: один запрос агента к модели — один шаг. Вход — новые токены запроса, «из кэша» —
        прочитанные из кэша модели, «в кэш» — записанные в него; рассуждения входят в выход.
      </p>
      <div class="table-wrap">
        <table aria-label="Расход модели по шагам">
          <thead>
            <tr><th class="n">Шаг</th><th>Начало</th><th>Запрос</th><th>Модель</th><th class="n">Код</th>{@render usageHead()}</tr>
          </thead>
          <tbody>
            {#each stepRows as s (s.seq)}
              <tr data-step={s.seq}>
                <td class="n">{s.seq}</td>
                <td class="muted">{localTime(s.started_at)}</td>
                <td>{CLASS_LABEL[s.class] ?? s.class}{s.partial ? ' · неполный' : ''}</td>
                <td><code>{s.model ?? '—'}</code></td>
                <td class="n">{s.status}</td>
                {@render usageCells(s.usage)}
              </tr>
            {/each}
          </tbody>
          {#if totalRows}
            <tfoot>
              <tr>
                <th colspan="5">Итого: шагов {num(totalRows.reduce((n, r) => n + r.requests, 0))}</th>
                {@render usageCells(usageTotals(totalRows))}
              </tr>
            </tfoot>
          {/if}
        </table>
      </div>
      {#if steps.more}
        <button type="button" disabled={busy} onclick={more}>Ещё шаги</button>
      {/if}
    </section>
  {/if}
{:else}
  <section class="usage" aria-label="Расход моделей за 7 дней">
    <h3>Расход моделей за 7 дней</h3>
    <p class="muted small">
      Запросы агентов к моделям через посредник памяти за 7 суток UTC, с сессиями вне проектов. Как включить
      посредник — на странице <a href={href({ name: 'agentsetup' })}>подключения агента</a>.
    </p>
    {@render failed()}
    {#if weekItems === null && !error}
      <p class="muted">Загрузка…</p>
    {:else if weekItems && !weekItems.length}
      <p class="muted" data-usage-empty>За 7 дней расхода нет.</p>
    {:else if weekItems}
      <div class="table-wrap">
        <table aria-label="Расход моделей по агентам">
          <thead><tr><th>Агент</th><th class="n">Запросов</th><th class="n">Ошибок</th>{@render usageHead()}</tr></thead>
          <tbody>
            {#each byAgent as g (g.key)}
              <tr data-agent={g.key}>
                <td>{agentLabel(g.key)}</td>
                <td class="n">{num(g.requests)}</td>
                <td class="n">{num(g.errors)}</td>
                {@render usageCells(g.usage)}
              </tr>
            {/each}
          </tbody>
          <tfoot>
            <tr>
              <th>Итого</th>
              <th class="n">{num(byAgent.reduce((a, g) => a + g.requests, 0))}</th>
              <th class="n">{num(byAgent.reduce((a, g) => a + g.errors, 0))}</th>
              {@render usageCells(usageTotals(byAgent))}
            </tr>
          </tfoot>
        </table>
      </div>
      <details class="by">
        <summary>По проектам</summary>
        <div class="table-wrap">
          <table aria-label="Расход моделей по проектам">
            <thead><tr><th>Проект</th><th>Агент</th><th class="n">Запросов</th><th class="n">Ошибок</th>{@render usageHead()}</tr></thead>
            <tbody>
              {#each weekItems as r (`${r.key}/${r.agent}`)}
                <tr data-solution={r.key} data-agent={r.agent}>
                  <td>{project(r.key)}</td>
                  <td>{agentLabel(r.agent)}</td>
                  <td class="n">{num(r.requests)}</td>
                  <td class="n">{num(r.errors)}</td>
                  {@render usageCells(r.usage)}
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </details>
    {/if}
  </section>
{/if}

<style>
  .usage {
    margin-top: 16px;
  }
  .usage h3 {
    margin: 0 0 4px;
    font-size: 14px;
  }
  .small {
    font-size: 12px;
  }
  .n {
    text-align: right;
    white-space: nowrap;
  }
  .usage button {
    margin-top: 6px;
  }
  .by summary {
    margin-top: 8px;
    cursor: pointer;
  }
  /* касание: цель 44 px (§5.1 п. 2) */
  @media (pointer: coarse) {
    .by summary {
      display: flex;
      align-items: center;
      min-height: 44px;
    }
  }
</style>
