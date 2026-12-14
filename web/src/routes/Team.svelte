<script lang="ts">
  import Prompt, { type Ask } from '../components/Prompt.svelte';
  import { ApiError, errorText } from '../lib/api';
  import { proposalCounts } from '../lib/counts.svelte';
  import { localTime } from '../lib/time';
  import {
    adminTeam,
    decideTeamReview,
    getTeamReview,
    listTeamReviews,
    patchAdminTeam,
    reviewFileUrl,
    setTeamMember,
    teamInfo,
    teamMembers,
    type AdminTeam,
    type TeamInfo,
    type TeamMember,
    type TeamReview,
    type TeamRole,
  } from '../lib/teamApi';

  let { admin = false, onexpired }: { admin?: boolean; onexpired: () => void } = $props();

  let info = $state<TeamInfo | null>(null);
  let settings = $state<AdminTeam | null>(null);
  let members = $state<TeamMember[]>([]);
  let reviews = $state<TeamReview[]>([]);
  let review = $state<TeamReview | null>(null);
  let status = $state('proposed');
  let selected = $state('');
  let error = $state('');
  let notice = $state('');
  let busy = $state(false);
  let ask = $state<Ask | null>(null);
  let note = $state('');
  let target = $state('');
  let text = $state('');
  let link = $state(false);

  const roles: { id: TeamRole; label: string }[] = [
    { id: 'none', label: 'нет доступа' },
    { id: 'read', label: 'читает' },
    { id: 'write', label: 'предлагает' },
    { id: 'moderate', label: 'модерирует' },
  ];
  const roleText = (role: TeamRole) => roles.find((r) => r.id === role)?.label ?? role;
  const bytes = (n: number) => n >= 1_073_741_824 ? `${(n / 1_073_741_824).toFixed(1)} ГиБ` : n >= 1_048_576 ? `${(n / 1_048_576).toFixed(1)} МиБ` : `${n} Б`;

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = errorText(e);
  }

  async function loadReviews() {
    if (!info?.can_moderate) return;
    try {
      const r = await listTeamReviews(status);
      reviews = r.reviews;
      if (selected && !reviews.some((r) => r.id === selected)) {
        selected = '';
        review = null;
      }
    } catch (e) {
      fail(e);
    }
  }

  async function load() {
    error = '';
    notice = '';
    try {
      info = await teamInfo();
      if (admin) {
        const [s, m] = await Promise.all([adminTeam(), teamMembers()]);
        settings = s;
        members = m.members.filter((m) => m.role !== 'none' || m.explicit);
      }
      await loadReviews();
    } catch (e) {
      fail(e);
    }
  }

  async function openReview(id: string) {
    selected = id;
    error = '';
    note = '';
    target = '';
    text = '';
    link = false;
    try {
      review = await getTeamReview(id);
      target = review.payload?.supersedes ?? review.payload?.contradicts?.[0] ?? '';
      text = review.payload?.snapshot?.text ?? '';
    } catch (e) {
      fail(e);
    }
  }

  async function saveSettings() {
    if (!settings) return;
    busy = true;
    error = '';
    try {
      settings = await patchAdminTeam(settings);
      info = await teamInfo();
      notice = 'Настройки команды сохранены.';
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  async function changeRole(member: TeamMember, role: TeamRole) {
    error = '';
    try {
      await setTeamMember(member.user, role);
      member.role = role;
      member.explicit = true;
      info = await teamInfo();
    } catch (e) {
      fail(e);
    }
  }

  function decide(action: 'publish' | 'replace' | 'merge' | 'append' | 'decline') {
    const current = review;
    if (!current) return;
    const names = { publish: 'Опубликовать рядом', replace: 'Заменить', merge: 'Объединить', append: 'Дописать к', decline: 'Отклонить' };
    ask = {
      title: `${names[action]}?`,
      message: action === 'decline' ? 'Предложение будет отклонено, файлы рассмотрения освобождены.' : 'Действие изменит общую память для всей команды.',
      confirm: names[action],
      danger: action === 'decline' || action === 'replace',
      run: async () => {
        error = '';
        try {
          const r = await decideTeamReview(current.id, {
            action,
            ...(target && ['replace', 'append'].includes(action) ? { target } : {}),
            ...(action === 'merge' ? { targets: [target, ...(current.payload?.contradicts ?? [])].filter(Boolean), text } : {}),
            ...(action === 'append' && text.trim() ? { text } : {}),
            ...(action === 'publish' && link ? { link: 'contradicts' as const, ...(target ? { target } : {}) } : {}),
            ...(note.trim() ? { note: note.trim() } : {}),
          });
          notice = action === 'decline' ? 'Предложение отклонено.' : `Готово: ${r.result_ref ?? 'изменение опубликовано'}.`;
          review = null;
          selected = '';
          await loadReviews();
          info = await teamInfo();
          proposalCounts.invalidate();
        } catch (e) {
          if (e instanceof ApiError && e.status === 401) return onexpired();
          throw new Error(errorText(e));
        }
      },
    };
  }

  load();
</script>

<section class="panel team-page" aria-labelledby="team-h">
  <h2 id="team-h">{settings?.name ?? info?.name ?? 'Команда'}</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if notice}<p class="muted" role="status">{notice}</p>{/if}
  {#if info}
    <p class="muted">Ваша роль: {roleText(info.role)}.</p>
    <div class="row counts" aria-label="Сводка команды">
      <span>Записей: {info.counts.entries}</span><span>Терминов: {info.counts.terms}</span><span>Заметок: {info.counts.notes}</span>
      <span>Файлов: {info.counts.files} ({bytes(info.counts.files_bytes)})</span>
      {#if info.counts.reviews !== undefined}<span>На рассмотрении: {info.counts.reviews}</span>{/if}
    </div>
  {:else if !error}
    <p class="muted">Загрузка…</p>
  {/if}
</section>

{#if admin && settings}
  <section class="panel team-admin" aria-labelledby="team-settings-h">
    <h2 id="team-settings-h">Настройки команды</h2>
    <label class="opt"><input type="checkbox" bind:checked={settings.enabled} /> Включить общую память команды</label>
    <label>Название <input bind:value={settings.name} maxlength="64" /></label>
    <label>Роль нового участника
      <select bind:value={settings.default_role}>
        {#each roles.filter((r) => r.id !== 'moderate') as role (role.id)}<option value={role.id}>{role.label}</option>{/each}
      </select>
    </label>
    <label class="opt"><input type="checkbox" bind:checked={settings.review_all} /> Все публикации — через модератора</label>
    <p class="muted small">Предел размера файлов одного переноса меняется в <a href="#/admin/settings">общих настройках</a>.</p>
    <button class="primary" disabled={busy} onclick={saveSettings}>Сохранить настройки</button>
  </section>
  <section class="panel" aria-labelledby="team-members-h">
    <h2 id="team-members-h">Участники</h2>
    <div class="table-wrap"><table><thead><tr><th>Пользователь</th><th>Роль</th><th>Назначение</th></tr></thead><tbody>
      {#each members as member (member.user)}
        <tr><td>{member.name}</td><td><select value={member.role} aria-label="Роль {member.name}" onchange={(e) => changeRole(member, (e.currentTarget as HTMLSelectElement).value as TeamRole)}>
          {#each roles as role (role.id)}<option value={role.id}>{role.label}</option>{/each}
        </select></td><td>{member.explicit ? 'назначена отдельно' : 'по умолчанию'}</td></tr>
      {:else}<tr><td colspan="3" class="muted">Явно назначенных и активных участников нет.</td></tr>{/each}
    </tbody></table></div>
  </section>
{/if}

{#if info?.can_moderate}
  <section class="panel reviews" aria-labelledby="reviews-h">
    <div class="row review-head"><h2 id="reviews-h">На рассмотрении</h2><select bind:value={status} aria-label="Статус рассмотрений" onchange={loadReviews}>
      <option value="proposed">ждут решения</option><option value="accepted">принятые</option><option value="declined">отклонённые</option><option value="">все</option>
    </select></div>
    <div class="review-grid">
      <ul class="review-list" aria-label="Предложения модератору">
        {#each reviews as item (item.id)}
          <li><button class:selected={item.id === selected} onclick={() => openReview(item.id)}>{item.targets[0]?.ref ?? item.id}<span class="muted small">{item.reason ?? ''}</span></button></li>
        {:else}<li class="muted">{status === 'proposed' ? 'Ничего не ждёт решения.' : 'Рассмотрений нет.'}</li>{/each}
      </ul>
      {#if review}
        <article class="review-card" aria-label="Карточка рассмотрения">
          <h3>{review.payload?.snapshot?.title ?? review.targets[0]?.ref}</h3>
          <p class="muted small">Предложение {review.payload?.proposal ?? '—'} · {localTime(review.created_at)}</p>
          {#if review.status === 'proposed'}
            <div class="row actions">
              <button class="primary" onclick={() => decide('publish')}>Опубликовать рядом</button>
              <button class="danger" onclick={() => decide('decline')}>Отклонить</button>
            </div>
            <details class="more-actions"><summary>Заменить, объединить или дописать</summary>
              <label>Запись команды <input bind:value={target} placeholder="i:<id> или n:<id>" /></label>
              <label>Текст для объединения или дописывания <textarea bind:value={text} rows="7"></textarea></label>
              <div class="row"><button onclick={() => decide('replace')}>Заменить</button><button onclick={() => decide('merge')}>Объединить</button><button onclick={() => decide('append')}>Дописать к</button></div>
            </details>
            {#if review.payload?.contradicts?.length}<label class="opt"><input type="checkbox" bind:checked={link} /> Связать новую запись как противоречащую совпавшим</label>{/if}
            <label>Причина решения <input bind:value={note} maxlength="2000" /></label>
          {/if}
          {#if review.files?.length}
            <h3>Файлы</h3><ul class="files">{#each review.files as file (file.sha256 + file.name)}<li><a href={reviewFileUrl(review.id, file)} target="_blank" rel="noreferrer">{file.name}</a> · {bytes(file.size)} · {file.mime}</li>{/each}</ul>
          {/if}
          {#if review.payload?.contradicts?.length}<p class="warn small">Указаны противоречия: {review.payload.contradicts.join(', ')}</p>{/if}
          <h3>Предложенный текст</h3><pre>{review.payload?.snapshot?.text ?? ''}</pre>
          {#if review.reason}<h3>Зачем команде</h3><p>{review.reason}</p>{/if}
          {#if review.decision_note}<p class="muted">Причина решения: {review.decision_note}</p>{/if}
        </article>
      {/if}
    </div>
  </section>
{/if}

<Prompt bind:ask />

<style>
  .team-page, .team-admin, .reviews { margin-bottom: 16px; }
  .counts { flex-wrap: wrap; gap: 8px 18px; }
  .team-admin { display: grid; gap: 12px; max-width: 760px; }
  .team-admin label:not(.opt), .more-actions label { display: grid; gap: 4px; }
  .review-head { justify-content: space-between; }
  .review-grid { display: grid; grid-template-columns: minmax(220px, 1fr) minmax(300px, 2fr); gap: 16px; }
  .review-list { list-style: none; padding: 0; margin: 0; }
  .review-list button { display: grid; width: 100%; text-align: left; padding: 9px; border: 0; background: transparent; cursor: pointer; }
  .review-list button.selected { background: var(--hover); }
  .review-card pre { white-space: pre-wrap; overflow-wrap: anywhere; background: var(--hover); padding: 12px; }
  .more-actions { margin: 12px 0; display: grid; gap: 8px; }
  .more-actions > * { margin-top: 8px; }
  .files { padding-left: 20px; }
  @media (max-width: 719px) { .review-grid { grid-template-columns: 1fr; } }
</style>
