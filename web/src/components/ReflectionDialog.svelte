<script lang="ts">
  import { onMount } from 'svelte';
  import { href } from '../lib/router';
  import { ApiError, call, errorText, listOwnTokens, type NodeInfo, type TokenInfo } from '../lib/api';
  import FormDialog from './FormDialog.svelte';

  type Mode = 'local' | 'review' | 'agent';
  type Schedule = { mode: Mode; period_days: number; iterations: number; token_id: string | null };
  type Status = { schedule: Schedule; next_at: string; last_at: string | null;
    outcome: string; running: boolean; awaiting_review: boolean; completed?: number };
  type State = { status: Status | null; rule: boolean; allowed: boolean; untrusted?: boolean; rev: number; audit?: Audit };
  const related = { conflict: 'Сверить ограничения', duplicate: 'Точный повтор', similar: 'Похожее правило' };
  type Audit = { count: number; tokens: number; heavy: boolean; duplicates: number; merges: number;
    matches: { id: string; space: string; kind: keyof typeof related }[];
    similar: number; conflicts: number; promote: boolean; narrow: boolean; projects: number; extra: number };
  let audit = $state<Audit>();
  const labels: Record<string, string> = {
    scheduled: 'Первая проверка в очереди', unchanged: 'Изменений нет',
    unavailable: 'Модель недоступна или отключена. Повтор при следующем запуске после указанного срока.',
    rejected: 'Агент отклонил все пункты', missing_evidence: 'В тексте не нашлось подтверждения',
    invalid: 'План или текст не прошёл проверку', stale: 'Файл изменился в ходе работы',
    applied: 'Сохранена новая версия. Вернуться к прежней можно в истории заметки.',
    review: 'Ожидает решения агента по каждому пункту'
  };
  let { user, node, onclose, onexpired }: {
    user: string; node: NodeInfo; onclose: () => void; onexpired: () => void;
  } = $props();

  let tokens = $state<TokenInfo[]>([]);
  let info = $state<State>();
  let status = $derived(info?.status);
  let mode = $state<Mode>('local');
  let period = $state(7);
  let iterations = $state(2);
  let token = $state('');
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let changed = $derived(!status || status.schedule.mode !== mode ||
    period !== status.schedule.period_days || iterations !== status.schedule.iterations ||
    (mode !== 'local' && token !== status.schedule.token_id));
  let active = true;
  let timer: ReturnType<typeof setTimeout>;
  const date = (s: string) => new Date(s).toLocaleString('ru');
  async function send(action: 'status' | 'run' | 'disable' | 'set', initial = false) {
    if (busy || !active) return;
    clearTimeout(timer);
    busy = true;
    notice = error = '';
    try {
      const body = { action, id: node.id,
        ...(['set','disable'].includes(action) ? { rev: info?.rev ?? node.current_rev } : {}),
        ...(action === 'set' ? { schedule: { mode, period_days: period, iterations,
          token_id: mode === 'local' ? null : token } } : {})
      };
      info = await call<State>('POST', 'reflection', body, user);
      if (info.audit) audit = info.audit;
      if (initial) {
        const s = info.status?.schedule;
        if (s) {
          mode = s.mode;
          period = s.period_days;
          iterations = s.iterations;
          token = s.token_id ?? '';
        }
        tokens = (await listOwnTokens()).filter(t => !t.revoked_at && t.access === 'rw');
      }
      if (action === 'set') notice = 'Расписание сохранено';
      if (action === 'disable') notice = 'Расписание отключено. Задание отозвано.';
      if (active && info.status?.running) timer = setTimeout(() => send('status'), 2000);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      error = e instanceof ApiError && e.status === 404
        ? 'Управлять расписанием может только владелец заметки.' : errorText(e);
    } finally { busy = false; }
  }
  onMount(() => {
    void send('status', true);
    return () => { active = false; clearTimeout(timer); };
  });
</script>

<FormDialog open title="Саморефлексия" subject={node.path} cautious {onclose} {error} {busy} {notice}
  canSubmit={!!info?.allowed && changed && (mode === 'local' || tokens.some(t => t.id === token))}
  submit={status ? 'Сохранить' : 'Включить'} onsubmit={() => send('set')}>
  {#if status}
    <section>
      <strong role="status">{status.running ? 'Проверка идёт' : labels[status.outcome] ?? 'Ожидание'}</strong>
      {#if status.completed}
        <span>Сохранено проходов {status.completed} из {status.schedule.iterations}. Проверка продолжится со следующего прохода.</span>
      {/if}
      {#if status.last_at}<span>Последний проход {date(status.last_at)}</span>{/if}
      {#if !status.running && !status.awaiting_review}
        <span>Следующее задание доступно с {date(status.next_at)}</span>
      {/if}
      <div>
        {#if info?.allowed && status.schedule.mode !== 'agent' && !status.running && !status.awaiting_review && Date.parse(status.next_at) <= Date.now()}
          <button type="button" disabled={busy || changed} onclick={() => send('run')}>Проверить сейчас</button>
        {/if}
        <button type="button" disabled={busy} onclick={() => send('status')}>Обновить</button>
        <button type="button" disabled={busy} onclick={() => send('disable')}>Отключить</button>
      </div>
    </section>
  {/if}
  {#if info?.untrusted}
    <p>Саморефлексия недоступна для заметок с меткой tainted. Заметку можно найти и прочитать вручную.</p>
  {:else if info?.rule}
    <p>Можно объединить соседние одинаковые абзацы и точные повторы в простом списке. Область действия остаётся прежней.</p>
    {#if audit}
      <section>
        <strong>Применимых правил {audit.count} · {audit.tokens} токенов в подсказках</strong>
        {#if audit.merges}<span>В этом файле можно сократить блоков с повторами — {audit.merges}.</span>{/if}
        {#if audit.heavy}<span>Превышен заданный порог объёма правил.</span>{/if}
        <span>Точных повторов {audit.duplicates} · похожих правил {audit.similar} · возможных противоречий {audit.conflicts}</span>
        {#if audit.conflicts}
          <span>Сверьте ограничения, исключения и числа. Автоматического переноса нет.</span>
        {:else if audit.promote}
          <span>Правило повторяется в {audit.projects} проектах. Перед переносом в общие проверьте применимость и отсутствие закрытых данных. В других проектах добавится до {audit.extra} токенов на подсказку.</span>
        {:else if audit.narrow}
          <span>Общее правило явно упоминает один проект. Проверьте, нужно ли ограничить его этим проектом.</span>
        {:else if audit.duplicates}
          <span>Сопоставьте повторы и сохраните более строгие ограничения.</span>
        {/if}
        {#if audit.matches?.length}
          <details>
            <summary>Сравнить с другими правилами ({audit.matches.length})</summary>
            {#each audit.matches as other}
              <a target="_blank" rel="noopener noreferrer"
                href={href({ name: 'node', user, space: other.space, node: other.id, anchor: null })}>
                {related[other.kind]} · {other.space === 'rules' ? 'Общие' : 'Проект'} · {other.id.slice(-6)} ↗
              </a>
            {/each}
          </details>
        {/if}
      </section>
    {/if}
    {#if !info.allowed}<p>Администратор отключил запись правил агентами.</p>{/if}
  {/if}
  {#if info?.allowed}
    <label>Кто проверяет
      <select bind:value={mode} onchange={() => { if (iterations < 2) iterations = 2; }}>
        <option value="local">Только локальная модель</option>
        <option value="review">Локальная модель и проверка агентом</option>
        <option value="agent">Только агент</option>
      </select>
    </label>
    {#if mode !== 'agent'}
      <p>В ночном окне работает модель задачи уборки (Tidy). Выберите её в настройках внутренних работ и разрешите запуск модели. Доступны локальные адреса и LAN.</p>
    {/if}
    {#if mode !== 'local'}
      <label>Токен агента
        <select required bind:value={token}>
          <option value="">Выберите токен с правом записи</option>
          {#each tokens as t (t.id)}<option value={t.id}>{t.name}</option>{/each}
        </select>
      </label>
      <p>Запустите <code>bfg reflect --watch</code> с выбранным токеном. Агент получает текст этой заметки. {mode === 'review' ? 'Он может принять или отклонить каждый пункт готового плана.' : 'Он сам готовит план правок.'}</p>
    {/if}
    <div>
      <label>Период в днях<input type="number" min="1" max="365" required bind:value={period} /></label>
      <label>Проходов за раз<input type="number" min={mode === 'review' ? 2 : 1} max="5" required bind:value={iterations} /></label>
    </div>
    <p>Проверенные правки применяются автоматически. Прежняя версия останется в истории. Изменение расписания отменит текущую проверку и поставит новое задание.</p>
  {/if}
</FormDialog>

<style>
  section, label { display: grid; gap: .4rem; }
  summary { cursor: pointer; }
  details a { display: block; padding: .4rem 0; overflow-wrap: anywhere; }
  section { border: 1px solid currentColor; border-radius: .55rem; padding: .8rem; }
  div { display: flex; flex-wrap: wrap; gap: .6rem; }
  div label { flex: 1 1 8rem; min-width: 0; }
  input, select { width: 100%; min-width: 0; }
  p, span { margin: 0; font-size: .92em; line-height: 1.5; }
</style>
