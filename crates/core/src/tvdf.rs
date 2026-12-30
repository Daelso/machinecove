//! Text VDF, read as a tree that remembers where each part sits in the file.
//!
//! There is no writer on purpose. `compat` edits the original bytes in place, so nothing that
//! MachineCove does not understand can be reformatted or lost.

use crate::{Error, Result};
use std::ops::Range;

const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub struct Node {
    pub key: Vec<u8>,
    /// Where the key's token starts.
    pub start: usize,
    pub value: NodeValue,
}

#[derive(Debug, Clone)]
pub enum NodeValue {
    Text {
        value: Vec<u8>,
        span: Range<usize>,
    },
    /// `close` is the position of the closing brace.
    Block {
        children: Vec<Node>,
        close: usize,
    },
}

impl Node {
    pub fn is(&self, key: &str) -> bool {
        self.key.eq_ignore_ascii_case(key.as_bytes())
    }

    pub fn end(&self) -> usize {
        match &self.value {
            NodeValue::Text { span, .. } => span.end,
            NodeValue::Block { close, .. } => close + 1,
        }
    }
}

pub fn find<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
    nodes.iter().find(|n| n.is(key))
}

pub fn block<'a>(nodes: &'a [Node], key: &str) -> Option<&'a [Node]> {
    match &find(nodes, key)?.value {
        NodeValue::Block { children, .. } => Some(children),
        NodeValue::Text { .. } => None,
    }
}

pub fn text(nodes: &[Node], key: &str) -> Option<String> {
    match &find(nodes, key)?.value {
        NodeValue::Text { value, .. } => Some(String::from_utf8_lossy(value).into_owned()),
        NodeValue::Block { .. } => None,
    }
}

pub fn parse(src: &[u8]) -> Result<Vec<Node>> {
    let mut p = Parser { src, at: 0 };
    if src.starts_with(b"\xef\xbb\xbf") {
        p.at = 3;
    }
    Ok(p.nodes(0)?.0)
}

enum Token {
    Word { value: Vec<u8>, span: Range<usize>, quoted: bool },
    Open,
    Close(usize),
    Eof,
}

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn nodes(&mut self, depth: usize) -> Result<(Vec<Node>, usize)> {
        if depth > MAX_DEPTH {
            return Err(Error::new("nested too deeply"));
        }
        let mut nodes = Vec::new();
        loop {
            let (key, start) = match self.token()? {
                Token::Word { value, quoted: false, .. } if value.starts_with(b"[") => continue,
                Token::Word { value, span, .. } => (value, span.start),
                Token::Close(at) if depth > 0 => return Ok((nodes, at)),
                Token::Eof if depth == 0 => return Ok((nodes, self.at)),
                Token::Eof => return Err(self.error("the file ends inside a block")),
                Token::Open | Token::Close(_) => return Err(self.error("a brace in the wrong place")),
            };
            let value = match self.token()? {
                Token::Word { value, span, .. } => NodeValue::Text { value, span },
                Token::Open => {
                    let (children, close) = self.nodes(depth + 1)?;
                    NodeValue::Block { children, close }
                }
                Token::Close(_) | Token::Eof => return Err(self.error("a key without a value")),
            };
            nodes.push(Node { key, start, value });
        }
    }

    fn token(&mut self) -> Result<Token> {
        self.skip_blank();
        let start = self.at;
        match self.peek() {
            None => Ok(Token::Eof),
            Some(b'{') => {
                self.at += 1;
                Ok(Token::Open)
            }
            Some(b'}') => {
                self.at += 1;
                Ok(Token::Close(start))
            }
            Some(b'"') => {
                self.at += 1;
                let value = self.quoted()?;
                Ok(Token::Word { value, span: start..self.at, quoted: true })
            }
            Some(_) => {
                let mut value = Vec::new();
                while let Some(b) = self.peek() {
                    if b.is_ascii_whitespace() || matches!(b, b'{' | b'}' | b'"') {
                        break;
                    }
                    value.push(b);
                    self.at += 1;
                }
                Ok(Token::Word { value, span: start..self.at, quoted: false })
            }
        }
    }

    fn quoted(&mut self) -> Result<Vec<u8>> {
        let mut value = Vec::new();
        loop {
            let b = self.peek().ok_or_else(|| self.error("text without a closing quote"))?;
            self.at += 1;
            match b {
                b'"' => return Ok(value),
                b'\\' => {
                    let escaped = self.peek().ok_or_else(|| self.error("text without a closing quote"))?;
                    self.at += 1;
                    match escaped {
                        b'n' => value.push(b'\n'),
                        b't' => value.push(b'\t'),
                        b'\\' | b'"' => value.push(escaped),
                        other => value.extend_from_slice(&[b'\\', other]),
                    }
                }
                other => value.push(other),
            }
        }
    }

    fn skip_blank(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.at += 1;
            } else if b == b'/' && self.src.get(self.at + 1) == Some(&b'/') {
                while self.peek().is_some_and(|b| b != b'\n') {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.at).copied()
    }

    fn error(&self, what: &str) -> Error {
        let line = self.src.iter().take(self.at).filter(|b| **b == b'\n').count() + 1;
        Error::new(format!("{what} (line {line})"))
    }
}
