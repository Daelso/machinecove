//! Finds Steam's files and reads what MachineCove needs from them.

use crate::{Error, Result};
use machinecove_core::{appinfo, tvdf};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

/// Steam's account folders are named after the lower part of the 64-bit Steam ID.
const STEAM_ID_BASE: u64 = 76_561_197_960_265_728;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steam {
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: u32,
    pub name: String,
    pub most_recent: bool,
    signed_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub display_name: String,
    pub aliases: Vec<String>,
    pub app_id: Option<u32>,
    pub installed: bool,
}

impl Steam {
    /// Every Steam installation in this home folder, each listed once.
    pub fn find(home: &Path) -> Vec<Self> {
        let mut seen = BTreeSet::new();
        [".local/share/Steam", ".steam/steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam"]
            .iter()
            .filter_map(|p| Self::open(&home.join(p)).ok())
            .filter(|s| seen.insert(s.root.canonicalize().unwrap_or_else(|_| s.root.clone())))
            .collect()
    }

    pub fn open(root: &Path) -> Result<Self> {
        if root.join("userdata").is_dir() && root.join("config").is_dir() {
            Ok(Self { root: root.to_path_buf() })
        } else {
            Err(Error::at(root, "no Steam installation here"))
        }
    }

    pub fn shortcuts_path(&self, user: u32) -> PathBuf {
        self.root.join("userdata").join(user.to_string()).join("config/shortcuts.vdf")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config/config.vdf")
    }

    pub fn has_prefix(&self, app_id: u32) -> bool {
        self.proton_data(app_id).is_dir()
    }

    /// Where Proton keeps everything of one game, saves included.
    pub fn proton_data(&self, app_id: u32) -> PathBuf {
        self.root.join("steamapps/compatdata").join(app_id.to_string())
    }

    /// Steam's name for the language it is used in, such as `english`. `None` if that is not clear.
    pub fn language(&self) -> Option<String> {
        // Steam keeps this in `.steam` in the home folder, or in what its Flatpak has instead of one.
        let homes = [".local/share/Steam", ".steam/steam"];
        let home = self.root.ancestors().find(|home| homes.iter().any(|steam| home.join(steam) == self.root))?;
        let registry = tvdf::parse(&read_or_empty(&home.join(".steam/registry.vdf")).ok()?).ok()?;
        let steam = ["Registry", "HKCU", "Software", "Valve", "Steam"]
            .iter()
            .try_fold(registry.as_slice(), |nodes, name| tvdf::block(nodes, name))?;
        tvdf::text(steam, "language").filter(|language| !language.is_empty())
    }

    /// The accounts that have used this Steam, most recent first.
    pub fn users(&self) -> Result<Vec<User>> {
        let logins = read_or_empty(&self.root.join("config/loginusers.vdf"))?;
        // Names are a nicety. An account still counts if this file is missing or damaged.
        let logins = tvdf::parse(&logins).unwrap_or_default();
        let logins = tvdf::block(&logins, "users").unwrap_or_default();
        let folder = self.root.join("userdata");
        let mut users: Vec<User> = fs::read_dir(&folder)
            .map_err(|e| Error::at(&folder, e))?
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|id| *id != 0)
            .map(|id| {
                let login = tvdf::block(logins, &(STEAM_ID_BASE + u64::from(id)).to_string()).unwrap_or_default();
                User {
                    id,
                    name: tvdf::text(login, "PersonaName").unwrap_or_else(|| format!("account {id}")),
                    most_recent: tvdf::text(login, "MostRecent").is_some_and(|v| v == "1"),
                    signed_in: tvdf::text(login, "Timestamp").and_then(|t| t.parse().ok()).unwrap_or(0),
                }
            })
            .collect();
        users.sort_by_key(|u| std::cmp::Reverse((u.most_recent, u.signed_in, u.id)));
        Ok(users)
    }

    /// Every Proton version Steam could use, with a warning if Steam's own list was unreadable.
    pub fn tools(&self) -> (Vec<Tool>, Option<String>) {
        let libraries = self.libraries();
        let is_installed =
            |app: u32| libraries.iter().any(|l| l.join("steamapps").join(format!("appmanifest_{app}.acf")).is_file());
        let (mut official, warning) = match self.official_tools() {
            Ok(tools) if !tools.is_empty() => (tools, None),
            Ok(_) => (Vec::new(), Some("Steam has not downloaded its list of Proton versions yet".to_string())),
            Err(e) => (
                Vec::new(),
                Some(format!("Steam's list of Proton versions could not be read, so some may be missing: {e}")),
            ),
        };
        if official.is_empty() {
            official.push(appinfo::ProtonTool {
                name: "proton_experimental".into(),
                display_name: "Proton Experimental".into(),
                app_id: Some(1_493_710),
                aliases: Vec::new(),
            });
        }
        let mut tools: Vec<Tool> = official
            .into_iter()
            .filter(|t| !t.name.ends_with("-arm64"))
            .map(|t| Tool {
                installed: t.app_id.is_some_and(is_installed),
                name: t.name,
                display_name: t.display_name,
                aliases: t.aliases,
                app_id: t.app_id,
            })
            .collect();
        for tool in self.custom_tools() {
            if !tools.iter().any(|t| t.name == tool.name) {
                tools.push(tool);
            }
        }
        (tools, warning)
    }

    /// Valve's own Proton versions, from the split list or from the single file of older versions.
    fn official_tools(&self) -> Result<Vec<appinfo::ProtonTool>> {
        let cache = self.root.join("appcache");
        let mut files: Vec<PathBuf> = fs::read_dir(cache.join("appinfo"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "vdf"))
            .collect();
        files.sort();
        if files.is_empty() {
            files.push(cache.join("appinfo.vdf"));
        }
        let mut tools: Vec<appinfo::ProtonTool> = Vec::new();
        for path in files {
            let file = File::open(&path).map_err(|e| Error::at(&path, e))?;
            let found = appinfo::proton_tools(&mut BufReader::new(file)).map_err(|e| Error::at(&path, e))?;
            for tool in found {
                if !tools.iter().any(|t| t.name == tool.name) {
                    tools.push(tool);
                }
            }
        }
        // Experimental first, then newest first.
        tools.sort_by(|a, b| {
            (b.name == "proton_experimental", b.app_id).cmp(&(a.name == "proton_experimental", a.app_id))
        });
        Ok(tools)
    }

    fn custom_tools(&self) -> Vec<Tool> {
        let mut tools = Vec::new();
        for folder in [
            self.root.join("compatibilitytools.d"),
            "/usr/share/steam/compatibilitytools.d".into(),
            "/usr/local/share/steam/compatibilitytools.d".into(),
        ] {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let Ok(text) = fs::read(entry.path().join("compatibilitytool.vdf")) else { continue };
                let Ok(doc) = tvdf::parse(&text) else { continue };
                let declared = tvdf::block(&doc, "compatibilitytools").and_then(|t| tvdf::block(t, "compat_tools"));
                for node in declared.unwrap_or_default() {
                    let name = String::from_utf8_lossy(&node.key).into_owned();
                    let details = tvdf::block(declared.unwrap_or_default(), &name).unwrap_or_default();
                    if tvdf::text(details, "from_oslist").is_some_and(|os| os != "windows") {
                        continue;
                    }
                    tools.push(Tool {
                        display_name: tvdf::text(details, "display_name").unwrap_or_else(|| name.clone()),
                        name,
                        aliases: Vec::new(),
                        app_id: None,
                        installed: true,
                    });
                }
            }
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }

    /// The folders Steam installs games into, including this one.
    fn libraries(&self) -> Vec<PathBuf> {
        let text = read_or_empty(&self.root.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
        let doc = tvdf::parse(&text).unwrap_or_default();
        let listed = tvdf::block(&doc, "libraryfolders").unwrap_or_default();
        let mut paths = vec![self.root.clone()];
        for node in listed {
            if let tvdf::NodeValue::Block { children, .. } = &node.value
                && let Some(path) = tvdf::text(children, "path")
            {
                paths.push(path.into());
            }
        }
        paths
    }
}

/// Finds a tool by internal name, alias or display name.
pub fn resolve_tool<'a>(tools: &'a [Tool], asked: &str) -> Option<&'a Tool> {
    let same = |s: &str| s.eq_ignore_ascii_case(asked.trim());
    tools
        .iter()
        .find(|t| same(&t.name))
        .or_else(|| tools.iter().find(|t| t.aliases.iter().any(|a| same(a))))
        .or_else(|| tools.iter().find(|t| same(&t.display_name)))
}

/// A file that does not exist yet reads as empty. Any other failure is an error.
pub(crate) fn read_or_empty(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(Error::at(path, e)),
    }
}
