<script lang="ts">
  import { ApiError, errorText } from '../lib/api';
  import { contextReceipts, type Delivery } from '../lib/sessionApi';

  let { session, user, onexpired }: {
    session: string;
    user?: string;
    onexpired: () => void;
  } = $props();

  const num = (n: number) => n.toLocaleString('ru-RU');
  const phaseLabel: Record<Delivery['phase'], string> = {
    preserved: 'история без вставки',
    included: 'передано модели', interrupted: 'обрыв передачи', fallback: 'повтор без подстановки',
    opened: 'раскрыто', applied: 'использовано', verified: 'результат проверен',
  };
  let revision = $state(0);
  async function load(id: string, owner?: string) {
    try {
      return (await contextReceipts(id, owner)).latest;
    } catch (e) {
      if (id !== session || owner !== user) return null;
      if (e instanceof ApiError && e.status === 401) onexpired();
      else if (!(e instanceof ApiError && e.status === 404)) throw e;
      return null;
    }
  }
  let receipt = $derived.by(() => {
    void revision;
    return load(session, user);
  });
</script>

{#await receipt then delivery}
  {#if delivery}
    <section class="usage" aria-label="Последняя квитанция контекста">
      <h3>Контекст v2 · {phaseLabel[delivery.phase] ?? delivery.phase}</h3>
      <p class="muted small">
        По данным клиента на момент загрузки · {delivery.age_secs} с назад · {delivery.elapsed_ms} мс · эпоха {delivery.epoch}
      </p>
      <p>
        Память {num(delivery.cost.total)} байт · обязательная часть {num(delivery.cost.required)} ·
        дополнительная {num(delivery.cost.optional)} · разметка {num(delivery.cost.wrapper)}.
        Пропусков истории {delivery.gaps}, исключено блоков {delivery.cost.omitted}, повторов {delivery.cost.duplicates}.
        {#if delivery.cost.required_overflow}Обязательная часть превысила бюджет.{/if}
      </p>
    </section>
  {/if}
{:catch error}
  <p class="error" role="alert">Квитанция контекста недоступна. {errorText(error)}</p>
  <button type="button" onclick={() => revision++}>Повторить</button>
{/await}

<style>
  .usage { margin-top: 16px; }
  h3 { margin: 0 0 4px; font-size: 14px; }
  .small { font-size: 12px; }
</style>
