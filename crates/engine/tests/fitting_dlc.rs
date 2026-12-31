//! Which DLC can go in with a game, and why not. Nothing of this may keep the game itself from being installed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::gog::{Bits, Wants};
use machinecove_engine::installs::read::{Memory, Setup, read};
use machinecove_engine::installs::{Fit, Installs, Order, Rival, fits};
use machinecove_testkit::setup::{FakeEntry, FakeSetup, When};
use std::path::Path;
use std::time::{Duration, SystemTime};

struct Bench(tempfile::TempDir);

impl Bench {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn setup(&self, name: &str, fake: &FakeSetup) -> Setup {
        read(&fake.write(self.0.path(), name).unwrap(), Duration::ZERO, &Memory::default()).unwrap()
    }

    /// Looks at these DLC beside the game. What can go in has to be what an install takes.
    #[track_caller]
    fn fits(&self, game: &FakeSetup, addons: &[FakeSetup], wants: &Wants) -> Vec<Fit> {
        let game = self.setup("game", game);
        let named = |(number, fake): (usize, &FakeSetup)| self.setup(&format!("dlc{number}"), fake);
        let addons: Vec<Setup> = addons.iter().enumerate().map(named).collect();
        let all = fits(&game, &addons, wants);
        assert_eq!(all.len(), addons.len());

        let data = self.0.path().join("data");
        let free = |_: &Path| Ok(u64::MAX);
        let installs = Installs { data: &data, folders: &[], free: &free, now: &SystemTime::now };
        let bytes = |chosen: &[&Setup]| {
            let setups = [&game].into_iter().chain(chosen.iter().copied()).cloned().collect();
            let order = Order { setups, root: self.0.path().into(), wants: wants.clone(), delete_installers: false };
            installs.outlook(&order).map(|outlook| outlook.bytes)
        };
        let alone = bytes(&[]).unwrap();
        for (at, fit) in all.iter().enumerate() {
            if fit.why_not.is_none() {
                // What the game has too is written only once.
                let more = bytes(&[&addons[at]]).unwrap() - alone;
                assert!(more > 0 && more <= fit.bytes, "{at}: {more} of {}", fit.bytes);
            }
            for rival in fit.rivals.iter().filter(|rival| rival.file.is_some()) {
                assert!(bytes(&[&addons[at], &addons[rival.at]]).is_err(), "{at} with {rival:?}");
            }
        }
        all
    }
}

fn wants(language: &str, bits: Bits) -> Wants {
    Wants { language: language.into(), bits }
}

fn english() -> Wants {
    wants("en-US", Bits::B64)
}

fn cave() -> FakeSetup {
    FakeSetup::gog("1", "Dark Cave").file("play.exe", b"play").file("data/a", b"first")
}

fn dlc(id: &str) -> FakeSetup {
    FakeSetup::gog(id, &format!("DLC {id}")).addon_of("1")
}

fn why_not(fit: &Fit) -> &str {
    fit.why_not.as_deref().unwrap_or("it can")
}

#[test]
fn five_dlc_go_in_together() {
    let bench = Bench::new();
    // Two of them bring the same part of Windows, and different web pages for GOG's own program.
    let addon = |id: &str| {
        dlc(id)
            .file(&format!("DATA/{id}"), id.as_bytes())
            .file("data/shared", b"the same")
            .dependency("__redist/MSVC2015/vc.exe", b"x")
            .entry(FakeEntry::new("{app}/webcache.zip", id.as_bytes()))
    };
    let all = bench.fits(&cave(), &["2", "3", "4", "5", "6"].map(addon), &english());
    assert!(all.iter().all(|fit| fit.why_not.is_none() && fit.rivals.is_empty() && fit.bytes > 9), "{all:?}");
}

#[test]
fn a_dlc_without_the_language_or_the_bits_says_so() {
    let bench = Bench::new();
    let game = FakeSetup::gog("1", "Dark Cave")
        .file_when("play.exe", b"play", &When::gog("en-US#de-DE#", "32#64#"))
        .file_when("notes", b"1", &When::gog("en-US#de-DE#", ""));
    // The notes would be for English.
    let bare = |id: &str| dlc(id).info("");
    // Files for everybody do not make up for those that are missing.
    let german = bare("2").file_when("de", b"1", &When::gog("de-DE#", "")).entry(FakeEntry::new("{app}/all", b"x"));
    let both = dlc("3").file_when("x", b"1", &When::gog("de-DE#en-US#", ""));
    let everybody = bare("4").entry(FakeEntry::new("{app}/every", b"x"));
    let only_32 = bare("5").file_when("y", b"1", &When::gog("", "32#")).entry(FakeEntry::new("{app}/one", b"x"));
    let all = [german, both, everybody, only_32];
    let reasons = |language| {
        bench.fits(&game, &all, &wants(language, Bits::B64)).iter().map(why_not).map(String::from).collect::<Vec<_>>()
    };
    let no_64 = "It has no files for 64 bit.";
    assert_eq!(reasons("en-US"), ["It has no files for English.", "it can", "it can", no_64]);
    assert_eq!(reasons("de-DE"), ["it can", "it can", "it can", no_64]);

    let old = FakeSetup::gog("1", "Dark Cave").file_when("play.exe", b"play", &When::gog("en-US#", "32#"));
    let only_64 = bare("6").file_when("z", b"1", &When::gog("", "64#")).entry(FakeEntry::new("{app}/two", b"x"));
    let fits = bench.fits(&old, &[all[3].clone(), only_64], &wants("en-US", Bits::B32));
    assert_eq!(fits.iter().map(why_not).collect::<Vec<_>>(), ["it can", "It has no files for 32 bit."]);
}

#[test]
fn a_dlc_that_would_replace_a_file_of_the_game_is_refused_by_name() {
    let bench = Bench::new();
    let bad = dlc("2").file("DATA/A", b"other");
    let same = dlc("3").file("data/a", b"first").file("data/more", b"more");
    let all = bench.fits(&cave(), &[bad, same], &english());
    assert_eq!(why_not(&all[0]), "It would replace \"DATA/A\" of the game with another file.");
    assert_eq!((why_not(&all[1]), &all[1].rivals), ("it can", &vec![]));
}

#[test]
fn dlc_that_cannot_go_in_together_name_each_other() {
    let bench = Bench::new();
    let addon = |id: &str, level: &[u8]| dlc(id).file("data/level", level);
    let all = [addon("2", b"one"), addon("3", b"two"), addon("2", b"one"), addon("2", b"new").version("2.0")];
    let fits = bench.fits(&cave(), &all, &english());
    let rival = |at, file: Option<&str>| Rival { at, file: file.map(Into::into) };
    let level = Some("data/level");
    assert!(fits.iter().all(|fit| fit.why_not.is_none()), "each of them alone can: {fits:?}");
    // The same DLC goes in only once, whether its files differ or not.
    assert_eq!(fits[0].rivals, [rival(1, level), rival(2, None), rival(3, None)]);
    assert_eq!(fits[1].rivals, [rival(0, level), rival(2, level), rival(3, level)]);
    assert_eq!(fits[3].rivals, [rival(0, None), rival(1, level), rival(2, None)]);
    // One that cannot go in at all is in nobody's way.
    let fits = bench.fits(&cave().file("data/level", b"one"), &all, &english());
    assert_eq!((fits[0].rivals.as_slice(), fits[1].rivals.as_slice()), (&[rival(2, None)][..], &[][..]));
}
