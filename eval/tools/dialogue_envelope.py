"""Optional transport for a consumer that understands both evidence layouts."""
import json


COLUMNS = ('kind', 'source', 'rev', 'text')


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(',', ':'), allow_nan=False).encode()


def expand(raw):
    obj = json.loads(raw)
    data = obj['evidence']
    if isinstance(data, dict):
        if (set(data) != {'columns', 'rows'} or data['columns'] != list(COLUMNS)
                or not isinstance(data['rows'], list) or not all(isinstance(r, list) for r in data['rows'])):
            raise ValueError('unknown evidence schema')
        obj['evidence'] = [dict(zip(COLUMNS, r, strict=True)) for r in data['rows']]
    return encode(obj)


def fixed(raw):
    """Fixed columns for a compatible reader, including an empty selection.

    Apply to a newly authorised request only. Reject incompatible schemas
    instead of switching layouts partway through the same session.
    """
    if raw is None:
        return None
    obj = json.loads(raw)
    rows = obj.get('evidence')
    if not isinstance(rows, list) or not all(isinstance(r, dict) and tuple(r) == COLUMNS for r in rows):
        raise ValueError('incompatible evidence fields')
    obj['evidence'] = dict(columns=COLUMNS, rows=[[r[k] for k in COLUMNS] for r in rows])
    candidate = encode(obj)
    if expand(candidate) != raw:
        raise ValueError('non-canonical request')
    return candidate


def smaller(raw, count_tokens):
    """Apply after Agent.model_request, only for a compatible downstream reader.

    count_tokens is the target tokenizer on complete UTF-8 bytes. Do not retain
    requests or token sequences between users, sessions or permission changes.
    """
    if raw is None:
        return None
    obj = json.loads(raw)
    data = obj.get('evidence')
    if (not isinstance(data, list) or not data
            or not all(isinstance(r, dict) and tuple(r) == COLUMNS for r in data)):
        return raw
    obj['evidence'] = dict(columns=COLUMNS, rows=[[r[k] for k in COLUMNS] for r in data])
    candidate = encode(obj)
    if expand(candidate) != raw:
        return raw
    original, alternative = count_tokens(raw), count_tokens(candidate)
    if not all(type(n) is int and n > 0 for n in (original, alternative)):
        raise ValueError('invalid token count')
    return candidate if alternative < original else raw
