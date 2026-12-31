//! The library reads what `FakeSetup` writes. All later tests of installers rest on this.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use flate2::read::ZlibDecoder;
use inno::Inno;
use inno::entry::RegRoot;
use inno::header::HeaderFlags;
use inno::version::{InnoVersion, VersionVariant};
use machinecove_testkit::setup::{FakeEntry, FakeSetup, LOCAL_MACHINE, When};
use md5::{Digest, Md5};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::sync::atomic::{AtomicBool, Ordering};

const GIB: u32 = 1 << 30;
/// How much each of the two header streams may unpack to.
const HEADER_LIMIT: usize = 64 * 1024 * 1024;

type Opened = Inno<BufReader<File>>;

fn game() -> FakeSetup {
    FakeSetup::gog("1234567890", "A Pretend Game")
}

fn opened(setup: &FakeSetup) -> Opened {
    let folder = tempfile::tempdir().unwrap();
    Inno::open(setup.write(folder.path(), "setup_pretend").unwrap()).unwrap()
}

/// Contents that cannot be made much smaller, so that sizes are easy to foresee.
fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 32) as u8
    };
    std::iter::repeat_with(next).take(length).collect()
}

fn hex(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn inflated(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    ZlibDecoder::new(bytes).read_to_end(&mut out).unwrap();
    out
}

/// Where each entry goes, and its bytes as they are stored. The library compares the checksums.
fn stored<R: Read + Seek>(inno: &mut Inno<R>) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = inno.streaming_files(|_| true);
    let mut all = Vec::new();
    while let Some(next) = files.next() {
        let (entry, mut reader) = next.map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        all.push((entry.file().destination().unwrap().as_str().to_owned(), bytes));
    }
    Ok(all)
}

/// Puts GOG's files together again, by the texts of the entries.
fn put_together<R: Read + Seek>(inno: &mut Inno<R>) -> Vec<(String, Vec<u8>)> {
    let texts: Vec<Option<String>> = inno
        .file_entries()
        .iter()
        .filter(|f| f.destination().is_some())
        .map(|f| f.condition().before_install().map(|text| text.split('\'').nth(3).unwrap().to_owned()))
        .collect();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for ((_, bytes), text) in stored(inno).unwrap().into_iter().zip(texts) {
        if let Some(path) = text {
            files.push((path, Vec::new()));
        }
        files.last_mut().unwrap().1.extend(inflated(&bytes));
    }
    files
}

#[test]
fn an_installer_says_whose_it_is() {
    let inno = opened(&game());
    assert_eq!(inno.version(), InnoVersion::new_with_variant(5, 6, 2, 0, VersionVariant::UNICODE));
    let header = inno.header();
    assert_eq!(header.app_publisher(), Some("GOG.com"));
    assert_eq!(header.app_id(), Some("1234567890"));
    assert_eq!(header.app_name(), Some("A Pretend Game"));
    assert_eq!(header.app_version(), Some("1.0.[123456]"));
    assert_eq!(header.base_filename(), None);
    assert!(!header.flags.contains(HeaderFlags::PASSWORD));
    let languages: Vec<_> = inno.languages().iter().map(|l| (l.name(), l.id())).collect();
    assert_eq!(languages, [("english", 1033)]);
    assert!(inno.slice_paths().is_empty());
}

#[test]
fn what_an_installer_says_can_be_changed_or_left_out() {
    let setup = game()
        .publisher("Somebody Else")
        .app_id("{{0A1B}")
        .version("28385_fix")
        .build_id("9")
        .languages(&[("english", 1033), ("german", 1031)])
        .needs_password();
    let inno = opened(&setup);
    let header = inno.header();
    assert_eq!(header.app_publisher(), Some("Somebody Else"));
    assert_eq!(header.app_id(), Some("{{0A1B}"));
    assert_eq!(header.app_version(), Some("28385_fix.[9]"));
    assert!(header.flags.contains(HeaderFlags::PASSWORD));
    assert_eq!(inno.languages().iter().map(|l| l.id()).collect::<Vec<_>>(), [1033, 1031]);

    let mut inno = opened(&game().publisher("").app_id("").build_id("").info("").languages(&[]));
    assert_eq!((inno.header().app_publisher(), inno.header().app_id()), (None, None));
    assert_eq!(inno.header().app_version(), Some("1.0"));
    assert!(inno.languages().is_empty());
    assert_eq!(put_together(&mut inno), []);
}

#[test]
fn the_notes_name_the_program_of_a_game_and_none_of_a_dlc() {
    let notes = |setup: &FakeSetup| -> (String, serde_json::Value) {
        let (path, text) = put_together(&mut opened(setup)).pop().unwrap();
        (path, serde_json::from_slice(&text).unwrap())
    };
    let (path, info) = notes(&game());
    assert_eq!(path, "goggame-1234567890.info");
    assert_eq!(info["name"], "A Pretend Game");
    assert_eq!((&info["gameId"], &info["rootGameId"]), (&"1234567890".into(), &"1234567890".into()));
    assert_eq!(info["buildId"], "123456");
    assert_eq!(info["languages"], serde_json::json!(["en-US"]));
    let task = &info["playTasks"][0];
    assert_eq!((&task["path"], &task["type"]), (&"play.exe".into(), &"FileTask".into()));
    assert_eq!(task["isPrimary"], true);

    let (path, info) = notes(&FakeSetup::gog("55", "A Pretend DLC").addon_of("1234567890").build_id(""));
    assert_eq!(path, "goggame-55.info");
    assert_eq!((&info["gameId"], &info["rootGameId"]), (&"55".into(), &"1234567890".into()));
    assert_eq!(info["playTasks"], serde_json::json!([]));
    assert_eq!(info.get("buildId"), None);

    let mut inno = opened(&game().info("{ not json"));
    assert_eq!(put_together(&mut inno), [("goggame-1234567890.info".to_owned(), b"{ not json".to_vec())]);
}

#[test]
fn a_file_is_stored_in_parts_as_gog_does_it() {
    let contents = noise(2500);
    let mut inno = opened(&game().info("").part_size(1000).file("data/it's.dat", &contents));
    // The first entry of every installer is its uninstaller, which brings no contents.
    let uninstaller = &inno.file_entries()[0];
    assert_eq!((uninstaller.r#type().as_str(), uninstaller.location()), ("Uninstall exe", u32::MAX));
    assert_eq!(uninstaller.destination(), None);

    let entries = inno.file_entries()[1..].to_vec();
    let all = stored(&mut inno).unwrap();
    assert_eq!((entries.len(), all.len()), (3, 3));
    for (n, ((entry, (destination, bytes)), part)) in entries.iter().zip(&all).zip(contents.chunks(1000)).enumerate() {
        assert_eq!(inflated(bytes), part);
        let name = hex(bytes);
        assert_eq!(*destination, format!("{{tmp}}/{}/{}\\{name}", &name[..2], &name[2..4]));
        let when = entry.condition();
        assert_eq!(when.check(), Some("check_if_install('en-US#','32#64#','')"));
        let after = format!("after_install('{}', {}, {})", hex(part), bytes.len(), part.len());
        assert_eq!(when.after_install(), Some(after.as_str()));
        let before = format!("before_install('{}', 'data\\it''s.dat', 3)", hex(&contents));
        assert_eq!(when.before_install(), (n == 0).then_some(before.as_str()));
    }
}

#[test]
fn an_empty_file_is_stored_whole_as_gog_does_it() {
    let mut inno = opened(&game().info("").file("a/b/empty.txt", b""));
    let entry = &inno.file_entries()[1];
    assert_eq!(entry.condition().check(), Some("check_if_install('en-US#','32#64#','')"));
    assert_eq!((entry.condition().before_install(), entry.condition().after_install()), (None, None));
    assert_eq!(stored(&mut inno).unwrap(), [("{app}/a\\b\\empty.txt".to_owned(), Vec::new())]);
}

#[test]
fn files_have_their_own_conditions_and_windows_parts_are_told_apart() {
    let setup = game()
        .info("")
        .file_when("de.txt", b"Hallo", &When::gog("de-DE#fr-FR#", "64#"))
        .dependency("__redist/DirectX/DXSETUP.exe", b"part");
    let mut inno = opened(&setup);
    let entries = inno.file_entries();
    assert_eq!(entries[1].condition().check(), Some("check_if_install('de-DE#fr-FR#','64#','')"));
    let when = entries[2].condition();
    let sum = hex(b"part");
    assert_eq!(when.check(), Some(format!("check_if_install_dependency('{sum}', False)").as_str()));
    let before = format!("before_install_dependency('{sum}', '__redist/DirectX/DXSETUP.exe', 1)");
    assert_eq!(when.before_install(), Some(before.as_str()));
    assert!(when.after_install().unwrap().starts_with(&format!("after_install_dependency('{sum}', ")));
    assert_eq!(put_together(&mut inno)[0], ("de.txt".to_owned(), b"Hallo".to_vec()));
}

#[test]
fn a_raw_entry_keeps_every_field() {
    let when = When {
        components: "main".into(),
        tasks: "icon".into(),
        languages: "english german".into(),
        check: "not isWinXP".into(),
        before: "one".into(),
        after: "two".into(),
        windows: (6, 1),
        windows_below: (10, 0),
    };
    let entry = FakeEntry::new("{app}\\..\\über.txt", b"text").when(when).flags(FakeEntry::BITS_64);
    let mut inno = opened(&game().info("").entry(entry).entry(FakeEntry::new("{tmp}\\x", b"y")));
    let entry = &inno.file_entries()[1];
    let got = entry.condition();
    assert_eq!((got.as_str(), got.tasks()), (Some("main"), Some("icon")));
    assert_eq!((got.languages(), got.check()), (Some("english german"), Some("not isWinXP")));
    assert_eq!((got.before_install(), got.after_install()), (Some("one"), Some("two")));
    let flags: Vec<_> = entry.flags().iter_names().map(|(name, _)| name).collect();
    assert_eq!(flags, ["BITS_64"]);
    let windows = [(6, 0), (6, 1), (6, 3), (10, 0)].map(|(major, minor)| entry.windows().allows_nt(major, minor));
    assert_eq!(windows, [false, true, true, false]);
    let plain = &inno.file_entries()[2];
    assert_eq!((plain.condition().check(), plain.flags().bits()), (None, 0));
    assert!(plain.windows().allows_nt(4, 0) && plain.windows().allows_nt(10, 0));
    let want = [("{app}\\..\\über.txt", b"text".to_vec()), ("{tmp}\\x", b"y".to_vec())];
    assert_eq!(stored(&mut inno).unwrap(), want.map(|(to, bytes)| (to.to_owned(), bytes)));
}

#[test]
fn a_wrong_checksum_is_noticed() {
    let setup = game().entry(FakeEntry::new("{app}\\a", b"text").checksum([7; 20]));
    assert!(stored(&mut opened(&setup)).unwrap_err().to_lowercase().contains("checksum"));
}

#[test]
fn everything_else_an_installer_lists_is_given_back() {
    let setup = game()
        .folder("{app}/dungeons\\cove\\maps")
        .folder_when("{app}\\old", &When { windows_below: (6, 0), ..When::check("isWinXP") })
        .registry(LOCAL_MACHINE, "SOFTWARE\\GOG.com\\Games\\1", "ver", "1.0")
        .run("{app}/__redist/x.exe", "/quiet")
        .setup_type("full", false)
        .setup_type("custom", true)
        .component("main", "full custom")
        .task("icon", true)
        .task("extra", false);
    let inno = opened(&setup);

    let folders: Vec<_> = inno.directories().iter().map(|d| d.name().unwrap().as_str()).collect();
    assert_eq!(folders, ["{app}", "{app}/dungeons\\cove\\maps", "{app}\\old"]);
    let old = &inno.directories()[2];
    assert_eq!(old.condition().check(), Some("isWinXP"));
    assert!(old.windows().allows_nt(5, 1) && !old.windows().allows_nt(10, 0));

    let value = &inno.registry_entries()[0];
    assert_eq!(value.registry_root(), RegRoot::HKeyLocalMachine);
    assert_eq!((value.key(), value.name()), (Some("SOFTWARE\\GOG.com\\Games\\1"), Some("ver")));
    // The library leaves the value as it is stored, in two bytes for each letter.
    assert_eq!(value.value(), Some("1\0.\x000\0"));

    let run = &inno.run_entries()[0];
    assert_eq!(run.name().unwrap().as_str(), "{app}/__redist/x.exe");
    assert_eq!(run.parameters(), Some("/quiet"));

    let types: Vec<_> = inno.type_entries().iter().map(|t| (t.name().unwrap(), t.is_custom())).collect();
    assert_eq!(types, [("full", false), ("custom", true)]);
    let component = &inno.components()[0];
    assert_eq!((component.name(), component.types()), (Some("main"), Some("full custom")));
    let tasks: Vec<_> = inno.tasks().iter().map(|t| (t.name().unwrap(), t.flags().is_empty())).collect();
    assert_eq!(tasks, [("icon", true), ("extra", false)]);
}

#[test]
fn slices_lie_beside_the_installer_and_parts_run_over_their_borders() {
    let (large, small) = (noise(5000), noise(300));
    let setup = game().part_size(1800).in_slices(1000).file("large.dat", &large).file("small.dat", &small);
    let folder = tempfile::tempdir().unwrap();
    let exe = setup.write(folder.path(), "setup_pretend").unwrap();
    let mut inno = Inno::open(&exe).unwrap();

    let slices = inno.slice_paths();
    assert!(slices.len() > 5, "{slices:?}");
    for (n, path) in (1..).zip(&slices) {
        assert_eq!(*path, folder.path().join(format!("setup_pretend-{n}.bin")));
        let size = std::fs::metadata(path).unwrap().len();
        assert!(if n < slices.len() { size == 1000 } else { size <= 1000 }, "{n} has {size}");
    }
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), slices.len() + 1);
    assert!(inno.file_locations().iter().any(|l| l.chunk().last_slice() > l.chunk().first_slice() + 1));

    let files = put_together(&mut inno);
    assert_eq!(files[..2], [("large.dat".to_owned(), large), ("small.dat".to_owned(), small)]);
    assert_eq!(files[2].0, "goggame-1234567890.info");
}

/// Wherever a border falls: in the middle of a chunk, right behind its first four bytes, or between two chunks.
#[test]
fn a_border_between_slices_may_fall_anywhere() {
    let (one, two) = (noise(90), noise(70));
    for bytes in 17..220 {
        let setup = game()
            .info("")
            .in_slices(bytes)
            .entry(FakeEntry::new("{app}\\one", &one))
            .entry(FakeEntry::new("{app}\\two", &two));
        let want = [("{app}\\one".to_owned(), one.clone()), ("{app}\\two".to_owned(), two.clone())];
        let folder = tempfile::tempdir().unwrap();
        let mut inno = Inno::open(setup.write(folder.path(), "s").unwrap()).unwrap();
        assert_eq!(stored(&mut inno).unwrap(), want, "slices of {bytes}");
    }
}

#[test]
fn the_same_contents_are_stored_once() {
    let setup = game().info("").part_size(4).file("a", b"same").file("b", b"other").file("c", b"samesame");
    let mut inno = opened(&setup);
    // "same", "othe" and "r", for five entries and the uninstaller.
    assert_eq!((inno.file_locations().len(), inno.file_entries().len()), (3, 6));
    let files = put_together(&mut inno);
    let want = [("a", b"same".to_vec()), ("b", b"other".to_vec()), ("c", b"samesame".to_vec())];
    assert_eq!(files, want.map(|(path, bytes)| (path.to_owned(), bytes)));
}

#[test]
fn all_files_can_be_in_one_chunk() {
    let mut inno = opened(&game().in_one_chunk().file("a", b"first").file("b", b"second").file("c", b"first"));
    let offsets: Vec<_> = inno.file_locations().iter().map(|l| l.file().offset()).collect();
    assert!(offsets[0] == 0 && offsets.is_sorted() && offsets[1] > 0, "{offsets:?}");
    let chunk = inno.file_locations()[0].chunk();
    assert!(inno.file_locations().iter().all(|l| l.chunk() == chunk));
    let files = put_together(&mut inno);
    let want = [("a", b"first".to_vec()), ("b", b"second".to_vec()), ("c", b"first".to_vec())];
    assert_eq!(files[..3], want.map(|(path, bytes)| (path.to_owned(), bytes)));
}

#[test]
fn compressed_headers_and_chunks_can_be_read() {
    let contents = b"again and again and again ".repeat(400);
    let entry = FakeEntry::new("{app}\\a.txt", &contents);
    let usual = game().entry(entry).headers_in_lzma(1 << 20);
    for setup in [
        usual.clone(),
        usual.clone().chunks_in_lzma1(1 << 20),
        usual.clone().chunks_in_lzma2(1 << 20),
        usual.clone().chunks_in_lzma2(1 << 20).in_one_chunk(),
        usual.chunks_in_lzma2(1 << 20).in_slices(100),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let mut inno = Inno::open(setup.write(folder.path(), "setup").unwrap()).unwrap();
        let all = stored(&mut inno).unwrap();
        assert_eq!(all[0], ("{app}\\a.txt".to_owned(), contents.clone()));
        assert_eq!(all.len(), 2);
    }
}

#[test]
fn a_damaged_installer_can_be_written() {
    let mut built = game().build();
    let last = built.exe.len() - 1;
    built.exe[last] ^= 1;
    let folder = tempfile::tempdir().unwrap();
    let mut inno = Inno::open(built.write(folder.path(), "setup").unwrap()).unwrap();
    assert!(stored(&mut inno).is_err());
}

/// Opens an installer without slices from memory, and gives the reason if that fails.
fn read(setup: &FakeSetup) -> Result<Inno<Cursor<Vec<u8>>>, String> {
    let exe = setup.build().exe;
    // Whatever it unpacks to, it is small itself.
    assert!(exe.len() < 100_000);
    Inno::new(Cursor::new(exe)).map_err(|e| e.to_string())
}

/// The dictionary is what the unpacker keeps in memory, and an installer can ask for 4 GiB.
#[test]
fn a_dictionary_above_one_gibibyte_is_refused() {
    let usual = game().entry(FakeEntry::new("{app}\\a.txt", b"text"));
    let most = u32::MAX - 15;
    assert!(read(&usual.clone().headers_in_lzma(GIB)).is_ok());
    for dictionary in [GIB + 1, most, u32::MAX] {
        let refused = read(&usual.clone().headers_in_lzma(dictionary)).err().expect("a refusal");
        assert!(refused.contains("dictionary"), "{dictionary}: {refused}");
    }
    let chunks = [FakeSetup::chunks_in_lzma1, FakeSetup::chunks_in_lzma2];
    for packed in chunks {
        let files = stored(&mut read(&packed(usual.clone(), GIB)).unwrap()).unwrap();
        assert_eq!(files[0], ("{app}\\a.txt".to_owned(), b"text".to_vec()));
        for dictionary in [GIB + 1, most, u32::MAX] {
            // The headers can be read, and only the contents are refused.
            let refused = stored(&mut read(&packed(usual.clone(), dictionary)).unwrap()).unwrap_err();
            assert!(refused.contains("dictionary"), "{dictionary}: {refused}");
        }
    }
}

// A few kilobytes can unpack to any size, and what the headers say is kept in memory. These are three tests
// so that they run side by side: each packs and unpacks the whole limit.

fn small_headers() -> FakeSetup {
    game().headers_in_lzma(1 << 20)
}

#[track_caller]
fn refused_as_too_large(setup: &FakeSetup) {
    let refused = read(setup).err().expect("a refusal");
    assert!(refused.contains("64 MB"), "{refused}");
}

#[test]
fn a_header_stream_may_unpack_to_its_limit() {
    let inno = read(&small_headers().first_header_of(HEADER_LIMIT)).unwrap();
    assert_eq!(inno.file_entries().len(), 2);
}

#[test]
fn a_first_header_stream_above_its_limit_is_refused() {
    refused_as_too_large(&small_headers().first_header_of(HEADER_LIMIT + 1));
}

/// Every entry takes several times its size once it is read, so long lists are refused before that limit.
#[test]
fn lists_that_would_take_too_much_memory_are_refused() {
    let entries = |count, text: &str| {
        let when = When { before: text.into(), after: text.into(), ..When::default() };
        let entry = FakeEntry::new("{app}/a", b"").when(when);
        (0..count).fold(small_headers(), |setup, _| setup.entry(entry.clone()))
    };
    let folders = (0..300_000).fold(small_headers(), |setup, _| setup.folder(""));
    for setup in [entries(200_000, ""), folders, small_headers().second_header_of(HEADER_LIMIT)] {
        let refused = read(&setup).err().expect("a refusal");
        assert!(refused.contains("too much memory"), "{refused}");
    }
    // As many as the largest real installers may have, with room to spare.
    let long = "x".repeat(90);
    assert_eq!(read(&entries(30_000, &long)).unwrap().file_entries().len(), 30_002);
}

#[test]
fn one_text_may_not_be_very_long() {
    let folder = |letters| small_headers().folder(&"x".repeat(letters));
    assert!(read(&folder(2 << 20)).is_ok());
    let refused = read(&folder((2 << 20) + 1)).err().expect("a refusal");
    assert!(refused.contains("4 MB"), "{refused}");
}

/// A file can lie behind gigabytes of others in its chunk. Cancel must not wait for those.
#[test]
fn passing_over_much_data_can_be_stopped() {
    let files = [("a", vec![1; 3_000_000]), ("b", vec![2; 1000])];
    let setup = files.iter().fold(game().in_one_chunk().info(""), |setup, (name, contents)| {
        setup.entry(FakeEntry::new(&format!("{{app}}/{name}"), contents))
    });
    let mut inno = opened(&setup);
    let stop = AtomicBool::new(true);
    let mut files = inno.streaming_files(|entry| entry.index() == 2);
    files.stop_on(&stop);
    assert_eq!(files.next().unwrap().unwrap_err().to_string(), "stopped");

    stop.store(false, Ordering::Relaxed);
    let mut files = inno.streaming_files(|entry| entry.index() == 2);
    files.stop_on(&stop);
    let (_, mut reader) = files.next().unwrap().unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, [2; 1000]);
}
