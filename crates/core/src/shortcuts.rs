//! `shortcuts.vdf`: Steam's list of non-Steam games for one account.

use crate::bvdf::{self, Document, Entry, Value};
use crate::{Error, Result, appid};

/// What MachineCove needs to know about a shortcut, whoever created it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub app_id: u32,
    pub name: String,
    pub exe: String,
    pub start_dir: String,
    pub icon: String,
    pub launch_options: String,
}

/// `exe` and `start_dir` are in Steam's form, with quotes around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewShortcut {
    pub app_id: u32,
    pub name: String,
    pub exe: String,
    pub start_dir: String,
    pub icon: String,
    pub launch_options: String,
}

/// The fields MachineCove may change on an existing shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Name,
    Exe,
    StartDir,
    Icon,
    LaunchOptions,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "AppName",
            Self::Exe => "Exe",
            Self::StartDir => "StartDir",
            Self::Icon => "icon",
            Self::LaunchOptions => "LaunchOptions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcuts {
    doc: Document,
}

impl Shortcuts {
    /// Empty input is a new list. Anything that is not fully understood is an error.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() {
            return Ok(Self { doc: Document::new(vec![Entry::new("shortcuts", Value::Map(Vec::new()))]) });
        }
        let doc = Document::parse(bytes)?;
        match doc.entries.as_slice() {
            [root] if root.is("shortcuts") => {}
            _ => return Err(Error::new("this is not a Steam shortcuts file")),
        }
        let Some(Value::Map(items)) = doc.entries.first().map(|e| &e.value) else {
            return Err(Error::new("the shortcuts list is not a list"));
        };
        if items.iter().any(|e| !matches!(e.value, Value::Map(_))) {
            return Err(Error::new("the shortcuts list holds something that is not a shortcut"));
        }
        Ok(Self { doc })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.doc.to_bytes()
    }

    pub fn list(&self) -> Vec<Shortcut> {
        self.items().iter().filter_map(read).collect()
    }

    pub fn find(&self, app_id: u32) -> Option<Shortcut> {
        self.list().into_iter().find(|s| s.app_id == app_id)
    }

    pub fn add(&mut self, new: &NewShortcut) {
        let text = |k: &str, v: &str| Entry::new(k, string(v));
        let int = |k: &str, v: i32| Entry::new(k, Value::Int(v));
        // Same fields and order as Steam writes itself.
        let fields = vec![
            int("appid", new.app_id.cast_signed()),
            text("AppName", &new.name),
            text("Exe", &new.exe),
            text("StartDir", &new.start_dir),
            text("icon", &new.icon),
            text("ShortcutPath", ""),
            text("LaunchOptions", &new.launch_options),
            int("IsHidden", 0),
            int("AllowDesktopConfig", 1),
            int("AllowOverlay", 1),
            int("OpenVR", 0),
            int("Devkit", 0),
            text("DevkitGameID", ""),
            int("DevkitOverrideAppID", 0),
            int("LastPlayTime", 0),
            text("FlatpakAppID", ""),
            Entry::new("tags", Value::Map(Vec::new())),
        ];
        self.push(Entry::new("", Value::Map(fields)));
    }

    /// Changes one text field. Returns false if there is no such shortcut.
    pub fn set(&mut self, app_id: u32, field: Field, value: &str) -> bool {
        let Some(Value::Map(fields)) = self
            .items_mut()
            .and_then(|items| items.iter_mut().find(|e| id_of(e) == Some(app_id)))
            .map(|e| &mut e.value)
        else {
            return false;
        };
        let value = string(value);
        match fields.iter_mut().find(|e| e.is(field.key())) {
            Some(entry) => entry.value = value,
            None => fields.push(Entry::new(field.key(), value)),
        }
        true
    }

    /// Removes a shortcut and closes the gap in the numbering, as Steam does.
    pub fn remove(&mut self, app_id: u32) -> bool {
        let Some(items) = self.items_mut() else { return false };
        let Some(at) = items.iter().position(|e| id_of(e) == Some(app_id)) else { return false };
        let removed = items.remove(at);
        let mut number = index(&removed);
        for later in items.iter_mut().skip(at) {
            let own = index(later);
            if let (Some(n), Some(_)) = (number, own) {
                later.key = n.to_string().into_bytes();
                number = own;
            }
        }
        true
    }

    /// This list without the changes that led from `before` to `after`.
    ///
    /// Everything else stays: shortcuts added since, and fields the user has changed since.
    pub fn reverted(&self, before: &Self, after: &Self) -> Self {
        let mut out = self.clone();
        let entry = |list: &Self, id| list.items().iter().find(|e| id_of(e) == Some(id)).cloned();
        for id in after.items().iter().filter_map(id_of) {
            if entry(before, id).is_none() {
                out.remove(id);
            }
        }
        for old in before.items() {
            let Some(id) = id_of(old) else { continue };
            match (entry(after, id), entry(&out, id)) {
                (Some(new), Some(_)) => out.revert_fields(id, old, &new),
                (None, None) => out.push(old.clone()),
                _ => {}
            }
        }
        out
    }

    fn revert_fields(&mut self, app_id: u32, old: &Entry, new: &Entry) {
        for field in [Field::Name, Field::Exe, Field::StartDir, Field::Icon, Field::LaunchOptions] {
            let (was, became) = (value_of(old, field), value_of(new, field));
            let Some(Value::Map(fields)) = self
                .items_mut()
                .and_then(|items| items.iter_mut().find(|e| id_of(e) == Some(app_id)))
                .map(|e| &mut e.value)
            else {
                return;
            };
            let at = fields.iter().position(|e| e.is(field.key()));
            if was == became || at.and_then(|i| fields.get(i)).map(|e| &e.value) != became {
                continue;
            }
            match (at, was) {
                (Some(at), None) => drop(fields.remove(at)),
                (Some(at), Some(was)) => {
                    if let Some(entry) = fields.get_mut(at) {
                        entry.value = was.clone();
                    }
                }
                (None, Some(was)) => fields.push(Entry::new(field.key(), was.clone())),
                (None, None) => {}
            }
        }
    }

    /// Adds an entry at the end, with the next free number.
    fn push(&mut self, mut entry: Entry) {
        if let Some(items) = self.items_mut() {
            let next = items.iter().filter_map(index).max().map_or(0, |i| i.saturating_add(1));
            entry.key = next.to_string().into_bytes();
            items.push(entry);
        }
    }

    fn items(&self) -> &[Entry] {
        bvdf::map(&self.doc.entries, "shortcuts").unwrap_or_default()
    }

    fn items_mut(&mut self) -> Option<&mut Vec<Entry>> {
        match self.doc.entries.first_mut().map(|e| &mut e.value) {
            Some(Value::Map(items)) => Some(items),
            _ => None,
        }
    }
}

/// A zero byte ends text in this format, so one inside a value would corrupt everything after it.
fn string(s: &str) -> Value {
    Value::Str(s.bytes().filter(|b| *b != 0).collect())
}

fn index(entry: &Entry) -> Option<u32> {
    std::str::from_utf8(&entry.key).ok()?.parse().ok()
}

fn value_of(entry: &Entry, field: Field) -> Option<&Value> {
    let Value::Map(fields) = &entry.value else { return None };
    fields.iter().find(|e| e.is(field.key())).map(|e| &e.value)
}

fn id_of(entry: &Entry) -> Option<u32> {
    read(entry).map(|s| s.app_id)
}

fn read(entry: &Entry) -> Option<Shortcut> {
    let Value::Map(fields) = &entry.value else { return None };
    let text = |k| bvdf::text(fields, k).unwrap_or_default();
    let (name, exe) = (text("AppName"), text("Exe"));
    Some(Shortcut {
        // Very old entries have no stored number; Steam works it out the same way.
        app_id: match bvdf::int(fields, "appid") {
            Some(id) if id != 0 => id.cast_unsigned(),
            _ => appid::calculate(&exe, &name),
        },
        name,
        exe,
        start_dir: text("StartDir"),
        icon: text("icon"),
        launch_options: text("LaunchOptions"),
    })
}
