// Признаки сервера (`/health.features`, `docs/api-compat.md`) для разметки, которая есть с первой
// загрузки: пункты меню дерева и действия заметки, которых без признака нет (M8.6: `doc_import`,
// `note_export`). Один запрос `/health` на страницу — при первом обращении; сбой не кэшируется
// (следующее обращение спросит снова), до ответа признака нет. Страницы с собственной проверкой
// признаков (`AgentSetup`, `TokenScopeField`) — по-прежнему своей.
import { serverFeatures } from './api';

let list = $state<string[] | null>(null);
let asking = false;

/** Сервер умеет `f`. Чтение в разметке подписывает её на ответ `/health`. */
export function hasFeature(f: string): boolean {
  if (!list && !asking) {
    asking = true;
    serverFeatures().then(
      (x) => (list = x),
      () => (asking = false),
    );
  }
  return !!list?.includes(f);
}
