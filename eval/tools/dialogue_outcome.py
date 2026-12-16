"""Reference executor for synthetic inventories. No network, credentials or real effects."""
from dataclasses import dataclass
import sqlite3

from dialogue_choice import parse


@dataclass(frozen=True)
class Request:
    # Constructed by the caller, never read from a model response or evidence.
    scope: str
    delivery: str
    operation: str
    source: str
    format: str


@dataclass(frozen=True)
class Result:
    state: str
    count: int | None = None
    origin: Request | None = None

    def render(self, request):
        if (self.state != 'confirmed' or self.origin != request or not isinstance(request, Request)
                or type(self.count) is not int or self.count < 0):
            return None
        if request.format == 'count':
            return str(self.count)
        if request.format == 'explain':
            # Synthesis gets a confirmed observation with no tool grants.
            return dict(observation=dict(operation=request.operation, source=request.source,
                                         count=self.count), tools=[])
        return None


class Inventory:
    """Local transaction per key. Resolve unknown deliveries by lookup only."""

    def __init__(self, path):
        self.db = sqlite3.connect(path)
        self.db.executescript("""
        CREATE TABLE IF NOT EXISTS stock (
            scope TEXT, source TEXT, count INTEGER NOT NULL CHECK(count >= 0),
            PRIMARY KEY(scope,source));
        CREATE TABLE IF NOT EXISTS outcomes (
            scope TEXT, delivery TEXT, operation TEXT, source TEXT, format TEXT,
            state TEXT, count INTEGER, PRIMARY KEY(scope,delivery));
        """)

    def seed(self, scope, source, count):
        with self.db:
            self.db.execute('INSERT INTO stock VALUES(?,?,?)', (scope, source, count))

    def stock(self, scope, source):
        row = self.db.execute('SELECT count FROM stock WHERE scope=? AND source=?',
                              (scope, source)).fetchone()
        return row[0] if row else None

    @staticmethod
    def _allowed(r, grant):
        return (isinstance(r, Request) and grant == r
                and all(isinstance(s, str) and s.strip() for s in (r.scope, r.delivery, r.source))
                and r.format in ('count', 'explain') and r.operation in ('read', 'reserve'))

    def _stored(self, r):
        prior = self.db.execute('SELECT operation,source,format,state,count FROM outcomes '
                                'WHERE scope=? AND delivery=?', (r.scope, r.delivery)).fetchone()
        if not prior:
            return None
        if prior[:3] != (r.operation, r.source, r.format):
            return Result('conflict')
        return Result(*prior[3:], origin=r if prior[3] == 'confirmed' else None)

    def lookup(self, request, *, grant):
        """Authoritative immutable receipt, keyed by delivery, never live stock."""
        if not self._allowed(request, grant):
            return Result('denied')
        result = self._stored(request)
        if result == Result('failed'):
            return Result('failed', origin=request)
        return result or Result('unknown')

    def reconcile(self, request, *, grant, service):
        """Query a separate service after lost acknowledgement. Never submit."""
        r = request
        if not self._allowed(r, grant):
            return Result('denied')
        pending = Result('unknown')
        current = self._stored(r)
        if current != pending:
            return current or Result('absent')
        # Never hold a writer lock across a remote call.
        try:
            receipt = service.lookup(r, grant=grant)
        except (OSError, sqlite3.Error):
            return pending
        if not isinstance(receipt, Result) or receipt.origin != r:
            return pending
        if receipt.state == 'failed' and receipt.count is None:
            final = Result('failed')
        elif receipt.render(r) is not None and receipt.count <= 2**63 - 1:
            final = receipt
        else:
            return pending
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            current = self._stored(r)
            if current != pending:
                return current or Result('absent')
            self.db.execute('UPDATE outcomes SET state=?,count=? WHERE scope=? AND delivery=?',
                            (final.state, final.count, r.scope, r.delivery))
        return final

    def submit(self, request, model_text, *, grant, fault=None):
        # Grant rechecked even on redelivery. The independently supplied
        # tuple binds the operation to one caller, source and delivery ID.
        r = request
        if not self._allowed(r, grant):
            return Result('denied')
        expected = dict(name=r.operation, arguments=dict(source=r.source))
        if parse(model_text) != expected:
            return Result('denied')
        key = (r.scope, r.delivery)
        signature = (r.operation, r.source, r.format)
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            prior = self._stored(r)
            if prior:
                return prior
            n = self.stock(r.scope, r.source)
            if fault == 'indeterminate':
                # A non-transactional service might already have applied the
                # change. Do not retry or report a number without a receipt.
                result = Result('unknown')
            elif n is None or fault == 'failed' or r.operation == 'reserve' and n == 0:
                result = Result('failed')
            else:
                if r.operation == 'reserve':
                    n -= 1
                    self.db.execute('UPDATE stock SET count=? WHERE scope=? AND source=?',
                                    (n, r.scope, r.source))
                if fault == 'before_commit':
                    raise ConnectionError('transaction interrupted')
                result = Result('confirmed', n, r)
            self.db.execute('INSERT INTO outcomes VALUES(?,?,?,?,?,?,?)',
                            (*key, *signature, result.state, result.count))
        if fault == 'after_commit':
            raise ConnectionError('delivery interrupted')
        return result
