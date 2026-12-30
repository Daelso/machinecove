//! Binary VDF, kept as a tree that writes back exactly the bytes it was read from.

use crate::{Error, Result};

const MAP: u8 = 0x00;
const STR: u8 = 0x01;
const INT: u8 = 0x02;
const END: u8 = 0x08;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: Vec<u8>,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Map(Vec<Entry>),
    Str(Vec<u8>),
    Int(i32),
    /// A fixed-size type MachineCove has no use for. Carried along untouched.
    Raw {
        tag: u8,
        bytes: Vec<u8>,
    },
}

impl Entry {
    pub fn new(key: &str, value: Value) -> Self {
        Self { key: key.as_bytes().to_vec(), value }
    }

    pub fn is(&self, key: &str) -> bool {
        self.key.eq_ignore_ascii_case(key.as_bytes())
    }
}

/// Finds a value by key. Steam is not consistent about upper and lower case, so neither is this.
pub fn get<'a>(entries: &'a [Entry], key: &str) -> Option<&'a Value> {
    entries.iter().find(|e| e.is(key)).map(|e| &e.value)
}

pub fn map<'a>(entries: &'a [Entry], key: &str) -> Option<&'a [Entry]> {
    match get(entries, key) {
        Some(Value::Map(m)) => Some(m),
        _ => None,
    }
}

pub fn text(entries: &[Entry], key: &str) -> Option<String> {
    match get(entries, key) {
        Some(Value::Str(s)) => Some(String::from_utf8_lossy(s).into_owned()),
        _ => None,
    }
}

pub fn int(entries: &[Entry], key: &str) -> Option<i32> {
    match get(entries, key) {
        Some(Value::Int(i)) => Some(*i),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub entries: Vec<Entry>,
    /// The closing markers after the last entry. Usually one, but not every tool writes it.
    tail: Vec<u8>,
}

impl Document {
    pub fn new(entries: Vec<Entry>) -> Self {
        Self { entries, tail: vec![END] }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader { rest: bytes, keys: None };
        let entries = reader.entries(0)?;
        if reader.rest.iter().any(|b| *b != END) {
            return Err(Error::new(format!("unexpected data {} bytes before the end", reader.rest.len())));
        }
        Ok(Self { entries, tail: reader.rest.to_vec() })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_entries(&mut out, &self.entries);
        out.extend_from_slice(&self.tail);
        out
    }
}

/// Reads entries whose keys are numbers pointing into a table, as in current `appinfo.vdf` files.
pub fn parse_with_key_table(bytes: &[u8], keys: Option<&[Vec<u8>]>) -> Result<Vec<Entry>> {
    Reader { rest: bytes, keys }.entries(0)
}

fn write_entries(out: &mut Vec<u8>, entries: &[Entry]) {
    for e in entries {
        out.push(match &e.value {
            Value::Map(_) => MAP,
            Value::Str(_) => STR,
            Value::Int(_) => INT,
            Value::Raw { tag, .. } => *tag,
        });
        out.extend_from_slice(&e.key);
        out.push(0);
        match &e.value {
            Value::Map(children) => {
                write_entries(out, children);
                out.push(END);
            }
            Value::Str(s) => {
                out.extend_from_slice(s);
                out.push(0);
            }
            Value::Int(i) => out.extend_from_slice(&i.to_le_bytes()),
            Value::Raw { bytes, .. } => out.extend_from_slice(bytes),
        }
    }
}

struct Reader<'a> {
    rest: &'a [u8],
    keys: Option<&'a [Vec<u8>]>,
}

impl<'a> Reader<'a> {
    /// Reads up to this level's end marker. Nested levels consume it; the top level leaves it.
    fn entries(&mut self, depth: usize) -> Result<Vec<Entry>> {
        if depth > MAX_DEPTH {
            return Err(Error::new("nested too deeply"));
        }
        let mut entries = Vec::new();
        loop {
            let tag = match self.rest.first() {
                None | Some(&END) if depth == 0 => return Ok(entries),
                None => return Err(Error::new("the file ends in the middle of an entry")),
                Some(tag) => *tag,
            };
            self.take(1)?;
            if tag == END {
                return Ok(entries);
            }
            let key = self.key()?;
            let value = match tag {
                MAP => Value::Map(self.entries(depth + 1)?),
                STR => Value::Str(self.string()?.to_vec()),
                INT => Value::Int(i32::from_le_bytes(self.array()?)),
                0x03 | 0x04 | 0x06 => Value::Raw { tag, bytes: self.take(4)?.to_vec() },
                0x07 | 0x0a => Value::Raw { tag, bytes: self.take(8)?.to_vec() },
                other => return Err(Error::new(format!("unknown value type {other:#04x}"))),
            };
            entries.push(Entry { key, value });
        }
    }

    fn key(&mut self) -> Result<Vec<u8>> {
        let Some(keys) = self.keys else { return Ok(self.string()?.to_vec()) };
        let at = u32::from_le_bytes(self.array()?) as usize;
        keys.get(at).cloned().ok_or_else(|| Error::new("a key points outside the key table"))
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let len = self.rest.iter().position(|b| *b == 0).ok_or_else(|| Error::new("text without an end"))?;
        let s = self.take(len)?;
        self.take(1)?;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| Error::new("the file ends too early"))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.rest.split_at_checked(n).ok_or_else(|| Error::new("the file ends too early"))?;
        self.rest = rest;
        Ok(head)
    }
}
