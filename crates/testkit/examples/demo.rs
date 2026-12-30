//! Builds a folder of fake games and a fake Steam folder to try MachineCove on.
//!
//! cargo run -p machinecove-testkit --example demo -- <new folder> [number of extra games]

use machinecove_testkit::{self as kit, FakeExe, FakeSteam, write};
use std::path::PathBuf;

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
