// Both locale graphs must fit the same limits. Measure the shared selector,
// appearance controls and PDF worker once, then each translated chunk separately.
import { readFileSync } from 'node:fs';

const budgets = JSON.parse(readFileSync(new URL('.size-limit.json', import.meta.url), 'utf8'));
export default budgets.flatMap(rule => {
  const paths = [rule.path].flat();
  if (!paths.every(path => path.startsWith('dist/assets/') && path.includes('*'))) return [rule];
  const ru = paths.map(path => path.replace('dist/assets/', 'dist/assets/ru/assets/'));
  return [
    { ...rule, name: 'en · ' + rule.name },
    { ...rule, name: 'ru · ' + rule.name, path: ru }
  ];
});
