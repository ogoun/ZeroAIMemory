<script lang="ts">
  import { ApiError, errorText } from '../lib/api';
  import { localTime } from '../lib/time';
  import { proposalAuthorText } from '../lib/worksText';
  import type { ProposalCard } from '../lib/worksApi';
  import { call } from '../lib/api';
  import type { TeamFile } from '../lib/teamApi';

  type Card = ProposalCard & {
    team_state?: string;
    files?: TeamFile[];
    files_bytes?: number;
    share_max_bytes?: number;
    ack_unverified?: string[];
    audience?: { now: string; after: string; widens: boolean };
    checks?: { private: boolean; secrets: boolean };
    confirm_by?: { user: string; name: string | null };
    similar?: { ref?: string; title?: string; verdict?: string }[];
  };

  let {
    card,
    writable,
    onexpired,
    ondone,
  }: {
    card: Card;
    writable: boolean;
    onexpired: () => void;
    ondone: (state: string, result: string | null) => void;
  } = $props();

  let path = $state('');
  let ack = $state<string[]>([]);
  let error = $state('');
  let busy = $state(false);
  let declineOpen = $state(false);
  let note = $state('');
  let last = $state('');
  let initial = $state('');

  $effect(() => {
    if (card.id !== last) {
      last = card.id;
      initial = card.path;
      path = card.path;
      ack = [...(card.ack_unverified ?? [])];
      declineOpen = false;
      note = '';
      error = '';
    }
  });

  const files = $derived(card.files ?? []);
  const unverified = $derived(files.filter((f) => f.check === 'unverified'));
  const needAck = $derived(unverified.filter((f) => !ack.includes(f.sha256)));
  const stateText = $derived({
    proposed: 'ждёт подтверждения владельца',
    published: 'опубликовано',
    review: 'у модератора',
    declined: 'отклонено',
    returned: 'возвращено',
  }[card.team_state ?? ''] ?? card.team_state ?? card.status);
  const bytes = (n: number) => n >= 1_073_741_824 ? `${(n / 1_073_741_824).toFixed(2)} ГиБ` : `${(n / 1_048_576).toFixed(2)} МиБ`;

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = errorText(e);
  }

  async function accept() {
    busy = true;
    error = '';
    try {
      const r = await call<{ state: string; result_ref: string | null }>('POST', `proposals/${encodeURIComponent(card.id)}/accept`, {
        ...(path.trim() && path.trim() !== initial ? { path: path.trim() } : {}),
        ...(ack.length ? { ack_unverified: ack } : {}),
      });
      ondone(r.state, r.result_ref);
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  async function decline() {
    busy = true;
    error = '';
    try {
      await call('POST', `proposals/${encodeURIComponent(card.id)}/decline`, note.trim() ? { note: note.trim() } : {});
      declineOpen = false;
      ondone('declined', null);
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }
</script>

<article class="card panel team-proposal" aria-label="Предложение команде">
  <header>
    <h2>{card.targets[0]?.ref ?? 'Запись для команды'}</h2>
    <div class="row meta">
      <span class="chip status" data-testid="proposal-status">{stateText}</span>
      <span class="muted small">{proposalAuthorText(card.author_kind, card.author, card.session)} · {localTime(card.created_at)}</span>
    </div>
  </header>

  {#if card.status === 'proposed' && writable}
    <div class="row actions" role="group" aria-label="Решение по предложению команде">
      <button class="primary" disabled={busy || needAck.length > 0} onclick={accept}>Отправить команде</button>
      <button class="danger" disabled={busy} onclick={() => (declineOpen = !declineOpen)}>Отклонить</button>
    </div>
    {#if needAck.length}<p class="warn small">Подтвердите просмотр каждого непроверенного файла перед отправкой.</p>{/if}
    {#if declineOpen}
      <div class="decline"><label>Причина отказа <textarea bind:value={note} rows="3" maxlength="2000"></textarea></label><button disabled={busy} onclick={decline}>Подтвердить отказ</button></div>
    {/if}
  {:else if card.status === 'proposed'}
    <p class="muted">Подтверждает владелец источника{card.confirm_by?.name ? ` — ${card.confirm_by.name}` : ''}.</p>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  <h3>Кто увидит</h3>
  <p>{card.audience?.now ?? 'Владелец источника и участники его проекта'}. После переноса — {card.audience?.after ?? 'вся команда'}; новые участники тоже увидят.</p>
  <h3>Проверки</h3>
  <p class="muted">Личное: не помечено. Секреты в тексте: не найдены. При подтверждении сервер повторит проверки.</p>

  {#if files.length}
    <h3>Файлы</h3>
    <p class:warn={!!card.files_bytes && !!card.share_max_bytes && card.files_bytes > card.share_max_bytes}>
      {bytes(card.files_bytes ?? 0)} из {bytes(card.share_max_bytes ?? 0)}
    </p>
    <ul class="files">
      {#each files as file (file.sha256 + file.name)}
        <li>
          <b>{file.name}</b> · {bytes(file.size)} · {file.check === 'ok' ? 'проверен' : file.check === 'pending' ? 'ещё разбирается' : file.check === 'secret' ? 'найден секрет' : 'не проверен'}
          {#if card.status === 'proposed' && writable && file.check === 'unverified'}
            <label class="ack"><input type="checkbox" checked={ack.includes(file.sha256)} onchange={(e) => {
              ack = (e.currentTarget as HTMLInputElement).checked ? [...ack, file.sha256] : ack.filter((sha) => sha !== file.sha256);
            }} /> Я просмотрел: паролей, ключей и личного нет</label>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  {#if card.similar?.length}
    <h3>Похожее в общем</h3>
    <ul>{#each card.similar as item (item.ref)}<li>{item.title ?? item.ref} — {item.verdict === 'duplicate' ? 'почти то же' : 'похоже'}</li>{/each}</ul>
  {/if}
  {#if card.path && (card.targets[0]?.ref.startsWith('n:'))}
    <label>Путь заметки в памяти команды <input bind:value={path} disabled={card.status !== 'proposed' || !writable} /></label>
  {/if}
  {#if card.reason}<h3>Почему пригодится всем</h3><p class="reason">{card.reason}</p>{/if}
  {#if card.decision_note}<p class="muted">Записка модератора: {card.decision_note}</p>{/if}
</article>

<style>
  .team-proposal { display: grid; gap: 8px; }
  .team-proposal h3 { margin: 10px 0 0; }
  .team-proposal p { margin: 0; }
  .actions { gap: 8px; }
  .files { padding-left: 20px; }
  .files li { margin-bottom: 8px; }
  .ack { display: flex; gap: 6px; margin-top: 4px; }
  .decline { display: grid; gap: 8px; }
  .decline label { display: grid; gap: 4px; }
</style>
