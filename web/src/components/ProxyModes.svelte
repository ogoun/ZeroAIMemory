<script lang="ts">
  // «Контекст агентов» проекта в «Решениях» (M9.1 §6.1, §6.3; признак `memory_proxy`; ленивый чанк
  // `routes/Solutions.svelte`): режим контекста посредника памяти для всех агентов проекта и замены
  // для Claude Code, Codex, Kimi Code. Выбор — пользователя: у каждого участника решения свой.
  // Режимы вне `available` видны, но недоступны, с пояснением «появится на этапе 2». Сохранение —
  // `PUT /solutions/{guid}/proxy` всем выбором: `putProxySettings` шлёт только `default`, `agents`,
  // `limit_tokens` (тело у сервера строгое); лимиты режима `limit` здесь не правятся и уходят
  // прежними. Отказ (403, 404, 400 с пояснением сервера) — строкой у формы, у сбоя загрузки — с
  // кнопкой «Повторить»; истёкшая сессия — `onexpired`.
  import {
    ApiError,
    errorText,
    getProxySettings,
    putProxySettings,
    type ProxyAgent,
    type ProxyMode,
    type ProxySettings,
  } from '../lib/api';
  import { AGENT_LABEL, MODE_LABEL, PROXY_AGENTS, PROXY_MODES, SOON_TEXT, parseProxySettings } from '../lib/proxy';

  let { guid, onexpired }: { guid: string; onexpired: () => void } = $props();

  /** Замена агента в форме: `''` — «как для всех». */
  type Over = Record<ProxyAgent, ProxyMode | ''>;

  /** Выбор с сервера (сохранённый). */
  let saved = $state<ProxySettings | null>(null);
  /** Режим для всех агентов в форме. */
  let def = $state<ProxyMode>('normal');
  let over = $state<Over>({ 'claude-code': '', codex: '', 'kimi-code': '' });
  let error = $state('');
  let status = $state('');
  let busy = $state(false);

  const avail = (m: ProxyMode) => !!saved?.available.includes(m);
  /** Форма отличается от сохранённого выбора. */
  let dirty = $derived(
    !!saved && (def !== saved.default || PROXY_AGENTS.some((a) => over[a] !== (saved?.agents[a] ?? ''))),
  );

  /** Ответ сервера — в форму; неполный — ошибка. */
  function take(v: unknown): ProxySettings {
    const s = parseProxySettings(v);
    if (!s) throw new Error('Сервер вернул неполный ответ о режимах — обновите страницу.');
    saved = s;
    def = s.default;
    over = { 'claude-code': s.agents['claude-code'] ?? '', codex: s.agents.codex ?? '', 'kimi-code': s.agents['kimi-code'] ?? '' };
    return s;
  }

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = e instanceof ApiError && e.status === 404 ? 'Решение не найдено или к нему нет доступа.' : errorText(e);
  }

  async function load() {
    busy = true;
    error = '';
    try {
      take(await getProxySettings(guid));
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  async function save() {
    if (!saved) return;
    const before = saved.rev;
    const agents: ProxySettings['agents'] = {};
    for (const a of PROXY_AGENTS) {
      const m = over[a];
      if (m) agents[a] = m;
    }
    busy = true;
    error = '';
    status = '';
    try {
      const s = take(await putProxySettings(guid, { default: def, agents, limit_tokens: saved.limit_tokens }));
      status =
        s.rev === before
          ? 'Выбор не изменился.'
          : 'Сохранено. Новый режим действует с ближайшего нового сообщения агенту.';
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  load();
</script>

<div class="ctx" data-testid="proxy-modes">
  <p class="muted small">
    Как посредник памяти (<code>zam proxy</code>) собирает контекст агента в этом проекте. Выбор ваш: у каждого
    участника решения свой. Новый режим действует с ближайшего нового сообщения агенту — посреди ответа не
    меняется.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}
    <fieldset class="modes" disabled={busy}>
      <legend>Для всех агентов</legend>
      {#each PROXY_MODES as m (m)}
        <label class="opt">
          <input type="radio" name="proxy-default-{guid}" value={m} bind:group={def} disabled={!avail(m)} />
          {MODE_LABEL[m]}{#if !avail(m)}<span class="muted small">{' '}— {SOON_TEXT}</span>{/if}
        </label>
      {/each}
    </fieldset>
    <div class="table-wrap">
      <table aria-label="Режим по агентам">
        <thead><tr><th>Агент</th><th>Режим</th><th>Действует</th></tr></thead>
        <tbody>
          {#each PROXY_AGENTS as a (a)}
            <tr data-agent={a}>
              <td>{AGENT_LABEL[a]}</td>
              <td>
                <select bind:value={over[a]} disabled={busy} aria-label="Режим {AGENT_LABEL[a]}">
                  <option value="">как для всех</option>
                  {#each PROXY_MODES as m (m)}
                    <option value={m} disabled={!avail(m)}>{MODE_LABEL[m]}{avail(m) ? '' : ` — ${SOON_TEXT}`}</option>
                  {/each}
                </select>
              </td>
              <td data-testid="proxy-effective">{MODE_LABEL[saved.modes[a]]}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <div class="row">
      <button type="button" class="primary" disabled={busy || !dirty} onclick={save}>Сохранить</button>
    </div>
  {:else if error}
    <div class="row">
      <button type="button" disabled={busy} onclick={load}>Повторить</button>
    </div>
  {:else}
    <p class="muted">Загрузка…</p>
  {/if}
  <p class="muted small" role="status">{status}</p>
</div>

<style>
  .ctx {
    display: grid;
    gap: 8px;
  }
  .ctx p {
    margin: 0;
  }
  .small {
    font-size: 12px;
  }
  .modes {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 16px;
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .opt {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  /* касание: цели 44 px (§5.1 п. 2) */
  @media (pointer: coarse) {
    .opt {
      min-height: 44px;
    }
  }
</style>
