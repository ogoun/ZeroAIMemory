<script lang="ts">
  import { onMount } from 'svelte';
  import './app.css';
  import Account from './routes/Account.svelte';
  import Login from './routes/Login.svelte';
  import Shell from './routes/Shell.svelte';
  import {
    EXPIRED_TEXT,
    LOGGED_OUT_TEXT,
    UNREACHABLE_TEXT,
    bootRetryMs,
    bootRetryable,
    listenSession,
    logout,
    me as fetchMe,
    onSessionChange,
    restore,
    type Me,
  } from './lib/api';

  // Вход или оболочка: выбор по наличию сессии. Пароль, заданный администратором, пользователь
  // сначала меняет (§11.4): до смены — только экран смены. Сессия кончилась при открытой оболочке
  // (любой 401) — оболочка остаётся смонтированной, поверх неё окно входа с причиной (`expired`):
  // набранное в открытых окнах цело, действие можно повторить (M8.10 §17.6б п. 5). Выход в другой
  // вкладке — экран входа, как явный выход: оболочки с данными на экране не остаётся (п. 4).
  let session = $state<Me | null>(null);
  let ready = $state(false);
  /** Надпись окна входа поверх оболочки; `null` — окна нет. */
  let expired = $state<string | null>(null);
  /** Старт: сервер не ответил или ответил 5xx — повтор с паузой, cookie не трогается (п. 6). */
  let unreachable = $state(false);
  /** Экран входа после выхода в другой вкладке — с пояснением. */
  let loggedOut = $state(false);

  /** Восстановление входа по cookie при старте: экран входа — только на 401; сеть, 5xx, 408 и 429
   * — повтор через 1, 2, 4… до 15 с (`bootRetryable`). Прочий отказ 4xx — экран входа. */
  function boot(attempt: number) {
    restore()
      .then((m) => {
        if (ready) return; // вход уже пришёл из другой вкладки
        session = m;
        ready = true;
      })
      .catch((e: unknown) => {
        if (ready) return;
        if (!bootRetryable(e)) {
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
        if (!session) return;
        // выход в другой вкладке — экран входа, как явный выход (§17.6б п. 4); до обязательной
        // смены пароля оболочки нет — набранного тоже: экран входа, как прежде
        if (e.reason === 'logout' || session.must_change_password) {
          loggedOut = e.reason === 'logout';
          expired = null;
          session = null;
        } else expired ??= EXPIRED_TEXT;
        return;
      }
      // вход в другой вкладке тем же пользователем или из экрана входа (другой — перезагрузка в
      // `session.ts`)
      expired = null;
      loggedOut = false;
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
    loggedOut = false;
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
    loggedOut = false;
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
    <Login {onLogin} notice={loggedOut ? LOGGED_OUT_TEXT : ''} />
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
