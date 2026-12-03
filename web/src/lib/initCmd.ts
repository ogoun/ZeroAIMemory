// Однострочник `zam init` на «Подключении агента» (§15.5). Значения без особых символов сервер
// даёт без кавычек (`agent_setup::portable_arg`): строки sh и PowerShell совпадают и годятся для
// cmd.exe, который одинарные кавычки не снимает (2026-12-03), — тогда карточка одна; с особыми
// символами в адресе — своя на оболочку.

export interface InitCard {
  key: string;
  title: string;
  text: string;
}

/** Заголовок карточки, когда строка одна для всех оболочек. */
export const INIT_ANY_TITLE = 'zam init — Linux, macOS, Windows (sh, PowerShell, cmd)';

type InitCmd = { linux: string; windows: string };

/** Карточки `zam init`: одна на все оболочки, если строки совпали, иначе — sh и PowerShell. */
export function initCards(cmd: InitCmd): InitCard[] {
  if (cmd.linux === cmd.windows) return [{ key: 'init', title: INIT_ANY_TITLE, text: cmd.linux }];
  return [
    { key: 'init-linux', title: 'zam init — Linux, macOS (sh)', text: cmd.linux },
    { key: 'init-win', title: 'zam init — Windows (PowerShell)', text: cmd.windows },
  ];
}

/** Однострочник `zam init` с `--compact auto` перед завершающим `--yes` (M8.5). */
export function withCompact(cmd: string): string {
  return cmd.endsWith(' --yes') ? cmd.slice(0, -' --yes'.length) + ' --compact auto --yes' : cmd + ' --compact auto';
}

/** Текст блока с порогом сжатия: одна строка или две (sh, затем PowerShell — `two`). */
export function compactCard(cmd: InitCmd): { text: string; two: boolean } {
  if (cmd.linux === cmd.windows) return { text: withCompact(cmd.linux), two: false };
  return { text: `${withCompact(cmd.linux)}\n\n${withCompact(cmd.windows)}`, two: true };
}
