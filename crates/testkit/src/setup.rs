//! Writes small installers in the manner of GOG. They hold data only: nothing in them can run.
//!
//! The format is Inno Setup 5.6.2 (unicode), with the fields in the order `vendor/inno` reads them.
//! The texts have the forms seen in real GOG installers.

use crate::FakeExe;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use lzma_rust2::{Lzma2Options, Lzma2Writer, LzmaOptions, LzmaWriter};
use md5::Md5;
use sha1::{Digest, Sha1};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const CURRENT_USER: u32 = 1;
pub const LOCAL_MACHINE: u32 = 2;

/// GOG's own size for the parts of a file.
const PART_SIZE: usize = 10 * 1024 * 1024;
/// What each chunk of data begins with.
const CHUNK_START: &[u8] = b"zlb\x1a";
/// What each slice begins with. Its size follows.
const SLICE_START: &[u8] = b"idska32\x1a";
/// The first of January 2020, as Windows counts.
const FILE_TIME: u64 = 132_223_104_000_000_000;
/// "Writing to memory failed" cannot happen.
const MEMORY: &str = "memory takes every byte";

/// When something is installed. An empty text is a condition that is not set.
#[derive(Clone, Debug, Default)]
pub struct When {
    pub components: String,
    pub tasks: String,
    pub languages: String,
    pub check: String,
    pub before: String,
    pub after: String,
    /// The first Windows NT it is for, and the first one it is no longer for. Zero is no limit.
    pub windows: (u8, u8),
    pub windows_below: (u8, u8),
}

impl When {
    pub fn check(text: &str) -> Self {
        Self { check: text.into(), ..Self::default() }
    }

    /// GOG's own condition, with lists such as `en-US#de-DE#` and `32#64#`.
    pub fn gog(languages: &str, bits: &str) -> Self {
        Self::check(&format!("check_if_install('{languages}','{bits}','')"))
    }

    fn write(&self, out: &mut Vec<u8>) {
        for text in [&self.components, &self.tasks, &self.languages, &self.check, &self.after, &self.before] {
            put_text(out, text);
        }
    }

    fn write_windows(&self, out: &mut Vec<u8>) {
        for (major, minor) in [self.windows, self.windows_below] {
            // Windows 95 and its family, then the build of NT, its version, and its service pack.
            out.extend_from_slice(&[0, 0, 0, 0, 0, 0, minor, major, 0, 0]);
        }
    }
}

/// One entry of the installer's list of files, with nothing added or checked.
#[derive(Clone, Debug, Default)]
pub struct FakeEntry {
    pub destination: String,
    pub when: When,
    pub flags: u32,
    pub contents: Vec<u8>,
    /// The SHA-1 the installer gives, if not the right one.
    pub checksum: Option<[u8; 20]>,
}

impl FakeEntry {
    pub const BITS_32: u32 = 1 << 26;
    pub const BITS_64: u32 = 1 << 27;
    const OWN_NAME: u32 = 1 << 12;

    pub fn new(destination: &str, contents: &[u8]) -> Self {
        Self { destination: destination.into(), contents: contents.to_vec(), ..Self::default() }
    }

    pub fn when(mut self, when: When) -> Self {
        self.when = when;
        self
    }

    pub fn flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    pub fn checksum(mut self, checksum: [u8; 20]) -> Self {
        self.checksum = Some(checksum);
        self
    }

    /// The entries GOG makes of one file. For a lie, change them before they go to [`FakeSetup::entry`].
    pub fn parts(path: &str, contents: &[u8], part_size: usize, when: &When) -> Vec<Self> {
        let path = path.replace('/', "\\");
        if contents.is_empty() {
            let whole = Self::new(&format!("{{app}}/{path}"), contents).when(when.clone());
            return vec![whole.flags(Self::OWN_NAME)];
        }
        Self::cut(&path, contents, part_size, when, "")
    }

    /// The entries GOG makes of a part of Windows that a game needs.
    pub fn dependency(path: &str, contents: &[u8], part_size: usize) -> Vec<Self> {
        // The real check names another checksum, which nothing else in the installer explains.
        let when = When::check(&format!("check_if_install_dependency('{}', False)", md5(contents)));
        Self::cut(path, contents, part_size, &when, "_dependency")
    }

    fn cut(path: &str, contents: &[u8], part_size: usize, when: &When, kind: &str) -> Vec<Self> {
        let parts = contents.chunks(part_size.max(1));
        let (sum, count, path) = (md5(contents), parts.len(), path.replace('\'', "''"));
        let mut entries: Vec<Self> = parts
            .map(|part| {
                let stored = deflated(part);
                let name = md5(&stored);
                let after = format!("after_install{kind}('{}', {}, {})", md5(part), stored.len(), part.len());
                Self::new(&format!("{{tmp}}/{}/{}\\{name}", &name[..2], &name[2..4]), &stored)
                    .when(When { after, ..when.clone() })
            })
            .collect();
        if let Some(first) = entries.first_mut() {
            first.when.before = format!("before_install{kind}('{sum}', '{path}', {count})");
        }
        entries
    }
}

/// How the chunks of data are packed.
#[derive(Clone, Copy)]
enum Packing {
    Stored,
    Lzma1(u32),
    Lzma2(u32),
}

/// A pretend GOG installer. An empty text leaves a thing out.
#[derive(Clone)]
pub struct FakeSetup {
    id: String,
    root_id: String,
    name: String,
    app_id: String,
    publisher: String,
    version: String,
    build_id: String,
    info: Option<String>,
    languages: Vec<(String, u32)>,
    password: bool,
    part_size: usize,
    entries: Vec<FakeEntry>,
    folders: Vec<(String, When)>,
    registry: Vec<(u32, [String; 3])>,
    runs: Vec<(String, String)>,
    types: Vec<(String, bool)>,
    components: Vec<(String, String, String)>,
    tasks: Vec<(String, bool, String)>,
    slices: Option<usize>,
    built_as: String,
    one_chunk: bool,
    chunks: Packing,
    headers: Option<u32>,
    first_header: usize,
    second_header: usize,
}

impl FakeSetup {
    /// A game with its notes, `goggame-<id>.info`, as the last file. They name `play.exe`, which is not added.
    pub fn gog(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            root_id: id.into(),
            name: name.into(),
            app_id: id.into(),
            publisher: "GOG.com".into(),
            version: "1.0".into(),
            build_id: "123456".into(),
            info: None,
            languages: vec![("english".into(), 1033)],
            password: false,
            part_size: PART_SIZE,
            entries: Vec::new(),
            // Every real one lists the game's folder itself.
            folders: vec![("{app}".into(), When::default())],
            registry: Vec::new(),
            runs: Vec::new(),
            types: Vec::new(),
            components: Vec::new(),
            tasks: Vec::new(),
            slices: None,
            built_as: String::new(),
            one_chunk: false,
            chunks: Packing::Stored,
            headers: None,
            first_header: 0,
            second_header: 0,
        }
    }

    /// Makes it a DLC: the notes name the game it belongs to, and no program.
    pub fn addon_of(mut self, root_id: &str) -> Self {
        self.root_id = root_id.into();
        self
    }

    /// The installer's `AppId`. The notes keep the ID the installer was made with.
    pub fn app_id(mut self, text: &str) -> Self {
        self.app_id = text.into();
        self
    }

    pub fn publisher(mut self, text: &str) -> Self {
        self.publisher = text.into();
        self
    }

    /// The version without the build, which is added as `.[123456]`.
    pub fn version(mut self, text: &str) -> Self {
        self.version = text.into();
        self
    }

    pub fn build_id(mut self, text: &str) -> Self {
        self.build_id = text.into();
        self
    }

    /// Other notes than the usual ones.
    pub fn info(mut self, text: &str) -> Self {
        self.info = Some(text.into());
        self
    }

    /// Inno Setup's names and Windows' numbers of the languages.
    pub fn languages(mut self, all: &[(&str, u32)]) -> Self {
        self.languages = all.iter().map(|(name, number)| ((*name).into(), *number)).collect();
        self
    }

    /// Says that a password is needed. Nothing is encrypted.
    pub fn needs_password(mut self) -> Self {
        self.password = true;
        self
    }

    /// How large the parts of the files are that are added after this.
    pub fn part_size(mut self, bytes: usize) -> Self {
        self.part_size = bytes;
        self
    }

    /// A file of the game, for English and every Windows.
    pub fn file(self, path: &str, contents: &[u8]) -> Self {
        self.file_when(path, contents, &When::gog("en-US#", "32#64#"))
    }

    pub fn file_when(mut self, path: &str, contents: &[u8], when: &When) -> Self {
        self.entries.extend(FakeEntry::parts(path, contents, self.part_size, when));
        self
    }

    /// A part of Windows, with a path below `__redist`.
    pub fn dependency(mut self, path: &str, contents: &[u8]) -> Self {
        self.entries.extend(FakeEntry::dependency(path, contents, self.part_size));
        self
    }

    pub fn entry(mut self, entry: FakeEntry) -> Self {
        self.entries.push(entry);
        self
    }

    pub fn folder(self, path: &str) -> Self {
        self.folder_when(path, &When::default())
    }

    pub fn folder_when(mut self, path: &str, when: &When) -> Self {
        self.folders.push((path.into(), when.clone()));
        self
    }

    /// A text in the registry, below [`LOCAL_MACHINE`] or [`CURRENT_USER`].
    pub fn registry(mut self, root: u32, key: &str, name: &str, value: &str) -> Self {
        self.registry.push((root, [key, name, value].map(Into::into)));
        self
    }

    pub fn run(mut self, program: &str, parameters: &str) -> Self {
        self.runs.push((program.into(), parameters.into()));
        self
    }

    /// A choice such as "full". The first one is the usual one.
    pub fn setup_type(mut self, name: &str, custom: bool) -> Self {
        self.types.push((name.into(), custom));
        self
    }

    pub fn component(self, name: &str, types: &str) -> Self {
        self.component_when(name, types, "")
    }

    /// A component with a check of its own.
    pub fn component_when(mut self, name: &str, types: &str, check: &str) -> Self {
        self.components.push((name.into(), types.into(), check.into()));
        self
    }

    pub fn task(self, name: &str, ticked: bool) -> Self {
        self.task_when(name, ticked, "")
    }

    /// A task with a check of its own.
    pub fn task_when(mut self, name: &str, ticked: bool, check: &str) -> Self {
        self.tasks.push((name.into(), ticked, check.into()));
        self
    }

    /// The name that the installer was built with, without its ending. It looks for its slices under this one too.
    pub fn built_as(mut self, name: &str) -> Self {
        self.built_as = name.into();
        self
    }

    /// Puts the data into files of this size beside the installer, such as `setup-1.bin`. At least 17 bytes.
    pub fn in_slices(mut self, bytes: usize) -> Self {
        self.slices = Some(bytes);
        self
    }

    /// Puts all files into one chunk, so that the last one cannot be read without unpacking all.
    pub fn in_one_chunk(mut self) -> Self {
        self.one_chunk = true;
        self
    }

    /// Packs the chunks with LZMA. The dictionary is only what they say, not what they need.
    pub fn chunks_in_lzma1(mut self, dictionary: u32) -> Self {
        self.chunks = Packing::Lzma1(dictionary);
        self
    }

    /// The same with LZMA2, which rounds the dictionary up to one of its 41 sizes.
    pub fn chunks_in_lzma2(mut self, dictionary: u32) -> Self {
        self.chunks = Packing::Lzma2(dictionary);
        self
    }

    /// Packs both header streams with LZMA. Again the dictionary is only what they say.
    pub fn headers_in_lzma(mut self, dictionary: u32) -> Self {
        self.headers = Some(dictionary);
        self
    }

    /// Fills the first header stream up to this size. Together with LZMA it stays small on the disk.
    pub fn first_header_of(mut self, bytes: usize) -> Self {
        self.first_header = bytes;
        self
    }

    /// Fills the second header stream, which tells where the contents are, up to this size or a little more.
    pub fn second_header_of(mut self, bytes: usize) -> Self {
        self.second_header = bytes;
        self
    }

    /// Writes `<stem>.exe` and its slices, and gives back the path of the installer.
    pub fn write(&self, folder: &Path, stem: &str) -> io::Result<PathBuf> {
        self.build().write(folder, stem)
    }

    pub fn build(&self) -> Built {
        let mut entries = self.entries.clone();
        let info = self.info.clone().unwrap_or_else(|| self.usual_info());
        if !info.is_empty() {
            let path = format!("goggame-{}.info", self.id);
            entries.extend(FakeEntry::parts(&path, info.as_bytes(), PART_SIZE, &When::gog("en-US#", "32#64#")));
        }

        let (locations, places, data) = self.store(&entries);
        let mut second = Vec::new();
        for location in &locations {
            location.write(&mut second);
        }
        let real = second.len();
        // Zeros count as places that no file uses.
        second.resize(self.second_header.next_multiple_of(Location::LENGTH).max(real), 0);
        let count = second.len() / Location::LENGTH;

        let mut first = self.first_stream(&entries, &places, count, 0);
        if first.len() < self.first_header {
            first = self.first_stream(&entries, &places, count, self.first_header - first.len());
        }

        let mut headers = b"Inno Setup Setup Data (5.6.2) (u)".to_vec();
        headers.resize(64, 0);
        headers.extend(self.header_stream(&first));
        headers.extend(self.header_stream(&second));

        let program = |table: &[u8]| {
            FakeExe::gui()
                .product(&self.name)
                .with("CompanyName", &self.publisher)
                .with("FileDescription", &format!("{} Setup", self.name))
                .with("Comments", "This installation was built with Inno Setup.")
                .data(11111, table)
                .build()
        };
        let start = program(&[0; 44]).len();
        let inside = self.slices.is_none();
        let data_start = if inside { start + headers.len() } else { 0 };
        let size = start + headers.len() + if inside { data.iter().map(Vec::len).sum() } else { 0 };
        let mut exe = program(&offset_table(size, start, data_start));
        exe.extend(headers);
        if inside {
            exe.extend(data.concat());
            return Built { exe, slices: Vec::new() };
        }
        Built { exe, slices: data }
    }

    fn usual_info(&self) -> String {
        let task = serde_json::json!({
            "category": "game", "isPrimary": true, "languages": ["en-US"], "name": self.name,
            "path": "play.exe", "type": "FileTask",
        });
        let tasks = if self.root_id == self.id { vec![task] } else { Vec::new() };
        let mut info = serde_json::json!({
            "gameId": self.id, "language": "English", "languages": ["en-US"], "name": self.name,
            "playTasks": tasks, "rootGameId": self.root_id, "version": 1,
        });
        if !self.build_id.is_empty() {
            info["buildId"] = self.build_id.as_str().into();
        }
        format!("{info:#}")
    }

    /// Where the contents are, which of these places each entry has, and the data itself.
    fn store(&self, entries: &[FakeEntry]) -> (Vec<Location>, Vec<usize>, Vec<Vec<u8>>) {
        // The same contents are stored once, as Inno Setup does it.
        let mut different: Vec<(&[u8], [u8; 20])> = Vec::new();
        let places = entries
            .iter()
            .map(|entry| {
                let sum = entry.checksum.unwrap_or_else(|| Sha1::digest(&entry.contents).into());
                let this = (entry.contents.as_slice(), sum);
                different.iter().position(|other| *other == this).unwrap_or_else(|| {
                    different.push(this);
                    different.len() - 1
                })
            })
            .collect();

        let mut data = Data::new(self.slices);
        let mut locations = Vec::new();
        for chunk in different.chunks(if self.one_chunk { different.len().max(1) } else { 1 }) {
            let contents: Vec<u8> = chunk.iter().flat_map(|(bytes, _)| *bytes).copied().collect();
            let (packed, is_packed) = match self.chunks {
                Packing::Stored => (contents, false),
                Packing::Lzma1(dictionary) => (lzma1(&contents, dictionary), true),
                Packing::Lzma2(dictionary) => (lzma2(&contents, dictionary), true),
            };
            let place = data.add(&packed);
            let mut offset = 0;
            for (bytes, checksum) in chunk {
                let size = bytes.len() as u64;
                locations.push(Location {
                    place,
                    offset,
                    size,
                    packed: packed.len() as u64,
                    checksum: *checksum,
                    is_packed,
                });
                offset += size;
            }
        }
        (locations, places, data.finish())
    }

    /// The header proper and all lists except the one of the places. `filling` makes it longer.
    fn first_stream(&self, entries: &[FakeEntry], places: &[usize], locations: usize, filling: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let version = match self.build_id.as_str() {
            "" => self.version.clone(),
            build => format!("{}.[{build}]", self.version),
        };
        for text in [
            self.name.as_str(),
            &self.name, // with its version
            &self.app_id,
            "", // copyright
            &self.publisher,
            "", // the publisher's page
            "", // telephone
            "", // support page
            "", // updates page
            &version,
            "{code:GetDefaultInstallPath|SOFTWARE\\GOG.com}",
            "{code:WindowsGroupName}",
            &self.built_as, // the installer's file name, which GOG leaves out
            "{app}",
            "", // the uninstaller's name
            "{app}\\gog.ico",
            "", // mutex
            "{sysuserinfoname}",
            "{sysuserinfoorg}",
            "", // serial number
            "", // readme
            "", // contact
            "", // comments
            "", // modify path
            "yes",
            "yes",
            "", // applications to close
            "", // the installer's mutex
            "no",
            "no",
        ] {
            put_text(&mut out, text);
        }
        for _ in ["licence", "text before", "text after"] {
            put_bytes(&mut out, b"");
        }
        // The installer's script. It is the only part of a header that is large in real installers.
        put_bytes(&mut out, &vec![0; filling]);
        for count in [
            self.languages.len(),
            0, // messages
            0, // permissions
            self.types.len(),
            self.components.len(),
            self.tasks.len(),
            self.folders.len(),
            entries.len() + 1,
            locations,
            0, // icons
            0, // .ini files
            self.registry.len(),
            0, // deleted when installing
            0, // deleted when uninstalling
            self.runs.len(),
            0, // run when uninstalling
        ] {
            put32(&mut out, count as u32);
        }
        let always = When::default();
        always.write_windows(&mut out);
        out.extend([0; 8]); // two colours
        out.push(0); // how pictures are drawn
        out.extend([0; 28]); // the password's checksum and salt
        out.extend([0; 8]); // more space needed
        put32(&mut out, 1); // slices on each disk
        out.extend([0, 0, 2, 0, 1]); // log, warning, administrator, language page, language by region
        out.push(match self.chunks {
            Packing::Lzma1(_) => 3,
            // Real ones say this, though GOG's parts are stored.
            Packing::Stored | Packing::Lzma2(_) => 4,
        });
        out.extend([0; 4]); // processors and pages
        out.extend([0; 8]); // size shown when uninstalling
        let flags: u64 = 1 << 1 | u64::from(self.password) << 10;
        out.extend_from_slice(&flags.to_le_bytes()[..6]);

        for (name, number) in &self.languages {
            for text in [name, name, "Tahoma", "Arial", "Verdana", "Arial"] {
                put_text(&mut out, text);
            }
            for _ in ["data", "licence", "text before", "text after"] {
                put_bytes(&mut out, b"");
            }
            for number in [*number, 8, 29, 12, 8] {
                put32(&mut out, number);
            }
            out.push(0); // not from right to left
        }
        for (name, custom) in &self.types {
            put_texts(&mut out, &[name, name, "", ""]);
            always.write_windows(&mut out);
            out.push((*custom).into());
            out.push(0); // made by the installer's author
            out.extend([0; 8]);
        }
        for (name, types, check) in &self.components {
            put_texts(&mut out, &[name, name, types, "", check]);
            out.extend([0; 8]); // more space needed
            put32(&mut out, 0); // level
            out.push(1); // used
            always.write_windows(&mut out);
            out.push(0);
            out.extend([0; 8]);
        }
        for (name, ticked, check) in &self.tasks {
            put_texts(&mut out, &[name, name, "", "", "", check]);
            put32(&mut out, 0); // level
            out.push(1); // used
            always.write_windows(&mut out);
            out.push(if *ticked { 0 } else { 1 << 1 });
        }
        for (path, when) in &self.folders {
            put_text(&mut out, path);
            when.write(&mut out);
            put32(&mut out, 0); // attributes
            when.write_windows(&mut out);
            out.extend([0xff, 0xff]); // no permissions
            out.push(0);
        }
        // Every real one begins with its uninstaller, which has no contents.
        put_file(&mut out, &FakeEntry::default(), u32::MAX, 1);
        for (entry, place) in entries.iter().zip(places) {
            put_file(&mut out, entry, *place as u32, 0);
        }
        for (root, [key, name, value]) in &self.registry {
            put_texts(&mut out, &[key, name, value]);
            always.write(&mut out);
            always.write_windows(&mut out);
            put32(&mut out, 0x8000_0000 | root);
            out.extend([0xff, 0xff]); // no permissions
            out.push(1); // a text
            out.extend([1 << 3, 0]); // goes away with the game
        }
        for (program, parameters) in &self.runs {
            put_texts(&mut out, &[program, parameters, "", "", "", "", ""]);
            always.write(&mut out);
            always.write_windows(&mut out);
            put32(&mut out, 0); // how the window is shown
            out.push(0); // wait for its end
            out.extend([1, 0]); // through the shell
        }
        for _ in ["pictures", "small pictures"] {
            put32(&mut out, 0);
        }
        out
    }

    /// A stream is cut into blocks of 4,096 bytes, each with its checksum.
    fn header_stream(&self, contents: &[u8]) -> Vec<u8> {
        let packed = self.headers.map(|dictionary| lzma1(contents, dictionary));
        let mut blocks = Vec::new();
        for block in packed.as_deref().unwrap_or(contents).chunks(4096) {
            put32(&mut blocks, crc32fast::hash(block));
            blocks.extend_from_slice(block);
        }
        let mut start = (blocks.len() as u32).to_le_bytes().to_vec();
        start.push(packed.is_some().into());
        let mut out = crc32fast::hash(&start).to_le_bytes().to_vec();
        out.extend(start);
        out.extend(blocks);
        out
    }
}

/// The bytes of an installer, for tests that damage them before writing.
#[derive(Clone)]
pub struct Built {
    pub exe: Vec<u8>,
    pub slices: Vec<Vec<u8>>,
}

impl Built {
    pub fn write(&self, folder: &Path, stem: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(folder)?;
        for (number, slice) in (1..).zip(&self.slices) {
            fs::write(folder.join(format!("{stem}-{number}.bin")), slice)?;
        }
        let exe = folder.join(format!("{stem}.exe"));
        fs::write(&exe, &self.exe)?;
        Ok(exe)
    }
}

/// Where a chunk is: its first and last slice, and where it begins in the first.
type Place = [u32; 3];

struct Location {
    place: Place,
    offset: u64,
    size: u64,
    packed: u64,
    checksum: [u8; 20],
    is_packed: bool,
}

impl Location {
    const LENGTH: usize = 74;

    fn write(&self, out: &mut Vec<u8>) {
        for number in self.place {
            put32(out, number);
        }
        for number in [self.offset, self.size, self.packed] {
            put64(out, number);
        }
        out.extend_from_slice(&self.checksum);
        put64(out, FILE_TIME);
        put64(out, 0); // the file's version
        out.extend([1 << 1 | u8::from(self.is_packed) << 7, 0]);
    }
}

/// The chunks one after the other, in one piece or in slices.
struct Data {
    slice_size: Option<usize>,
    pieces: Vec<Vec<u8>>,
}

impl Data {
    fn new(slice_size: Option<usize>) -> Self {
        let mut data = Self { slice_size, pieces: Vec::new() };
        data.next_piece();
        data
    }

    fn next_piece(&mut self) {
        // The size of a slice is only known at the end.
        self.pieces.push(if self.slice_size.is_some() { [SLICE_START, &[0; 4]].concat() } else { Vec::new() });
    }

    /// How many bytes still fit into the last piece.
    fn room(&self) -> usize {
        self.slice_size.map_or(usize::MAX, |size| size.max(17) - self.end())
    }

    fn end(&self) -> usize {
        self.pieces.last().map_or(0, Vec::len)
    }

    fn add(&mut self, packed: &[u8]) -> Place {
        // The start of a chunk is never cut in two, but its contents are.
        if self.room() < CHUNK_START.len() {
            self.next_piece();
        }
        let (first, start) = (self.pieces.len() - 1, self.end());
        self.append(CHUNK_START);
        let mut rest = packed;
        while !rest.is_empty() {
            if self.room() == 0 {
                self.next_piece();
            }
            let (now, later) = rest.split_at(self.room().min(rest.len()));
            self.append(now);
            rest = later;
        }
        [first as u32, self.pieces.len() as u32 - 1, start as u32]
    }

    fn append(&mut self, bytes: &[u8]) {
        if let Some(piece) = self.pieces.last_mut() {
            piece.extend_from_slice(bytes);
        }
    }

    fn finish(mut self) -> Vec<Vec<u8>> {
        if self.slice_size.is_some() {
            for piece in &mut self.pieces {
                let size = piece.len() as u32;
                piece[8..12].copy_from_slice(&size.to_le_bytes());
            }
        }
        self.pieces
    }
}

/// Tells where in the program the header streams and the data begin.
fn offset_table(size: usize, headers: usize, data: usize) -> Vec<u8> {
    let mut table = b"rDlPtS\xcd\xe6\xd7{\x0b*".to_vec();
    // Its version, the installer's size, then where the real setup program would be, its size and checksum.
    for number in [1, size, 0, 0, 0, headers, data] {
        put32(&mut table, number as u32);
    }
    let checksum = crc32fast::hash(&table);
    put32(&mut table, checksum);
    table
}

fn put_file(out: &mut Vec<u8>, entry: &FakeEntry, place: u32, kind: u8) {
    put_texts(out, &["", &entry.destination, "", ""]); // source, destination, font, assembly
    entry.when.write(out);
    entry.when.write_windows(out);
    put32(out, place);
    put32(out, 0); // attributes
    put64(out, 0); // size of a file outside the installer
    out.extend([0xff, 0xff]); // no permissions
    put32(out, entry.flags);
    out.push(kind);
}

fn put32(out: &mut Vec<u8>, number: u32) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, number: u64) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    put_bytes(out, &bytes);
}

fn put_texts(out: &mut Vec<u8>, texts: &[&str]) {
    for text in texts {
        put_text(out, text);
    }
}

fn md5(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn deflated(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).and_then(|()| encoder.finish()).expect(MEMORY)
}

/// LZMA with the properties and the dictionary in front, as Inno Setup stores it.
fn lzma1(bytes: &[u8], dictionary: u32) -> Vec<u8> {
    let options = LzmaOptions::with_preset(0);
    let mut out = vec![options.get_props()];
    put32(&mut out, dictionary);
    let mut encoder = LzmaWriter::new_no_header(out, &options, true).expect(MEMORY);
    encoder.write_all(bytes).and_then(|()| encoder.finish()).expect(MEMORY)
}

/// LZMA2 with the dictionary in front, in one byte.
fn lzma2(bytes: &[u8], dictionary: u32) -> Vec<u8> {
    // The sizes are 2 and 3 times each power of two, from 4 KiB on. The last one is all that 32 bits can say.
    let size = |number: u8| u64::from(2 | number & 1) << (number / 2 + 11);
    let number = (0..40).find(|number| size(*number) >= u64::from(dictionary)).unwrap_or(40);
    let mut encoder = Lzma2Writer::new(vec![number], Lzma2Options::with_preset(0));
    encoder.write_all(bytes).and_then(|()| encoder.finish()).expect(MEMORY)
}
