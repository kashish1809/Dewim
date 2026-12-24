//! A small JSON value, parser and writer, so the core needs no dependencies.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

static NULL: Json = Json::Null;

impl Json {
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut p = Parser { b: text.as_bytes(), i: 0, depth: 0 };
        let v = p.value()?;
        p.ws();
        if p.i != p.b.len() {
            return Err(format!("unexpected data at byte {}", p.i));
        }
        Ok(v)
    }

    /// Field of an object; `Null` when missing.
    pub fn get(&self, key: &str) -> &Json {
        match self {
            Json::Obj(m) => m.get(key).unwrap_or(&NULL),
            _ => &NULL,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self { Some(s) } else { None }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Int(i) => Some(*i),
            Json::Num(n) if n.fract() == 0.0 => Some(*n as i64),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Int(i) => Some(*i as f64),
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        if let Json::Bool(b) = self { Some(*b) } else { None }
    }
    pub fn as_arr(&self) -> Option<&[Json]> {
        if let Json::Arr(a) = self { Some(a) } else { None }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    // Required arguments, with a readable error when missing.
    pub fn str_arg(&self, key: &str) -> Result<&str, String> {
        self.get(key).as_str().ok_or_else(|| format!("missing text argument '{key}'"))
    }
    pub fn int_arg(&self, key: &str) -> Result<i64, String> {
        self.get(key).as_i64().ok_or_else(|| format!("missing number argument '{key}'"))
    }
}

impl From<&str> for Json { fn from(v: &str) -> Self { Json::Str(v.to_owned()) } }
impl From<String> for Json { fn from(v: String) -> Self { Json::Str(v) } }
impl From<&String> for Json { fn from(v: &String) -> Self { Json::Str(v.clone()) } }
impl From<bool> for Json { fn from(v: bool) -> Self { Json::Bool(v) } }
impl From<i32> for Json { fn from(v: i32) -> Self { Json::Int(v as i64) } }
impl From<i64> for Json { fn from(v: i64) -> Self { Json::Int(v) } }
impl From<u32> for Json { fn from(v: u32) -> Self { Json::Int(v as i64) } }
impl From<u64> for Json { fn from(v: u64) -> Self { Json::Int(v as i64) } }
impl From<usize> for Json { fn from(v: usize) -> Self { Json::Int(v as i64) } }
impl From<f64> for Json { fn from(v: f64) -> Self { Json::Num(v) } }
impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(v: Option<T>) -> Self { v.map_or(Json::Null, Into::into) }
}
impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(v: Vec<T>) -> Self { Json::Arr(v.into_iter().map(Into::into).collect()) }
}

/// `obj! { "name" => name, "size" => 3 }`
#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut m = std::collections::BTreeMap::<String, $crate::json::Json>::new();
        $( m.insert(($k).to_string(), $crate::json::Json::from($v)); )*
        $crate::json::Json::Obj(m)
    }};
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Int(i) => write!(f, "{i}"),
            Json::Num(n) if n.is_finite() => write!(f, "{n}"),
            Json::Num(_) => f.write_str("null"),
            Json::Str(s) => write_str(f, s),
            Json::Arr(a) => {
                f.write_str("[")?;
                for (i, v) in a.iter().enumerate() {
                    if i > 0 { f.write_str(",")?; }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
            Json::Obj(m) => {
                f.write_str("{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 { f.write_str(",")?; }
                    write_str(f, k)?;
                    write!(f, ":{v}")?;
                }
                f.write_str("}")
            }
        }
    }
}

fn write_str(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_str("\"")?;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let esc = match c {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            c if (c as u32) < 0x20 => "",
            _ => continue,
        };
        f.write_str(&s[start..i])?;
        if esc.is_empty() { write!(f, "\\u{:04x}", c as u32)?; } else { f.write_str(esc)?; }
        start = i + c.len_utf8();
    }
    f.write_str(&s[start..])?;
    f.write_str("\"")
}

struct Parser<'a> { b: &'a [u8], i: usize, depth: usize }

impl Parser<'_> {
    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\n' | b'\r' | b'\t')) { self.i += 1; }
    }
    fn err<T>(&self, what: &str) -> Result<T, String> { Err(format!("{what} at byte {}", self.i)) }
    fn lit(&mut self, s: &str, v: Json) -> Result<Json, String> {
        if self.b[self.i..].starts_with(s.as_bytes()) { self.i += s.len(); Ok(v) } else { self.err("bad literal") }
    }
    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        match self.b.get(self.i) {
            Some(b'n') => self.lit("null", Json::Null),
            Some(b't') => self.lit("true", Json::Bool(true)),
            Some(b'f') => self.lit("false", Json::Bool(false)),
            Some(b'"') => self.string().map(Json::Str),
            Some(b'[' | b'{') => {
                self.depth += 1;
                if self.depth > 200 { return self.err("nested too deeply"); }
                let v = if self.b[self.i] == b'[' { self.array() } else { self.object() };
                self.depth -= 1;
                v
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.err("expected a value"),
        }
    }
    fn array(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut out = vec![];
        self.ws();
        if self.b.get(self.i) == Some(&b']') { self.i += 1; return Ok(Json::Arr(out)); }
        loop {
            out.push(self.value()?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b']') => { self.i += 1; return Ok(Json::Arr(out)); }
                _ => return self.err("expected ',' or ']'"),
            }
        }
    }
    fn object(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut out = BTreeMap::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') { self.i += 1; return Ok(Json::Obj(out)); }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') { return self.err("expected a key"); }
            let k = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') { return self.err("expected ':'"); }
            self.i += 1;
            out.insert(k, self.value()?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => { self.i += 1; return Ok(Json::Obj(out)); }
                _ => return self.err("expected ',' or '}'"),
            }
        }
    }
    fn number(&mut self) -> Result<Json, String> {
        let s = self.i;
        while matches!(self.b.get(self.i), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) { self.i += 1; }
        let t = std::str::from_utf8(&self.b[s..self.i]).unwrap_or("");
        if let Ok(i) = t.parse::<i64>() { return Ok(Json::Int(i)); }
        t.parse::<f64>().map(Json::Num).or_else(|_| self.err("bad number"))
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.b.get(self.i..self.i + 4).and_then(|h| std::str::from_utf8(h).ok());
        let v = h.and_then(|h| u32::from_str_radix(h, 16).ok());
        self.i += 4;
        v.ok_or_else(|| "bad \\u escape".to_string())
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out: Vec<u8> = vec![];
        loop {
            let Some(&c) = self.b.get(self.i) else { return self.err("unterminated string") };
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|e| e.to_string()),
                b'\\' => {
                    let Some(&e) = self.b.get(self.i) else { return self.err("bad escape") };
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n', b't' => '\t', b'r' => '\r', b'b' => '\u{8}', b'f' => '\u{c}',
                        b'"' | b'\\' | b'/' => e as char,
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.b[self.i..].starts_with(b"\\u") {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                                }
                            }
                            char::from_u32(u).unwrap_or('\u{fffd}')
                        }
                        _ => return self.err("bad escape"),
                    };
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                _ => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let t = r#"{"a":[1,-2.5,true,null],"b":"q\"\\\n\u00e9 \ud83d\ude00"}"#;
        let v = Json::parse(t).unwrap();
        assert_eq!(v.get("b").as_str().unwrap(), "q\"\\\né 😀");
        assert_eq!(Json::parse(&v.to_string()).unwrap(), v);
    }

    #[test]
    fn rejects_bad_input() {
        for t in ["", "{", "[1,]", "{\"a\"}", "\"x", "1 2", "\"\\u12\"", &"[".repeat(5000)] {
            assert!(Json::parse(t).is_err(), "{t}");
        }
    }
}
