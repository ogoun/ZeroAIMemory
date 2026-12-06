<script lang="ts">
  import { Dialog } from 'bits-ui';
  import { untrack } from 'svelte';
  import { login, messageOf, type Me } from '../lib/api';

  // Вход общий: администратор (логин из конфигурации) или пользователь (имя, §11.4). Сессия
  // кончилась при открытой оболочке (`expired` — причина) — та же форма окном поверх оболочки
  // (M8.10 §17.6б п. 5): закрыть его нельзя (Esc, щелчок по фону), только войти; логин —
  // прежний (`user`), фокус — на пароле. `notice` — пояснение над формой экрана входа (выход в
  // другой вкладке, п. 4).
  let {
    onLogin,
    expired = null,
    user = '',
    notice = '',
  }: { onLogin: (m: Me) => void; expired?: string | null; user?: string; notice?: string } = $props();
  let name = $state(untrack(() => user));
  let password = $state('');
  let error = $state('');
  let busy = $state(false);
  let passwordEl = $state<HTMLInputElement | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      const m = await login(name, password);
      password = '';
      onLogin(m);
    } catch (err) {
      error = messageOf(err, 'Ошибка входа');
    } finally {
      busy = false;
    }
  }
</script>

{#snippet fields()}
  <div style="display: grid; gap: 10px;">
    <label>Логин <input style="width: 100%;" bind:value={name} autocomplete="username" required /></label>
    <label>
      Пароль
      <input
        style="width: 100%;"
        type="password"
        bind:value={password}
        bind:this={passwordEl}
        autocomplete="current-password"
        required
      />
    </label>
    <button class="primary" disabled={busy}>Войти</button>
  </div>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
{/snippet}

{#if expired}
  <Dialog.Root open>
    <Dialog.Portal>
      <Dialog.Overlay class="overlay" />
      <Dialog.Content
        class="panel dialog"
        style="--dialog-w: 360px;"
        interactOutsideBehavior="ignore"
        escapeKeydownBehavior="ignore"
        onOpenAutoFocus={(e) => {
          if (!name) return;
          e.preventDefault();
          passwordEl?.focus();
        }}
      >
        <form onsubmit={submit}>
          <Dialog.Title level={1}>Вход в ZeroAIMemory</Dialog.Title>
          <Dialog.Description class="warn">{expired}</Dialog.Description>
          {@render fields()}
        </form>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
{:else}
  <form class="panel" style="max-width: 360px; margin: 10vh auto 0;" onsubmit={submit}>
    <h1>Вход в ZeroAIMemory</h1>
    {#if notice}<p class="warn" role="status">{notice}</p>{/if}
    {@render fields()}
  </form>
{/if}
