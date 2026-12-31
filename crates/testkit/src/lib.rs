//! Builds tiny fake games and a fake Steam folder. Test support only: nothing here is real game data.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub mod setup;

pub const GUI: u16 = 2;
pub const CONSOLE: u16 = 3;

/// A fake Windows program: valid headers and version info, no code.
#[derive(Clone)]
pub struct FakeExe {
    pub subsystem: u16,
    pub dll: bool,
    pub strings: Vec<(String, String)>,
    /// The width of each icon, with 0 for 256, how many bits its pixels have, and its contents.
    pub icons: Vec<(u8, u16, Vec<u8>)>,
    /// Plain data in the program: its number and contents.
    pub data: Vec<(u32, Vec<u8>)>,
}

impl FakeExe {
    pub fn gui() -> Self {
        Self { subsystem: GUI, dll: false, strings: Vec::new(), icons: Vec::new(), data: Vec::new() }
    }

    pub fn console() -> Self {
        Self { subsystem: CONSOLE, ..Self::gui() }
    }

    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.strings.push((key.into(), value.into()));
        self
    }

    pub fn product(self, value: &str) -> Self {
        self.with("ProductName", value)
    }

    pub fn icon(mut self, width: u8, bits: u16, contents: &[u8]) -> Self {
        self.icons.push((width, bits, contents.to_vec()));
        self
    }

    pub fn data(mut self, number: u32, contents: &[u8]) -> Self {
        self.data.push((number, contents.to_vec()));
        self
    }

    pub fn build(&self) -> Vec<u8> {
        const RAW: usize = 0x200;
        const VA: u32 = 0x1000;
        let resources = resource_section(VA, &self.resources());

        let mut out = vec![0u8; RAW];
        out[0..2].copy_from_slice(b"MZ");
        put32(&mut out, 0x3c, 0x40);
        out[0x40..0x44].copy_from_slice(b"PE\0\0");
        put16(&mut out, 0x44, 0x8664);
        put16(&mut out, 0x46, 1);
        put16(&mut out, 0x54, 0xf0);
        put16(&mut out, 0x56, if self.dll { 0x2022 } else { 0x0022 });
        let opt = 0x58;
        put16(&mut out, opt, 0x20b);
        put16(&mut out, opt + 68, self.subsystem);
        put32(&mut out, opt + 108, 16);
        if !resources.is_empty() {
            put32(&mut out, opt + 112 + 16, VA);
            put32(&mut out, opt + 112 + 20, resources.len() as u32);
        }
        let section = opt + 0xf0;
        out[section..section + 5].copy_from_slice(b".rsrc");
        put32(&mut out, section + 8, resources.len() as u32);
        put32(&mut out, section + 12, VA);
        put32(&mut out, section + 16, resources.len() as u32);
        put32(&mut out, section + 20, RAW as u32);
        out.extend_from_slice(&resources);
        out
    }

    /// Kind, number and contents, sorted as Windows wants them.
    fn resources(&self) -> Vec<(u32, u32, Vec<u8>)> {
        let mut all: Vec<(u32, u32, Vec<u8>)> =
            (1..).zip(&self.icons).map(|(id, (_, _, contents))| (3, id, contents.clone())).collect();
        all.extend(self.data.iter().map(|(number, contents)| (10, *number, contents.clone())));
        if !self.icons.is_empty() {
            let mut group = vec![0, 0, 1, 0, self.icons.len() as u8, 0];
            for (id, (width, bits, contents)) in (1u16..).zip(&self.icons) {
                group.extend_from_slice(&[*width, *width, 0, 0, 1, 0]);
                group.extend_from_slice(&bits.to_le_bytes());
                group.extend_from_slice(&(contents.len() as u32).to_le_bytes());
                group.extend_from_slice(&id.to_le_bytes());
            }
            all.push((14, 1, group));
        }
        if !self.strings.is_empty() {
            all.push((16, 1, version_blob(&self.strings)));
        }
        all
    }
}

fn put16(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn resource_section(va: u32, all: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    if all.is_empty() {
        return Vec::new();
    }
    // Three directory levels (kind, number, language), then where each one's contents are, then the contents.
    let mut kinds: Vec<u32> = all.iter().map(|r| r.0).collect();
    kinds.dedup();
    let root = 16 + kinds.len() * 8;
    let numbers = root + kinds.len() * 16 + all.len() * 8;
    let entries = numbers + all.len() * 24;
    let mut out = vec![0u8; entries + all.len() * 16];
    put16(&mut out, 14, kinds.len() as u16);
    let (mut at, mut n) = (root, 0);
    for (i, kind) in kinds.iter().enumerate() {
        put32(&mut out, 16 + i * 8, *kind);
        put32(&mut out, 20 + i * 8, at as u32 | 0x8000_0000);
        let same: Vec<_> = all.iter().filter(|r| r.0 == *kind).collect();
        put16(&mut out, at + 14, same.len() as u16);
        for (j, (_, id, contents)) in same.iter().enumerate() {
            let (language, entry) = (numbers + n * 24, entries + n * 16);
            put32(&mut out, at + 16 + j * 8, *id);
            put32(&mut out, at + 20 + j * 8, language as u32 | 0x8000_0000);
            put16(&mut out, language + 14, 1);
            put32(&mut out, language + 16, 0x409);
            put32(&mut out, language + 20, entry as u32);
            out.resize(out.len().next_multiple_of(4), 0);
            let start = out.len() as u32;
            put32(&mut out, entry, va + start);
            put32(&mut out, entry + 4, contents.len() as u32);
            out.extend_from_slice(contents);
            n += 1;
        }
        at += 16 + same.len() * 8;
    }
    out
}

fn version_blob(strings: &[(String, String)]) -> Vec<u8> {
    let children: Vec<Vec<u8>> = strings
        .iter()
        .map(|(k, v)| {
            let value: Vec<u8> = v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            let words = (value.len() / 2) as u16;
            version_node(k, &value, words, 1, &[])
        })
        .collect();
    let table = version_node("040904b0", &[], 0, 1, &children);
    let info = version_node("StringFileInfo", &[], 0, 1, &[table]);
    version_node("VS_VERSION_INFO", &[0u8; 52], 52, 0, &[info])
}

fn version_node(key: &str, value: &[u8], value_len: u16, kind: u16, children: &[Vec<u8>]) -> Vec<u8> {
    let pad = |b: &mut Vec<u8>| b.resize(b.len().next_multiple_of(4), 0);
    let mut out = vec![0u8; 6];
    put16(&mut out, 2, value_len);
    put16(&mut out, 4, kind);
    out.extend(key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    pad(&mut out);
    out.extend_from_slice(value);
    for child in children {
        pad(&mut out);
        out.extend_from_slice(child);
    }
    let len = out.len() as u16;
    put16(&mut out, 0, len);
    out
}

/// Writes a file, creating its folders.
pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

/// What GOG puts beside a game as `goggame-<id>.info`. The task is the program, its start folder and its arguments.
/// A DLC has the ID of its game as `root`, and no task.
pub fn gog_notes(name: &str, id: &str, root: &str, task: Option<(&str, &str, &str)>) -> String {
    let task = task.map_or_else(String::new, |(path, start, arguments)| {
        format!(
            r#"{{ "isPrimary": true, "type": "FileTask", "path": {path:?}, "workingDir": {start:?}, "arguments": {arguments:?} }}"#
        )
    });
    format!(
        r#"{{ "name": {name:?}, "gameId": "{id}", "rootGameId": "{root}", "buildId": "77", "playTasks": [{task}] }}"#
    )
}

/// The layout from the design brief: an Unreal game whose right .exe is the small one at the top.
/// The "495 MB" binary is a sparse file, so it takes no disk space and is never really read.
pub fn ffrs(library: &Path) -> io::Result<PathBuf> {
    let game = library.join("FINAL FANTASY RESONANCE");
    let product = "FINAL FANTASY RESONANCE";
    write(
        game.join("FFRS.exe"),
        FakeExe::gui().product(product).with("OriginalFilename", "BootstrapPackagedGame-Win64-Shipping.exe").build(),
    )?;
    let shipping = game.join("FFRS/Binaries/Win64/FFRS-Win64-Shipping.exe");
    write(&shipping, FakeExe::gui().product(product).build())?;
    fs::OpenOptions::new().write(true).open(&shipping)?.set_len(495 * 1024 * 1024)?;
    write(game.join("unins000.exe"), FakeExe::gui().with("FileDescription", "Setup/Uninstall").build())?;
    write(game.join("_Redist/dxwebsetup.exe"), FakeExe::gui().product("Microsoft® DirectX for Windows®").build())?;
    write(game.join("_Redist/QuickSFV.EXE"), FakeExe::gui().product("QuickSFV").build())?;
    write(game.join("Engine/Binaries/ThirdParty/readme.txt"), "x")?;
    Ok(game)
}

/// One field of a binary VDF shortcut, in the shape Steam writes.
pub fn vdf_str(out: &mut Vec<u8>, key: &str, value: &str) {
    out.push(1);
    out.extend_from_slice(key.as_bytes());
    out.push(0);
    out.extend_from_slice(value.as_bytes());
    out.push(0);
}

pub fn vdf_int(out: &mut Vec<u8>, key: &str, value: u32) {
    out.push(2);
    out.extend_from_slice(key.as_bytes());
    out.push(0);
    out.extend_from_slice(&value.to_le_bytes());
}

/// A shortcut as Steam or another tool would have written it.
#[derive(Clone, Default)]
pub struct ForeignShortcut {
    pub app_id: u32,
    pub name: String,
    pub exe: String,
    pub hidden: bool,
    pub overlay: bool,
    pub last_play_time: u32,
    pub extra: Vec<(String, String)>,
    pub tags: Vec<String>,
}

pub fn shortcuts_file(entries: &[ForeignShortcut]) -> Vec<u8> {
    let mut b = b"\0shortcuts\0".to_vec();
    for (i, s) in entries.iter().enumerate() {
        b.push(0);
        b.extend_from_slice(i.to_string().as_bytes());
        b.push(0);
        vdf_int(&mut b, "appid", s.app_id);
        vdf_str(&mut b, "AppName", &s.name);
        vdf_str(&mut b, "Exe", &s.exe);
        vdf_str(&mut b, "StartDir", "");
        vdf_str(&mut b, "icon", "");
        vdf_str(&mut b, "ShortcutPath", "");
        vdf_str(&mut b, "LaunchOptions", "");
        vdf_int(&mut b, "IsHidden", s.hidden.into());
        vdf_int(&mut b, "AllowDesktopConfig", 1);
        vdf_int(&mut b, "AllowOverlay", s.overlay.into());
        vdf_int(&mut b, "OpenVR", 0);
        vdf_int(&mut b, "Devkit", 0);
        vdf_str(&mut b, "DevkitGameID", "");
        vdf_int(&mut b, "DevkitOverrideAppID", 0);
        vdf_int(&mut b, "LastPlayTime", s.last_play_time);
        for (k, v) in &s.extra {
            vdf_str(&mut b, k, v);
        }
        b.push(0);
        b.extend_from_slice(b"tags\0");
        for (i, t) in s.tags.iter().enumerate() {
            vdf_str(&mut b, &i.to_string(), t);
        }
        b.extend_from_slice(&[8, 8]);
    }
    b.extend_from_slice(&[8, 8]);
    b
}

/// Entries that trip up careless parsers: hidden, app ID and time ending in byte 01, unknown fields.
pub fn awkward_shortcuts() -> Vec<ForeignShortcut> {
    vec![
        ForeignShortcut {
            app_id: 0x8000_0001,
            name: "Émulateur ゲーム".into(),
            exe: "\"/home/deck/Emulation/tools/launchers/retroarch.sh\"".into(),
            hidden: true,
            overlay: true,
            last_play_time: 1_700_000_001,
            extra: vec![("FlatpakAppID".into(), "org.example.App".into()), ("sortas".into(), "aaa".into())],
            tags: vec!["Emulation".into(), "favorite".into()],
        },
        ForeignShortcut {
            app_id: 0xdead_be01,
            name: "Managed by Steam ROM Manager".into(),
            exe: "/usr/bin/flatpak".into(),
            overlay: false,
            ..Default::default()
        },
    ]
}

/// `appinfo.vdf` in the current format (keys in a string table) holding only Valve's Proton list.
pub fn appinfo_v29() -> Vec<u8> {
    let mut keys: Vec<String> = Vec::new();
    let mut body = Vec::new();
    fn key(keys: &mut Vec<String>, body: &mut Vec<u8>, tag: u8, k: &str) {
        let at = keys.iter().position(|x| x == k).unwrap_or_else(|| {
            keys.push(k.into());
            keys.len() - 1
        });
        body.push(tag);
        body.extend_from_slice(&(at as u32).to_le_bytes());
    }
    let mut text = |body: &mut Vec<u8>, k: &str, v: &str| {
        key(&mut keys, body, 1, k);
        body.extend_from_slice(v.as_bytes());
        body.push(0);
    };
    let mut tools = Vec::new();
    for (name, display, appid, aliases) in [
        ("proton_experimental", "Proton Experimental", 1493710u32, ""),
        ("proton_11", "Proton 11.0", 4000001, "proton-stable,proton-next"),
        ("proton_9", "Proton 9.0", 2805730, ""),
    ] {
        let mut t = Vec::new();
        text(&mut t, "display_name", display);
        text(&mut t, "from_oslist", "windows");
        text(&mut t, "to_oslist", "linux");
        if !aliases.is_empty() {
            text(&mut t, "aliases", aliases);
        }
        tools.push((name, appid, t));
    }
    key(&mut keys, &mut body, 0, "appinfo");
    key(&mut keys, &mut body, 0, "extended");
    key(&mut keys, &mut body, 0, "compat_tools");
    for (name, appid, t) in tools {
        key(&mut keys, &mut body, 0, name);
        key(&mut keys, &mut body, 2, "appid");
        body.extend_from_slice(&appid.to_le_bytes());
        body.extend_from_slice(&t);
        body.push(8);
    }
    body.extend_from_slice(&[8, 8, 8, 8]);

    let mut out = Vec::new();
    out.extend_from_slice(&0x0756_4429u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    for (appid, payload) in [(10u32, vec![8u8]), (891390, body)] {
        out.extend_from_slice(&appid.to_le_bytes());
        out.extend_from_slice(&((60 + payload.len()) as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 60]);
        out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    let table = out.len() as u64;
    out[8..16].copy_from_slice(&table.to_le_bytes());
    out.extend_from_slice(&(keys.len() as u32).to_le_bytes());
    for k in keys {
        out.extend_from_slice(k.as_bytes());
        out.push(0);
    }
    out
}

/// Internal name, display name, app ID and aliases of a Proton version.
pub type FakeTool<'a> = (&'a str, &'a str, u32, &'a str);

/// One file of the split `appinfo` folder that Steam has used since late 2026 (format v42).
/// Each app has an ID and a list of tools.
pub fn appinfo_v42(apps: &[(u32, &[FakeTool])]) -> Vec<u8> {
    let keys = ["appinfo", "extended", "compat_tools", "display_name", "from_oslist", "to_oslist", "aliases", "appid"];
    let mut names: Vec<&str> = keys.to_vec();
    let (mut index, mut data) = (Vec::new(), Vec::new());
    for (app, tools) in apps {
        let mut body = vec![0u8; 20];
        let entry = |body: &mut Vec<u8>, tag: u8, key: usize| {
            body.push(tag);
            body.extend_from_slice(&(key as u32).to_le_bytes());
        };
        for key in 0..3 {
            entry(&mut body, 0, key);
        }
        for (name, display, id, aliases) in *tools {
            names.push(name);
            entry(&mut body, 0, names.len() - 1);
            for (key, value) in [(3, *display), (4, "windows"), (5, "linux"), (6, *aliases)] {
                entry(&mut body, 1, key);
                body.extend_from_slice(value.as_bytes());
                body.push(0);
            }
            entry(&mut body, 2, 7);
            body.extend_from_slice(&id.to_le_bytes());
            body.push(8);
        }
        body.extend_from_slice(&[8, 8, 8, 8]);
        for v in [*app, data.len() as u32, body.len() as u32, 64] {
            index.extend_from_slice(&v.to_le_bytes());
        }
        index.extend_from_slice(&[0u8; 64]);
        data.extend_from_slice(&body);
    }
    let table: Vec<u8> = names.iter().flat_map(|n| n.bytes().chain([0])).collect();
    let mut out = Vec::new();
    for v in [
        0x0756_442a,
        1,
        0,
        256,
        apps.len() as u32,
        index.len() as u32,
        names.len() as u32,
        table.len() as u32,
        data.len() as u32,
        0,
        0,
    ] {
        out.extend_from_slice(&u32::to_le_bytes(v));
    }
    [out, index, table, data].concat()
}

/// A `config.vdf` in Steam's own layout. `mapping` is the text inside `Steam { ... }`.
pub fn config_vdf(mapping: &str) -> String {
    format!(
        "\"InstallConfigStore\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\"AutoUpdateWindowEnabled\"\t\t\"0\"\n{mapping}\t\t\t\t\"ConnectCache\"\n\t\t\t\t{{\n\t\t\t\t\t\"1a2b\"\t\t\"not \\\"a\\\" real token\"\n\t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n\t\"Music\"\n\t{{\n\t\t\"MusicVolume\"\t\t\"70\"\n\t}}\n}}\n"
    )
}

pub const MAPPING: &str = "\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{\n\t\t\t\t\t\"0\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"proton_9\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"75\"\n\t\t\t\t\t}\n\t\t\t\t\t\"2147483649\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"GE-Proton10-1\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t\t\t}\n\t\t\t\t}\n";

/// A fake Steam folder with two accounts, foreign shortcuts and Proton Experimental installed.
pub struct FakeSteam {
    pub root: PathBuf,
}

pub const RECENT_USER: u32 = 22_222;
pub const OTHER_USER: u32 = 11_111;

impl FakeSteam {
    pub fn create(root: &Path) -> io::Result<Self> {
        let id64 = |id: u32| 76_561_197_960_265_728u64 + u64::from(id);
        let users = format!(
            "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"other\"\n\t\t\"PersonaName\"\t\t\"Other Player\"\n\t\t\"MostRecent\"\t\t\"0\"\n\t\t\"Timestamp\"\t\t\"100\"\n\t}}\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"captain\"\n\t\t\"PersonaName\"\t\t\"Captain\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t\t\"Timestamp\"\t\t\"200\"\n\t}}\n}}\n",
            id64(OTHER_USER),
            id64(RECENT_USER)
        );
        write(root.join("config/loginusers.vdf"), users)?;
        write(root.join("config/config.vdf"), config_vdf(MAPPING))?;
        // The tools are spread over two apps in two files, as on a real machine.
        write(
            root.join("appcache/appinfo/appinfo_00.vdf"),
            appinfo_v42(&[(4_000_100, &[("proton_11", "Proton 11.0", 4_000_001, "proton-stable,proton-next")])]),
        )?;
        write(
            root.join("appcache/appinfo/appinfo_01.vdf"),
            appinfo_v42(&[
                (10, &[]),
                (
                    891_390,
                    &[
                        ("proton_experimental", "Proton Experimental", 1_493_710, ""),
                        ("proton_9", "Proton 9.0", 2_805_730, ""),
                    ],
                ),
            ]),
        )?;
        write(
            root.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n", root.display()),
        )?;
        write(root.join("steamapps/appmanifest_1493710.acf"), "\"AppState\"\n{\n\t\"StateFlags\"\t\t\"4\"\n}\n")?;
        write(
            root.join("compatibilitytools.d/GE-Proton10-1/compatibilitytool.vdf"),
            "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"GE-Proton10-1\" // Internal name of this tool\n    {\n      \"install_path\" \".\"\n      \"display_name\" \"GE-Proton10-1\"\n      \"from_oslist\"  \"windows\"\n      \"to_oslist\"    \"linux\"\n    }\n  }\n}\n",
        )?;
        write(root.join(format!("userdata/{RECENT_USER}/config/shortcuts.vdf")), shortcuts_file(&awkward_shortcuts()))?;
        fs::create_dir_all(root.join(format!("userdata/{OTHER_USER}/config")))?;
        fs::create_dir_all(root.join("userdata/0/config"))?;
        Ok(Self { root: root.to_path_buf() })
    }

    pub fn shortcuts(&self, user: u32) -> PathBuf {
        self.root.join(format!("userdata/{user}/config/shortcuts.vdf"))
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config/config.vdf")
    }
}

/// The Proton data of one game, as it is before the game has written anything.
pub struct FakePrefix {
    /// Drive C.
    pub drive: PathBuf,
}

impl FakePrefix {
    pub fn create(steam: &Path, app_id: u32) -> io::Result<Self> {
        let drive = steam.join(format!("steamapps/compatdata/{app_id}/pfx/drive_c"));
        for folder in [
            "Program Files (x86)/Steam",
            "ProgramData/Microsoft/Windows",
            "users/Public/Documents",
            "users/steamuser/AppData/Local/Microsoft/Windows",
            "users/steamuser/AppData/Local/Temp",
            "users/steamuser/AppData/LocalLow",
            "users/steamuser/AppData/Roaming/Microsoft/Windows",
            "users/steamuser/Documents",
            "users/steamuser/Saved Games",
            "windows/system32",
        ] {
            fs::create_dir_all(drive.join(folder))?;
        }
        write(drive.join("users/steamuser/AppData/Local/Temp/left.tmp"), "x")?;
        write(drive.join("users/steamuser/AppData/Roaming/Microsoft/Windows/themes.ini"), "x")?;
        write(drive.join("windows/system32/kernel32.dll"), "x")?;
        // Old names that Wine keeps as links to the new ones.
        std::os::unix::fs::symlink("Documents", drive.join("users/steamuser/My Documents"))?;
        std::os::unix::fs::symlink("AppData/Roaming", drive.join("users/steamuser/Application Data"))?;
        Ok(Self { drive })
    }

    /// Writes a file below the folder of the Windows user.
    pub fn save(&self, path: &str, contents: &str) -> io::Result<()> {
        write(self.drive.join("users/steamuser").join(path), contents)
    }
}
