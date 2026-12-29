import type { Ask } from '../components/Prompt.svelte';
import { changeSolutionTrash } from './api';

type Listener = (owner: string, guid: string, restored: boolean) => void;
const listeners = new Set<Listener>();

export function watchProjects(fn: Listener) {
  listeners.add(fn);
  return () => { listeners.delete(fn); };
}

export function askProjectTrash(owner: string, guid: string, space: string, name: string, restore: boolean): Ask {
  return {
    title: (restore ? 'Восстановить проект' : 'Удалить проект') + ' «' + name + '»?',
    message: (restore
      ? 'Проект снова появится в памяти. Прежние права участников восстановятся.'
      : 'Проект исчезнет из поиска и дерева. Участники и агенты потеряют доступ. Данные останутся в корзине проектов в разделе решений. Файлы на диске сохранятся.') + ' ' + guid,
    label: restore ? undefined : 'Введите название проекта для подтверждения',
    confirm: restore ? 'Восстановить' : 'Переместить в корзину',
    danger: !restore,
    cautious: restore,
    run: async (value) => {
      if (!restore && value !== name) throw new Error('Название проекта не совпадает.');
      await changeSolutionTrash(guid, space, name, restore);
      for (const listener of listeners) listener(owner, guid, restore);
    },
  };
}
