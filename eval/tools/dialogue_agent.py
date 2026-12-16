"""Reference REST client. One instance per authenticated principal, scope and session.
The caller owns the exact prompt, retained context, model and tool execution.
"""
from collections import OrderedDict
import hashlib
import json
import time
from urllib.parse import quote
from urllib.request import build_opener, HTTPRedirectHandler, ProxyHandler, Request


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def transport(base, token, timeout=2, *, direct=False):
    """base includes /api/v1. Do not follow redirects with credentials."""
    opener = build_opener(ProxyHandler({}), NoRedirect) if direct else build_opener(NoRedirect)

    def send(method, path, body, headers):
        data = None if body is None else json.dumps(body).encode()
        request = Request(base.rstrip('/') + path, method=method, data=data,
                          headers={**headers, 'Content-Type': 'application/json',
                                   'Authorization': 'Bearer ' + token})
        with opener.open(request, timeout=timeout) as response:
            payload = response.read(4_194_305)
            if len(payload) > 4_194_304:
                raise ValueError('oversized response')
            return json.loads(payload) if payload else None
    return send


def component(value):
    if not value or value in ('.', '..'):
        raise ValueError('missing identifier')
    return quote(value, safe='')


class ReadUnavailable(ValueError):
    """Single-item read returned no authorized evidence."""


class Agent:
    def __init__(self, send, solution, session, agent, clock=time.monotonic, *, file_digest=None):
        self._send, self._clock = send, clock
        self.solution, self.session, self.agent = solution, session, agent
        self.session_path = '/sessions/' + component(session)
        self.path = self.session_path + '/context'
        self._scope = object()
        self.epoch = 0
        self.features = set()
        self._retained = OrderedDict()
        self._recoveries = OrderedDict()
        self._file_digest = file_digest

    def call(self, method, path, body=None, **headers):
        try:
            return self._send(method, path, body, {'X-Zam-Session': self.session,
                                                   'X-Zam-Solution': self.solution, **headers})
        except PermissionError:
            self.invalidate()
            raise
        except OSError as exc:
            if getattr(exc, 'code', None) in (401, 403, 404):
                self.invalidate()
            raise

    def invalidate(self):
        self._scope = object()
        self._retained.clear()

    def open(self, parent_id=None):
        self.invalidate()
        registration = dict(id=self.session, solution=self.solution, agent=self.agent)
        if parent_id is not None:
            if not parent_id.strip() or parent_id.strip() == self.session:
                raise ValueError('invalid parent')
            registration['parent_id'] = parent_id
        self.features = set(self.call('GET', '/health').get('features', []))
        self.call('POST', '/sessions', registration)
        return self.recall('session_start')

    def recall(self, event, **options):
        if 'recall_timeout' in self.features:
            options['timeout_ms'] = 1500
        return self.call('POST', '/recall', dict(event=event, solution=self.solution, **options))

    def context(self, turn, query, budget=4096, state_rev=None, *, clean=False):
        # Always ask the server again. A receipt carries no right to reuse content.
        if clean:
            if not {'context_clean', 'context_blocks_v2'}.issubset(self.features):
                raise ValueError('clean context unavailable')
            if self.agent not in ('codex', 'kimi-code') or not query.strip():
                raise ValueError('invalid clean context request')
        if 'context_blocks_v2' not in self.features:
            return dict(version=1, recall=self.recall('prompt', prompt=query, budget_tokens=budget))
        request = dict(version=2, epoch=self.epoch, turn=turn, agent=self.agent,
                       budget_tokens=budget, query=query, timeout_ms=1500)
        if clean:
            request['clean'] = True
        if state_rev is not None:
            request['state_rev'] = state_rev
        packet = self.call('POST', self.path, request)
        if packet['version'] != 2 or packet['epoch'] != self.epoch:
            raise ValueError('stale context')
        cost = packet['cost']
        if any(b.get('stale') or not self.fresh(b) for b in packet['blocks']):
            self.invalidate()
            raise ValueError('unverified source')
        missing = set(packet['missing']) - {'earlier_page'}
        if (cost['required_overflow'] or cost['total'] > min(cost['cap'], budget)
                or missing - {'ambiguous_target', 'conflicting_evidence', 'read_required', 'state_changed'}):
            action = 'original'
        elif {'ambiguous_target', 'conflicting_evidence'}.intersection(packet['missing']):
            action = 'clarify'
        elif 'state_changed' in packet['missing']:
            action = 'refresh'
        else:
            action = 'read' if missing else 'continue'
        # Local capability only. Never put it in a request or a stored receipt.
        return dict(packet, action=action, _scope=self._scope)

    def check_packet(self, packet):
        if packet.get('_scope') is not self._scope or packet['epoch'] != self.epoch:
            raise ValueError('foreign or expired context')
        if not all(self.fresh(block) for block in packet['blocks']):
            self.invalidate()
            raise ValueError('workspace changed')

    def model_request(self, turn, query, instructions, *, catalog, allowed=(), budget=4096,
                      tools_last=False):
        """Assemble a new, provider-neutral request. Tool grants come from the caller.

        Return the receipt-bearing packet separately. The caller must handle
        read/clarify/recovery before generation, and acknowledge after delivery.
        No prior tool grants or evidence are implicitly reused.
        For a varying tool set, tools_last keeps shared evidence before the
        changing grant. The caller must preserve JSON order to measure it.
        """
        if not instructions.strip() or isinstance(allowed, str):
            raise ValueError('invalid instructions or tool grant')
        names = set(allowed)
        if any(not isinstance(k, str) or not k or k not in catalog or catalog[k].get('name') != k
               for k in names):
            raise ValueError('invalid instructions or tool grant')
        names = sorted(names)
        packet = self.context(turn, query, budget, clean=True)
        if packet['action'] != 'continue':
            return packet, None
        self.check_packet(packet)
        # Dynamic, untrusted evidence is data. Never concatenate it with
        # instructions or promote a source to a higher authority.
        evidence = [{k: b[k] for k in ('kind', 'source', 'rev', 'text') if k in b}
                    for b in packet['blocks']]
        payload = dict(instructions=instructions, tools=[catalog[k] for k in names],
                       evidence=evidence, query=query)
        if tools_last:
            payload['tools'] = payload.pop('tools')
        return packet, json.dumps(payload, ensure_ascii=False, separators=(',', ':'),
                                  allow_nan=False).encode()

    def fresh(self, block):
        """file_digest is a trusted, root-confined BLAKE3 reader supplied by the caller."""
        for path, digest in block.get('files', {}).items():
            if (not self._file_digest or not digest or ':' in path
                    or any(p in ('', '.', '..') for p in path.replace(chr(92), '/').split('/'))
                    or self._file_digest(path) != digest):
                return False
        return True

    def key(self, block, representation='full'):
        return (self.solution, self.session, self.agent, self.epoch, block['source'], block['rev'],
                tuple(block.get('range') or ()), block.get('seq'), block['kind'], block.get('status'),
                representation, tuple(sorted(block.get('files', {}).items())),
                hashlib.sha256(block['text'].encode()).digest())

    def delivery(self, packet, messages, origins):
        """Match exact, trusted message spans from hook/MCP/proxy in the *final* model input.

        origins are returned by mark_span while assembling messages. No scanning user text
        for apparent IDs, no suppression from the server's earlier seen flags.
        """
        self.check_packet(packet)
        retained = set()
        for scope, channel, key, index, start, end in origins:
            if (scope is not self._scope or not 0 <= index < len(messages)
                    or channel not in ('hook', 'mcp', 'proxy')):
                continue
            message = messages[index]
            body = message.get('content')
            if (message.get('role') in ('tool', 'developer', 'system') and isinstance(body, str)
                    and 0 <= start < end <= len(body)
                    and hashlib.sha256(body[start:end].encode()).digest() == key[-1]):
                retained.add(key)
        return self.additions(packet, retained)

    def mark_span(self, packet, channel, block, index, start=0, representation='full'):
        self.check_packet(packet)
        if (block not in packet['blocks'] or channel not in ('hook', 'mcp', 'proxy')
                or not block['text'] or index < 0 or start < 0):
            raise ValueError('unknown delivery')
        return (self._scope, channel, self.key(block, representation), index, start,
                start + len(block['text']))

    def additions(self, packet, retained, representation='full'):
        """retained = exact keys still in the current model input. Never trust a previous read alone."""
        self.check_packet(packet)
        if packet['action'] not in ('continue', 'read'):
            raise ValueError('context cannot be applied')
        now = self._clock()
        return [b for b in packet['blocks'] if (key := self.key(b, representation)) not in retained
                or self._retained.get(key, 0) <= now]

    def acknowledge(self, packet, attempt, phase, actual_cost, included=(), representation='full'):
        self.check_packet(packet)
        if phase == 'included' and packet['action'] not in ('continue', 'read'):
            raise ValueError('context cannot be included')
        keys = {self.key(b, representation) for b in included}
        if not keys.issubset({self.key(b, representation) for b in packet['blocks']}):
            raise ValueError('unrelated acknowledgement')
        receipt = dict(receipt=packet['receipt'], epoch=self.epoch, attempt=attempt, phase=phase,
                       elapsed_ms=packet['elapsed_ms'], gaps=len(packet['coverage']['gaps']), cost=actual_cost)
        result = self.call('POST', self.path + '/receipts', receipt)
        if phase == 'included' and result['accepted']:
            for key in keys:
                self._retained[key] = self._clock() + 3600
                self._retained.move_to_end(key)
                if len(self._retained) > 4096:
                    self._retained.popitem(last=False)

    def recover(self, event_id):
        # Server recovery changes session_seen. Never repeat a possibly applied
        # operation. On lost response, rebuild from a fresh context and explicit reads.
        if event_id in self._recoveries:
            if self._recoveries[event_id] != self.epoch:
                raise ValueError('replayed old recovery')
            return None
        else:
            self.epoch += 1
            self._retained.clear()
            self._recoveries[event_id] = self.epoch
            if len(self._recoveries) > 128:
                self._recoveries.popitem(last=False)
        return self.recall('recovery')

    def read(self, source, *, budget=1024, span=None, focus=None, if_rev=None, locator=None):
        if sum(x is not None for x in (span, focus, locator)) > 1:
            raise ValueError('choose one representation')
        item = dict(id=source, tier='L2')
        if locator:
            item['locator'] = locator
        if span is not None:
            item['range'] = span
        if focus and 'focus' in self.features:
            item.update(focus=focus, tier='focus')
        if if_rev is not None:
            item['if_rev'] = if_rev
        result = self.call('POST', '/read', dict(items=[item], format='json', budget_tokens=budget))
        items = result.get('items', [])
        if len(items) != 1 or items[0].get('error') or items[0].get('id') != source:
            self.invalidate()
            raise ReadUnavailable('unavailable source')
        if items[0].get('budget'):
            raise ReadUnavailable('insufficient read budget')
        return result

    def as_of(self, source, timestamp):
        if 'entry_as_of' not in self.features:
            raise ReadUnavailable('historical lookup unavailable')
        kind, raw = source.split(':', 1)
        if kind not in ('n', 'k', 'i', 'c', 'q', 't'):
            raise ValueError('unsupported history')
        path = ('/nodes/' if kind == 'n' else '/entries/') + component(raw) + '/revisions'
        history = self.call('GET', path + '?as_of=' + component(timestamp))
        rows = history if kind == 'n' else history['items']
        if len(rows) != 1:
            raise ReadUnavailable('no revision as of requested time')
        row = rows[0]
        if kind == 'n':
            row = self.call('GET', path + '/' + str(row['rev']))
        return dict(row, historical=True, as_of=timestamp)

    def observation(self, seq, call, *, text=None, start=0, limit=8192):
        if 'observation_ranges' not in self.features or seq < 1 or call < 0:
            raise ReadUnavailable('observation unavailable')
        path = self.session_path + f'/steps/{seq}/observations/{call}'
        if text is not None:
            return self.call('POST', path, dict(text=text))
        return self.call('GET', path + f'?start={start}&limit={limit}')

    def record_step(self, step):
        """One explicitly sanitized Step. For a retry, pass exactly the same Step."""
        if 'memory_proxy' not in self.features:
            raise ValueError('steps unsupported')
        if step['agent'] != self.agent or step['seq'] < 1:
            raise ValueError('invalid step')
        return self.call('POST', self.session_path + '/steps',
                         dict(agent=self.agent, solution=self.solution, steps=[step]))

    def entry(self, raw_id):
        """Reconcile a lost write or an If-Match conflict before another edit."""
        return self.call('GET', '/entries/' + component(raw_id))

    def create_task(self, title, next_step, key):
        if not key:
            raise ValueError('idempotency key required')
        return self.call('POST', '/spaces/' + component(self.solution) + '/entries',
                         dict(kind='task', title=title, body='', data=dict(next_step=next_step)),
                         **{'Idempotency-Key': key})

    def claim(self, raw_id):
        return self.call('POST', '/entries/' + component(raw_id) + '/claim', dict(ttl_min=120))

    def status(self, raw_id, rev, status, next_step):
        # A conflict, missing precondition or ambiguous write must be reconciled with GET.
        return self.call('PATCH', '/entries/' + component(raw_id),
                         dict(status=status, next_step=next_step), **{'If-Match': f'"{rev}"'})

    def feedback(self, raw_id, useful):
        return self.call('POST', '/entries/' + component(raw_id) + '/feedback',
                         dict(value='useful' if useful else 'useless'))
