<script lang="ts">
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText } from '../lib/api';
  import { go } from '../lib/router';
  import { shareTeam, teamInfo, type TeamInfo } from '../lib/teamApi';

  let { source, title, onclose, onexpired }: { source: string; title: string; onclose: () => void; onexpired: () => void } = $props();
  let info = $state<TeamInfo | null>(null);
  let reason = $state('');
  let error = $state('');
  let busy = $state(false);

  teamInfo().then((v) => (info = v), (e) => {
    if (e instanceof ApiError && e.status === 401) onexpired();
    else error = errorText(e);
  });

  async function submit() {
    if (reason.trim().length < 20) throw new Error('Объясните, чем запись полезна команде — не меньше 20 символов.');
    busy = true;
    error = '';
    try {
      const r = await shareTeam(source, reason.trim());
      onclose();
      go({ name: 'proposals', proposal: r.proposal });
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      throw new Error(errorText(e));
    } finally {
      busy = false;
    }
  }
</script>

<FormDialog open title={`Предложить команде: ${title}`} submit="Отправить предложение" {error} onsubmit={submit} {onclose}>
  {#if info && (!info.enabled || !info.can_propose)}
    <p class="warn">{!info.enabled ? 'Общая память команды выключена администратором.' : 'Ваша роль позволяет читать команду, но не предлагать записи.'}</p>
  {/if}
  <p class="muted small">Сервер проверит текст, пометку «личное» и вложения. Владелец источника подтвердит перенос на странице «Предложения» → «Команде».</p>
  <label>
    Почему пригодится всем
    <textarea bind:value={reason} rows="5" minlength="20" maxlength="2000" required disabled={busy || !!info && (!info.enabled || !info.can_propose)}></textarea>
  </label>
</FormDialog>
