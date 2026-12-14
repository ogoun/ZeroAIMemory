<script lang="ts">
  // «Предложения» (#/proposals[/<o:id>]; ленивый чанк): предложения человеку — решает только он.
  // Вкладки «Правила» и «Уборка» (M7.5, спецификация §8.8 п. 1: фильтр по типу, число открытых у
  // каждой — кэш `proposals/counts`; вкладка по умолчанию — «Правила», если там есть открытые или в
  // уборке их нет). Список и карточка — `JournalSplit` (§5.1 п. 5): рядом в широкой области,
  // карточка вместо списка в узкой; ряд решения — под шапкой (правило Г §6.14).
  // M7.7 (§13.3, решения 184–189) — рабочее место разбора:
  // - проект рядом с записью (имя решения, Knowledge — `spaceLabels`) в строке списка и карточке,
  //   фильтр «Проект» у каждой вкладки;
  // - кнопки решения — глагол операции и вид записи («Отозвать ловушку» / «Не отзывать»,
  //   «Отправить сбой на пересмотр» / «Запись верна»), под каждой — строка последствий; «Запись
  //   верна» у «возможно устарело» подтверждает ссылки на файлы; окна — тем же языком
  //   (`decisionButtons`, `ruleButtons` — `lib/tidyCard.ts`);
  // - после решения в «ждут решения» карточка закрывается, фокус — на следующую строку, вверху
  //   списка — строка статуса «Отклонено: «…»»; в других фильтрах — карточка с новым статусом;
  // - карточка уборки: почему отобрано (файлы, когда записано и изменено, причина, показы), суть
  //   каждой записи (проект, вид, надёжность, первые строки, полный текст по раскрытию) и действия
  //   с ней (`RecordTools`: «Открыть запись», «Дописать», «Связать с…», «Сменить надёжность» /
  //   «Подтвердить гипотезу», «Триггеры»), связанные записи — одним щелчком «уточняет / связана с
  //   / опровергает»; после действия — строка статуса в карточке, предложение остаётся открытым;
  // - кандидат в Rules: источник (проект, вид, дата, цитата), правила, с которыми он пересекается
  //   («Дописать в «<правило>»» / «Не добавлять: уже покрыто»), «~N токенов в каждой сессии».
  // - «Объяснить» (§13.4, решение 187) — отдельный блок под рядом решения (`ExplainBlock`):
  //   объяснение карточки моделью или агентом, сохранённое — без обращения, «Объяснить заново».
  // M9.1 (правила проекта §10.2; признак `project_rules`): цель кандидата — «Общие (Rules)» или
  // «Проект «<имя>»» в строке списка и карточке, адрес правила и тексты — по цели (`rules:/…` или
  // `solution:/rules/…`), поле «Куда» в окне принятия — сменить цель (свои решения), ссылки на
  // заметки — в пространство цели.
  // Числа «Предложения N» шапки и «кандидаты: N» дерева перечитываются сами (`changesCounts`).
  import { tick } from 'svelte';
  import CertaintyBadge from '../components/CertaintyBadge.svelte';
  import DiffView from '../components/DiffView.svelte';
  import ExplainBlock from '../components/ExplainBlock.svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import JournalSplit from '../components/JournalSplit.svelte';
  import LazyFail from '../components/LazyFail.svelte';
  import RecordTools from '../components/RecordTools.svelte';
  import StatusTabs from '../components/StatusTabs.svelte';
  import { ApiError, createEdge, errorText, getEntry, getNode, type Certainty, type Me, type Space } from '../lib/api';
  import { proposalCounts } from '../lib/counts.svelte';
  import { hasFeature } from '../lib/features.svelte';
  import { projectRuleRel, ruleAddress, ruleTargetLabel, type RuleScope } from '../lib/projectRules';
  import { focusNow } from '../lib/focus';
  import { isDirty } from '../lib/formDraft';
  import { STATUS_TEXT } from '../lib/journals';
  import {
    edgeRef,
    fileLabel,
    kindNoun,
    linkTypeText,
    mergeSuggestions,
    proofsOf,
    staleFact,
    whyText,
    type LinkSuggestion,
  } from '../lib/recordTools';
  import { go, href } from '../lib/router';
  import { canWrite } from '../lib/spaceAccess.svelte';
  import { spaceLabel, spaceLabelOf } from '../lib/spaceNames';
  import { localTime } from '../lib/time';
  import {
    CANDIDATE_NOTE,
    applyBody,
    applyForm,
    appliedText,
    conflictText,
    decideState,
    decidedLine,
    decisionButtons,
    humanDecisionText,
    mergeDiff,
    opShort,
    opText,
    ruleButtons,
    signalText,
    tidyTitle,
    type RecordFacts,
    type TidyFields,
    type TidyRecord,
  } from '../lib/tidyCard';
  import {
    acceptProposal,
    applyTidy,
    declineProposal,
    getProposal,
    listProposals,
    ownSolutions,
    refRoute,
    spaceLabels,
    type Proposal,
    type ProposalCard,
    type RuleOverlap,
  } from '../lib/worksApi';
  import { PROPOSAL_STATUS_TEXT, proposalAuthorText, rulesTokensText } from '../lib/worksText';

  let { me, proposal, onexpired }: { me: Me; proposal: string | null; onexpired: () => void } = $props();

  type Tab = Proposal['type'];
  type Item = Proposal & Partial<TidyFields> & { source_space?: string | null };
  type Card = ProposalCard & Partial<TidyFields> & { source_space?: string | null };

  /** Поля уборки карточки или строки (у `tidy` сервер отдаёт их всегда). */
  const tidyOf = (x: Item): TidyFields => ({
    status: x.status,
    candidate: x.candidate ?? '',
    signals: x.signals ?? [],
    records: x.records ?? [],
    ops: x.ops ?? [],
    op: x.op ?? null,
    stale: x.stale ?? false,
    related: x.related ?? [],
    record_facts: x.record_facts ?? null,
  });

  // ---- пространства по-человечески (решение 184) ----
  let labels = $state<Map<string, string>>(new Map());
  /** Свои решения — цели поля «Куда» окна принятия (M9.1 §10.2). */
  let mine = $state<Space[]>([]);
  let spacesError = $state('');
  $effect(() => {
    const u = me.user_id;
    spaceLabels(u)
      .then((m) => {
        if (u === me.user_id) labels = m;
      })
      .catch(() => {
        // имя проекта — подсказка: без реестра строка показывает ссылку
      });
    // тот же запрос `GET /spaces` (кэш `worksApi`); сбой виден у цели принятия, не исчезает молча
    ownSolutions(u)
      .then((l) => {
        if (u === me.user_id) mine = l;
      })
      .catch((e) => (spacesError = errorText(e)));
  });
  /** Проект предложения: пространство основной записи уборки или источника кандидата в Rules. */
  const projectOf = (x: Item): string => (x.type === 'tidy' ? (x.records?.[0]?.space ?? '') : (x.source_space ?? '')) || '';
  const projectName = (id: string | null | undefined): string => spaceLabelOf(labels, id);
  /** Право записи сессии в пространстве записи (реестр прав, M7.7 §13.6; его наполняет и чтение
   * пространств этой страницы — `spaceLabels`): без него кнопок решения и действий записи нет. */
  const writableIn = (space: string | null | undefined): boolean => !!space && canWrite(me.user_id, space);

  // ---- цель кандидата в правила (M9.1, правила проекта §10.2) ----
  /** Сервер с правилами проекта: цель видна и меняется. */
  let projectsOn = $derived(hasFeature('project_rules'));
  /** Цель предложения: `project` — каталог `rules/` решения `solution`; прежние предложения и
   * старый сервер — `all`. */
  const scopeOf = (x: Proposal): RuleScope => (x.scope === 'project' && x.solution ? 'project' : 'all');
  /** Цель предложения значением поля «Куда»: `all` или GUID решения (строчными — как варианты). */
  const ownTarget = (x: Proposal): string => (scopeOf(x) === 'project' ? x.solution!.toLowerCase() : 'all');
  /** Пространство цели в адресе страницы: `rules` или GUID решения. */
  const targetSpace = (x: Proposal): string => (scopeOf(x) === 'project' ? x.solution! : 'rules');
  /** Цель словами; имя проекта — по пространству цели (нет в реестре — GUID). */
  const targetLabel = (x: Proposal): string => ruleTargetLabel(scopeOf(x), projectName(x.space) || x.solution || '');
  /** Адрес правила кандидата (`path` — путь правила цели): `rules:/…` или `solution:/rules/…`. */
  const addrOf = (x: Proposal, path = x.path): string => ruleAddress(scopeOf(x), path);

  // ---- вкладки «Правила» и «Уборка» ----
  /** Открытые предложения по типам (кэш шапки и дерева). */
  let pc = $derived(proposalCounts.get(me.user_id, 'rules'));
  /** Выбранная вкладка; `null` — по числам открытых, когда они придут. */
  let picked = $state<Tab | null>(null);
  let tab = $derived<Tab>(picked ?? (pc && !pc.rules && pc.tidy ? 'tidy' : pc && !pc.rules && pc.team ? 'team' : 'rule'));
  /** Существительное числа во вкладке: «Уборка, 3 открытых». */
  const OPEN_FORMS = ['открытое', 'открытых', 'открытых'] as const;
  let tabs = $derived([
    { id: 'rule', title: 'Правила', count: pc?.rules },
    { id: 'tidy', title: 'Уборка', count: pc ? (pc.tidy ?? 0) : undefined },
    { id: 'team', title: 'Команде', count: pc ? (pc.team ?? 0) : undefined },
  ]);

  function selectTab(t: Tab) {
    picked = t;
    listStatus = '';
    // карточка другого типа закрывается: список и карточка — одной вкладки
    if (card && card.type !== t) go({ name: 'proposals', proposal: null });
  }

  let items = $state<Item[]>([]);
  let loaded = $state(false);
  let error = $state('');
  let filters = $state<Record<Tab, '' | Proposal['status']>>({ rule: 'proposed', tidy: 'proposed', team: 'proposed' });
  /** Фильтр «Проект» вкладки: id пространства, '' — все. */
  let projects = $state<Record<Tab, string>>({ rule: '', tidy: '', team: '' });
  let card = $state<Card | null>(null);
  let cardError = $state('');
  /** Итог решения в карточке (в фильтрах, кроме «ждут решения»); у принятия кандидата в правила —
   * ссылка на заметку (адрес и пространство цели), у уборки — ссылка на результат операции. */
  let decided = $state<{ text: string; note?: { id: string; addr: string; space: string }; ref?: string } | null>(null);
  let actionError = $state('');
  /** Строка статуса над списком после решения (решение 186). */
  let listStatus = $state('');
  /** Итог действия с записью на рабочем месте (решение 189): предложение остаётся открытым. */
  let toolNotice = $state('');

  /** Варианты фильтра «Проект»: пространства загруженных предложений, по имени. */
  let projectOptions = $derived.by(() => {
    const ids = [...new Set(items.map(projectOf).filter(Boolean))];
    return ids.map((id) => ({ id, name: projectName(id) || id })).sort((a, b) => a.name.localeCompare(b.name, 'ru'));
  });
  let visible = $derived(items.filter((x) => !projects[tab] || projectOf(x) === projects[tab]));

  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  let lseq = 0;
  async function loadList() {
    const my = ++lseq;
    const t = tab;
    error = '';
    try {
      const r = await listProposals(t, filters[t] || undefined);
      if (my !== lseq) return;
      items = r.proposals;
      loaded = true;
    } catch (e) {
      if (my !== lseq) return;
      if (expired(e)) return;
      error = errorText(e);
    }
  }

  $effect(() => {
    void tab;
    void filters[tab];
    loaded = false;
    void loadList();
  });

  let cseq = 0;
  async function loadCard(id: string | null, keepNote = false) {
    const my = ++cseq;
    cardError = '';
    actionError = '';
    if (!keepNote) {
      decided = null;
      toolNotice = '';
    }
    sources = {};
    bodiesFull = {};
    if (!id) {
      card = null;
      return;
    }
    try {
      const c = await getProposal(id);
      if (my !== cseq) return;
      card = c;
      // открытая по адресу карточка — вкладка её типа
      if (c.type !== tab) picked = c.type;
      void loadBodies(c);
    } catch (e) {
      if (my !== cseq) return;
      if (expired(e)) return;
      card = null;
      cardError = e instanceof ApiError && e.status === 404 ? `Предложения ${id} нет.` : errorText(e);
    }
  }

  $effect(() => {
    const id = proposal;
    void loadCard(id);
  });

  const select = (id: string) => {
    listStatus = '';
    go({ name: 'proposals', proposal: proposal === id ? null : id });
  };

  // ---- после решения (решение 186) ----
  /** Куда фокус после окна решения: строка списка (`row:<id>`), строка статуса списка или итог в
   * карточке. */
  let focusAfter: string = 'card';

  /** Решение принято: в «ждут решения» карточка закрывается, фокус — на следующую строку (нет —
   * на предыдущую, нет — на строку статуса), вверху списка — `line`; в других фильтрах — карточка
   * с новым статусом и итогом `inCard`. */
  async function afterDecision(id: string, line: string, inCard: typeof decided) {
    if (filters[tab] !== 'proposed') {
      focusAfter = 'card';
      decided = inCard;
      await Promise.all([loadCard(id, true), loadList()]);
      return;
    }
    const vis = visible;
    const i = vis.findIndex((x) => x.id === id);
    const near = vis[i + 1]?.id ?? vis[i - 1]?.id ?? null;
    listStatus = line;
    focusAfter = near ? `row:${near}` : 'status';
    card = null;
    cardError = '';
    go({ name: 'proposals', proposal: null }, { replace: true });
    await loadList();
    await tick();
    // раскладка без карточки перестраивает колонку списка: фокус — явно, после перестройки
    const el = refocusDecided();
    if (el instanceof HTMLElement) focusNow(el);
  }

  /** Фокус после окна решения (`FormDialog.refocus`). */
  function refocusDecided(): Element | null {
    if (focusAfter.startsWith('row:')) {
      const id = focusAfter.slice(4);
      return document.querySelector(`li[data-proposal="${CSS.escape(id)}"] button.title`) ?? document.querySelector('[data-testid="proposals-status"]');
    }
    if (focusAfter === 'status') return document.querySelector('[data-testid="proposals-status"]');
    return document.querySelector('[data-testid="proposal-decided"]');
  }

  async function teamDone(c: Card, state: string, result: string | null) {
    const text = state === 'published' ? 'Отправлено команде: запись опубликована.' : state === 'review' ? 'Отправлено модератору команды.' : 'Предложение команде отклонено.';
    await afterDecision(c.id, text, { text, ref: result ?? undefined });
  }

  // ---- основание кандидата в Rules и полные тексты записей уборки: по запросу ----
  let sources = $state<Record<string, { text?: string; error?: string }>>({});
  async function loadSource(ref: string) {
    if (sources[ref]) return;
    sources[ref] = {};
    try {
      const [letter, id] = ref.split(':');
      const text = letter === 'n' ? ((await getNode(me.user_id, id)).content ?? '') : (await getEntry(me.user_id, id)).body;
      sources[ref] = { text: text || '(текста нет)' };
    } catch (e) {
      if (expired(e)) return;
      sources[ref] = { error: errorText(e) };
    }
  }
  let bodiesFull = $state<Record<string, { text?: string; error?: string }>>({});
  async function loadFull(ref: string) {
    if (bodiesFull[ref]) return;
    bodiesFull[ref] = {};
    try {
      bodiesFull[ref] = { text: (await getEntry(me.user_id, ref.replace(/^[a-z]:/, ''))).body || '(текста нет)' };
    } catch (e) {
      if (expired(e)) return;
      bodiesFull[ref] = { error: errorText(e) };
    }
  }

  async function openRef(ref: string) {
    actionError = '';
    try {
      const r = await refRoute(me.user_id, ref);
      if (r) go(r);
      else actionError = `Запись ${ref} недоступна: удалена или вне ваших пространств.`;
    } catch (e) {
      if (expired(e)) return;
      actionError = `Запись ${ref}: ${errorText(e)}`;
    }
  }

  // ---- уборка: полные тексты записей `merge` для диффа (не загрузились — L1 предложения) ----
  let bodies = $state<Record<string, string | undefined>>({});
  let bseq = 0;
  async function loadBodies(c: Card) {
    const my = ++bseq;
    bodies = {};
    if (c.type !== 'tidy' || c.op?.op !== 'merge') return;
    const refs = [c.op.keep, c.op.drop].filter((r): r is string => !!r);
    await Promise.all(
      refs.map(async (ref) => {
        try {
          const e = await getEntry(me.user_id, ref.replace(/^[a-z]:/, ''));
          if (my === bseq) bodies[ref] = e.body;
        } catch (e) {
          expired(e);
        }
      }),
    );
  }

  let tidy = $derived(card?.type === 'tidy' ? tidyOf(card) : null);
  let decision = $derived(tidy ? decideState(tidy) : null);
  let buttons = $derived(tidy ? decisionButtons(tidy) : null);
  let human = $derived(tidy ? humanDecisionText(tidy) : '');
  let diff = $derived(tidy ? mergeDiff(tidy, bodies) : null);

  /** Факты записи карточки по ссылке. */
  const factsOf = (ref: string): RecordFacts | null => tidy?.record_facts?.find((f) => f.ref === ref) ?? null;
  /** Проект записи: из фактов (имя и вид), иначе по реестру. */
  function recordProject(r: TidyRecord): string {
    const f = factsOf(r.ref);
    if (f?.space_kind) return spaceLabel({ id: f.space, kind: f.space_kind, name: f.space_name });
    return projectName(r.space);
  }

  /** Подсказки связей записи `r` (решение 189): связанные по связям и тем же файлам (живые факты),
   * которые видел исполнитель, и вторая запись кандидата. */
  function suggestionsOf(r: TidyRecord): LinkSuggestion[] {
    const t = tidy;
    if (!t) return [];
    const live: LinkSuggestion[] = (factsOf(r.ref)?.related ?? []).map((x) => ({
      ref: x.ref,
      title: x.title,
      space: spaceLabel({ id: x.space, kind: x.space_kind, name: x.space_name }),
      kind: x.kind,
      insight_kind: x.insight_kind,
      certainty: x.certainty,
      created_at: x.created_at,
      why: x.why,
    }));
    const named: LinkSuggestion[] = (t.related ?? []).map((x) => ({
      ref: x.ref,
      title: x.title,
      space: projectName(x.space),
      kind: x.kind,
      insight_kind: x.insight_kind,
      certainty: x.certainty,
      created_at: x.created_at,
      why: ['named'],
    }));
    const pair: LinkSuggestion[] = (t.records ?? []).map((x) => ({
      ref: x.ref,
      title: x.title,
      space: projectName(x.space),
      kind: x.kind,
      insight_kind: x.insight_kind,
      certainty: x.certainty,
      created_at: x.created_at,
      why: ['pair'],
    }));
    return mergeSuggestions(r.ref, [live, named, pair]);
  }

  /** Связь из подсказки одним щелчком (решение 189): «S уточняет R», «R связана с S», «S опровергает
   * R» — от имени человека; итог — строкой в карточке, предложение остаётся открытым. */
  const QUICK: { type: string; text: string }[] = [
    { type: 'derived_from', text: 'уточняет' },
    { type: 'relates_to', text: 'связана с' },
    { type: 'contradicts', text: 'опровергает' },
  ];
  async function quickLink(r: TidyRecord, s: LinkSuggestion, type: string) {
    actionError = '';
    // «уточняет» и «опровергает» — связанная запись о записи кандидата; «связана с» — наоборот
    const [src, dst] = type === 'relates_to' ? [r.ref, s.ref] : [s.ref, r.ref];
    try {
      await createEdge(me.user_id, edgeRef(src), type, edgeRef(dst));
    } catch (e) {
      if (expired(e)) return;
      actionError = `Связь не создана: ${errorText(e)}`;
      return;
    }
    const [a, b] = type === 'relates_to' ? [r.title, s.title] : [s.title, r.title];
    await toolDone(`Связано: «${a}» ${linkTypeText(type)} «${b}».`);
  }

  /** Действие с записью на рабочем месте сделано: итог строкой, карточка и список перечитаны,
   * предложение остаётся открытым (решение 189). */
  async function toolDone(msg: string) {
    const c = card;
    toolNotice = msg;
    if (!c) return;
    await Promise.all([loadCard(c.id, true), loadList()]);
  }

  // ---- «Объяснить» (§13.4): новое состояние — в карточку, статус агента — перечитать ----
  function explainChanged(id: string, s: NonNullable<Card['explain']>) {
    if (card && card.id === id) card.explain = s;
  }
  const reloadCard = () => {
    if (card) void loadCard(card.id, true);
  };
  /** Кнопки кандидата в правила для объяснения: решение и «Дописать в» / «уже покрыто» (тексты — по
   * цели). */
  const ruleExplainButtons = (c: Card) => [
    rule?.add,
    rule?.decline,
    ...(c.overlap ?? []).flatMap((o) => [
      { label: `Дописать в «${o.path}»`, consequence: `текст кандидата допишется в конец правила ${addrOf(c, o.path)}` },
      { label: 'Не добавлять: уже покрыто', consequence: rule?.decline.consequence ?? '' },
    ]),
  ];

  // ---- кандидат в правила: «Добавить в Rules» / «Добавить в правила проекта» и «Дописать в
  // «<правило>»» (окно формы) ----
  let acceptOpen = $state(false);
  /** `null` — новая заметка; иначе — дописать к правилу. */
  let appendTo = $state<RuleOverlap | null>(null);
  let aPath = $state('');
  let aContent = $state('');
  /** Поле «Куда» (M9.1 §10.2): `all` или GUID своего решения; по умолчанию — цель предложения. */
  let aTarget = $state('all');
  let aScope = $derived<RuleScope>(aTarget === 'all' ? 'all' : 'project');
  let aBase: Record<string, unknown> = {};
  const aDirty = () => acceptOpen && isDirty({ path: aPath, content: aContent, target: aTarget }, aBase);
  let rule = $derived(
    card && card.type === 'rule'
      ? ruleButtons(card.rules_tokens ? card.rules_tokens.after - card.rules_tokens.now : null, scopeOf(card), projectName(card.space) || card.solution || '')
      : null,
  );
  /** Варианты «Куда»: общие и свои решения; цель предложения — среди них всегда (реестр не
   * загрузился — без неё поле молча сменило бы цель). */
  let targets = $derived.by(() => {
    const out = [{ v: 'all', t: 'Общие (Rules) — для всех проектов' }];
    for (const s of mine) if (s.agent_solution_id) out.push({ v: s.agent_solution_id.toLowerCase(), t: ruleTargetLabel('project', s.name) });
    const c = card;
    if (c && scopeOf(c) === 'project' && !out.some((o) => o.v === ownTarget(c))) out.push({ v: ownTarget(c), t: targetLabel(c) });
    return out;
  });

  function openAccept(to: RuleOverlap | null = null) {
    const c = card;
    if (!c) return;
    appendTo = to;
    aPath = c.path;
    aContent = c.content;
    aTarget = ownTarget(c);
    aBase = { path: aPath, content: aContent, target: aTarget };
    acceptOpen = true;
  }

  async function accept() {
    const c = card;
    if (!c) return;
    const to = appendTo;
    const scope = aScope;
    // префикс адреса цели в поле — не часть пути правила
    const path = aPath.trim().replace(scope === 'all' ? /^rules:\/*/ : /^solution:\/*rules\//, '');
    const content = aContent.trim();
    if (!to && !path) throw new Error(`Укажите путь ${scope === 'all' ? 'заметки в Rules' : 'правила проекта'}.`);
    if (!content) throw new Error('Текст правила пуст.');
    const edit: Parameters<typeof acceptProposal>[1] = {};
    if (to) edit.append_to = to.node;
    else if (path !== c.path) edit.path = path;
    if (content !== c.content.trim()) edit.content = content;
    // смена цели (§8.5): `scope` и у проекта — его GUID; «Дописать» — только в цели предложения
    if (!to && aTarget !== ownTarget(c)) {
      edit.scope = scope;
      if (scope === 'project') edit.solution = aTarget;
    }
    let r;
    try {
      r = await acceptProposal(c.id, edit);
    } catch (e) {
      if (expired(e)) return;
      throw new Error(errorText(e));
    }
    acceptOpen = false;
    // путь узла правила проекта — `rules/<путь>`: адрес — по пути правила
    const rel = (scope === 'project' ? projectRuleRel(r.note.path ?? '') : r.note.path) || (to ? to.path : path);
    const addr = ruleAddress(scope, rel);
    const where = scope === 'all' ? 'Rules' : 'правила проекта';
    await afterDecision(c.id, to ? `Дописано в правило ${addr}.` : `Добавлено в ${where}: ${addr}.`, {
      text: to ? 'Дописано в правило — ' : `Добавлено в ${where}: заметка создана — `,
      note: { id: r.note.id, addr, space: scope === 'all' ? 'rules' : aTarget },
    });
  }

  // ---- «Применить» предложение уборки ----
  let applyOpen = $state(false);
  let tText = $state('');
  let form = $derived(tidy ? applyForm(tidy) : null);
  /** Отказ 409 (`stale`, `not_open`): отправить снова нельзя, набранное цело; карточка
   * перечитывается после закрытия окна (кнопка, открывшая его, уходит вместе с рядом решения). */
  let blocked = $state(false);
  let dialogDiff = $derived(tidy && form?.kind === 'text' ? mergeDiff(tidy, bodies, tText) : null);

  function openApply() {
    if (!form) return;
    tText = form.initial;
    blocked = false;
    applyOpen = true;
  }

  async function apply() {
    const c = card;
    if (!c || !form || !tidy || !buttons) return;
    const body = { ...applyBody(form, tText), ...(buttons.applyVerify ? { verify_refs: true } : {}) };
    let r;
    try {
      r = await applyTidy(c.id, body);
    } catch (e) {
      if (expired(e)) return;
      if (e instanceof ApiError && e.status === 409) {
        const t = conflictText(e.problem?.code, e.problem?.status);
        if (t) {
          blocked = true;
          throw new Error(t);
        }
      }
      throw new Error(errorText(e));
    }
    applyOpen = false;
    const t = tidy;
    await afterDecision(c.id, decidedLine(t, 'apply'), {
      text: appliedText(t.op, body.text !== undefined, r.warnings ?? []),
      ref: r.result,
    });
  }

  async function closeApply() {
    applyOpen = false;
    if (!blocked || !card) return;
    blocked = false;
    // предложение уже устарело или решено: карточка — с объяснением на месте ряда решения
    await Promise.all([loadCard(card.id), loadList()]);
    await tick();
    const why = document.querySelector<HTMLElement>('[data-testid="tidy-stale"]') ?? document.querySelector<HTMLElement>('[data-testid="proposal-decided"]');
    if (why) focusNow(why);
  }

  // ---- отказ: «Не отзывать», «Запись верна», «Не добавлять» (окно с причиной по желанию) ----
  let declineOpen = $state(false);
  let dNote = $state('');
  let dInitial = '';

  function openDecline(note = '') {
    dNote = note;
    dInitial = note;
    declineOpen = true;
  }

  async function decline() {
    const c = card;
    if (!c) return;
    const verify = c.type === 'tidy' && !!buttons?.decline.verify;
    try {
      await declineProposal(c.id, dNote.trim() || undefined, verify);
    } catch (e) {
      if (expired(e)) return;
      throw new Error(errorText(e));
    }
    declineOpen = false;
    const line = c.type === 'tidy' && tidy ? decidedLine(tidy, 'decline', verify) : `Не добавлено: ${addrOf(c)}.`;
    await afterDecision(c.id, line, {
      text:
        c.type === 'tidy'
          ? verify
            ? 'Запись верна: ссылки на файлы подтверждены, предложение закрыто.'
            : 'Предложение отклонено: кандидат по этим записям больше не предлагается.'
          : 'Кандидат отклонён: его источник больше не предлагается.',
    });
  }

  let contentEdited = $derived(!!card && aContent.trim() !== card.content.trim());
  /** Заметка правила в пространстве цели (M9.1 §10.2): `rules` или GUID решения. */
  const noteHref = (id: string, space: string) => href({ name: 'node', user: me.user_id, space, node: id, anchor: null });
  const refId = (r: string | null) => (r ?? '').replace(/^n:/, '');
  const statusText = (s: string) => PROPOSAL_STATUS_TEXT[s] ?? s;
  /** Первая непустая строка текста — превью кандидата в списке. */
  const firstLine = (t: string) => t.split('\n').find((l) => l.trim()) ?? '';
  /** Вид записи кандидата по-человечески: «ловушка», «термин». */
  const kindText = (r: { kind?: string; insight_kind?: string | null }) => kindNoun(r);
  const RECORD_STATUS: Record<string, string> = { revisit: 'на пересмотре', superseded: 'замещена', retracted: 'отозвана' };
  /** Сигналы карточки: факты файлов и время записи показаны в записях — здесь без них. */
  const SIGNALS_IN_RECORDS = new Set(['stale_file', 'recorded_at', 'stale_refs']);
  const OVERLAP_REASON: Record<string, string> = { title: 'тот же заголовок', vector: 'похоже по смыслу', words: 'общие слова' };
  const overlapText = (o: RuleOverlap) => `${OVERLAP_REASON[o.reason] ?? o.reason}${o.score != null ? ` (${o.score.toFixed(2).replace('.', ',')})` : ''}`;
</script>

<section class="panel proposals-page" aria-labelledby="proposals-h">
  <h2 id="proposals-h">Предложения</h2>
  <StatusTabs label="Тип предложений" tabs={[...tabs]} selected={tab} onselect={(id) => selectTab(id as Tab)} noun={OPEN_FORMS}>
    {#if tab === 'rule'}
      <p class="muted small intro">
        Кандидаты в Rules — правила, которые агент или подключённая модель предлагают в Rules: поведение для всех проектов
        агента. Rules приходят агенту в каждой сессии, поэтому кандидата принимает или отклоняет только человек; заметка Rules
        создаётся от вашего имени, происхождение — в её истории.
      </p>
    {:else if tab === 'tidy'}
      <p class="muted small intro">
        Уборка памяти: ночью сервер находит в ваших решениях и Knowledge почти-дубли, противоречия, устаревшие и шумные записи
        и записи, которых не находят пробы, а агент или подключённая модель предлагает для каждой одну операцию. Само ничего не
        меняется: операцию выполняете вы — от вашего имени на текущей ревизии записи, история остаётся, удаления нет.
      </p>
    {:else}
      <p class="muted small intro">Предложения записей и заметок в общую память команды. Публикацию подтверждает владелец источника; противоречия и выбранные настройками записи дополнительно рассматривает модератор.</p>
    {/if}
    {#if error}<p class="error" role="alert">Не удалось получить предложения: {error}</p>{/if}

    <JournalSplit
      open={card !== null || cardError !== ''}
      back={{ href: href({ name: 'proposals', proposal: null }), label: 'Предложения' }}
      entry={card?.id ?? (cardError ? proposal : null)}
      onclose={() => {
        card = null;
        cardError = '';
      }}
    >
      {#snippet list()}
        <div class="row filters">
          <label class="row">
            Показать
            <select bind:value={filters[tab]} aria-label={tab === 'rule' ? 'Статус кандидатов' : 'Статус предложений уборки'}>
              <option value="proposed">ждут решения</option>
              <option value="accepted">{tab === 'rule' ? 'принятые' : 'применённые'}</option>
              <option value="declined">отклонённые</option>
              {#if tab === 'tidy'}<option value="stale">устаревшие</option>{/if}
              <option value="">все</option>
            </select>
          </label>
          {#if projectOptions.length > 1 || projects[tab]}
            <label class="row">
              Проект
              <select bind:value={projects[tab]} aria-label="Проект">
                <option value="">все</option>
                {#each projectOptions as o (o.id)}<option value={o.id}>{o.name}</option>{/each}
              </select>
            </label>
          {/if}
        </div>
        <p class="status-line" role="status" tabindex="-1" data-testid="proposals-status">{listStatus}</p>
        {#if loaded && !visible.length}
          <p class="muted">
            {#if tab === 'rule'}{filters.rule === 'proposed' ? 'Кандидатов, ждущих решения, нет.' : 'Кандидатов нет.'}
            {:else if tab === 'team'}{filters.team === 'proposed' ? 'Предложений команде, ждущих решения, нет.' : 'Предложений команде нет.'}
            {:else}{filters.tidy === 'proposed' ? 'Предложений уборки, ждущих решения, нет.' : 'Предложений уборки нет.'}{/if}
          </p>
        {:else if !loaded && !error}
          <p class="muted">Загрузка…</p>
        {/if}
        <ul class="plist" aria-label={tab === 'rule' ? 'Кандидаты' : 'Предложения уборки'}>
          {#each visible as p (p.id)}
            {@const project = projectName(projectOf(p))}
            <li class:selected={p.id === proposal} data-entry={p.id} data-proposal={p.id}>
              {#if p.type === 'tidy'}
                {@const t = tidyOf(p)}
                <button type="button" class="title" onclick={() => select(p.id)}>{tidyTitle(t)}</button>
                <div class="muted small preview" title={opShort(t)}>{opShort(t)}</div>
                <div class="muted small">
                  {#if project}<span class="project" data-testid="row-project">{project}</span> ·{/if}
                  {statusText(p.status)} · {proposalAuthorText(p.author_kind, p.author, p.session)} · {localTime(p.created_at)}
                  {#if t.stale && p.status === 'proposed'}<span class="chip changed">запись изменилась</span>{/if}
                  {#if (t.records ?? []).some((r) => r.human_decision)}<span class="chip human">решение человека</span>{/if}
                </div>
              {:else if p.type === 'team'}
                <button type="button" class="title" onclick={() => select(p.id)}>{p.targets[0]?.ref ?? 'Запись команде'}</button>
                <div class="muted small preview" title={p.reason ?? ''}>{p.reason ?? ''}</div>
                <div class="muted small">
                  {statusText(p.status)} · {proposalAuthorText(p.author_kind, p.author, p.session)} · {localTime(p.created_at)}
                </div>
              {:else}
                <button type="button" class="title" onclick={() => select(p.id)}>{addrOf(p)}</button>
                <div class="muted small preview" title={firstLine(p.content)}>{firstLine(p.content)}</div>
                <div class="muted small">
                  {#if projectsOn}<span class="project" data-testid="row-target">{targetLabel(p)}</span> ·{/if}
                  {#if project}<span class="project" data-testid="row-project">из {project}</span> ·{/if}
                  {statusText(p.status)} · {proposalAuthorText(p.author_kind, p.author, p.session)} · {localTime(p.created_at)}
                  {#if p.shell}<span class="chip shell">команды shell</span>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {/snippet}
      {#snippet detail()}
        {#if cardError}<p class="error" role="alert">{cardError}</p>{/if}
        {#if card?.type === 'team'}
          {#await import('../components/TeamProposal.svelte')}
            <p class="muted">Загрузка…</p>
          {:then { default: TeamProposal }}
            <TeamProposal
              card={card as ProposalCard}
              writable={writableIn(card.space)}
              {onexpired}
              ondone={(state, result) => teamDone(card as Card, state, result)}
            />
          {:catch e}
            <LazyFail error={e} label="Предложение команде не загрузилось" />
          {/await}
        {:else if card && tidy && decision && buttons}
          {@const c = card}
          {@const main = (tidy.records ?? [])[0]}
          <article class="card panel" aria-label="Карточка предложения уборки">
            <header>
              <h2>{tidyTitle(tidy)}</h2>
              <div class="row meta">
                <span class="chip status" data-testid="proposal-status">{statusText(c.status)}</span>
                {#if main && recordProject(main)}<span class="chip project" data-testid="card-project">{recordProject(main)}</span>{/if}
                <span class="muted small" title={c.work ? `внутренняя работа ${c.work}` : undefined}
                  >{proposalAuthorText(c.author_kind, c.author, c.session)} · {localTime(c.created_at)}{c.work ? ' · из внутренней работы' : ''}</span
                >
              </div>
              {#if CANDIDATE_NOTE[tidy.candidate]}<p class="muted small note">{CANDIDATE_NOTE[tidy.candidate]}</p>{/if}
            </header>
            {#if decision.show && (tidy.records ?? []).every((r) => writableIn(r.space))}
              <!-- решение — сразу под шапкой, до операции, диффа и записей (правило Г); подписи —
                   глагол операции и вид записи, под кнопкой — последствие (решение 185); под рядом —
                   «Объяснить» отдельным блоком (§13.4) -->
              <div class="row actions" role="group" aria-label="Решение по предложению">
                <div class="act">
                  <button
                    type="button"
                    class="primary"
                    disabled={!decision.apply}
                    aria-describedby={decision.apply ? 'tidy-apply-what' : 'tidy-stale-why'}
                    onclick={openApply}>{buttons.apply.label}</button
                  >
                  <span class="muted small what" id="tidy-apply-what" data-testid="apply-consequence">{buttons.apply.consequence}</span>
                </div>
                <div class="act">
                  <button type="button" class:danger={!buttons.decline.verify} aria-describedby="tidy-decline-what" onclick={() => openDecline()}
                    >{buttons.decline.label}</button
                  >
                  <span class="muted small what" id="tidy-decline-what" data-testid="decline-consequence">{buttons.decline.consequence}</span>
                </div>
              </div>
            {/if}
            {#if decision.why}
              <p class="warn small" id="tidy-stale-why" role="note" tabindex="-1" data-testid="tidy-stale">{decision.why}</p>
            {/if}
            <ExplainBlock
              proposal={c.id}
              explain={c.explain}
              open={c.status === 'proposed' && !tidy.stale}
              writable={(tidy.records ?? []).every((r) => writableIn(r.space))}
              buttons={() => [buttons.apply, buttons.decline]}
              onchange={(s) => explainChanged(c.id, s)}
              onreload={reloadCard}
              {onexpired}
            />
            <p class="muted small decided" role="status" tabindex="-1" data-testid="proposal-decided">
              {#if decided}{decided.text}{#if decided.ref}<button type="button" class="link" onclick={() => openRef(decided!.ref!)}
                    >{decided.ref}</button
                  >.{/if}{/if}
            </p>
            <p class="small tool-notice" role="status" data-testid="workbench-status">{toolNotice}</p>
            {#if actionError}<p class="error" role="alert">{actionError}</p>{/if}
            {#if human}<p class="warn small" role="note" data-testid="tidy-human">{human}</p>{/if}
            <h3>Операция</h3>
            <p class="op" data-testid="tidy-op">{opText(tidy)}</p>
            {#if tidy.op?.op === 'append' && tidy.op.text}<pre class="rule" data-testid="tidy-op-text">{tidy.op.text}</pre>{/if}
            {#if diff}
              <h3>Различия</h3>
              <p class="muted small" data-testid="tidy-diff-caption">{diff.caption}</p>
              <div class="diff-wrap" data-testid="tidy-diff"><DiffView diff={diff.diff} /></div>
            {/if}
            {#if c.reason}
              <h3>Довод</h3>
              <p class="reason">{c.reason}</p>
            {/if}
            {#if (tidy.signals ?? []).some((s) => !SIGNALS_IN_RECORDS.has(s.name))}
              <h3>Сигналы</h3>
              <ul class="signals" data-testid="tidy-signals">
                {#each (tidy.signals ?? []).filter((s) => !SIGNALS_IN_RECORDS.has(s.name)) as s, i (i)}<li>{signalText(s)}</li>{/each}
              </ul>
            {/if}
            <h3>Записи</h3>
            <ul class="records">
              {#each tidy.records ?? [] as r (r.ref)}
                {@const f = factsOf(r.ref)}
                {@const sugg = suggestionsOf(r)}
                <li data-record={r.ref}>
                  <div class="row rec-head">
                    <b>{r.title}</b>
                    {#if recordProject(r)}<span class="chip project" data-testid="record-project">{recordProject(r)}</span>{/if}
                    <span class="muted small">{kindText(r)} · ревизия {r.rev}{r.status && RECORD_STATUS[r.status] ? ` · ${RECORD_STATUS[r.status]}` : ''}</span>
                    <CertaintyBadge value={((f?.certainty ?? r.certainty) ?? null) as Certainty | null} />
                    {#if r.human_decision}<span class="chip human">решение человека</span>{/if}
                    <button type="button" class="link small" onclick={() => openRef(r.ref)} aria-label="Открыть {r.ref} «{r.title}» в журнале">{r.ref}</button>
                  </div>
                  {#if f?.live === false}
                    <p class="warn small">Запись удалена или больше не действует.</p>
                  {:else if f}
                    <p class="muted small facts" data-testid="record-facts">
                      записано {f.created_at ? localTime(f.created_at) : '—'}{f.updated_at && f.updated_at !== f.created_at ? ` · изменено ${localTime(f.updated_at)}` : ''}{f.rev !== undefined && f.rev !== r.rev ? ` · сейчас ревизия ${f.rev}` : ''}{f.status && f.status !== 'active' ? ` · ${STATUS_TEXT[f.status as keyof typeof STATUS_TEXT] ?? f.status}` : ''}
                      {#if f.usage} · показано подсказкой {f.usage.shown}, открыто агентом {f.usage.opened}{/if}
                    </p>
                    {#if f.files?.length}
                      <ul class="files" data-testid="record-files">
                        {#each f.files as x (fileLabel(x))}
                          <li class:stale={x.state === 'stale'}>
                            <code>{fileLabel(x)}</code> — {staleFact(x, f.created_at)}{#if x.state === 'stale' && x.stale_at}<span class="muted"
                                >{` (${localTime(x.stale_at)})`}</span
                              >{/if}
                          </li>
                        {/each}
                      </ul>
                    {/if}
                  {/if}
                  <p class="head" data-testid="record-head">{f?.head || r.l1}</p>
                  <details ontoggle={(e) => (e.currentTarget as HTMLDetailsElement).open && loadFull(r.ref)}>
                    <summary>Полный текст</summary>
                    {#if bodiesFull[r.ref]?.text !== undefined}<pre class="source">{bodiesFull[r.ref].text}</pre>
                    {:else if bodiesFull[r.ref]?.error}<p class="error small" role="alert">{bodiesFull[r.ref].error}</p>
                    {:else if bodiesFull[r.ref]}<p class="muted small">Загрузка…</p>{/if}
                  </details>
                  {#if f?.live !== false}
                    <RecordTools
                      user={me.user_id}
                      record={{ ref: r.ref, title: r.title, kind: r.kind, insight_kind: r.insight_kind, certainty: f?.certainty ?? r.certainty, status: f?.status ?? r.status }}
                      space={recordProject(r)}
                      files={f?.files ?? []}
                      suggestions={sugg}
                      proofs={proofsOf(sugg, f?.created_at ?? r.created_at)}
                      writable={writableIn(r.space)}
                      ondone={toolDone}
                      {onexpired}
                    />
                  {/if}
                  {#if sugg.length && writableIn(r.space)}
                    <div class="sugg" data-testid="link-suggestions">
                      <p class="muted small">Связанные записи — связать одним щелчком:</p>
                      <ul>
                        {#each sugg as s (s.ref)}
                          <li data-suggestion={s.ref}>
                            <span class="s-title">«{s.title}»</span>
                            <span class="muted small">{[s.space, kindNoun(s), s.certainty ?? '', whyText(s.why)].filter(Boolean).join(' · ')}</span>
                            <span class="row quick">
                              {#each QUICK as q (q.type)}
                                <button
                                  type="button"
                                  class="small-btn"
                                  aria-label={q.type === 'relates_to' ? `Связать: «${r.title}» связана с «${s.title}»` : `Связать: «${s.title}» ${q.text} «${r.title}»`}
                                  onclick={() => quickLink(r, s, q.type)}>{q.text}</button
                                >
                              {/each}
                            </span>
                          </li>
                        {/each}
                      </ul>
                    </div>
                  {/if}
                </li>
              {/each}
            </ul>
            {#if c.decided_at}
              <p class="small">
                {statusText(c.status)}
                {localTime(c.decided_at)}{c.decided_by ? ` (${c.decided_by})` : ''}{c.decision_note ? `: ${c.decision_note}` : ''}
                {#if c.result_ref && c.status === 'accepted'}· результат <button type="button" class="link" onclick={() => openRef(c.result_ref!)}
                    >{c.result_ref}</button
                  >{/if}
              </p>
            {/if}
          </article>
        {:else if card && rule}
          {@const c = card}
          {@const srcProject = projectName(c.source_space)}
          <article class="card panel" aria-label="Карточка кандидата">
            <header>
              <h2>{addrOf(c)}</h2>
              <div class="row meta">
                <span class="chip status" data-testid="proposal-status">{statusText(c.status)}</span>
                {#if projectsOn}<span class="chip project" data-testid="card-target">{targetLabel(c)}</span>{/if}
                {#if srcProject}<span class="chip project" data-testid="card-project">из {srcProject}</span>{/if}
                <span class="muted small" title={c.work ? `внутренняя работа ${c.work}` : undefined}
                  >{proposalAuthorText(c.author_kind, c.author, c.session)} · {localTime(c.created_at)}{c.work ? ' · из внутренней работы' : ''}</span
                >
              </div>
            </header>
            {#if c.status === 'proposed' && writableIn(targetSpace(c))}
              <!-- решение — сразу под шапкой, до текста и основания (правило Г); под рядом —
                   «Объяснить» отдельным блоком (§13.4) -->
              <div class="row actions" role="group" aria-label="Решение по кандидату">
                <div class="act">
                  <button type="button" class="primary" aria-describedby="rule-add-what" onclick={() => openAccept()}>{rule.add.label}</button>
                  <span class="muted small what" id="rule-add-what" data-testid="rule-add-consequence">{rule.add.consequence}</span>
                </div>
                <div class="act">
                  <button type="button" class="danger" aria-describedby="rule-decline-what" onclick={() => openDecline()}>{rule.decline.label}</button>
                  <span class="muted small what" id="rule-decline-what">{rule.decline.consequence}</span>
                </div>
              </div>
            {/if}
            <ExplainBlock
              proposal={c.id}
              explain={c.explain}
              open={c.status === 'proposed'}
              writable={writableIn(targetSpace(c))}
              buttons={() => ruleExplainButtons(c)}
              onchange={(s) => explainChanged(c.id, s)}
              onreload={reloadCard}
              {onexpired}
            />
            <p class="muted small decided" role="status" tabindex="-1" data-testid="proposal-decided">
              {#if decided}{decided.text}{#if decided.note}<a href={noteHref(decided.note.id, decided.note.space)}>{decided.note.addr}</a>.{/if}{/if}
            </p>
            {#if actionError}<p class="error" role="alert">{actionError}</p>{/if}
            {#if c.shell}
              <p class="warn small" role="note">В тексте есть команды shell — проверьте их, прежде чем принять: правило агент читает в каждой сессии.</p>
            {/if}
            {#if c.overlap?.length}
              <h3>Пересекается с правилами</h3>
              <ul class="overlap" data-testid="rule-overlap">
                {#each c.overlap as o (o.node)}
                  <li data-overlap={o.node}>
                    <a href={noteHref(refId(o.node), targetSpace(c))}>{addrOf(c, o.path)}</a>
                    <span class="muted small">— {overlapText(o)}</span>
                    {#if o.head}<p class="muted small o-head">{o.head}</p>{/if}
                    {#if c.status === 'proposed' && writableIn(targetSpace(c))}
                      <span class="row quick">
                        <button type="button" onclick={() => openAccept(o)}>Дописать в «{o.path}»</button>
                        <button type="button" onclick={() => openDecline(`уже покрыто: ${addrOf(c, o.path)}`)}>Не добавлять: уже покрыто</button>
                      </span>
                    {/if}
                  </li>
                {/each}
              </ul>
            {/if}
            <h3>Текст правила</h3>
            <pre class="rule" data-testid="proposal-content">{c.content}</pre>
            {#if c.status === 'proposed'}<p class="muted small">{rulesTokensText(c.rules_tokens, scopeOf(c))}</p>{/if}
            {#if c.reason}
              <h3>Довод</h3>
              <p class="reason">{c.reason}</p>
            {/if}
            {#if c.sources.length}
              <h3>Источник</h3>
              <ul class="sources">
                {#each c.sources as s (s.ref)}
                  <li>
                    {#if s.live}
                      {@const sp = s.space_kind ? spaceLabel({ id: s.space, kind: s.space_kind, name: s.space_name }) : projectName(s.space)}
                      <details ontoggle={(e) => (e.currentTarget as HTMLDetailsElement).open && loadSource(s.ref)}>
                        <summary
                          >{s.title} <code class="muted">{s.ref}</code>{#if s.rev != null && s.current_rev != null && s.rev !== s.current_rev}<span class="muted small"
                              >{` — изменилось с ревизии ${s.rev}`}</span
                            >{/if}</summary
                        >
                        <p class="muted small" data-testid="source-meta">
                          {[sp, s.kind === 'note' ? 'заметка' : kindNoun({ kind: s.kind, insight_kind: s.insight_kind }), s.certainty ?? '', s.created_at ? localTime(s.created_at) : ''].filter(Boolean).join(' · ')}
                        </p>
                        {#if sources[s.ref]?.text !== undefined}<pre class="source">{sources[s.ref].text}</pre>
                        {:else if sources[s.ref]?.error}<p class="error small" role="alert">{sources[s.ref].error}</p>
                        {:else if sources[s.ref]}<p class="muted small">Загрузка…</p>{/if}
                        <button type="button" class="link small" onclick={() => openRef(s.ref)}>Открыть {s.ref}</button>
                      </details>
                    {:else}
                      <code>{s.ref}</code> <span class="muted small">— недоступно или удалено</span>
                    {/if}
                  </li>
                {/each}
              </ul>
            {/if}
            {#if c.decided_at}
              <p class="small">
                {statusText(c.status)} {localTime(c.decided_at)}{c.decided_by ? ` (${c.decided_by})` : ''}{c.decision_note ? `: ${c.decision_note}` : ''}
                {#if c.result_ref}· заметка <a href={noteHref(refId(c.result_ref), targetSpace(c))}>{c.result_ref}</a>{/if}
              </p>
            {/if}
          </article>
        {/if}
      {/snippet}
    </JournalSplit>
  </StatusTabs>
</section>

<FormDialog
  open={acceptOpen}
  title={appendTo ? `Дописать в «${appendTo.path}»` : 'Добавить правило'}
  subject={card ? addrOf(card) : undefined}
  description={appendTo
    ? `Текст кандидата допишется в конец правила ${card ? addrOf(card, appendTo.path) : ''} от вашего имени, в истории правила — «из предложения». Текст можно поправить.`
    : `Заметка ${aScope === 'all' ? 'Rules' : 'правил проекта'} создаётся от вашего имени, в её истории — «из предложения». Путь${projectsOn ? ', текст и цель' : ' и текст'} можно поправить.`}
  submit={appendTo ? 'Дописать в правило' : aScope === 'all' ? 'Добавить в Rules' : 'Добавить в правила проекта'}
  wide
  refocus={refocusDecided}
  dirty={aDirty}
  onsubmit={accept}
  onclose={() => (acceptOpen = false)}
>
  {#if !appendTo}
    {#if projectsOn}
      <!-- цель правила (M9.1 §10.2): общие или своё решение; по умолчанию — цель предложения -->
      <label>
        Куда
        <select bind:value={aTarget}>
          {#each targets as o (o.v)}<option value={o.v}>{o.t}</option>{/each}
        </select>
      </label>
      {#if spacesError}<p class="warn small" role="alert">Проекты не загружены: {spacesError}.</p>{/if}
    {/if}
    <label>
      Путь в {aScope === 'all' ? 'Rules' : 'правилах проекта'}
      <!-- префикс адреса цели — видимый, как в заголовке карточки («rules:/…»); в поле — путь -->
      <span class="row path-row"><span class="prefix" aria-hidden="true">{ruleAddress(aScope, '')}</span><input
          bind:value={aPath}
          required
          data-autofocus
          spellcheck="false"
        /></span>
    </label>
  {:else if appendTo.head}
    <p class="muted small">Сейчас в правиле: {appendTo.head}</p>
  {/if}
  <label>
    {appendTo ? 'Что дописать' : 'Текст правила'}
    <textarea rows="8" bind:value={aContent} required data-autofocus={appendTo ? '' : undefined}></textarea>
  </label>
  {#if card}
    <!-- сумма — по цели предложения: другая цель посчитается при принятии -->
    {#if aTarget === ownTarget(card)}
      <p class="muted small" data-testid="proposal-tokens">
        {rulesTokensText(card.rules_tokens, aScope)}{contentEdited ? ' — по исходному тексту; правка пересчитается при принятии' : ''}
      </p>
    {:else}
      <p class="muted small" data-testid="proposal-tokens">Сумма для выбранной цели посчитается при принятии</p>
    {/if}
    {#if card.shell}<p class="warn small" role="note">В тексте есть команды shell — проверьте их.</p>{/if}
  {/if}
</FormDialog>

<FormDialog
  open={applyOpen}
  title={buttons?.apply.label ?? 'Применить'}
  subject={tidy ? tidyTitle(tidy) : undefined}
  description={tidy ? opText(tidy) : undefined}
  submit={buttons?.apply.label ?? 'Применить'}
  wide={form?.kind === 'text'}
  confirm={form?.kind === 'confirm'}
  danger={form?.danger}
  cautious={form?.kind === 'confirm' && !form.danger && !!human}
  canSubmit={!blocked}
  refocus={refocusDecided}
  dirty={() => applyOpen && form?.kind === 'text' && tText !== form.initial}
  onsubmit={apply}
  onclose={closeApply}
>
  {#if human}<p class="warn small" role="note">{human}</p>{/if}
  {#if form?.kind === 'text'}
    <label>
      {form.label}
      <textarea rows="8" bind:value={tText} required={form.required} data-autofocus></textarea>
    </label>
    <p class="muted small">{form.hint}</p>
    {#if dialogDiff}
      <p class="muted small">{dialogDiff.caption}</p>
      <DiffView diff={dialogDiff.diff} />
    {/if}
  {:else}
    <p class="small">Последствие: {buttons?.apply.consequence}. Операция выполнится от вашего имени на текущей ревизии записи; в истории записи — «из предложения». Удаления нет.</p>
  {/if}
  {#if buttons?.applyVerify}<p class="muted small">Ссылки записи на файлы подтвердятся — пометка «возможно устарело» снимется.</p>{/if}
</FormDialog>

<FormDialog
  open={declineOpen}
  title={card?.type === 'tidy' ? (buttons?.decline.label ?? 'Отклонить') : card && scopeOf(card) === 'project' ? 'Не добавлять в правила проекта' : 'Не добавлять в Rules'}
  subject={card ? (tidy ? tidyTitle(tidy) : addrOf(card)) : undefined}
  description={card?.type === 'tidy'
    ? `${buttons?.decline.consequence ?? ''}. Кандидат по этим записям больше не предлагается ни в какой ревизии.`
    : `${card && scopeOf(card) === 'project' ? 'Правила проекта' : 'Rules'} не меняются; кандидат остаётся в списке «отклонённые», источник больше не предлагается ни в какой ревизии.`}
  submit={card?.type === 'tidy' ? (buttons?.decline.label ?? 'Отклонить') : 'Не добавлять'}
  danger={!(card?.type === 'tidy' && buttons?.decline.verify)}
  refocus={refocusDecided}
  dirty={() => declineOpen && dNote.trim() !== dInitial.trim()}
  onsubmit={decline}
  onclose={() => (declineOpen = false)}
>
  <label>
    Причина (необязательно)
    <textarea rows="3" bind:value={dNote} maxlength="2000" data-autofocus></textarea>
  </label>
</FormDialog>

<style>
  .small {
    font-size: 13px;
  }
  h3 {
    margin: 14px 0 4px;
    font-size: 14px;
    font-weight: 600;
  }
  .intro {
    margin: 0 0 8px;
  }
  .filters {
    margin: 4px 0 10px;
    flex-wrap: wrap;
    gap: 6px 14px;
  }
  .status-line {
    margin: 0 0 6px;
    font-size: 13px;
  }
  .status-line:empty {
    display: none;
  }
  /* колонка — по ширине списка (`minmax(0, 1fr)`): иначе неявная колонка сетки растягивается по
     самой длинной строке превью (`nowrap`), и список уходит под карточку и за рамку панели (M7.7) */
  .plist {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 2px;
  }
  .plist li {
    padding: 8px 10px;
    border-radius: 6px;
    overflow-wrap: anywhere;
  }
  .plist li.selected {
    background: var(--selected);
  }
  .plist .title {
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--accent);
    font-weight: 600;
    text-align: left;
  }
  .preview {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .project {
    font-weight: 500;
    color: var(--text);
  }
  .chip {
    display: inline-block;
    margin-left: 4px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    font-size: 12px;
  }
  .chip.project {
    margin-left: 0;
    overflow-wrap: anywhere;
  }
  .chip.shell,
  .chip.changed {
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .chip.human {
    border: 1px solid var(--callout-important);
    color: var(--callout-important);
    background: transparent;
  }
  .card header h2 {
    margin: 0 0 6px;
    overflow-wrap: anywhere;
  }
  .meta {
    gap: 6px 10px;
    flex-wrap: wrap;
  }
  .note {
    margin: 6px 0 0;
  }
  .actions {
    margin: 10px 0 4px;
    align-items: flex-start;
    flex-wrap: wrap;
    gap: 8px 14px;
  }
  .act {
    display: grid;
    gap: 2px;
    max-width: 22rem;
    min-width: 0;
  }
  .act button {
    justify-self: start;
  }
  .what {
    overflow-wrap: anywhere;
  }
  .decided:empty,
  .tool-notice:empty {
    margin: 0;
  }
  .tool-notice {
    margin: 4px 0;
  }
  .op {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .rule,
  .source {
    margin: 0;
    padding: 8px 10px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font: 14px/1.5 ui-monospace, Consolas, monospace;
    background: var(--code-bg);
    border-radius: 6px;
  }
  .rule {
    margin-top: 6px;
  }
  .source {
    margin-top: 6px;
    max-height: 240px;
    overflow: auto;
  }
  .diff-wrap {
    min-width: 0;
  }
  .reason {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .sources,
  .signals,
  .overlap {
    margin: 0;
    padding-left: 18px;
    display: grid;
    gap: 6px;
  }
  .o-head {
    margin: 2px 0;
    overflow-wrap: anywhere;
  }
  .records {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 14px;
  }
  .records > li {
    min-width: 0;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--border);
  }
  .rec-head {
    flex-wrap: wrap;
    gap: 4px 8px;
    overflow-wrap: anywhere;
  }
  .facts {
    margin: 4px 0 0;
    overflow-wrap: anywhere;
  }
  .files {
    margin: 4px 0;
    padding-left: 18px;
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .files li.stale {
    color: var(--warn-text);
  }
  .head {
    margin: 6px 0 4px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  details summary {
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  .sugg {
    margin-top: 8px;
    min-width: 0;
  }
  .sugg p {
    margin: 0 0 4px;
  }
  .sugg ul {
    margin: 0;
    padding-left: 18px;
    display: grid;
    gap: 6px;
  }
  .sugg li {
    overflow-wrap: anywhere;
  }
  .s-title {
    font-weight: 500;
  }
  .quick {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-left: 4px;
  }
  .link {
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--accent);
    overflow-wrap: anywhere;
  }
  .path-row {
    gap: 4px;
  }
  .prefix {
    flex: none;
    font: 14px ui-monospace, Consolas, monospace;
    color: var(--muted);
  }
</style>
