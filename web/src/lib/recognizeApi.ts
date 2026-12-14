import { ApiError, apiError } from './apiError';
import { call } from './api';
import { csrfToken, refreshCsrf, withCsrfRetry } from './session';

const USER_HEADER = 'X-Zam-User';
const q = encodeURIComponent;

export interface RecognizeJob {
  id: string;
  node: string;
  space: string;
  filename: string;
  kind: string;
  sha256: string;
  size: number;
  keep_original: boolean;
  append: boolean;
  pages_total: number;
  pages_done: number;
  pages_failed: number;
  state: 'queued' | 'running' | 'ready' | 'inserted' | 'taken' | 'failed' | 'cancelled';
  reason: string | null;
  rev_inserted: number | null;
  marker: string;
}

/** Распознавание загружается отдельным заданием; сервер сам дописывает результат в заметку. */
export function recognizeBlob(
  user: string,
  node: string,
  file: File,
  keepOriginal: boolean,
  onprogress: (sent: number, total: number) => void,
): Promise<RecognizeJob> {
  return refreshCsrf().then(() =>
    withCsrfRetry(
      () =>
        new Promise<RecognizeJob>((resolve, reject) => {
          const x = new XMLHttpRequest();
          const p = new URLSearchParams({ keep_original: String(keepOriginal), insert: 'false' });
          x.open('POST', `api/v1/nodes/${q(node)}/recognize?${p}`);
          const csrf = csrfToken();
          if (csrf) x.setRequestHeader('X-CSRF-Token', csrf);
          if (user) x.setRequestHeader(USER_HEADER, user);
          x.upload.onprogress = (e) => onprogress(e.loaded, e.lengthComputable ? e.total : file.size);
          x.onload = () => {
            if (x.status < 200 || x.status >= 300) {
              reject(apiError(x.status, x.statusText, x.responseText, x.getResponseHeader('Retry-After')));
              return;
            }
            try {
              resolve(JSON.parse(x.responseText) as RecognizeJob);
            } catch {
              reject(new ApiError(x.status, 'ответ сервера — не JSON'));
            }
          };
          x.onerror = () => reject(new Error('сервер прервал приём файла или нет связи'));
          const form = new FormData();
          form.append('file', file, file.name);
          x.send(form);
        }),
    ),
  );
}

export const recognizeJob = (user: string, space: string, id: string) =>
  call<RecognizeJob>('GET', `spaces/${q(space)}/recognize/${q(id)}`, undefined, user);
export const cancelRecognizeJob = (user: string, space: string, id: string) =>
  call<{ state: string }>('DELETE', `spaces/${q(space)}/recognize/${q(id)}`, undefined, user);
export const retryRecognizeJob = (user: string, space: string, id: string) =>
  call<{ state: string }>('POST', `spaces/${q(space)}/recognize/${q(id)}/retry`, {}, user);
export const attachRecognizeOriginal = (user: string, space: string, id: string) =>
  call<{ state: string }>('POST', `spaces/${q(space)}/recognize/${q(id)}/attach`, {}, user);
export const recognizeMarkdown = (user: string, space: string, id: string) =>
  call<{ markdown: string }>('GET', `spaces/${q(space)}/recognize/${q(id)}/markdown`, undefined, user);
