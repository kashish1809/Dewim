//! Just enough MessagePack to talk to Neovim. Reads one value at a time from a
//! stream, so a message may arrive in any number of pieces.

use crate::Json;
use std::io::{self, Read};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    /// Only for numbers too big for `Int`.
    UInt(u64),
    Float(f64),
    /// Bytes, because Neovim may send text that isn't UTF-8.
    Str(Vec<u8>),
    Bin(Vec<u8>),
    Arr(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Ext(i8, Vec<u8>),
}

impl From<&str> for Value { fn from(v: &str) -> Self { Value::Str(v.as_bytes().to_vec()) } }
impl From<i64> for Value { fn from(v: i64) -> Self { Value::Int(v) } }
impl From<bool> for Value { fn from(v: bool) -> Self { Value::Bool(v) } }
impl From<Vec<Value>> for Value { fn from(v: Vec<Value>) -> Self { Value::Arr(v) } }

impl Value {
    pub fn text(&self) -> String {
        match self {
            Value::Str(b) | Value::Bin(b) => String::from_utf8_lossy(b).into_owned(),
            other => other.to_json().to_string(),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        if let Value::Int(i) = self { Some(*i) } else { None }
    }

    pub fn to_json(&self) -> Json {
        match self {
            Value::Nil | Value::Ext(..) => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Int(i) => Json::Int(*i),
            Value::UInt(u) => Json::Num(*u as f64),
            Value::Float(f) => Json::Num(*f),
            Value::Str(_) | Value::Bin(_) => Json::Str(self.text()),
            Value::Arr(a) => Json::Arr(a.iter().map(Value::to_json).collect()),
            Value::Map(m) => Json::Obj(m.iter().map(|(k, v)| (k.text(), v.to_json())).collect()),
        }
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Nil => out.push(0xc0),
            Value::Bool(b) => out.push(0xc2 + *b as u8),
            Value::Int(i @ -32..=127) => out.push(*i as i8 as u8),
            Value::Int(i) => {
                out.push(0xd3);
                out.extend(i.to_be_bytes());
            }
            Value::UInt(u) => {
                out.push(0xcf);
                out.extend(u.to_be_bytes());
            }
            Value::Float(f) => {
                out.push(0xcb);
                out.extend(f.to_be_bytes());
            }
            Value::Str(b) => {
                if b.len() < 32 { out.push(0xa0 | b.len() as u8) } else { head(out, 0xdb, b.len()) }
                out.extend(b);
            }
            Value::Bin(b) => {
                head(out, 0xc6, b.len());
                out.extend(b);
            }
            Value::Arr(a) => {
                if a.len() < 16 { out.push(0x90 | a.len() as u8) } else { head(out, 0xdd, a.len()) }
                a.iter().for_each(|v| v.write(out));
            }
            Value::Map(m) => {
                if m.len() < 16 { out.push(0x80 | m.len() as u8) } else { head(out, 0xdf, m.len()) }
                for (k, v) in m {
                    k.write(out);
                    v.write(out);
                }
            }
            Value::Ext(kind, b) => {
                head(out, 0xc9, b.len());
                out.push(*kind as u8);
                out.extend(b);
            }
        }
    }
}

fn head(out: &mut Vec<u8>, tag: u8, len: usize) {
    out.push(tag);
    out.extend((len as u32).to_be_bytes());
}

/// Read one value, waiting for more bytes as needed.
pub fn read(r: &mut impl Read) -> io::Result<Value> {
    value(r, 0)
}

fn value(r: &mut impl Read, depth: usize) -> io::Result<Value> {
    if depth > 100 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "nested too deeply"));
    }
    let tag = uint(r, 1)? as u8;
    Ok(match tag {
        0x00..=0x7f => Value::Int(tag as i64),
        0x80..=0x8f => map(r, (tag & 15) as u64, depth)?,
        0x90..=0x9f => arr(r, (tag & 15) as u64, depth)?,
        0xa0..=0xbf => Value::Str(bytes(r, (tag & 31) as u64)?),
        0xc0 => Value::Nil,
        0xc1 => return Err(io::Error::new(io::ErrorKind::InvalidData, "bad msgpack byte")),
        0xc2 | 0xc3 => Value::Bool(tag == 0xc3),
        0xc4..=0xc6 => Value::Bin(sized(r, tag - 0xc4)?),
        0xc7..=0xc9 => {
            let len = uint(r, 1 << (tag - 0xc7))?;
            ext(r, len)?
        }
        0xca => Value::Float(f32::from_bits(uint(r, 4)? as u32) as f64),
        0xcb => Value::Float(f64::from_bits(uint(r, 8)?)),
        0xcc..=0xcf => {
            let u = uint(r, 1 << (tag - 0xcc))?;
            i64::try_from(u).map_or(Value::UInt(u), Value::Int)
        }
        0xd0 => Value::Int(uint(r, 1)? as i8 as i64),
        0xd1 => Value::Int(uint(r, 2)? as i16 as i64),
        0xd2 => Value::Int(uint(r, 4)? as i32 as i64),
        0xd3 => Value::Int(uint(r, 8)? as i64),
        0xd4..=0xd8 => ext(r, 1 << (tag - 0xd4))?,
        0xd9..=0xdb => Value::Str(sized(r, tag - 0xd9)?),
        0xdc | 0xdd => {
            let len = uint(r, 2 << (tag - 0xdc))?;
            arr(r, len, depth)?
        }
        0xde | 0xdf => {
            let len = uint(r, 2 << (tag - 0xde))?;
            map(r, len, depth)?
        }
        0xe0..=0xff => Value::Int(tag as i8 as i64),
    })
}

/// Big-endian unsigned number of 1, 2, 4 or 8 bytes.
fn uint(r: &mut impl Read, size: usize) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b[8 - size..])?;
    Ok(u64::from_be_bytes(b))
}

/// `size` is the log2 of the length field's size.
fn sized(r: &mut impl Read, size: u8) -> io::Result<Vec<u8>> {
    let len = uint(r, 1 << size)?;
    bytes(r, len)
}

/// Grows as data arrives, so a bad length can't claim gigabytes up front.
fn bytes(r: &mut impl Read, len: u64) -> io::Result<Vec<u8>> {
    let mut out = vec![];
    r.by_ref().take(len).read_to_end(&mut out)?;
    if out.len() as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(out)
}

fn ext(r: &mut impl Read, len: u64) -> io::Result<Value> {
    let kind = uint(r, 1)? as i8;
    Ok(Value::Ext(kind, bytes(r, len)?))
}

fn arr(r: &mut impl Read, len: u64, depth: usize) -> io::Result<Value> {
    (0..len).map(|_| value(r, depth + 1)).collect::<io::Result<_>>().map(Value::Arr)
}

fn map(r: &mut impl Read, len: u64, depth: usize) -> io::Result<Value> {
    (0..len)
        .map(|_| Ok((value(r, depth + 1)?, value(r, depth + 1)?)))
        .collect::<io::Result<_>>()
        .map(Value::Map)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out one byte per read, like a slow pipe.
    struct Slow<'a>(&'a [u8]);
    impl Read for Slow<'_> {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            let n = b.len().min(self.0.len()).min(1);
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn round_trip() {
        let mut all: Vec<Value> = [0, 1, 127, 128, -1, -32, -33, 70000, i64::MIN, i64::MAX].map(Value::Int).to_vec();
        all.extend([Value::Nil, true.into(), false.into(), Value::UInt(u64::MAX), Value::Float(-1.5)]);
        all.extend([Value::Str(vec![0xff, b'a']), Value::Str(vec![b'x'; 70000]), Value::Bin(vec![1, 2])]);
        all.extend([Value::Ext(-3, vec![9; 5]), Value::Arr(vec![Value::Nil; 20])]);
        all.push(Value::Map((0..20).map(|i| (Value::Int(i), Value::Str(vec![b'k']))).collect()));
        let v = Value::Arr(all);
        let mut b = vec![];
        v.write(&mut b);
        assert_eq!(read(&mut Slow(&b)).unwrap(), v);
        assert!(read(&mut &b[..b.len() - 1]).is_err());
    }

    #[test]
    fn short_forms() {
        let cases: [(&[u8], Value); 10] = [
            (&[0xcc, 200], Value::Int(200)),
            (&[0xcd, 1, 0], Value::Int(256)),
            (&[0xd0, 0xff], Value::Int(-1)),
            (&[0xd1, 0xff, 0], Value::Int(-256)),
            (&[0xca, 0x3f, 0x80, 0, 0], Value::Float(1.0)),
            (&[0xd9, 1, b'a'], "a".into()),
            (&[0xda, 0, 1, b'a'], "a".into()),
            (&[0xd4, 0, 7], Value::Ext(0, vec![7])),
            (&[0xc7, 2, 1, 7, 8], Value::Ext(1, vec![7, 8])),
            (&[0xdc, 0, 1, 0xc0], Value::Arr(vec![Value::Nil])),
        ];
        for (b, v) in cases {
            assert_eq!(read(&mut &b[..]).unwrap(), v);
        }
        assert!(read(&mut &[0xc1][..]).is_err());
        assert!(read(&mut &[0x91u8; 500][..]).is_err());
    }
}
