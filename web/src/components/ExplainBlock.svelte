<script lang="ts">
  // «Объяснить» в карточке «Предложений» (M7.7, спецификация §13.4, решение 187): отдельный блок
  // под рядом решения. Кнопка «Объяснить» — понятное объяснение карточки подключённой моделью
  // (сервер ждёт её ответа: ход и «Отмена» здесь же) или агентом (работа в очередь: статус здесь
  // же, «Обновить» перечитывает карточку); неактивна — с подсказкой, кому объяснять. Сохранённое
  // объяснение показывается без обращения, с подписью «Объяснение модели <имя> — проверьте»;
  // «Объяснить заново» — после подтверждения (прежнее заменится, снова расход токенов). Тексты и
  // правила — `lib/explainCard.ts`.
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText } from '../lib/api';
  import { explainView, requestButtons, type CardButton } from '../lib/explainCard';
  import { localTime } from '../lib/time';
  import { cancelExplain, explainProposal, type ExplainState } from '../lib/worksApi';

  interface Props {
    /** Предложение `o:<id>`. */
    proposal: string;
    /** Поле `explain` карточки (нет — сервер без «Объяснить»: блока нет). */
    explain: ExplainState | undefined;
    /** Предложение ждёт решения. */
    open: boolean;
    /** Право записи (`canWrite`): без него — только сохранённое объяснение. */
    writable: boolean;
    /** Кнопки карточки (подписи и последствия) — их и разбирает объяснение. */
    buttons: () => (CardButton | null | undefined)[];
    /** Новое состояние объяснения (карточка его запоминает). */
    onchange: (s: ExplainState) => void;
    /** Перечитать карточку (статус работы агента). */
    onreload: () => void;
    onexpired: () => void;
  }

  let { proposal, explain, open, writable, buttons, onchange, onreload, onexpired }: Props = $props();

  /** Предложение, по которому эта страница ждёт ответа модели (карточка могла смениться). */
  let busyFor = $state<string | null>(null);
  let busy = $derived(busyFor === proposal);
  let error = $state('');
  let notice = $state('');
  let againOpen = $state(false);

  let view = $derived(explainView(explain, open, writable, busy));

  async function run(again: boolean) {
    const id = proposal;
    error = '';
    notice = '';
    busyFor = explain?.mode === 'model' ? id : null;
    try {
      const r = await explainProposal(id, { buttons: requestButtons(buttons()), ...(again ? { again: true } : {}) });
      if (id !== proposal) return;
      onchange(r.explain);
      if (r.explain.work?.mode === 'agent' && r.explain.work.state === 'queued') notice = 'Работа поставлена агенту.';
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      if (id === proposal) error = `Объяснение не получено: ${errorText(e)}`;
    } finally {
      if (busyFor === id) busyFor = null;
    }
  }

  async function cancel() {
    const id = proposal;
    error = '';
    try {
      const r = await cancelExplain(id);
      if (id !== proposal) return;
      // ждущий ответа запрос модели вернётся сам (обращение брошено); итог «Объяснение
      // отменено.» — строкой неудачи блока
      if (!busy) onchange(r.explain);
      notice = '';
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      if (id === proposal) error = `Не отменено: ${errorText(e)}`;
    }
  }

  function press() {
    if (view?.explanation) againOpen = true;
    else void run(false);
  }

  const refocus = () => document.querySelector<HTMLElement>('[data-testid="explain-button"]');
</script>

{#if view}
  <section class="explain" aria-label="Объяснение предложения" data-testid="explain">
    {#if view.button}
      <div class="row head">
        <button
          type="button"
          data-testid="explain-button"
          disabled={view.button.disabled}
          aria-describedby="explain-hint"
          onclick={press}>{view.button.label}</button
        >
        <span class="muted small" id="explain-hint" data-testid="explain-hint">{view.button.hint}</span>
      </div>
    {/if}
    {#if view.pending}
      <p class="small pending" role="status" data-testid="explain-pending">
        {view.pending.text}
        {#if view.pending.cancel && writable}<button type="button" class="small-btn" onclick={cancel}>Отмена</button>{/if}
        {#if !busy}<button type="button" class="small-btn" onclick={onreload}>Обновить</button>{/if}
      </p>
    {/if}
    <p class="small" role="status" data-testid="explain-notice">{notice}</p>
    {#if view.failure}<p class="warn small" role="note" data-testid="explain-failure">{view.failure}</p>{/if}
    {#if error}<p class="error small" role="alert">{error}</p>{/if}
    {#if view.explanation}
      {@const e = view.explanation}
      <div class="body" data-testid="explain-text">
        <p class="muted small caption" data-testid="explain-caption">{view.caption} · {localTime(e.at)}</p>
        <p><b>О чём запись.</b> {e.about}</p>
        <p><b>Почему отобрана.</b> {e.why}</p>
        {#if e.actions.length}
          <p><b>Что сделают кнопки:</b></p>
          <ul>
            {#each e.actions as a, i (i)}<li>«{a.button}» — {a.effect}</li>{/each}
          </ul>
        {/if}
        <p><b>Совет</b> <span class="muted">(уверенность: {e.confidence})</span>. {e.advice}</p>
        {#if e.check.length}
          <p><b>Проверьте сами:</b></p>
          <ul>
            {#each e.check as c, i (i)}<li>{c}</li>{/each}
          </ul>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<FormDialog
  open={againOpen}
  title="Объяснить заново"
  description="Прежнее объяснение заменится новым; запись снова уйдёт исполнителю — модели или агенту, это ещё один расход токенов."
  submit="Объяснить заново"
  confirm
  {refocus}
  onsubmit={async () => {
    againOpen = false;
    void run(true);
  }}
  onclose={() => (againOpen = false)}
>
  {#if explain}<p class="muted small">Объяснений сегодня: {explain.daily.used} из {explain.daily.limit}.</p>{/if}
</FormDialog>

<style>
  .explain {
    margin: 8px 0 4px;
    padding: 8px 10px;
    border: 1px dashed var(--border);
    border-radius: 6px;
  }
  .head {
    flex-wrap: wrap;
    gap: 4px 10px;
    align-items: center;
  }
  .small {
    font-size: 13px;
  }
  .pending {
    margin: 6px 0 0;
  }
  [data-testid='explain-notice']:empty {
    display: none;
  }
  .body p {
    margin: 6px 0;
  }
  .body ul {
    margin: 2px 0 6px;
    padding-left: 20px;
  }
  .caption {
    margin-top: 8px;
  }
  .small-btn {
    margin-left: 6px;
  }
</style>
