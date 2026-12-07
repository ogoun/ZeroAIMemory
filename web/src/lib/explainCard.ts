// «Объяснить» в карточках «Предложений» (M7.7, спецификация §13.4, решение 187): что показать в
// блоке объяснения — кнопку «Объяснить» / «Объяснить заново» и почему она неактивна, ход (модель
// думает, агент ещё не взял работу) с «Отменой», итог неудачной попытки понятной строкой,
// сохранённое объяснение с подписью «Объяснение модели <имя> — проверьте»; кнопки карточки для
// запроса (подписи решения 185). Модуль без DOM и без runtime-импортов, кроме `.ts`: его читает
// `node --test` (`web/test/explainCard.test.ts`).
import { jsonFaultText } from './worksOutcome.ts';
import { outcomeText, reasonText } from './worksText.ts';

/** Объяснение (`payload.explanation`; поля как у `Explanation` из `worksApi.ts`). */
export interface ExplanationView {
  about: string;
  why: string;
  actions: { button: string; effect: string }[];
  advice: string;
  confidence: string;
  check: string[];
  author_kind: 'agent' | 'model';
  author: string;
  model: string | null;
  at: string;
}

/** Работа объяснения (последняя у предложения). */
export interface ExplainWorkView {
  id: string;
  state: string;
  mode: 'agent' | 'model';
  error_class: string | null;
  error: string | null;
  json_errors: { attempt: number; kind: string; line: number | null; column: number | null; detail: string | null }[] | null;
  skip_reason: string | null;
  created_at: string;
}

/** Поле `explain` карточки. */
export interface ExplainStateView {
  mode: 'off' | 'agent' | 'model';
  reason: string | null;
  model: string | null;
  timeout_s: number;
  daily: { used: number; limit: number };
  explanation: ExplanationView | null;
  work: ExplainWorkView | null;
}

/** Что показать в блоке. */
export interface ExplainBlockView {
  /** Кнопка (только у открытого предложения при праве записи). */
  button: { label: string; disabled: boolean; hint: string } | null;
  /** Идёт: строка хода и можно ли отменить. */
  pending: { text: string; cancel: boolean } | null;
  /** Итог последней неудачной попытки (новее сохранённого объяснения). */
  failure: string;
  explanation: ExplanationView | null;
  /** «Объяснение модели <имя> — проверьте» / «Объяснение агента (сессия …) — проверьте». */
  caption: string;
}

/** Почему объяснять некому (режим `off`). */
export function offHint(reason: string | null | undefined): string {
  const where = 'во «Внутренних работах» выберите исполнителя — модель или агента (для всех видов или для «Объяснений»)';
  switch (reason) {
    case 'explain_off':
      return 'Объяснения выключены администратором сервера.';
    case 'no_model':
      // M8.10 §17.6г: у задачи «Объяснения» своя модель — на вкладке «Локальные модели»
      return 'Модель для объяснений не выбрана: выберите её на вкладке «Локальные модели» или во «Внутренних работах» выберите исполнителем агента.';
    case 'disabled':
    case 'model_access_off':
    case 'blocked':
    case 'paused':
      return `Объяснять некому: ${reasonText(reason)}.`;
    case null:
    case undefined:
    case '':
      return `Объяснять некому: ${where}.`;
    default:
      return `Объяснять некому (${reasonText(reason)}): ${where}.`;
  }
}

/** Неудачная попытка строкой (без текста ответа модели). */
export function failureText(w: ExplainWorkView): string {
  switch (w.error_class) {
    case 'user_cancel':
      return 'Объяснение отменено.';
    case 'aborted':
      return 'Объяснение оборвалось: сервер перезапускался — нажмите «Объяснить» снова.';
    case 'stale':
      return 'Запись изменилась, пока готовилось объяснение, — откройте карточку заново.';
    case 'skip':
      return `Исполнитель отказался объяснять${w.skip_reason ? `: ${w.skip_reason}` : ''}.`;
    case 'limit':
      return 'Не хватило предела токенов модели на сутки или месяц — объяснение не отправлено.';
    case 'expired':
      return 'Агент не взял работу за 7 суток — объяснение снято.';
    case 'bad_json': {
      if (w.json_errors?.length) {
        const why = w.json_errors.map((f) => `ответ ${f.attempt}: ${jsonFaultText(f)}`).join('; ');
        return `Ответ модели не разобран (${why}). Попробуйте ещё раз или рецепт «Ответ — JSON-объект» в подключении модели.`;
      }
      return `Модель ответила не по схеме${w.error ? `: ${w.error}` : ''}. Попробуйте ещё раз.`;
    }
    default:
      return `Объяснение не получено: ${w.error_class ? outcomeText(w.error_class, null) : 'сбой'}.`;
  }
}

/** Подпись объяснения. */
export function captionOf(e: ExplanationView): string {
  if (e.author_kind === 'model') return `Объяснение модели ${e.model || e.author.replace(/^model:/, '') || '?'} — проверьте`;
  return `Объяснение агента (сессия ${e.author}) — проверьте`;
}

const OPEN = new Set(['queued', 'running']);
const FAILED = new Set(['failed', 'cancelled', 'expired']);

/**
 * Блок объяснения карточки: `s` — поле `explain` (нет — сервер без «Объяснить»: блока нет),
 * `open` — предложение ждёт решения, `writable` — право записи (иначе кнопки нет), `busy` — эта
 * страница ждёт ответа модели.
 */
export function explainView(s: ExplainStateView | null | undefined, open: boolean, writable: boolean, busy: boolean): ExplainBlockView | null {
  if (!s) return null;
  const e = s.explanation;
  const w = s.work;
  const model = s.model ? `модель ${s.model}` : 'модель';
  let pending: ExplainBlockView['pending'] = null;
  if (busy) {
    pending = { text: `Объясняет ${model} — ответ придёт не позже чем через ${s.timeout_s} с.`, cancel: true };
  } else if (w && OPEN.has(w.state)) {
    pending =
      w.mode === 'agent'
        ? {
            text:
              w.state === 'queued'
                ? `Объяснение попросили у агента: появится здесь, когда агент возьмёт работу ${w.id} (сейчас — в очереди).`
                : `Агент готовит объяснение (работа ${w.id}).`,
            cancel: true,
          }
        : { text: `Модель готовит объяснение (работа ${w.id}).`, cancel: true };
  }
  const newer = !!w && (!e || w.created_at > e.at);
  const failure = !pending && w && FAILED.has(w.state) && newer ? failureText(w) : '';
  let button: ExplainBlockView['button'] = null;
  if (open && writable) {
    const label = e ? 'Объяснить заново' : 'Объяснить';
    let hint = '';
    if (s.mode === 'off') hint = offHint(s.reason);
    else if (pending) hint = 'Объяснение уже готовится.';
    else if (s.daily.used >= s.daily.limit) hint = `Предел объяснений на сегодня — ${s.daily.limit}; завтра (UTC) — снова.`;
    else hint = s.mode === 'model' ? `Объяснит ${model}.` : 'Объяснит агент в своей сессии — когда возьмёт работу.';
    const disabled = s.mode === 'off' || !!pending || s.daily.used >= s.daily.limit;
    button = { label, disabled, hint };
  }
  return { button, pending, failure, explanation: e, caption: e ? captionOf(e) : '' };
}

/** Кнопка карточки для запроса: подпись и последствие (как на карточке). */
export interface CardButton {
  label: string;
  consequence: string;
}

/** Кнопок в запросе — не больше (предел сервера). */
export const BUTTONS_MAX = 6;

/** Кнопки карточки для объяснения: без пустых и повторов, не больше [`BUTTONS_MAX`]. */
export function requestButtons(list: (CardButton | null | undefined)[]): CardButton[] {
  const out: CardButton[] = [];
  for (const b of list) {
    if (!b || !b.label.trim() || out.some((x) => x.label === b.label)) continue;
    out.push({ label: b.label.trim().slice(0, 120), consequence: b.consequence.trim().slice(0, 400) });
    if (out.length >= BUTTONS_MAX) break;
  }
  return out;
}
