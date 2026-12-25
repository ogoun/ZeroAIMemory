// Only visible text in this response is eligible. No index, query log or
// storage shared between users, scopes or turns.
import type { SearchItem } from './api';

type Source = Pick<SearchItem, 'node_id' | 'entry_id' | 'attachment_id' | 'file' | 'title' | 'snippet'>;

function oneEdit(a: string, b: string): boolean {
  if (Math.abs(a.length - b.length) > 1 || a === b) return false;
  if (a.length > b.length) [a, b] = [b, a];
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  if (a.length < b.length) return a.slice(i) === b.slice(i + 1);
  return a.slice(i + 1) === b.slice(i + 1)
    || (a[i] === b[i + 1] && a[i + 1] === b[i] && a.slice(i + 2) === b.slice(i + 2));
}

/** A single unambiguous alternative. Never submit it on the user's behalf. */
export function searchSuggestion(query: string, items: Source[]): string | null {
  if (query.length > 512 || items.length < 2 || items.length > 50
    || !/^[a-zа-яё\s,?]+$/iu.test(query)
    || /(?:^|\s)(?:host|node|server|ssh|sudo|bash|cmd|powershell|уз[ле]|сервер|хост|команд)/iu.test(query)) return null;
  const terms = [...query.matchAll(/[a-zа-яё]+/giu)];
  if (terms.length < 2 || terms.length > 24) return null;
  const documents = new Map<string, Set<string>>();
  for (const item of items) {
    const id = item.attachment_id ?? item.entry_id ?? item.node_id;
    if (!id) continue;
    const text = ((item.file ? '' : item.title ?? '') + ' ' + item.snippet).replace(/[\uE000\uE001]/gu, '')
      .replace(/\.(?=\s|$)/gu, '');
    if (text.length > 8192) return null;
    for (const token of text.split(/[\s,!?;:()«»]+/u)) {
      if (!/^(?:[a-z]{4,20}|[а-яё]{4,20})$/iu.test(token)) continue;
      const word = token.toLowerCase();
      const sources = documents.get(word) ?? new Set<string>();
      sources.add(id);
      documents.set(word, sources);
      if (documents.size > 4096) return null;
    }
  }
  let proposal: string | null = null;
  for (const { 0: term, index } of terms) {
    if (index === undefined || !/^(?:[a-z]{4,20}|[а-яё]{4,20})$/u.test(term) || documents.has(term)) continue;
    for (const [word, sources] of documents) {
      if (sources.size < 2 || (term[0] !== word[0] && term[1] + term[0] !== word.slice(0, 2))
        || !oneEdit(term, word)) continue;
      if (proposal) return null;
      proposal = query.slice(0, index) + word + query.slice(index + term.length);
    }
  }
  return proposal && proposal.length <= 512 ? proposal : null;
}
