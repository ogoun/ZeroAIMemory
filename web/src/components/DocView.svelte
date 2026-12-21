<script lang="ts">
  import { localTime } from '../lib/time';
  // Просмотр заметки: HTML с сервера (санитизирован ammonia) вставляется через {@html}
  // и «оживляется» на клиенте — якоря, копирование кода, лайтбокс, вики-ссылки,
  // формулы (KaTeX) и диаграммы (Mermaid) лениво отдельными чанками.
  import '../doc.css';
  import { tick, untrack } from 'svelte';
  import Editor from './Editor.svelte';
  import History from './History.svelte';
  import IndexBadge from './IndexBadge.svelte';
  import CertaintyBadge from './CertaintyBadge.svelte';
  import Links from './Links.svelte';
  import FileRefs from './FileRefs.svelte';
  import AttachmentList from './AttachmentList.svelte';
  import { loadRefs, staleOf, staleText, type RefState } from '../lib/fileRefs';
  import { stateShort, stateText } from '../lib/indexing';
  import Lightbox from './Lightbox.svelte';
  import Lazy from './Lazy.svelte';
  import {
    ApiError,
    HIGHLIGHT_CSS,
    getNode,
    getNodeHtml,
    listAttachments,
    listSpaces,
    messageOf,
    spaceMatches,
    spaceRef,
    type Attachment,
    type Certainty,
    type NodeInfo,
    type RenderedNode,
  } from '../lib/api';
  import { CERTAINTIES } from '../lib/journals';
  import { copyText } from '../lib/clipboard';
  import { codeOf, flashButton } from '../lib/hydrate/dom';
  import { hydrateRendered } from '../lib/hydrate/render';
  import { anchorId, go, href, parse } from '../lib/router';
  import { onTabKey } from '../lib/tabs';
  import { revealSelected, viewport } from '../lib/viewport.svelte';
  import { READ_ONLY_LINE, readOnlyHint } from '../lib/spaceAccess';
  import { canWrite, rightIn, spaceIn, spaceRights } from '../lib/spaceAccess.svelte';
  import { hasFeature } from '../lib/features.svelte';
  import { projectRuleRel, type RuleScope } from '../lib/projectRules';
  import type { TreeRefresh } from './Tree.svelte';
  import { teamInfo } from '../lib/teamApi';

  interface Props {
    user: string;
    space: string;
    node: string;
    anchor: string | null;
    /** Смена значения — перечитать документ (переименование, восстановление). */
    reloadKey: number;
    /** Счётчик событий маршрута: каждое (и с тем же якорем) — прокрутка к якорю. */
    nav: number;
    onloaded: (n: NodeInfo) => void;
    /** Правило перенесено (M9.1 §10.3): дереву — перечитать оба пространства и корзину. */
    onmoved?: (r: TreeRefresh) => void;
    onexpired: () => void;
  }

  let { user, space, node, anchor, reloadKey, nav, onloaded, onmoved, onexpired }: Props = $props();

  type Tab = 'doc' | 'history' | 'links' | 'attachments';
  let tab = $state<Tab>('doc');
  const TAB_TITLE: Record<Tab, string> = { doc: 'Документ', history: 'История', links: 'Связи', attachments: 'Вложения' };
  const uid = $props.id();
  let tabEls = $state<HTMLButtonElement[]>([]);
  let info = $state<NodeInfo | null>(null);
  let rendered = $state<RenderedNode | null>(null);
  let spaceName = $state('');
  /** GUID решения, если заметка в пространстве решения (у прочих пространств индекса ссылок
   * нет). */
  let solutionGuid = $state('');
  let error = $state('');
  let notice = $state('');
  let loading = $state(false);
  let body = $state<HTMLDivElement | null>(null);
  let lightbox = $state<{ src: string; alt: string } | null>(null);
  /** Открыт редактор (вкладка «Документ»). */
  let editing = $state(false);
  let action = $state<'export' | 'human' | 'team' | 'reflect' | null>(null);
  function closeAction() {
    const refresh = action === 'reflect';
    action = null;
    if (refresh) reload();
  }
  let canShare = $state(false);
  teamInfo().then((t) => (canShare = t.enabled && t.can_propose), () => {});
  /** Открыто окно переноса правила (M9.1 §10.3; ленивый чанк `RuleMoveDialog`): цель. */
  let moving = $state<RuleScope | null>(null);
  /** Итог переноса — строкой над новой заметкой, пока она открыта. */
  let moved = $state<{ node: string; text: string } | null>(null);
  /** Вложения заметки (M5); `null` — не загружены. */
  let attachments = $state<Attachment[] | null>(null);
  /** Право записи в пространство (реестр прав, M7.7 §13.6): у участника решения в режиме `ro` —
   * нет: «Править», «Откатить к этой» и «Открепить» скрыты, вместо них — строка «Только чтение». */
  let writable = $derived(canWrite(user, space));
  let readOnly = $derived(rightIn(user, space) === 'ro');
  /** Перенос правила (M9.1, правила проекта §10.3) — заметка своей базы при праве записи: из Rules —
   * «В проект…», из `rules/` своего решения — «В общие»; без признака сервера — нет. */
  let moveTarget = $derived.by((): RuleScope | null => {
    if (info?.kind !== 'note' || !writable || !hasFeature('project_rules')) return null;
    const s = spaceIn(user, space);
    if (s?.kind === 'rules') return 'project';
    return s?.kind === 'solution' && s.role !== 'member' && projectRuleRel(info.path) ? 'all' : null;
  });

  /** Правило перенесено: дереву — оба пространства, статус — над новой заметкой, переход к ней. */
  function ruleMoved(n: NodeInfo, to: string, address: string) {
    const from = info;
    moving = null;
    moved = { node: n.id, text: `Правило перенесено: ${address}` };
    if (from) onmoved?.({ user, spaces: [from.space_id, n.space_id] });
    go({ name: 'node', user, space: to, node: n.id, anchor: null });
  }

  let seq = 0;
  /** Загруженный документ и ключ перезагрузки: смена одного якоря не перечитывает документ. */
  let loadedDoc = '';
  let loadedReload = -1;

  $effect(() => {
    const u = user;
    const n = node;
    const s = space;
    const k = reloadKey;
    const doc = JSON.stringify([u, s, n]);
    if (doc === loadedDoc && k === loadedReload) return;
    untrack(() => {
      if (doc !== loadedDoc) {
        // другая заметка — редактор закрывается (уход уже подтверждён проверкой маршрута)
        editing = false;
        tab = 'doc';
      }
      loadedDoc = doc;
      loadedReload = k;
      load(u, s, n);
    });
  });

  /** Перечитать документ (после сохранения, отката). */
  const reload = () => load(user, space, node);

  async function load(u: string, s: string, n: string) {
    // Navigating already requests this document. Do not start a second load.
    action = null;
    const my = ++seq;
    loading = true;
    error = '';
    notice = '';
    const [j, h, sp, at] = await Promise.allSettled([
      getNode(u, n),
      getNodeHtml(u, n),
      listSpaces(u),
      listAttachments(u, n),
    ]);
    if (my !== seq) return;
    loading = false;
    attachments = at.status === 'fulfilled' ? at.value : null;
    if (sp.status === 'fulfilled') {
      const found = sp.value.spaces.find((x) => spaceMatches(x, s));
      spaceName = found?.name ?? s;
      solutionGuid = found?.kind === 'solution' ? spaceRef(found) : '';
      spaceRights.remember(u, sp.value);
    }
    if (j.status === 'rejected') return failed(j.reason);
    info = j.value.node;
    onloaded(j.value.node);
    if (info.kind === 'folder') {
      rendered = null;
      error = 'Это папка: откройте заметку внутри неё.';
      return;
    }
    if (h.status === 'rejected') return failed(h.reason);
    rendered = h.value;
  }

  function failed(e: unknown) {
    info = null;
    rendered = null;
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error =
      e instanceof ApiError && e.status === 404
        ? 'Заметка не найдена: возможно, она удалена или перемещена.'
        : messageOf(e, 'Ошибка загрузки');
  }

  // Оживление после вставки нового HTML.
  $effect(() => {
    const r = rendered;
    const el = body;
    if (r && el) untrack(() => hydrate(r, el));
  });

  async function hydrate(r: RenderedNode, el: HTMLElement) {
    await tick();
    if (rendered !== r) return;
    const done = hydrateRendered(el, {
      wiki: (n, a) => href({ name: 'node', user, space, node: n, anchor: a }),
      self: (a) => href({ name: 'node', user, space, node, anchor: a }),
      alive: () => rendered === r,
    });
    scrollToAnchor(anchor);
    const ok = await done;
    if (rendered !== r) return;
    if (!ok) notice = 'Не удалось загрузить модуль формул или диаграмм: обновите страницу.';
    // формулы и диаграммы меняют высоту блоков — якорь мог сместиться
    scrollToAnchor(anchor);
  }

  // Любое событие маршрута (назад/вперёд, оглавление, ссылка внутри документа,
  // повторный клик по тому же якорю) — прокрутка к якорю.
  $effect(() => {
    void nav;
    const a = anchor;
    untrack(() => scrollToAnchor(a));
  });

  function scrollToAnchor(a: string | null) {
    if (!a || !body) return;
    const el = document.getElementById(anchorId(a));
    if (!el || !body.contains(el)) return;
    el.scrollIntoView({ block: 'start' });
    el.classList.remove('flash');
    void el.offsetWidth;
    el.classList.add('flash');
  }

  /** Якорь этого документа: адрес без новой записи истории, прокрутка — по событию маршрута. */
  function jump(a: string | null) {
    go({ name: 'node', user, space, node, anchor: a }, { replace: true });
  }

  // Делегирование кликов документа и оглавления: копирование кода, лайтбокс, ссылки.
  async function onclick(e: MouseEvent) {
    const t = e.target as HTMLElement;
    const btn = t.closest<HTMLButtonElement>('button[data-copy]');
    if (btn) {
      const ok = await copyText(codeOf(btn));
      flashButton(btn, ok ? 'Скопировано' : 'Не удалось');
      return;
    }
    const a = t.closest<HTMLAnchorElement>('a');
    const img = t.closest<HTMLImageElement>('img');
    if (img && !a) {
      lightbox = { src: img.currentSrc || img.src, alt: img.alt };
      return;
    }
    if (!a) return;
    if (a.classList.contains('broken')) {
      e.preventDefault();
      return;
    }
    const raw = a.getAttribute('href') ?? '';
    if (!raw.startsWith('#/') || e.ctrlKey || e.metaKey || e.shiftKey || e.button !== 0) return;
    e.preventDefault();
    const r = parse(raw);
    if (r.name === 'node' && r.user === user && r.node === node) {
      const toc = a.closest<HTMLDetailsElement>('details.toc');
      if (toc && viewport.current === 'phone') {
        toc.open = false;
        toc.querySelector('summary')?.focus({ preventScroll: true });
      }
      // тот же документ: якорь в адресе и прокрутка, без перезагрузки
      jump(r.anchor);
    } else {
      go(r);
    }
  }

  const fmtTime = (ts: string) => localTime(ts, { dateStyle: 'medium', timeStyle: 'short' });

  /** Вкладки документа: «Вложения» — только у заметки. */
  let tabs = $derived<Tab[]>(info?.kind === 'note' ? ['doc', 'history', 'links', 'attachments'] : ['doc', 'history', 'links']);
  /** Клавиатура tablist (`lib/tabs.ts`, финальное ревью M7.2, M3): ←/→ по кругу, Home, End; выбор
   * следует за фокусом. */
  const ontabkey = (e: KeyboardEvent, i: number) => onTabKey(e, i, tabs.length, tabEls, (j) => (tab = tabs[j]));

  let crumbs = $derived(info ? info.path.split('/') : []);
  let tags = $derived.by(() => {
    const t = info?.frontmatter?.tags;
    return Array.isArray(t) ? t.filter((x): x is string => typeof x === 'string') : [];
  });
  /** `certainty:` во frontmatter заметки (§7.5). */
  let certainty = $derived.by((): Certainty | null => {
    const c = info?.frontmatter?.certainty;
    return typeof c === 'string' && (CERTAINTIES as string[]).includes(c) ? (c as Certainty) : null;
  });
  /** `verified_at:` во frontmatter (дата последней проверки знания, M4.5 §7). */
  let verifiedAt = $derived.by(() => {
    const v = info?.frontmatter?.verified_at;
    return typeof v === 'string' ? v : '';
  });
  /** Ссылки заметки на файлы: состояние — из индекса решения, иначе пути из `refs:` без
   * состояния. */
  let fileRefs = $state<RefState[]>([]);
  $effect(() => {
    const i = info;
    const u = user;
    const s = solutionGuid;
    if (!i || i.kind !== 'note') {
      fileRefs = [];
      return;
    }
    const front = Array.isArray(i.frontmatter?.refs)
      ? (i.frontmatter.refs as unknown[]).filter((x): x is string => typeof x === 'string')
      : [];
    untrack(() => {
      fileRefs = front.map((path) => ({ path, state: 'ok' }));
      if (!s) return;
      loadRefs(u, s).then((idx) => {
        if (info?.id !== i.id) return;
        const got = idx.get(`n:${i.id}`);
        if (got?.length) fileRefs = got;
      });
    });
  });
  let stalePaths = $derived(staleOf(fileRefs));
  let description = $derived.by(() => {
    const d = info?.frontmatter?.description;
    return typeof d === 'string' ? d : '';
  });
</script>

<svelte:head>
  <link rel="stylesheet" href={HIGHLIGHT_CSS} />
</svelte:head>

<article class="docview" class:editing={editing && tab === 'doc'}>
  <header class="doc-head">
    <div class="crumbs" aria-label="Расположение">
      <span>{spaceName || space}</span>
      {#each crumbs as c, i (i)}
        <span class="sep" aria-hidden="true">/</span><span class:last={i === crumbs.length - 1}>{c}</span>
      {/each}
    </div>
    {#if info}
      <div class="meta muted">
        {#if certainty}<CertaintyBadge value={certainty} /> ·{/if}
        ревизия {info.current_rev} · изменено {fmtTime(info.updated_at)}
        {#if info.kind === 'note' && info.index_state !== 'indexed'}
          · <span class="istate" title={stateText(info.index_state)}><IndexBadge state={info.index_state} decorative />{stateShort(info.index_state)}</span>
        {/if}
      </div>
      {#if readOnly}
        <p class="muted read-only" data-testid="read-only" title={readOnlyHint(spaceIn(user, space)?.owner?.name)}>{READ_ONLY_LINE}</p>
      {/if}
      {#if stalePaths.length}
        <p class="warn" role="status" data-testid="stale-note">{staleText(stalePaths)}</p>
      {/if}
      {#if tags.length || description}
        <div class="front">
          {#if description}<p class="desc">{description}</p>{/if}
          {#each tags as t (t)}<span class="chip">#{t}</span>{/each}
        </div>
      {/if}
    {/if}
    {#if info && info.kind === 'note' && (fileRefs.length || verifiedAt)}
      <FileRefs refs={fileRefs} {verifiedAt} />
    {/if}
    <!-- вкладки — полоса (§5.1 п. 4): одна строка с прокруткой на телефоне и планшете; ARIA tabs
         (бегающий `tabindex`, ←/→, Home, End — `lib/tabs.ts`); «Править» — рядом, не в tablist -->
    <div class="tabs-row">
      <div class="tabs strip" role="tablist" aria-label="Разделы заметки" use:revealSelected={tab}>
        {#each tabs as t, i (t)}
          <button
            type="button"
            role="tab"
            id={`${uid}-tab-${t}`}
            bind:this={tabEls[i]}
            aria-selected={tab === t}
            aria-controls={`${uid}-${t}`}
            tabindex={tab === t ? 0 : -1}
            onclick={() => (tab = t)}
            onkeydown={(e) => ontabkey(e, i)}
            >{TAB_TITLE[t]}{#if t === 'attachments' && attachments?.length}<span class="count">{attachments.length}</span>{/if}</button
          >
        {/each}
      </div>
      {#if info?.kind === 'note' && !editing}
        {@const area = spaceIn(user, space)}
        {#if writable && area && area.role !== 'member'}
          {#if area.kind === 'human'}
            {#if hasFeature('human_assignments')}
              <button type="button" class="edit" onclick={() => (action = 'human')}>Поручить агенту…</button>
            {/if}
          {:else if hasFeature('reflection_jobs')}
            <button type="button" class="edit" onclick={() => (action = 'reflect')}>Саморефлексия…</button>
          {/if}
        {/if}
        <!-- «Экспорт…» (M8.6) — чтение: и у участника `ro`; без признака сервера — нет -->
        {#if hasFeature('note_export')}
          <button type="button" class="edit" onclick={() => (action = 'export')}>Экспорт…</button>
        {/if}
        {#if canShare && ['knowledge', 'solution'].includes(area?.kind ?? '')}
          <button type="button" class="edit" onclick={() => (action = 'team')}>Предложить команде</button>
        {/if}
        {#if moveTarget}
          <button type="button" class="edit" onclick={() => (moving = moveTarget)}>{moveTarget === 'project' ? 'В проект…' : 'В общие'}</button>
        {/if}
        {#if writable}
          <button
            type="button"
            class="edit"
            onclick={() => {
              tab = 'doc';
              editing = true;
            }}>Править</button
          >
        {/if}
      {/if}
    </div>
    {#if action && info}
      <Lazy
        what="Действие с заметкой"
        load={() => import('./DocAction.svelte')}
        props={{ user, node: info, action, onclose: closeAction, onexpired }}
        oncancel={closeAction}
      />
    {/if}
    {#if moving && info}
      <Lazy
        what="Форма переноса"
        load={() => import('./RuleMoveDialog.svelte')}
        props={{ user, node: info, to: moving, ondone: ruleMoved, onclose: () => (moving = null), onexpired }}
        oncancel={() => (moving = null)}
      />
    {/if}
    {#if hasFeature('project_rules')}
      <!-- живая область итога переноса правила — только у сервера с правилами проекта -->
      <p class="moved" role="status" data-testid="rule-moved">{moved?.node === node ? moved.text : ''}</p>
    {/if}
  </header>

  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}
  {#if notice}
    <p class="warn" role="status">{notice}</p>
  {/if}

  <div role="tabpanel" id={`${uid}-doc`} aria-labelledby={`${uid}-tab-doc`} hidden={tab !== 'doc'}>
    {#if editing}
      <!-- редактор живёт до своего onclose: ошибка перечитывания документа не теряет правки -->
      <Editor
        {user}
        {space}
        {node}
        onsaved={() => reload()}
        onclose={() => (editing = false)}
        {onexpired}
      />
    {:else}
      {#if loading && !rendered}
        <p class="muted">Загрузка…</p>
      {/if}
      {#if rendered}
        {#if rendered.warnings.length}
          <details class="render-warnings">
            <summary>Предупреждения рендера: {rendered.warnings.length}</summary>
            <ul>
              {#each rendered.warnings as w, i (i)}<li>{w}</li>{/each}
            </ul>
          </details>
        {/if}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="doc-click" {onclick}>
          {#if rendered.toc.length >= 3}
            <details class="toc">
              <summary>Содержание</summary>
              <ul>
                {#each rendered.toc as t, i (i)}
                  <li style:--lvl={t.level}>
                    <a href={href({ name: 'node', user, space, node, anchor: encodeURIComponent(`h-${t.anchor}`) })}>{t.title}</a>
                  </li>
                {/each}
              </ul>
            </details>
          {/if}
          {#key rendered}
            <!-- HTML ответа сервера: санитизирован ammonia ({@html} — только здесь и в
                 предпросмотре редактора) -->
            <div class="doc" bind:this={body}>{@html rendered.html}</div>
          {/key}
        </div>
      {/if}
    {/if}
  </div>
  <div role="tabpanel" id={`${uid}-history`} aria-labelledby={`${uid}-tab-history`} hidden={tab !== 'history'}>
    {#if tab === 'history' && info?.kind === 'note'}
      <History {user} {node} rev={info.current_rev} {writable} onreverted={() => reload()} {onexpired} />
    {/if}
  </div>
  <div role="tabpanel" id={`${uid}-links`} aria-labelledby={`${uid}-tab-links`} hidden={tab !== 'links'}>
    {#if tab === 'links' && info}
      <Links {user} kind="node" id={info.id} {writable} {onexpired} />
    {/if}
  </div>
  <div role="tabpanel" id={`${uid}-attachments`} aria-labelledby={`${uid}-tab-attachments`} hidden={tab !== 'attachments'}>
    {#if tab === 'attachments' && info}
      {#if attachments === null}
        <p class="error" role="alert">Список вложений не загрузился.</p>
      {:else}
        <AttachmentList
          {user}
          {space}
          {node}
          items={attachments}
          {writable}
          ondetached={(a) => (attachments = (attachments ?? []).filter((x) => x !== a))}
          {onexpired}
        />
      {/if}
    {/if}
  </div>
</article>

{#if lightbox}
  <Lightbox src={lightbox.src} alt={lightbox.alt} onclose={() => (lightbox = null)} />
{/if}

<style>
  .docview {
    max-width: 860px;
    margin: 0 auto;
  }
  .docview.editing {
    max-width: 1600px;
  }
  /* «Экспорт…» и «Править» — справа в ряду вкладок, вне tablist (в нём — только вкладки) */
  .tabs-row .edit {
    flex: none;
    margin: 0 0 4px;
    padding: 3px 12px;
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text);
  }
  .doc-head {
    margin-bottom: 16px;
  }
  .crumbs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    font-size: 13px;
    color: var(--muted);
  }
  .crumbs .last {
    color: var(--text);
    font-weight: 500;
  }
  .sep {
    opacity: 0.6;
  }
  .meta {
    margin-top: 2px;
    font-size: 12px;
  }
  .read-only {
    margin: 2px 0 0;
    font-size: 12px;
    cursor: help;
  }
  .moved {
    margin: 8px 0 0;
    font-size: 13px;
  }
  /* пустая строка статуса — без отступа, но в дереве доступности (живая область) */
  .moved:empty {
    margin: 0;
  }
  .istate {
    white-space: nowrap;
  }
  .front {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    margin-top: 8px;
  }
  .desc {
    flex-basis: 100%;
    margin: 0;
    color: var(--muted);
    font-style: italic;
  }
  .chip {
    font-size: 12px;
    padding: 1px 8px;
    border-radius: 10px;
    background: var(--chip);
    color: var(--muted);
  }
  .tabs-row .tabs + .edit {
    margin-left: auto;
  }
  .tabs-row {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    margin-top: 12px;
    box-shadow: inset 0 -1px var(--border);
  }
  .tabs {
    /* раскладка — `.strip` (app.css), в ряду — сжимается (прокрутка внутри полосы); линия под
       вкладками — тенью: на узком экране вкладки прокручиваются сами (страница — нет), а
       подчёркивание активной ложится на линию без выхода за контейнер прокрутки */
    min-width: 0;
    box-shadow: inset 0 -1px var(--border);
  }
  .tabs button {
    border: 0;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    background: transparent;
    padding: 6px 12px;
    color: var(--muted);
  }
  .tabs button[aria-selected='true'] {
    color: var(--text);
    border-bottom-color: var(--accent);
  }
  .tabs .count {
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 8px;
    font-size: 12px;
    background: var(--chip);
    color: var(--muted);
  }
  .render-warnings,
  .toc {
    margin: 0 0 16px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    font-size: 14px;
  }
  .render-warnings {
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .toc ul {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
  }
  .toc li {
    --lvl: 1;
    padding: 2px 0 2px calc((var(--lvl) - 1) * 16px);
  }
  .toc a {
    color: var(--text);
    text-decoration: none;
  }
  .toc a:hover {
    color: var(--accent);
  }
  @media (max-width: 719px) {
    .docview {
      overflow-wrap: anywhere;
    }
    .tabs-row {
      flex-wrap: wrap;
      margin-top: 8px;
    }
    .tabs-row .tabs {
      order: 1;
      flex: 1 1 100%;
    }
    .tabs-row .edit {
      margin: 0;
      padding: 4px 6px;
      font-size: 13px;
      flex: 1 1 auto;
      max-width: 100%;
    }
    .tabs button {
      padding: 6px;
      font-size: 13px;
      flex-grow: 1;
    }
    .doc-head, .render-warnings, .toc {
      margin-bottom: 10px;
    }
    .render-warnings, .toc {
      padding: 0 12px;
    }
    summary, .toc a {
      min-height: 44px;
      padding: 11px 0;
      line-height: 22px;
    }
    .toc a {
      display: block;
    }
    .toc li + li {
      border-top: 1px solid var(--border);
    }
  }
  /* The list floats over the note so expanding it keeps the reading position. */
  @media screen and (max-width: 719px) and (min-height: 420px) {
    .toc {
      position: sticky;
      top: var(--header-h);
      z-index: 4;
      background: var(--panel);
    }
    .toc ul {
      position: absolute;
      inset: 100% -1px auto;
      margin: 0;
      padding: 0 12px;
      max-height: min(60vh, calc(var(--app-h) - var(--header-h) - 60px));
      overflow: auto;
      overscroll-behavior: contain;
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 0 0 8px 8px;
      box-shadow: 0 8px 20px rgb(0 0 0 / 0.12);
    }
    .toc + .doc :global([id]) {
      scroll-margin-top: calc(var(--header-h) + 56px);
    }
  }
</style>
