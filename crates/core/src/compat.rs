//! Which Proton version each game uses: the `CompatToolMapping` section of `config.vdf`.

use crate::tvdf::{self, Node, NodeValue};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};

const PATH: [&str; 5] = ["InstallConfigStore", "Software", "Valve", "Steam", "CompatToolMapping"];

/// App ID (as text, with "0" for Steam's default) to tool name.
pub fn tools(src: &[u8]) -> Result<BTreeMap<String, String>> {
    let doc = tvdf::parse(src)?;
    let mut nodes = doc.as_slice();
    for key in PATH {
        match tvdf::block(nodes, key) {
            Some(children) => nodes = children,
            None => return Ok(BTreeMap::new()),
        }
    }
    Ok(nodes
        .iter()
        .filter_map(|n| match &n.value {
            NodeValue::Block { children, .. } => {
                Some((String::from_utf8_lossy(&n.key).into_owned(), tvdf::text(children, "name")?))
            }
            NodeValue::Text { .. } => None,
        })
        .collect())
}

/// Sets (`Some`) or clears (`None`) the tool for each app ID and returns the new file.
///
/// Edits the original bytes in place. The result is parsed again and compared with the original, so
/// a change to anything else in the file is an error and never reaches the disk.
pub fn set_tools(src: &[u8], edits: &[(u32, Option<&str>)]) -> Result<Vec<u8>> {
    let mut out = src.to_vec();
    for (id, tool) in edits {
        out = match tool {
            Some(tool) => set(&out, *id, tool)?,
            None => clear(&out, *id)?,
        };
    }
    let ids: Vec<Vec<u8>> = edits.iter().map(|(id, _)| id.to_string().into_bytes()).collect();
    if others(src, &ids)? != others(&out, &ids)? {
        return Err(Error::new("editing config.vdf would have changed other settings"));
    }
    Ok(out)
}

/// `current` without the changes that led from `before` to `after`. A game whose tool was changed
/// again since then keeps its newer tool.
pub fn reverted(current: &[u8], before: &[u8], after: &[u8]) -> Result<Vec<u8>> {
    let (now, old, new) = (tools(current)?, tools(before)?, tools(after)?);
    let ids: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let edits: Vec<(u32, Option<&str>)> = ids
        .into_iter()
        .filter(|id| old.get(*id) != new.get(*id) && now.get(*id) == new.get(*id))
        .filter_map(|id| Some((id.parse().ok()?, old.get(id).map(String::as_str))))
        .collect();
    set_tools(current, &edits)
}

fn set(src: &[u8], id: u32, tool: &str) -> Result<Vec<u8>> {
    let doc = tvdf::parse(src)?;
    let id = id.to_string();
    let path: Vec<&str> = PATH.iter().copied().chain([id.as_str()]).collect();
    let eol = if src.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" };

    let mut nodes = doc.as_slice();
    let mut close = None;
    for (depth, key) in path.iter().enumerate() {
        match tvdf::find(nodes, key).map(|n| &n.value) {
            Some(NodeValue::Block { children, close: at }) => {
                nodes = children;
                close = Some(*at);
            }
            Some(NodeValue::Text { .. }) => return Err(Error::new(format!("\"{key}\" is not a section"))),
            None => return Ok(insert(src, close, eol, |indent| section(&path, depth, tool, indent, eol))),
        }
    }
    // The game already has an entry. Change its tool and leave its other fields alone.
    match tvdf::find(nodes, "name").map(|n| &n.value) {
        Some(NodeValue::Text { span, .. }) => {
            let (Some(before), Some(after)) = (src.get(..span.start), src.get(span.end..)) else {
                return Err(Error::new("position outside the file"));
            };
            Ok([before, quote(tool).as_bytes(), after].concat())
        }
        Some(NodeValue::Block { .. }) => Err(Error::new("a tool name is not text")),
        None => Ok(insert(src, close, eol, |indent| format!("{indent}\"name\"\t\t{}{eol}", quote(tool)))),
    }
}

fn clear(src: &[u8], id: u32) -> Result<Vec<u8>> {
    let doc = tvdf::parse(src)?;
    let mut nodes = doc.as_slice();
    for key in PATH {
        match tvdf::block(nodes, key) {
            Some(children) => nodes = children,
            None => return Ok(src.to_vec()),
        }
    }
    let Some(node) = tvdf::find(nodes, &id.to_string()) else { return Ok(src.to_vec()) };
    let (mut start, mut end) = (node.start, node.end());
    let blank_before = indent_before(src, start);
    let blank_after = src.iter().skip(end).take_while(|b| matches!(b, b' ' | b'\t' | b'\r')).count();
    // Take the whole lines when nothing else shares them.
    if let Some(indent) = blank_before
        && src.get(end + blank_after) == Some(&b'\n')
    {
        start -= indent.len();
        end += blank_after + 1;
    }
    let (Some(before), Some(after)) = (src.get(..start), src.get(end..)) else {
        return Err(Error::new("position outside the file"));
    };
    Ok([before, after].concat())
}

/// The text for everything in `path` from `from` on, ending with the tool itself.
fn section(path: &[&str], from: usize, tool: &str, indent: &str, eol: &str) -> String {
    let Some(key) = path.get(from) else {
        return [("name", quote(tool)), ("config", quote("")), ("priority", quote("250"))]
            .iter()
            .map(|(k, v)| format!("{indent}\"{k}\"\t\t{v}{eol}"))
            .collect();
    };
    let inner = section(path, from + 1, tool, &format!("{indent}\t"), eol);
    format!("{indent}\"{key}\"{eol}{indent}{{{eol}{inner}{indent}}}{eol}")
}

/// Puts `text` at the end of a block, or at the end of the file when there is no block yet.
fn insert(src: &[u8], close: Option<usize>, eol: &str, text: impl Fn(&str) -> String) -> Vec<u8> {
    let Some(close) = close else {
        let gap = if src.is_empty() || src.ends_with(b"\n") { "" } else { eol };
        return [src, gap.as_bytes(), text("").as_bytes()].concat();
    };
    match indent_before(src, close) {
        Some(indent) => {
            let (before, after) = src.split_at(close - indent.len());
            [before, text(&format!("{indent}\t")).as_bytes(), after].concat()
        }
        // The brace shares its line with something else, so give the new text lines of its own.
        None => {
            let (before, after) = src.split_at(close);
            [before, eol.as_bytes(), text("").as_bytes(), after].concat()
        }
    }
}

/// The spaces and tabs before `at`, if nothing else comes first on that line.
fn indent_before(src: &[u8], at: usize) -> Option<String> {
    let before = src.get(..at)?;
    let line = before.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let indent = before.get(line..)?;
    indent.iter().all(|b| matches!(b, b' ' | b'\t')).then(|| String::from_utf8_lossy(indent).into_owned())
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// One setting: the keys that lead to it, and its value.
type Setting = (Vec<Vec<u8>>, Vec<u8>);

/// Every setting in the file as (path, value), leaving out the entries for `ids`.
fn others(src: &[u8], ids: &[Vec<u8>]) -> Result<Vec<Setting>> {
    fn walk(nodes: &[Node], path: &mut Vec<Vec<u8>>, ids: &[Vec<u8>], out: &mut Vec<Setting>) {
        let in_mapping =
            path.len() == PATH.len() && path.iter().zip(PATH).all(|(a, b)| a.eq_ignore_ascii_case(b.as_bytes()));
        for n in nodes {
            if in_mapping && ids.contains(&n.key) {
                continue;
            }
            path.push(n.key.clone());
            match &n.value {
                NodeValue::Text { value, .. } => out.push((path.clone(), value.clone())),
                NodeValue::Block { children, .. } => walk(children, path, ids, out),
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(&tvdf::parse(src)?, &mut Vec::new(), ids, &mut out);
    Ok(out)
}
