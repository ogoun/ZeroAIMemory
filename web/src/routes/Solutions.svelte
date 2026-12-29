<script lang="ts">
  // Администрирование → «Решения» (§11.6): реестр решений с владельцами, участники и запросы
  // доступа — одобрить (с записью или только чтение), отклонить с причиной, сменить режим, отозвать.
  // Решения о доступе действуют на следующем же запросе участника (кэша нет). `mine` — «Мои
  // решения» пользователя (§15.1): только свои решения, те же REST, что у CLI. M7.3 (§6.14,
  // правило Д): «Одобрить …» — сразу; «Отклонить запрос» — окно `Prompt` с причиной на общем
  // каркасе; «Отозвать» доступ участника необратим (участник сразу теряет доступ, вернуть — только
  // новым запросом) — окно-подтверждение `danger`, фокус на «Отмена». M7.7 (задача 6б, решения
  // 205–207): режим — простыми словами («запись» / «только чтение»); у одобренного — смена режима
  // («Сделать «только чтение»» / «Разрешить запись» со строкой последствий) окном-подтверждением
  // `cautious` (обратимо, но права другого человека — фокус на «Отмена»). M9.1 (§6.3, признак
  // `memory_proxy`): у решения — «Контекст агентов», свой выбор режима контекста посредника памяти
  // (`ProxyModes`, ленивый чанк) в своей открытой строке; без признака кнопки нет и запросов нет.
  // Подпись кнопки не меняется при раскрытии (состояние — `aria-expanded`)
  // **[решение исполнителя M9.1]**: две раскрытые строки не дают двух кнопок «Скрыть».
  import LazyFail from '../components/LazyFail.svelte';
  import Prompt, { type Ask } from '../components/Prompt.svelte';
  import { askProjectTrash, watchProjects } from '../lib/projectTrash';
  import {
    ApiError,
    approveAccess,
    changeAccessMode,
    deletedSolutions,
    errorText,
    listSolutions,
    rejectAccess,
    revokeAccess,
    solutionAccess,
    type Access,
    type AccessEntry,
    type SolutionItem,
  } from '../lib/api';
  import { hasFeature } from '../lib/features.svelte';
  import { focusSoon } from '../lib/focus';
  import { fmtTime } from '../lib/journals';

  let { onexpired, mine = false }: { onexpired: () => void; mine?: boolean } = $props();

  const STATE_TEXT: Record<string, string> = {
    pending: 'ждёт решения',
    approved: 'одобрен',
    rejected: 'отклонён',
    revoked: 'отозван',
  };
  /** Режим участника простыми словами (решение 207): столбец «Режим», итоги и окна. */
  const ACCESS_TEXT: Record<Access, string> = { rw: 'запись', ro: 'только чтение' };
  /** Смена режима к `to` (решения 205–206): кнопка, строка последствий под ней, что сможет
   * участник (окно и итог). */
  const MODE: Record<Access, { button: string; effect: string; can: string }> = {
    ro: { button: 'Сделать «только чтение»', effect: 'Сможет только читать и искать', can: 'только читать' },
    rw: { button: 'Разрешить запись', effect: 'Сможет править заметки и журналы', can: 'читать и править' },
  };

  let solutions = $state<SolutionItem[]>([]);
  let deleted = $state<(SolutionItem & { deleted_at: string })[]>([]);
  let showDeleted = $state(false);
  let trashError = $state('');

  async function loadDeleted() {
    trashError = '';
    try {
      deleted = await deletedSolutions();
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      trashError = errorText(e);
    }
  }

  function confirmTrash(s: SolutionItem, restore: boolean) {
    ask = askProjectTrash(s.owner.id, s.agent_solution_id, s.space_id, s.name, restore);
  }

  $effect(() => {
    if (hasFeature('solution_trash')) void loadDeleted();
  });
  $effect(() => watchProjects((_uid, guid, restored) => {
    if (!restored) {
      solutions = solutions.filter((s) => s.agent_solution_id !== guid);
      showDeleted = true;
    } else {
      deleted = deleted.filter((s) => s.agent_solution_id !== guid);
    }
    notice = restored ? 'Проект восстановлен.' : 'Проект перемещён в корзину.';
    void load();
    void loadDeleted();
  }));
  let members = $state<Record<string, AccessEntry[]>>({});
  /** Ошибка загрузки или действия — у строки решения. */
  let rowErrors = $state<Record<string, string>>({});
  let open = $state<string | null>(null);
  /** Решение с раскрытым «Контекстом агентов» (M9.1). */
  let ctxOpen = $state<string | null>(null);
  let error = $state('');
  let loading = $state(false);
  let ask = $state<Ask | null>(null);
  /** Итог решения о доступе — строкой над реестром (живая область есть заранее). */
  let notice = $state('');
  /** Итог — фокус после решения: кнопки строки участника уходят вместе с прежним состоянием. */
  const noticeEl = () => document.querySelector<HTMLElement>('[data-testid="solutions-notice"]');

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = errorText(e);
  }

  async function load() {
    loading = true;
    error = '';
    try {
      solutions = (await listSolutions())
        .filter((s) => !mine || s.role === 'owner')
        .sort((a, b) => a.name.localeCompare(b.name));
      // запросы всех решений сразу: число ожидающих — в строке реестра; сбой одного
      // решения — ошибка его строки, остальные показываются
      const lists = await Promise.allSettled(
        solutions.map((s) => solutionAccess(s.agent_solution_id).then((r) => r.members)),
      );
      const m: Record<string, AccessEntry[]> = {};
      const errs: Record<string, string> = {};
      solutions.forEach((s, i) => {
        const r = lists[i];
        if (r.status === 'fulfilled') m[s.agent_solution_id] = r.value;
        else {
          if (r.reason instanceof ApiError && r.reason.status === 401) onexpired();
          errs[s.agent_solution_id] = errorText(r.reason);
        }
      });
      members = m;
      rowErrors = errs;
    } catch (e) {
      fail(e);
    } finally {
      loading = false;
    }
  }

  async function refresh(guid: string) {
    members[guid] = (await solutionAccess(guid)).members;
    delete rowErrors[guid];
  }

  async function run(guid: string, fn: () => Promise<unknown>, done: string) {
    delete rowErrors[guid];
    notice = '';
    try {
      await fn();
      await refresh(guid);
      notice = done;
      focusSoon(noticeEl);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      rowErrors[guid] = errorText(e);
    }
  }

  const approve = (s: SolutionItem, m: AccessEntry, access: Access) =>
    run(s.agent_solution_id, () => approveAccess(s.agent_solution_id, m.user_id, access), `Доступ пользователя «${m.user_name}» к решению «${s.name}» одобрен (${ACCESS_TEXT[access]}).`);

  /** Смена режима одобренного участника — подтверждение `cautious`; ошибка — в окне, окно открыто.
   * Отправка — `…/mode`: сервер меняет только режим одобренного, у отозванного в другой вкладке —
   * 409 без изменений (раньше `approve` вернул бы ему доступ; решение 206). Перед отправкой —
   * свежее состояние участника, чтобы сказать о нём простыми словами; 409 гонки — то же
   * сообщение по перечитанному списку. */
  function changeMode(s: SolutionItem, m: AccessEntry, to: Access) {
    const guid = s.agent_solution_id;
    const stale = (now: AccessEntry | undefined) =>
      new Error(
        `Участник «${m.user_name}» ${now ? `уже ${STATE_TEXT[now.state] ?? now.state}` : 'больше нет в решении'} — режим не изменён.`,
      );
    notice = '';
    ask = {
      title: `${MODE[to].button}?`,
      message: `Участник «${m.user_name}» в решении «${s.name}» сможет ${MODE[to].can}.`,
      confirm: MODE[to].button,
      cautious: true,
      run: async () => {
        delete rowErrors[guid];
        try {
          const list = (await solutionAccess(guid)).members;
          members[guid] = list;
          const now = list.find((x) => x.user_id === m.user_id);
          if (now?.state !== 'approved') throw stale(now);
          if (now.access !== to) {
            try {
              await changeAccessMode(guid, m.user_id, to);
            } catch (e) {
              if (!(e instanceof ApiError && e.status === 409)) throw e;
              await refresh(guid);
              throw stale(members[guid]?.find((x) => x.user_id === m.user_id));
            }
            await refresh(guid);
          }
        } catch (e) {
          if (e instanceof ApiError && e.status === 401) return onexpired();
          throw new Error(errorText(e));
        }
        notice = `Участник «${m.user_name}» в решении «${s.name}» теперь может ${MODE[to].can}.`;
      },
      // кнопка смены режима сменила подпись вместе с режимом — фокус на итог
      refocus: noticeEl,
    };
  }

  /** «Отозвать» доступ — подтверждение; ошибка — в окне, окно открыто. */
  function revoke(s: SolutionItem, m: AccessEntry) {
    const guid = s.agent_solution_id;
    notice = '';
    ask = {
      title: 'Отозвать доступ?',
      message: `Пользователь «${m.user_name}» сразу потеряет доступ к решению «${s.name}» (сейчас — ${ACCESS_TEXT[m.access]}): следующий же его запрос получит отказ. Вернуть доступ — только новым запросом участника и одобрением.`,
      confirm: 'Отозвать',
      danger: true,
      run: async () => {
        delete rowErrors[guid];
        try {
          await revokeAccess(guid, m.user_id);
          await refresh(guid);
        } catch (e) {
          if (e instanceof ApiError && e.status === 401) return onexpired();
          throw new Error(errorText(e));
        }
        notice = `Доступ пользователя «${m.user_name}» к решению «${s.name}» отозван.`;
      },
      // кнопка «Отозвать» ушла вместе с отзывом — фокус на итог
      refocus: noticeEl,
    };
  }

  function reject(s: SolutionItem, m: AccessEntry) {
    const guid = s.agent_solution_id;
    notice = '';
    ask = {
      title: 'Отклонить запрос?',
      message: `Запрос пользователя «${m.user_name}». Причина сохраняется в запросе и в журнале аудита.`,
      label: 'Причина',
      placeholder: 'Например, решение закрытое',
      confirm: 'Отклонить',
      danger: true,
      run: async (reason) => {
        try {
          await rejectAccess(guid, m.user_id, reason);
          await refresh(guid);
        } catch (e) {
          if (e instanceof ApiError && e.status === 401) onexpired();
          throw new Error(errorText(e));
        }
        notice = `Запрос пользователя «${m.user_name}» к решению «${s.name}» отклонён.`;
      },
      refocus: noticeEl,
    };
  }

  const pendingOf = (guid: string) => (members[guid] ?? []).filter((m) => m.state === 'pending').length;
  const approvedOf = (guid: string) => (members[guid] ?? []).filter((m) => m.state === 'approved').length;

  load();
</script>

<section class="panel">
  <h2>{mine ? 'Мои решения' : 'Решения'}</h2>
  <p class="muted small">
    {#if mine}
      Ваши решения (agent_solution_id), участники и запросы доступа. Участник работает в вашей базе
      только с пространством решения; одобрение, отклонение и отзыв действуют сразу.
    {:else}
      Реестр решений (agent_solution_id), владельцы и участники. Участник работает в базе владельца
      только с пространством решения; одобрение, отклонение и отзыв действуют сразу.
    {/if}
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <p class="muted small notice" role="status" tabindex="-1" data-testid="solutions-notice">{notice}</p>
  {#if hasFeature('solution_trash')}
    <details bind:open={showDeleted} class="project-bin">
      <summary>Корзина проектов ({deleted.length})</summary>
      {#if trashError}
        <p class="error" role="alert">{trashError}</p>
        <button type="button" onclick={loadDeleted}>Повторить</button>
      {:else}
        {#each deleted as s (s.agent_solution_id)}
          <div class="bin-item">
            <div>
              <strong>{s.name}</strong> · {s.owner.name ?? s.owner.id}
              <div class="muted small">{fmtTime(s.deleted_at)} · {s.agent_solution_id}</div>
            </div>
            <button type="button" onclick={() => confirmTrash(s, true)}>Восстановить</button>
          </div>
        {:else}
          <p class="muted small">Нет удалённых проектов.</p>
        {/each}
      {/if}
    </details>
  {/if}
  {#if loading}<p class="muted">Загрузка…</p>{/if}
  {#if !loading && solutions.length === 0 && !error}<p class="muted">Решений пока нет.</p>{/if}

  <!-- таблица (и раскрытые строки) — в `.table-wrap` (§5.1 п. 6): прокрутка внутри, страница — нет -->
  <div class="table-wrap">
    <table aria-label="Реестр решений">
      <thead><tr><th>Решение</th><th>Владелец</th><th>Участники</th><th>Запросы</th><th></th></tr></thead>
      <tbody>
        {#each solutions as s (s.agent_solution_id)}
          {@const guid = s.agent_solution_id}
          <tr data-solution={guid}>
            <td>
              <strong>{s.name}</strong>
              <div class="muted small"><code>{guid}</code> · {fmtTime(s.created_at)}</div>
              {#if rowErrors[guid]}<p class="error small" role="alert">{rowErrors[guid]}</p>{/if}
            </td>
            <td>{s.owner.name ?? s.owner.id}</td>
            <td>{approvedOf(guid)}</td>
            <td>
              {#if pendingOf(guid)}<span class="badge">{pendingOf(guid)}</span>{:else}<span class="muted">—</span>{/if}
            </td>
            <td>
              <div class="row">
                <button type="button" onclick={() => (open = open === guid ? null : guid)} aria-expanded={open === guid}>
                  {open === guid ? 'Скрыть' : 'Доступ'}
                </button>
                {#if hasFeature('memory_proxy')}
                  <button type="button" onclick={() => (ctxOpen = ctxOpen === guid ? null : guid)} aria-expanded={ctxOpen === guid}>
                    Контекст агентов
                  </button>
                {/if}
                {#if hasFeature('solution_trash') && s.role !== 'member'}
                  <button type="button" class="danger" onclick={() => confirmTrash(s, false)}>Удалить проект…</button>
                {/if}
              </div>
            </td>
          </tr>
          {#if open === guid}
            <tr>
              <td colspan="5">
                {#if (members[guid] ?? []).length === 0}
                  <p class="muted">Запросов доступа нет.</p>
                {:else}
                  <table aria-label="Участники {s.name}">
                    <thead><tr><th>Пользователь</th><th>Состояние</th><th>Режим</th><th>Запрошен</th><th>Решение</th><th></th></tr></thead>
                    <tbody>
                      {#each members[guid] as m (m.user_id)}
                        <tr data-member={m.user_name}>
                          <td>{m.user_name}</td>
                          <td class="state-{m.state}">{STATE_TEXT[m.state] ?? m.state}</td>
                          <td data-testid="member-access">{m.state === 'approved' ? (ACCESS_TEXT[m.access] ?? m.access) : '—'}</td>
                          <td class="muted">{fmtTime(m.requested_at)}</td>
                          <td class="muted">{fmtTime(m.decided_at)}{#if m.decided_by} · {m.decided_by === 'admin' ? 'администратор' : 'владелец'}{/if}</td>
                          <td class="row acts">
                            {#if m.state === 'pending'}
                              <button type="button" class="primary" onclick={() => approve(s, m, 'rw')}>Одобрить с записью</button>
                              <button type="button" onclick={() => approve(s, m, 'ro')}>Одобрить только чтение</button>
                              <button type="button" class="danger" onclick={() => reject(s, m)}>Отклонить</button>
                            {:else if m.state === 'approved'}
                              {@const to = m.access === 'rw' ? 'ro' : 'rw'}
                              {@const effect = `mode-effect-${guid}-${m.user_id}`}
                              <span class="mode">
                                <button type="button" aria-describedby={effect} onclick={() => changeMode(s, m, to)}>{MODE[to].button}</button>
                                <span class="muted small" id={effect}>{MODE[to].effect}</span>
                              </span>
                              <button type="button" class="danger" onclick={() => revoke(s, m)}>Отозвать</button>
                            {/if}
                          </td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                {/if}
              </td>
            </tr>
          {/if}
          {#if ctxOpen === guid}
            <tr data-proxy-of={guid}>
              <td colspan="5">
                <section aria-label="Контекст агентов {s.name}">
                  <h3 class="ctx-h">Контекст агентов</h3>
                  {#await import('../components/ProxyModes.svelte')}
                    <p class="muted">Загрузка…</p>
                  {:then { default: ProxyModes }}
                    <ProxyModes {guid} {onexpired} />
                  {:catch e}
                    <LazyFail error={e} label="Контекст агентов не загрузился" />
                  {/await}
                </section>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  </div>
</section>

<Prompt bind:ask />

<style>
  .project-bin { margin-block: 0.6rem 1rem; }
  .project-bin summary { cursor: pointer; padding-block: 0.6rem; }
  .bin-item { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.6rem; padding-block: 0.6rem; overflow-wrap: anywhere; }
  .bin-item > div { min-width: 0; }
  .small {
    font-size: 12px;
  }
  .notice:empty {
    margin: 0;
  }
  .badge {
    display: inline-block;
    min-width: 20px;
    padding: 0 6px;
    border-radius: 10px;
    background: var(--accent);
    color: var(--accent-text);
    text-align: center;
    font-size: 12px;
  }
  .acts {
    gap: 4px;
  }
  .ctx-h {
    margin: 0 0 4px;
    font-size: 14px;
  }
  /* подпись кнопки — одной строкой («Сделать «только чтение»», «Одобрить только чтение»): узкая
     ширина — прокрутка таблицы в обёртке, а не кнопка в две строки */
  .acts button {
    padding: 2px 10px;
    white-space: nowrap;
  }
  /* смена режима: кнопка и строка последствий под ней; «Отозвать» — рядом, по верху кнопки */
  .acts:has(.mode) {
    align-items: flex-start;
  }
  .mode {
    display: inline-flex;
    flex-direction: column;
    gap: 2px;
  }
  /* при касании — зазор между кнопками ряда (`--touch-gap`, app.css) */
  @media (pointer: coarse) {
    .acts {
      gap: var(--touch-gap);
    }
  }
  .state-approved {
    color: var(--callout-tip);
  }
  .state-rejected,
  .state-revoked {
    color: var(--muted);
  }
</style>
