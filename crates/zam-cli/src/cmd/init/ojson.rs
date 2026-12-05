//! JSON с сохранением порядка ключей для слияния настроек агента (`.claude/settings.json`,
//! `.codex/hooks.json`, `.mcp.json`): чужие ключи остаются на своих местах.
//!
//! `serde_json::Map` в сборке клиента сортирует ключи (без `preserve_order`; включать его
//! нельзя — фича объединилась бы с сервером в общей сборке рабочего пространства и поменяла бы
//! порядок его ответов), поэтому — своё дерево значений поверх парсера `serde_json`.
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Number, Value};

/// Значение JSON; у объекта — пары в порядке файла.
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(Number),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    /// Разбор текста; ошибка — с номером строки и столбца.
    pub fn parse(text: &str) -> Result<J, String> {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }

    /// Текст с отступом в 2 пробела и переводом строки в конце (тесты; файлы агента пишутся с
    /// их собственным отступом — [`J::pretty_with`]).
    #[cfg(test)]
    pub fn pretty(&self) -> String {
        self.pretty_with(b"  ")
    }

    /// Текст с отступом `indent` (пробелы или табуляция) на уровень и переводом строки в конце.
    pub fn pretty_with(&self, indent: &[u8]) -> String {
        let mut buf = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(indent);
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
        if self.serialize(&mut ser).is_err() {
            return String::new();
        }
        let mut s = String::from_utf8(buf).unwrap_or_default();
        s.push('\n');
        s
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(p) => p.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut J> {
        match self {
            J::Obj(p) => p.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Значение ключа: замена на месте или добавление в конец объекта.
    pub fn set(&mut self, key: &str, v: J) {
        if let J::Obj(p) = self {
            match p.iter_mut().find(|(k, _)| k == key) {
                Some((_, old)) => *old = v,
                None => p.push((key.to_string(), v)),
            }
        }
    }

    /// Значение ключа-объекта (создаётся пустым в конце, если его нет).
    pub fn entry_obj(&mut self, key: &str) -> Option<&mut J> {
        if self.get(key).is_none() {
            self.set(key, J::Obj(Vec::new()));
        }
        self.get_mut(key)
    }
}

impl From<&Value> for J {
    fn from(v: &Value) -> J {
        match v {
            Value::Null => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Number(n) => J::Num(n.clone()),
            Value::String(s) => J::Str(s.clone()),
            Value::Array(a) => J::Arr(a.iter().map(J::from).collect()),
            Value::Object(o) => J::Obj(o.iter().map(|(k, v)| (k.clone(), J::from(v))).collect()),
        }
    }
}

impl Serialize for J {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            J::Null => s.serialize_unit(),
            J::Bool(b) => s.serialize_bool(*b),
            J::Num(n) => n.serialize(s),
            J::Str(v) => s.serialize_str(v),
            J::Arr(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(v)?;
                }
                seq.end()
            }
            J::Obj(p) => {
                let mut m = s.serialize_map(Some(p.len()))?;
                for (k, v) in p {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
    }
}

struct JVisitor;

impl<'de> Visitor<'de> for JVisitor {
    type Value = J;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("значение JSON")
    }

    fn visit_bool<E>(self, v: bool) -> Result<J, E> {
        Ok(J::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<J, E> {
        Ok(J::Num(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<J, E> {
        Ok(J::Num(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<J, E> {
        Number::from_f64(v)
            .map(J::Num)
            .ok_or_else(|| E::custom("число вне JSON"))
    }

    fn visit_str<E>(self, v: &str) -> Result<J, E> {
        Ok(J::Str(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<J, E> {
        Ok(J::Str(v))
    }

    fn visit_unit<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }

    fn visit_none<E>(self) -> Result<J, E> {
        Ok(J::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<J, D::Error> {
        J::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
        let mut v = Vec::new();
        while let Some(x) = a.next_element()? {
            v.push(x);
        }
        Ok(J::Arr(v))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
        // повтор ключа — последнее значение на месте первого (как у JSON.parse)
        let mut obj = J::Obj(Vec::new());
        while let Some((k, v)) = a.next_entry::<String, J>()? {
            obj.set(&k, v);
        }
        Ok(obj)
    }
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<J, D::Error> {
        d.deserialize_any(JVisitor)
    }
}

/// Значение JSON с диапазоном байт `start..end` в тексте — для точечной правки без
/// переписывания файла (автоподъём сроков хуков, M8.9 T12): всё вне правки остаётся байт в байт.
#[derive(Debug)]
pub struct Spanned {
    pub start: usize,
    pub end: usize,
    pub node: Node,
}

/// Вид значения [`Spanned`]: у объекта — члены в порядке файла, повторы ключей — все.
#[derive(Debug)]
pub enum Node {
    Scalar,
    Arr(Vec<Spanned>),
    Obj(Vec<Member>),
}

/// Член объекта [`Spanned`]: ключ (раскодированный), диапазон ключа в кавычках и значение.
#[derive(Debug)]
pub struct Member {
    pub key: String,
    pub key_start: usize,
    pub key_end: usize,
    pub value: Spanned,
}

impl Spanned {
    /// Разбор текста (без BOM) с диапазонами; некорректный JSON — ошибка разбора `serde_json`.
    pub fn parse(text: &str) -> Result<Spanned, String> {
        // проверка — парсером `serde_json` (ошибка с позицией); дальше текст заведомо корректен
        serde_json::from_str::<de::IgnoredAny>(text).map_err(|e| e.to_string())?;
        let mut s = Scan {
            t: text,
            b: text.as_bytes(),
            i: 0,
        };
        s.value()
    }

    /// Члены объекта; не объект — пусто.
    pub fn members(&self) -> &[Member] {
        match &self.node {
            Node::Obj(m) => m,
            _ => &[],
        }
    }

    /// Члены объекта без повторов ключа: из повторов — последний (как `JSON.parse` и
    /// [`J::parse`]: последнее значение действует).
    pub fn entries(&self) -> impl Iterator<Item = &Member> {
        let m = self.members();
        m.iter()
            .enumerate()
            .filter(move |(i, x)| !m[i + 1..].iter().any(|y| y.key == x.key))
            .map(|(_, x)| x)
    }

    /// Значение ключа объекта (из повторов — последнее); нет — `None`.
    pub fn get(&self, key: &str) -> Option<&Spanned> {
        self.members()
            .iter()
            .rev()
            .find(|m| m.key == key)
            .map(|m| &m.value)
    }

    /// Элементы массива; не массив — пусто.
    pub fn items(&self) -> &[Spanned] {
        match &self.node {
            Node::Arr(a) => a,
            _ => &[],
        }
    }
}

/// Сканер диапазонов [`Spanned::parse`] по заведомо корректному JSON.
struct Scan<'a> {
    t: &'a str,
    b: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.b.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("ожидался «{}» в позиции {}", c as char, self.i))
        }
    }

    /// Строка в кавычках: диапазон с кавычками.
    fn string(&mut self) -> Result<(usize, usize), String> {
        self.expect(b'"')?;
        let start = self.i - 1;
        loop {
            match self.b.get(self.i) {
                Some(b'\\') => self.i += 2,
                Some(b'"') => {
                    self.i += 1;
                    return Ok((start, self.i));
                }
                Some(_) => self.i += 1,
                None => return Err("строка не закрыта".into()),
            }
        }
    }

    fn value(&mut self) -> Result<Spanned, String> {
        self.ws();
        let start = self.i;
        let node = match self.b.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let mut members = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                } else {
                    loop {
                        let (key_start, key_end) = self.string()?;
                        let key = serde_json::from_str::<String>(&self.t[key_start..key_end])
                            .map_err(|e| e.to_string())?;
                        self.expect(b':')?;
                        let value = self.value()?;
                        members.push(Member {
                            key,
                            key_start,
                            key_end,
                            value,
                        });
                        self.ws();
                        match self.b.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err(format!("ожидался «,» или «}}» в позиции {}", self.i)),
                        }
                        self.ws();
                    }
                }
                Node::Obj(members)
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                } else {
                    loop {
                        items.push(self.value()?);
                        self.ws();
                        match self.b.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err(format!("ожидался «,» или «]» в позиции {}", self.i)),
                        }
                    }
                }
                Node::Arr(items)
            }
            Some(b'"') => {
                self.string()?;
                Node::Scalar
            }
            Some(_) => {
                // число, true, false, null — до разделителя
                while !matches!(
                    self.b.get(self.i),
                    None | Some(b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')
                ) {
                    self.i += 1;
                }
                if self.i == start {
                    return Err(format!("нет значения в позиции {start}"));
                }
                Node::Scalar
            }
            None => return Err("нет значения".into()),
        };
        Ok(Spanned {
            start,
            end: self.i,
            node,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_key_order_and_values() {
        let text = r#"{"z": 1, "a": {"y": [true, null, 1.5, "s"], "b": -3}, "m": {}}"#;
        let j = J::parse(text).unwrap();
        let out = serde_json::to_string(&j).unwrap();
        assert_eq!(
            out,
            r#"{"z":1,"a":{"y":[true,null,1.5,"s"],"b":-3},"m":{}}"#
        );
        assert_eq!(J::parse(&j.pretty()).unwrap(), j);
    }

    #[test]
    fn set_replaces_in_place_or_appends() {
        let mut j = J::parse(r#"{"a": 1, "b": 2}"#).unwrap();
        j.set("a", J::Str("x".into()));
        j.set("c", J::Null);
        assert_eq!(
            serde_json::to_string(&j).unwrap(),
            r#"{"a":"x","b":2,"c":null}"#
        );
    }

    /// Отступ уровня — как задан; 2 пробела — то же, что [`J::pretty`].
    #[test]
    fn pretty_with_indent() {
        let j = J::parse(r#"{"a": [1, {"b": true}], "c": {}}"#).unwrap();
        assert_eq!(j.pretty_with(b"  "), j.pretty());
        assert_eq!(
            j.pretty_with(b"\t"),
            "{\n\t\"a\": [\n\t\t1,\n\t\t{\n\t\t\t\"b\": true\n\t\t}\n\t],\n\t\"c\": {}\n}\n"
        );
        assert!(
            j.pretty_with(b"    ")
                .starts_with("{\n    \"a\": [\n        1,")
        );
    }

    #[test]
    fn parse_error_has_position() {
        let e = J::parse("{\n  \"a\": ,\n}").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        let e = Spanned::parse("{\n  \"a\": ,\n}").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
    }

    /// Диапазоны: значения, ключи (с экранированием), вложенность, пустые объект и массив;
    /// повтор ключа — действует последний.
    #[test]
    fn spans_of_values_and_keys() {
        let text = "{ \"a\\u0062\" : [1, {\"t\":-2.5e3}, [], {}],\r\n\t\"s\": \"x\\\"y\", \"n\": null, \"s\": true }";
        let s = Spanned::parse(text).unwrap();
        assert_eq!((s.start, s.end), (0, text.len()));
        let m = s.members();
        assert_eq!(
            m.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
            ["ab", "s", "n", "s"]
        );
        assert_eq!(&text[m[0].key_start..m[0].key_end], "\"a\\u0062\"");
        let arr = &m[0].value;
        assert_eq!(&text[arr.start..arr.end], "[1, {\"t\":-2.5e3}, [], {}]");
        let items = arr.items();
        assert_eq!(items.len(), 4);
        let t = items[1].get("t").unwrap();
        assert_eq!(&text[t.start..t.end], "-2.5e3");
        assert!(items[2].items().is_empty() && items[3].members().is_empty());
        let sv = s.get("s").unwrap();
        assert_eq!(&text[sv.start..sv.end], "true");
        assert_eq!(&text[m[1].value.start..m[1].value.end], "\"x\\\"y\"");
        assert_eq!(
            s.entries().map(|m| m.key.as_str()).collect::<Vec<_>>(),
            ["ab", "n", "s"]
        );
    }
}
