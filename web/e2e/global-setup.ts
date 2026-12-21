// Запуск release zam-server для E2E: bind 0.0.0.0:<порт>, каталог данных в .tmp/e2e,
// адрес страницы — LAN-IP машины. Возвращает функцию остановки (teardown).
import { spawn } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { networkInterfaces } from 'node:os';
import { fileURLToPath } from 'node:url';
import { request } from '@playwright/test';
import { seed, seedCliReport, seedCodeKnowledge, seedCodeMap, seedIdeas, seedJournals, seedReports, type AdminCall } from './seed';
import { seedDocs } from './seed-docs';
import { startMockModel } from './mock-model';
import { seedInternal } from './seed-internal';
import { seedLayout } from './seed-layout';
import { ADMIN_STATE, GUEST_STATE } from './session';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const tmp = `${repo}.tmp/e2e/`;
export const ADMIN_PASSWORD = 'e2e-admin-pass';

// Первый не-loopback IPv4 (частные сети в приоритете); E2E_HOST переопределяет.
function lanIp(): string {
  if (process.env.E2E_HOST) return process.env.E2E_HOST;
  const all = Object.values(networkInterfaces())
    .flat()
    .filter((a) => a && a.family === 'IPv4' && !a.internal)
    .map((a) => a!.address);
  const priv = all.find((ip) => /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(ip));
  const ip = priv ?? all[0];
  if (!ip) throw new Error('нет LAN-адреса IPv4; задайте E2E_HOST');
  return ip;
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const s = createServer();
    s.once('error', reject);
    s.listen(0, '0.0.0.0', () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => resolve(port));
    });
  });
}

async function waitHealth(url: string, alive: () => boolean): Promise<void> {
  const t0 = Date.now();
  while (Date.now() - t0 < 15_000) {
    if (!alive()) throw new Error('zam-server завершился при старте, см. .tmp/e2e/server.log');
    try {
      const r = await fetch(`${url}api/v1/health`);
      if (r.ok) return;
    } catch {
      // ещё не слушает
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`${url}api/v1/health не ответил за 15 с`);
}

export default async function globalSetup(): Promise<() => Promise<void>> {
  const exe = process.env.E2E_SERVER ??
    `${repo}target/release/zam-server${process.platform === 'win32' ? '.exe' : ''}`;
  if (!existsSync(exe)) {
    throw new Error(`нет ${exe}: соберите npm run build и cargo build --release -p zam-server`);
  }
  const data = `${tmp}data${process.env.E2E_ISOLATED ? '-' + process.pid : ''}`;
  process.env.E2E_SERVER_DATA = data;
  rmSync(data, { recursive: true, force: true });
  mkdirSync(tmp, { recursive: true });

  const port = Number(process.env.E2E_PORT) || (await freePort());
  // Окружение без ZAM_* родителя: сборочные и клиентские переменные не влияют на сервер.
  const env: NodeJS.ProcessEnv = Object.fromEntries(
    Object.entries(process.env).filter(([k]) => !k.toUpperCase().startsWith('ZAM_')),
  );
  env.ZAM_ADMIN_PASSWORD = ADMIN_PASSWORD;
  // pdfium для индексации PDF-вложений (M5) — из cargo xtask fetch-deps, как в тестах Rust
  const pdfium = process.platform === 'win32'
    ? `${repo}target/deps/windows-x64/pdfium/pdfium.dll`
    : `${repo}target/deps/linux-x64/pdfium/libpdfium.so`;
  if (existsSync(pdfium)) env.ZAM_DOCS__PDFIUM_DYLIB = pdfium;
  else console.warn(`нет ${pdfium} (cargo xtask fetch-deps): PDF-вложения не индексируются`);
  // Внутренние работы (M7.3 §6.9, решения 65 и 67): подставная модель — на 127.0.0.1 (петлю
  // разрешает администратор); ночная проверка выключена, окно ночи — через 12 ч UTC: ночные работы
  // и ночной прогон не меняют «последний прогон» и журнал отправок посреди сценариев (ручные
  // `POST /check/run` и `POST /works/run` от этого не зависят)
  env.ZAM_WORKS__ALLOW_LOOPBACK = 'true';
  // Уборка (M7.7): записи сценариев свежие — изменение их файлов в первые 24 ч после записи было бы
  // слабым сигналом и кандидата «возможно устарело» не делало; правило проверяют тесты сервера
  env.ZAM_WORKS__STALE_FRESH_HOURS = '0';
  env.ZAM_WORKS__CHECK = 'off';
  // Проверка выпусков на GitHub (M8.9 §4): прогон длиннее 2 мин — без неё сервер пошёл бы на
  // api.github.com
  env.ZAM_UPDATE__CHECK = 'false';
  env.ZAM_WORKS__AT = new Date(Date.now() + 12 * 3_600_000).toISOString().slice(11, 16);
  const mock = await startMockModel();
  const base = `http://${lanIp()}:${port}/`;
  const bind = process.env.E2E_HOST === '127.0.0.1' ? '127.0.0.1' : '0.0.0.0';
  const child = spawn(exe, ['serve', '--bind', `${bind}:${port}`, '--data-dir', data], {
    env,
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  const log = createWriteStream(`${tmp}server.log`);
  try {
    // Журнал сервера без строки с первым токеном; сам токен — для наполнения данными. stderr
    // сервера здесь не терминал: токен приходит файлом (строка ZeroAIMemoryTokenFile=<путь>,
    // стенд Debian 13, L1); строка ZeroAIMemoryToken= — у сборок до этого исправления.
    let rest = '';
    let token = '';
    let tokenFile = '';
    child.stderr!.on('data', (chunk: Buffer) => {
      const lines = (rest + chunk.toString('utf8')).split('\n');
      rest = lines.pop() ?? '';
      for (const l of lines) {
        if (l.startsWith('ZeroAIMemoryToken=')) token = l.slice('ZeroAIMemoryToken='.length).trim();
        else if (l.startsWith('ZeroAIMemoryTokenFile=')) tokenFile = l.slice('ZeroAIMemoryTokenFile='.length).trim();
        else log.write(`${l}\n`);
      }
    });

    await waitHealth(base, () => child.exitCode === null);
    if (!token && tokenFile && existsSync(tokenFile)) {
      token = readFileSync(tokenFile, 'utf8').trim();
      rmSync(tokenFile, { force: true });
    }
    if (!token) throw new Error('сервер не напечатал первый токен администратора');
    const ids = await seed(base, token);
    // один вход на весь прогон (см. session.ts)
    const rc = await request.newContext({ baseURL: base });
    const r = await rc.post('api/v1/auth/login', { data: { login: 'admin', password: ADMIN_PASSWORD } });
    if (!r.ok()) throw new Error(`вход администратора: HTTP ${r.status()}`);
    const { csrf } = (await r.json()) as { csrf: string };
    const admin: AdminCall = async <T>(method: string, path: string, body?: unknown) => {
      const resp = await rc.fetch(`api/v1/${path}`, {
        method,
        headers: { 'X-CSRF-Token': csrf },
        data: body,
      });
      if (!resp.ok()) throw new Error(`${method} ${path}: HTTP ${resp.status()} ${await resp.text()}`);
      return (await resp.json()) as T;
    };
    const journals = await seedJournals(base, token, admin);
    // отчёт настоящим `zam report` — первым в журнале: лента (reports.spec) ждёт полный последним
    const cliReport = seedCliReport(base, token, repo);
    const reports = await seedReports(base, token, ids.media);
    const docs = await seedDocs(base, token);
    // карта кода решения E2E (M5.6): REST как у `zam code sync`, синтетические символы
    await seedCodeMap(base, token);
    const code = await seedCodeKnowledge(base, token);
    // журнал «Идеи» (M5.7): своё общее решение, идеи человека и агента, вопрос-предложение, Knowledge;
    // разборы агента (M6.5): отклонённая, возвращённая, в плане с историей
    const ideas = await seedIdeas(base, token, admin);
    // страницы M7.3: записи Vault подключения модели, кандидат в Rules для окон форм
    const internal = await seedInternal(base, token, mock.url);
    // аудит вёрстки (M7.7, задача 1б): решение и пользователь с длинными неразрывными строками
    await seedLayout(base, token, admin);
    const state = await rc.storageState();
    const origins = [{ origin: new URL(base).origin, localStorage: [
      { name: 'zero.appearance.v1', value: JSON.stringify({language:'ru'}) }
    ] }];
    writeFileSync(ADMIN_STATE, JSON.stringify({ ...state, origins }));
    writeFileSync(GUEST_STATE, JSON.stringify({ cookies: [], origins }));
    await rc.dispose();
    process.env.E2E_BASE_URL = base;
    process.env.E2E_ADMIN_PASSWORD = ADMIN_PASSWORD;
    process.env.E2E_NOTE_MEDIA = ids.media;
    process.env.E2E_NOTE_SECOND = ids.second;
    process.env.E2E_NOTE_ELK = ids.elk;
    process.env.E2E_NOTE_DOCS = docs.docs;
    process.env.E2E_NOTE_ATTACH = docs.attach;
    process.env.E2E_NOTE_BOMB = docs.bomb;
    // обход узких экранов (M7.2, mobile-pages.ts): широкая таблица и код, адреса просмотрщиков
    process.env.E2E_NOTE_WIDE = docs.wide;
    process.env.E2E_PDF_SHA = docs.sha.pdf;
    process.env.E2E_DOCX_SHA = docs.sha.docx;
    process.env.E2E_XLSX_SHA = docs.sha.xlsx;
    process.env.E2E_PPTX_SHA = docs.sha.pptx;
    // токен администратора — для правок «из другого места» в сценариях конфликта
    process.env.E2E_ADMIN_TOKEN = token;
    process.env.E2E_INSIGHT_OLD = journals.oldInsight;
    process.env.E2E_INSIGHT_HYP = journals.hypothesis;
    process.env.E2E_CHANGELOG_DOCS = journals.changelogDocs;
    process.env.E2E_MEMBER_ID = journals.memberId;
    process.env.E2E_MEMBER_TOKEN = journals.memberToken;
    process.env.E2E_GUEST_TOKEN = journals.guestToken;
    process.env.E2E_REPORT_FULL = reports.full;
    process.env.E2E_REPORT_PRINT = reports.print;
    process.env.E2E_REPORT_PERF = reports.perf;
    process.env.E2E_REPORT_TRASH = reports.trash;
    process.env.E2E_REPORT_DUP = reports.dup;
    process.env.E2E_REPORT_TASK = reports.task;
    process.env.E2E_REPORT_CLI = cliReport;
    process.env.E2E_CODE_NOTE = code.note;
    process.env.E2E_CODE_TASK = code.task;
    process.env.E2E_CODE_BOTH = code.both;
    process.env.E2E_IDEA_HUMAN = ideas.human;
    process.env.E2E_IDEA_AGENT = ideas.agent;
    process.env.E2E_IDEA_PROPOSED = ideas.proposed;
    process.env.E2E_IDEA_QUESTION = ideas.question;
    process.env.E2E_IDEA_KNOWLEDGE = ideas.knowledge;
    process.env.E2E_IDEA_PLANNED = ideas.planned;
    process.env.E2E_IDEA_PLAN_TASK = ideas.planTask;
    process.env.E2E_IDEA_RETURNED = ideas.returned;
    process.env.E2E_IDEA_DECLINED = ideas.declined;
    process.env.E2E_IDEA_BASIS_TASK = ideas.basisTask;
    process.env.E2E_MOCK_MODEL = mock.url;
    process.env.E2E_VAULT_LAN = internal.vaultLan;
    process.env.E2E_VAULT_EXT = internal.vaultExt;
    process.env.E2E_VAULT_MOVE = internal.vaultMove;
    process.env.E2E_PROPOSAL_FORMS = internal.proposalForms;
  } catch (e) {
    child.kill();
    log.end();
    await mock.close();
    throw e;
  }

  return async () => {
    if (child.exitCode === null) {
      child.kill();
      await new Promise((r) => child.once('exit', r));
    }
    log.end();
    await mock.close();
  };
}
