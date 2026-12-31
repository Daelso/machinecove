//! Builds a folder of fake games and a fake Steam folder to try MachineCove on.
//!
//! cargo run -p machinecove-testkit --example demo -- <new folder> [number of extra games]
//!
//! For a minute, all of it counts as still being copied, because it is new.

use machinecove_testkit::setup::FakeSetup;
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, write};
use std::path::{Path, PathBuf};

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().ok_or_else(|| std::io::Error::other("give a folder to create"))?);
    if dir.exists() {
        return Err(std::io::Error::other("that folder already exists"));
    }
    let extra: u32 = args.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let games = dir.join("Games");
    let exe = |path: &str, exe: FakeExe| write(games.join(path), exe.build());

    kit::ffrs(&games)?;
    exe("Moon.Quest.Deluxe.Edition.v1.4.2/mq.exe", FakeExe::gui().product("Moon Quest Deluxe Edition"))?;
    exe("Moon.Quest.Deluxe.Edition.v1.4.2/UnityCrashHandler64.exe", FakeExe::gui())?;
    write(games.join("Moon.Quest.Deluxe.Edition.v1.4.2/UnityPlayer.dll"), "x")?;
    write(games.join("Moon.Quest.Deluxe.Edition.v1.4.2/mq_Data/level0"), "x")?;
    exe("tiny_farm_win64/tiny_farm.exe", FakeExe::gui())?;
    write(games.join("tiny_farm_win64/tiny_farm.pck"), "x")?;
    exe("Bob's Café/Bob's Café.exe", FakeExe::gui())?;
    exe("Old Disc Game/setup.exe", FakeExe::gui())?;
    write(games.join("Old Disc Game/data1.cab"), "x")?;
    exe("Two Doors/north.exe", FakeExe::gui())?;
    exe("Two Doors/south.exe", FakeExe::gui())?;
    exe("Star Harbour/StarHarbour.exe", FakeExe::gui())?;
    write(games.join("Star Harbour/world.pak.filepart"), "half")?;
    exe("Dolphin-x64/Dolphin.exe", FakeExe::gui())?;
    exe("SomethingRecompiled/SomethingRecompiled.exe", FakeExe::gui())?;
    installers(&games)?;
    for i in 0..extra {
        let name = format!("Extra Game {i:04}");
        exe(&format!("{name}/play.exe"), FakeExe::gui().product(&name))?;
        for f in 0..40 {
            write(games.join(format!("{name}/data/{f}.bin")), "x")?;
        }
    }
    FakeSteam::create(&dir.join("Steam"))?;
    println!("{}", dir.display());
    Ok(())
}

/// Installers as GOG makes them, with nothing real in them: one that can be installed with two DLC, one whose game may
/// not start, one of another maker, and one with a part that was not copied.
fn installers(games: &Path) -> std::io::Result<()> {
    let game = |id: &str, name: &str| {
        FakeSetup::gog(id, name).file("play.exe", &FakeExe::gui().product(name).build()).in_slices(4_000_000)
    };
    let addon = |id: &str, name: &str, file: &str, size: usize| {
        FakeSetup::gog(id, name).version("1.2").addon_of("7001").file(file, &noise(size))
    };
    let lighthouse = games.join("Copper Lighthouse installers");
    game("7001", "Copper Lighthouse")
        .version("1.2")
        .file("data/island.pak", &noise(3_000_000))
        .write(&lighthouse, "setup_copper_lighthouse_1.2")?;
    addon("7002", "Copper Lighthouse: The Flooded Cellar", "data/cellar.pak", 800_000)
        .write(&lighthouse, "setup_copper_lighthouse_the_flooded_cellar_1.2")?;
    addon("7003", "Copper Lighthouse - Songs of the Keeper", "music/songs.pak", 500_000)
        .write(&lighthouse, "setup_copper_lighthouse_songs_of_the_keeper_1.2")?;

    game("7010", "Seventeen Kettles")
        .file("data/kettles.pak", &noise(1_000_000))
        .dependency("__redist/PhysX/physx.exe", b"nothing")
        .write(games, "setup_seventeen_kettles_1.0")?;
    game("7020", "Paper Submarine").publisher("Paper Boats").write(&games.join("Paper Submarine"), "setup")?;
    let mut parade = game("7030", "Walrus Parade").file("data/walrus.pak", &noise(5_000_000)).build();
    parade.slices.pop();
    parade.write(games, "setup_walrus_parade_1.0")?;
    Ok(())
}

/// Bytes that hardly get smaller when they are packed, so that the installers have sizes one can believe.
fn noise(size: usize) -> Vec<u8> {
    let mut last = 1u32;
    let next = |_| {
        last ^= last << 13;
        last ^= last >> 17;
        last ^= last << 5;
        last as u8
    };
    (0..size).map(next).collect()
}
