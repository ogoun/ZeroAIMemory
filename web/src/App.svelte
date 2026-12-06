<script lang="ts">
  import { onMount } from 'svelte';
  import './app.css';
  import Account from './routes/Account.svelte';
  import Login from './routes/Login.svelte';
  import Shell from './routes/Shell.svelte';
  import {
    ApiError,
    EXPIRED_TEXT,
    LOGGED_OUT_TEXT,
    UNREACHABLE_TEXT,
    bootRetryMs,
    listenSession,
    logout,
    me as fetchMe,
    onSessionChange,
    restore,
    type Me,
  } from './lib/api';

  // Вход или оболочка: выбор по наличию сессии. Пароль, заданный администратором, пользователь
  // сначала меняет (§11.4): до смены — только экран смены. Сессия кончилась при открытой оболочке
  // (любой 401, выход в другой вкладке) — оболочка остаётся смонтированной, поверх неё окно входа
  // с причиной (`expired`): набранное в открытых окнах цело, действие можно повторить (M8.10
  // §17.6б п. 5).
  let session = $state<Me | null>(null);
  let ready = $state(false);
  /** Надпись окна входа поверх оболочки; `null` — окна нет. */
  let expired = $state<string | null>(null);
  /** Старт: сервер не ответил или ответил 5xx — повтор с паузой, cookie не трогается (п. 6). */
  let unreachable = $state(false);

  /** Восстановление входа по cookie при старте: экран входа — только на 401; сеть и 5xx — повтор
   * через 1, 2, 4… до 15 с. Прочий отказ (4xx) — экран входа, как прежде. */
  function boot(attempt: number) {
    restore()
      .then((m) => {
        if (ready) return; // вход уже пришёл из другой вкладки
        session = m;
        ready = true;
      })
      .catch((e: unknown) => {
        if (ready) return;
        if (e instanceof ApiError && e.status < 500) {
          ready = true;
          return;
        }
        unreachable = true;
        setTimeout(() => boot(attempt + 1), bootRetryMs(attempt));
      });
  }
  boot(0);

  onMount(() => {
    listenSession();
    return onSessionChange((e) => {
      if (e.type === 'lost') {
        // до обязательной смены пароля оболочки нет — набранного тоже: экран входа, как прежде
        if (session?.must_change_password) session = null;
        else if (session) expired ??= e.reason === 'logout' ? LOGGED_OUT_TEXT : EXPIRED_TEXT;
        return;
      }
      // вход тем же пользователем в другой вкладке (другой — перезагрузка в `session.ts`)
      expired = null;
      if (!session || session.must_change_password !== e.me.must_change_password) session = e.me;
      ready = true;
      unreachable = false;
    });
  });

  async function refresh() {
    try {
      session = await fetchMe();
    } catch {
      session = null;
    }
  }

  function onLogin(m: Me) {
    expired = null;
    session = m;
  }

  /** Вход в окне поверх оболочки: тот же пользователь — окно закрывается, оболочка и открытые окна
   * остаются; другой — страницу перезагрузил `login` (`session.ts`). */
  function onRelogin(m: Me) {
    expired = null;
    if (m.must_change_password) session = m;
  }

  async function onLogout() {
    try {
      await logout();
    } catch {
      /* сессия уже недействительна */
    }
    expired = null;
    session = null;
  }
</script>

{#if !ready}
  <p class="muted boot" role="status">{unreachable ? UNREACHABLE_TEXT : 'Загрузка…'}</p>
{:else if session?.must_change_password}
  <main class="login-page">
    <div class="forced">
      <Account me={session} forced onchanged={refresh} onexpired={() => (session = null)} />
      <p><button type="button" onclick={onLogout}>Выйти</button></p>
    </div>
  </main>
{:else if session}
  <Shell me={session} onlogout={onLogout} onexpired={() => (expired ??= EXPIRED_TEXT)} />
  {#if expired}
    <Login onLogin={onRelogin} {expired} user={session.login} />
  {/if}
{:else}
  <main class="login-page">
    <Login {onLogin} />
  </main>
{/if}

<style>
  .boot {
    text-align: center;
    margin-top: 20vh;
  }
  .login-page {
    padding: 24px 16px;
  }
  .forced {
    max-width: 420px;
    margin: 10vh auto 0;
  }
</style>
