<script lang="ts" module>
  import { call, messageOf, serverFeatures, type SolutionItem, type TokenScopeReq } from '../lib/api';

  let scopeFlag: Promise<boolean> | null = null;
  /** Сервер умеет токены по проектам (`token_scope`, M8.2): один запрос `/health` на страницу;
   * сбой не кэшируется (следующая форма спросит снова). */
  function tokenScopeSupported(): Promise<boolean> {
    scopeFlag ??= serverFeatures()
      .then((f) => f.includes('token_scope'))
      .catch((e) => {
        scopeFlag = null;
        throw e;
      });
    return scopeFlag;
  }

  /** Решения пользователя `user` (администратор — `X-Zam-User`; у него роль `admin` — решение
   * без доступа пользователя). Здесь, а не в `api.ts`: блок — ленивым чанком. */
  const solutionsOf = (user?: string) => call<SolutionItem[]>('GET', 'solutions', undefined, user);
</script>

<script lang="ts">
  // Блок «Доступ» формы выпуска токена (M8.2 §1.5, признак сервера `token_scope`) — один для
  // «Аккаунта», «Пользователей» и «Подключения агента»: переключатель «Все проекты и глобальная
  // область» (по умолчанию) / «Выбранные»; у «Выбранных» — флажки проектов пользователя (свои и
  // общие, где он одобренный участник) и флажок «Глобальная область (Knowledge)». `scope` —
  // поле `scope` запроса выпуска: `null` — «всё». Пустой выбор проверяет форма (`check()`):
  // ошибка под блоком и фокус на первом флажке. Область задаётся только при выпуске: изменить —
  // выпустить новый токен и отозвать старый. Сервер без признака — блока нет, токен «всё».
  let {
    user = '',
    scope = $bindable(null),
  }: {
    /** Пользователь токена у администратора; пусто — свой. */
    user?: string;
    scope?: TokenScopeReq | null;
  } = $props();

  const uid = $props.id();
  let supported = $state(false);
  let mode = $state<'all' | 'some'>('all');
  let picked = $state<string[]>([]);
  let knowledge = $state(false);
  let projects = $state<SolutionItem[]>([]);
  let error = $state('');
  let loadError = $state('');
  let root = $state<HTMLFieldSetElement>();

  $effect(() => {
    scope = supported && mode === 'some' ? { solutions: [...picked], knowledge } : null;
  });

  // проекты пользователя токена: свои и общие (одобренный участник); у администратора список
  // решений — все, поэтому отбор по роли
  $effect(() => {
    const u = user;
    // Keep a restricted selection restricted. The new owner must choose its scope.
    picked = [];
    projects = [];
    knowledge = false;
    error = '';
    let live = true;
    loadError = '';
    tokenScopeSupported()
      .then(async (ok) => {
        if (!live) return;
        supported = ok;
        if (!ok) return;
        const all = await solutionsOf(u || undefined);
        if (!live) return;
        projects = all.filter((s) => s.role === 'owner' || s.role === 'member');
        picked = picked.filter((g) => projects.some((s) => s.agent_solution_id === g));
      })
      .catch((e) => {
        if (live) loadError = messageOf(e);
      });
    return () => {
      live = false;
    };
  });

  const clear = () => (error = '');

  /** Перед выпуском: «Выбранные» без проектов и Knowledge — ошибка и фокус. */
  export function check(): boolean {
    if (!supported || mode === 'all' || picked.length || knowledge) {
      error = '';
      return true;
    }
    error = 'Выберите хотя бы один проект или глобальную область — иначе токен ни к чему';
    root?.querySelector<HTMLInputElement>('.picks input[type="checkbox"]')?.focus();
    return false;
  }

  /** После выпуска — снова «Все проекты и глобальная область». */
  export function reset() {
    mode = 'all';
    picked = [];
    knowledge = false;
    error = '';
  }
</script>

{#if supported}
  <fieldset class="token-scope" bind:this={root} aria-describedby="{uid}-hint" data-testid="token-scope">
    <legend>Доступ</legend>
    <label class="opt">
      <input type="radio" name="{uid}-mode" value="all" bind:group={mode} onchange={clear} />
      Все проекты и глобальная область
    </label>
    <label class="opt">
      <input type="radio" name="{uid}-mode" value="some" bind:group={mode} />
      Выбранные
    </label>
    {#if mode === 'some'}
      <div class="picks" role="group" aria-label="Проекты и глобальная область токена">
        {#each projects as s (s.agent_solution_id)}
          <label class="opt">
            <input type="checkbox" value={s.agent_solution_id} bind:group={picked} onchange={clear} />
            <span class="name">{s.name}</span>
            {#if s.role === 'member'}<span class="muted small">общий, владелец {s.owner.name ?? s.owner.id}</span>{/if}
          </label>
        {:else}
          <p class="muted small">Проектов нет — доступна только глобальная область.</p>
        {/each}
        <label class="opt">
          <input type="checkbox" bind:checked={knowledge} onchange={clear} />
          Глобальная область (Knowledge)
        </label>
      </div>
      {#if error}<p class="error small" role="alert">{error}</p>{/if}
    {/if}
    {#if loadError}<p class="error small" role="alert">Проекты не загрузились: {loadError}</p>{/if}
    <p class="muted small hint" id="{uid}-hint">
      Rules видны любому токену. «Все» — и проекты, созданные позже; «Выбранные» — только отмеченные.
      Изменить доступ — выпустить новый токен и отозвать старый.
    </p>
  </fieldset>
{/if}

<style>
  .token-scope {
    display: grid;
    gap: 6px;
    min-width: 0;
    margin: 0;
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .token-scope legend {
    padding: 0 4px;
    font-weight: 600;
  }
  .opt {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .opt input {
    margin: 0;
  }
  .picks {
    display: grid;
    gap: 4px;
    padding-left: 20px;
  }
  .name {
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12px;
  }
  .hint {
    margin: 0;
  }
</style>
