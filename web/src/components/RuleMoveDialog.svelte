<script lang="ts">
  // Перенос правила (M9.1, правила проекта §9, §10.3; ленивый чанк — его открывают кнопки «В проект…»
  // и «В общие» открытой заметки, `DocView`): одна операция сервера (`POST /nodes/{id}/rule-move`) —
  // новая заметка в цели от имени человека, источник — в корзине.
  // - «В проект…» (заметка Rules): своё решение и путь правила в нём (по умолчанию — тот же).
  // - «В общие» (правило проекта своего решения): подтверждение; путь занят (409) — поле пути для
  //   правки.
  // Путь занят (409 `path_taken`) — «Путь <адрес> уже занят — укажите другой путь» (адрес —
  // `problem.path`); прочие отказы сервера (403, 409, 422) — текстом в окне (`errorText`). После
  // отказа фокус — на поле пути. Каркас — общий `FormDialog`.
  import { tick, untrack } from 'svelte';
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText, listSpaces, ruleMove, type NodeInfo, type Space } from '../lib/api';
  import { projectRuleRel, ruleAddress, ruleTargetLabel, type RuleScope } from '../lib/projectRules';

  interface Props {
    /** id пользователя заметки (`X-Zam-User` администратора). */
    user: string;
    /** Заметка-источник: в Rules (`to: project`) или под `rules/` своего решения (`to: all`). */
    node: NodeInfo;
    /** Цель: `project` — «В проект…», `all` — «В общие». */
    to: RuleScope;
    /** Перенесено: новая заметка, пространство цели в адресе страницы и адрес правила. */
    ondone: (n: NodeInfo, space: string, address: string) => void;
    onclose: () => void;
    onexpired: () => void;
  }

  let { user, node, to, ondone, onclose, onexpired }: Props = $props();

  /** Путь правила источника: в Rules — путь заметки, в решении — без `rules/`. */
  const rel = untrack(() => (to === 'project' ? node.path : (projectRuleRel(node.path) ?? node.path)));
  let path = $state(rel);
  /** Выбранное своё решение (GUID) — у «В проект…». */
  let solution = $state('');
  /** Свои решения пользователя; `null` — ещё не прочитаны. */
  let mine = $state<Space[] | null>(null);
  let loadError = $state('');
  /** «В общие»: путь занят (409) — окно с полем пути вместо подтверждения. */
  let taken = $state(false);
  let withPath = $derived(to === 'project' || taken);
  let pathEl = $state<HTMLInputElement | null>(null);

  /** Адрес занятого пути из 409 `path_taken` (`problem.path`), иначе `null`. */
  function takenAddress(e: unknown): string | null {
    if (!(e instanceof ApiError) || e.status !== 409 || e.problem?.code !== 'path_taken') return null;
    const a = e.problem?.path;
    return typeof a === 'string' && a ? a : null;
  }

  $effect(() => {
    if (to !== 'project') return;
    untrack(() => {
      listSpaces(user).then(
        (r) => (mine = r.spaces.filter((s) => s.kind === 'solution' && s.role !== 'member' && s.agent_solution_id)),
        (e) => {
          if (e instanceof ApiError && e.status === 401) return onexpired();
          mine = [];
          loadError = `Список решений не загрузился: ${errorText(e)}`;
        },
      );
    });
  });

  async function run() {
    const p = path.trim().replace(to === 'all' ? /^rules:\/*/ : /^solution:\/*rules\//, '');
    if (withPath && !p) throw new Error('Укажите путь правила.');
    const body: Parameters<typeof ruleMove>[2] = { to };
    if (to === 'project') body.solution = solution;
    if (withPath && p !== rel) body.path = p;
    let r;
    try {
      r = await ruleMove(user, node.id, body);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      // путь занят — путь правится в поле (у «В общие» оно появляется с `taken`); фокус — на нём
      if (e instanceof ApiError && e.status === 409) taken = true;
      void tick().then(() => pathEl?.focus());
      const addr = takenAddress(e);
      throw new Error(addr ? `Путь ${addr} уже занят — укажите другой путь` : errorText(e));
    }
    const newRel = to === 'project' ? (projectRuleRel(r.node.path) ?? p) : r.node.path;
    ondone(r.node, to === 'project' ? solution : 'rules', ruleAddress(to, newRel));
  }
</script>

<FormDialog
  open
  title={to === 'project' ? 'Перенести правило в проект' : 'Перенести правило в Rules'}
  subject={ruleAddress(to === 'project' ? 'all' : 'project', rel)}
  description={to === 'project'
    ? 'Правило будет в каждой сессии выбранного проекта у всех его участников. Источник уйдёт в корзину.'
    : 'Перенести правило в Rules? Оно будет в каждой сессии всех ваших проектов. Источник уйдёт в корзину.'}
  submit="Перенести"
  confirm={!withPath}
  cautious={!withPath}
  canSubmit={to === 'all' || !!mine?.length}
  error={loadError}
  dirty={() => path.trim() !== rel}
  onsubmit={run}
  {onclose}
>
  {#if to === 'project'}
    <label>
      Проект
      <select bind:value={solution} required data-autofocus>
        <option value="" disabled>{mine === null ? 'Загрузка…' : mine.length ? '— выберите проект —' : 'своих решений нет'}</option>
        {#each mine ?? [] as s (s.id)}<option value={s.agent_solution_id}>{ruleTargetLabel('project', s.name)}</option>{/each}
      </select>
    </label>
  {/if}
  {#if withPath}
    <label>
      Путь правила
      <!-- префикс адреса цели — видимый; в поле — путь правила -->
      <span class="row path-row"><span class="prefix" aria-hidden="true">{ruleAddress(to, '')}</span><input
          bind:this={pathEl}
          bind:value={path}
          required
          spellcheck="false"
          data-autofocus={to === 'all' ? '' : undefined}
        /></span>
    </label>
  {/if}
</FormDialog>

<style>
  .path-row {
    gap: 4px;
    flex-wrap: nowrap;
  }
  .path-row input {
    flex: 1;
    min-width: 0;
  }
  .prefix {
    flex: none;
    font: 14px ui-monospace, Consolas, monospace;
    color: var(--muted);
  }
</style>
