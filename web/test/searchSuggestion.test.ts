import { test } from 'node:test';
import assert from 'node:assert/strict';
import { searchSuggestion } from '../src/lib/searchSuggestion.ts';

const source = (node_id: string, snippet: string) => ({ node_id, snippet });
const rows = ['one', 'two'].map(id => source(id, 'проверка памяти storage'));

test('one deletion, insertion, substitution or adjacent swap in visible documents', () => {
  for (const term of ['stoage', 'storrage', 'storxge', 'stroage', 'tsorage']) {
    assert.equal(searchSuggestion('find ' + term, rows), 'find storage');
  }
  assert.equal(searchSuggestion('проверка памтяи?', rows), 'проверка памяти?');
  assert.equal(searchSuggestion('проверка памтяи?', rows.map(it => ({ ...it, snippet: 'Проверка памяти.' }))), 'проверка памяти?');
  assert.equal(searchSuggestion('проверка памтяи?', [rows[0], rows[0]]), null);
});

test('abstain on exact, ambiguous, machine and quoted text or missing evidence', () => {
  for (const q of ['find storage', 'sudo stroage', 'find "stroage"', 'find /stroage', 'node stroage',
    'узел памтяи', 'find Stroage', 'find stroage_1', 'find a.stroage', 'find stroage памтяи', 'stroage']) {
    assert.equal(searchSuggestion(q, rows), null, q);
  }
  assert.equal(searchSuggestion('find stroage', [rows[0], source('three', 'other')]), null);
  assert.equal(searchSuggestion('find stroage', [...rows, source('three', '\uE000stroage\uE001')]), null);
  assert.equal(searchSuggestion('find strage', rows.map(it => ({ ...it, title: 'strange' }))), null);
  assert.equal(searchSuggestion('find stroage', []), null);
  assert.equal(searchSuggestion('find stroage', rows.map(it => ({ ...it, file: 'a.png', title: 'storage', snippet: '' }))), null);
  assert.equal(searchSuggestion('find stroage', [...rows, source('three', 'stroage.')]), null);
  assert.equal(searchSuggestion('find stroage', [...rows, source('three', 'x'.repeat(8193))]), null);
});
