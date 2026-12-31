//! Deleting an installer once its game is safely there, if the user wants that.
//!
//! Nothing else here deletes something of the user's. If anything is unclear, the installer stays and the user is told
//! why. This has to be certain first:
//!
//! 1. Every file of the game was read back from the drive ([`read_back`]) before it got its name, and the install counts.
//! 2. The game's program is known. Otherwise something may be missing that is only in the installer.
//! 3. Every name still leads to the very file that is open since before the game was unpacked. If one does not, none is
//!    deleted.
//!
//! The parts go first and the `.exe` last. While this goes on, the record says [`State::Clearing`]. If something stops
//! it, nothing more is deleted by itself, because after a restart nobody can be sure that these are the same files.

use super::read::Stamp;
use super::record::{Record, State};
use super::settle::{Case, Rest, has_all, open, settled, sync, trouble};
use super::steps::Installs;
use super::unpack::{Kept, OpenInstaller, PIECE, hex};
use super::{Step, Watch};
use crate::files::in_words;
use crate::scan::name_of;
use crate::tree::{Entry, Tree, What};
use crate::{Error, Result};
use machinecove_core::gog::shown;
use rustix::fs::{Access, Advice};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

/// Reads every file from the drive once more and compares it with what was unpacked.
///
/// Call it after a sync: the computer lets go only of what the drive has already, and what it still has in its memory
/// would be compared with itself. This finds what went wrong on the way to the drive, and drives that promise more room
/// than they have. It cannot prove that the drive looked at what it stored, because drives have a memory too, nor that
/// the files can still be read tomorrow. And letting go is only advice, which a file system in memory does not follow.
pub(super) fn read_back(work: &Tree, files: &[Kept], watch: &dyn Watch) -> Result<()> {
    let all = files.iter().fold(0, |sum, file| sum + file.size);
    let mut done = 0;
    let mut piece = Vec::with_capacity(PIECE);
    for file in files {
        let failed = |e: io::Error| {
            Error::new(format!("\"{}\" could not be read back from the drive: {}", shown(&file.path), in_words(&e)))
        };
        let mut there = work.read(&file.path).map_err(failed)?;
        rustix::fs::fadvise(&there, 0, None, Advice::DontNeed).map_err(|e| failed(e.into()))?;
        #[cfg(test)]
        crate::journal::note(format!("read back {}", file.path));
        let mut sha256 = Sha256::new();
        loop {
            watch.step(Step::Reading { done, all })?;
            piece.clear();
            there.by_ref().take(PIECE as u64).read_to_end(&mut piece).map_err(failed)?;
            if piece.is_empty() {
                break;
            }
            sha256.update(&piece);
            done += piece.len() as u64;
        }
        if hex(&sha256.finalize()) != file.sha256 {
            return Err(Error::new(format!("The drive did not keep \"{}\" as it was written", shown(&file.path))));
        }
    }
    Ok(())
}

/// What became of the installers.
#[derive(Default)]
pub(super) struct Outcome {
    pub deleted: Vec<PathBuf>,
    /// What is still there, and why.
    pub kept: Vec<(PathBuf, String)>,
}

/// Leaves all installers where they are, for this reason.
pub(super) fn keep(installers: &[OpenInstaller], why: &str) -> Outcome {
    let mut kept: Vec<(PathBuf, String)> = Vec::new();
    for (stamp, _) in installers.iter().flat_map(OpenInstaller::files) {
        let is_gone = stamp.path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound);
        if !is_gone && !kept.iter().any(|(path, _)| *path == stamp.path) {
            kept.push((stamp.path.clone(), why.into()));
        }
    }
    Outcome { deleted: Vec::new(), kept }
}

impl Installs<'_> {
    /// Deletes the installers of a game that was read back and counts. The game stays installed whatever happens here.
    pub(super) fn delete_installers(
        &self,
        installers: &[OpenInstaller],
        record: &mut Record,
        root: &Tree,
        watch: &dyn Watch,
    ) -> Outcome {
        let mut deleted = Vec::new();
        match self.try_to_delete(installers, record, root, watch, &mut deleted) {
            Ok(()) => Outcome { deleted, kept: Vec::new() },
            Err(e) => Outcome { deleted, ..keep(installers, &e.to_string()) },
        }
    }

    fn try_to_delete(
        &self,
        installers: &[OpenInstaller],
        record: &mut Record,
        root: &Tree,
        watch: &dyn Watch,
        deleted: &mut Vec<PathBuf>,
    ) -> Result<()> {
        // Before this, the game does not count.
        let State::Finished { at } = record.state else { return Err(settled()) };
        watch.step(Step::CleaningUp)?;
        let targets = targets(installers)?;
        must_have_all(record, root)?;

        record.state = State::Clearing { at };
        record.installers = targets.iter().map(|target| target.stamp.clone()).collect();
        watch.step(Step::CleaningUp)?;
        self.records().write(record)?;
        let result = delete(&targets, watch, deleted);
        // With half an installer, the record keeps the question what to do with the rest.
        if result.is_ok() || deleted.is_empty() {
            // If this fails, the game counts all the same, and settling does it.
            let _ = self.close(record, watch);
        }
        result
    }

    /// Deletes what is left of the installers after an interruption, because the user decided so. Only while
    /// [`installer_left`] has nothing against it.
    pub(super) fn delete_rest(&self, record: &mut Record, watch: &dyn Watch) -> Result<()> {
        watch.step(Step::CleaningUp)?;
        let mut targets = Vec::new();
        for stamp in &record.installers {
            let Some((folder, name)) = folder_of(&stamp.path)? else { continue };
            let file = match folder.read(&name) {
                // A part that is gone counts as deleted.
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                other => other.map_err(|e| trouble(&folder, &name, &e))?,
            };
            targets.push(Target { stamp: stamp.clone(), folder, name, file });
        }
        must_be_changeable(&targets)?;
        delete(&targets, watch, &mut Vec::new())?;
        self.close(record, watch)
    }
}

/// What the record of an interrupted deletion means now. Changes nothing.
pub(super) fn installer_left(record: &Record, root: &Tree) -> Result<Case> {
    let mut rest = Rest { files: Vec::new(), bytes: 0, why_not: None };
    let mut is_folder_missing = false;
    for stamp in &record.installers {
        let Some((folder, name)) = folder_of(&stamp.path)? else {
            is_folder_missing = true;
            continue;
        };
        let Some(entry) = folder.stat(&name).map_err(|e| trouble(&folder, &name, &e))? else { continue };
        rest.files.push(stamp.path.clone());
        rest.bytes = rest.bytes.saturating_add(entry.size);
        if let Err(e) = must_be_as_recorded(stamp, &entry) {
            rest.why_not.get_or_insert(e.to_string());
        }
    }
    if rest.files.is_empty() {
        return Ok(if is_folder_missing { Case::Missing } else { Case::InstallerGone });
    }
    // Without a complete game, the installer is all there is.
    if let Err(e) = must_have_all(record, root) {
        rest.why_not = Some(e.to_string());
    }
    Ok(Case::InstallerLeft(rest))
}

/// An installer file that is to go.
struct Target {
    /// With the whole path.
    stamp: Stamp,
    /// The folder it is in, and its name there.
    folder: Tree,
    name: String,
    file: File,
}

impl Target {
    /// Fails unless the name still leads to the very file that is open, and that has the same size and time.
    fn must_be_unchanged(&self) -> Result<()> {
        let failed = |e| trouble(&self.folder, &self.name, &e);
        let Some(entry) = self.folder.stat(&self.name).map_err(failed)? else {
            return Err(about(&self.stamp, "is no longer there"));
        };
        must_be_as_recorded(&self.stamp, &entry)?;
        if self.folder.is_same(&self.name, &self.file).map_err(failed)? { Ok(()) } else { Err(changed(&self.stamp)) }
    }

    fn is_the_same_name_as(&self, other: &Self) -> Result<bool> {
        let is_same_folder = self.folder.is_same_folder(&other.folder);
        Ok(self.name == other.name && is_same_folder.map_err(|e| Error::at(self.folder.path(), in_words(&e)))?)
    }
}

/// All files of the installers, in the order in which they go: all parts, then the DLC, and the game's own `.exe` last.
fn targets(installers: &[OpenInstaller]) -> Result<Vec<Target>> {
    let (mut parts, mut programs) = (Vec::new(), Vec::new());
    for installer in installers {
        let mut files = installer.files();
        let Some((exe, file)) = files.next() else { continue };
        programs.push(target(exe, file)?);
        for (part, file) in files {
            if !is_part_of(&exe.path, &part.path) {
                return Err(about(part, "may belong to another installer"));
            }
            parts.push(target(part, file)?);
        }
    }
    let mut all: Vec<Target> = Vec::new();
    for target in parts.into_iter().chain(programs.into_iter().rev()) {
        // Two of the installers may name the same file, one of them perhaps through a link to its folder.
        let mut is_known = false;
        for other in &all {
            if target.is_the_same_name_as(other)? {
                // Each of them opened it, and it may have been replaced in between.
                target.must_be_unchanged()?;
                is_known = true;
            }
        }
        if !is_known {
            all.push(target);
        }
    }
    must_be_changeable(&all)?;
    Ok(all)
}

fn target(stamp: &Stamp, file: &File) -> Result<Target> {
    let failed = |e: io::Error| Error::at(&stamp.path, in_words(&e));
    // Where the program was started means nothing after a restart.
    let path = std::path::absolute(&stamp.path).map_err(failed)?;
    let Some((folder, name)) = folder_of(&path)? else { return Err(about(stamp, "is no longer there")) };
    Ok(Target { stamp: Stamp { path, ..stamp.clone() }, folder, name, file: file.try_clone().map_err(failed)? })
}

/// Whether a part has the name of its own installer. An installer may also name the one it was built with, and with that
/// the parts of any other installer beside it.
fn is_part_of(exe: &Path, part: &Path) -> bool {
    let (Some(own), Some(name)) = (exe.file_stem().and_then(|s| s.to_str()), part.file_name().and_then(|s| s.to_str()))
    else {
        return false;
    };
    let number = name.strip_prefix(own).and_then(|rest| rest.strip_prefix('-')).and_then(|n| n.strip_suffix(".bin"));
    // "setup-1.bin", or "setup-1a.bin".
    let digits = number.map(|n| n.strip_suffix(|c: char| c.is_ascii_lowercase()).unwrap_or(n));
    exe.parent() == part.parent() && digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// The folder of a file, opened, and the name in it. `None` if the folder is not there. A link may lead to the folder:
/// what matters is which file is found in it.
fn folder_of(path: &Path) -> Result<Option<(Tree, String)>> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Error::at(path, "this is not a file"));
    };
    let Some(name) = name.to_str() else { return Err(Error::at(path, "its name is not valid text")) };
    Ok(open(folder)?.map(|folder| (folder, name.into())))
}

/// Finds out before the first file goes, not in the middle.
fn must_be_changeable(targets: &[Target]) -> Result<()> {
    for target in targets {
        let folder = target.folder.path();
        rustix::fs::access(folder, Access::WRITE_OK | Access::EXEC_OK)
            .map_err(|e| Error::at(folder, in_words(&e.into())))?;
    }
    Ok(())
}

fn must_have_all(record: &Record, root: &Tree) -> Result<()> {
    if has_all(record, root)? { Ok(()) } else { Err(Error::new("Files of the game are missing or changed")) }
}

/// Deletes them one after the other. Between a look and a removal, another program could still put something else there,
/// because a file can only be removed by its name. Nothing lies between the two but that.
fn delete(targets: &[Target], watch: &dyn Watch, deleted: &mut Vec<PathBuf>) -> Result<()> {
    let mut left = targets;
    while let Some((next, others)) = left.split_first() {
        watch.step(Step::CleaningUp)?;
        // All that are left each time, so that none goes if one was changed, and the next one last of all.
        for target in others.iter().chain([next]) {
            target.must_be_unchanged()?;
        }
        next.folder
            .remove(&next.name)
            .map_err(|e| about(&next.stamp, &format!("could not be deleted: {}", in_words(&e))))?;
        deleted.push(next.stamp.path.clone());
        left = others;
    }
    // The record must not be ahead of this. If it fails, they are gone all the same, as far as anybody can tell.
    for target in targets {
        let _ = sync(&target.folder);
    }
    Ok(())
}

fn must_be_as_recorded(stamp: &Stamp, entry: &Entry) -> Result<()> {
    if entry.what != What::File {
        return Err(about(stamp, "is not an ordinary file"));
    }
    if (entry.size, entry.time) == (stamp.size, stamp.time) { Ok(()) } else { Err(changed(stamp)) }
}

fn changed(stamp: &Stamp) -> Error {
    about(stamp, "is no longer the file that the game was installed from")
}

fn about(stamp: &Stamp, what: &str) -> Error {
    Error::new(format!("\"{}\" {what}", shown(&name_of(&stamp.path))))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::super::read::{Memory, read};
    use super::*;
    use machinecove_testkit::setup::FakeSetup;
    use std::fs;
    use std::time::Duration;

    /// Two installers name the same file, but it was another one when the second was opened.
    #[test]
    fn a_file_that_two_installers_name_has_to_be_the_same_for_both() {
        let dir = tempfile::tempdir().unwrap();
        let exe = FakeSetup::gog("1", "A").file("a", b"a").write(dir.path(), "setup").unwrap();
        let setup = read(&exe, Duration::ZERO, &Memory::default()).unwrap();
        let mut both = vec![OpenInstaller::open(&setup).unwrap()];
        let (own, copy) = (dir.path().join("own"), dir.path().join("copy"));
        fs::copy(&exe, &copy).unwrap();
        File::options().write(true).open(&copy).unwrap().set_modified(setup.stamp[0].time).unwrap();
        fs::rename(&exe, &own).unwrap();
        fs::rename(&copy, &exe).unwrap();
        both.push(OpenInstaller::open(&setup).unwrap());
        fs::rename(&own, &exe).unwrap();

        for _ in 0..2 {
            let looked_at = targets(&both).and_then(|all| all.iter().try_for_each(Target::must_be_unchanged));
            let expected = "\"setup.exe\" is no longer the file that the game was installed from";
            assert_eq!(looked_at.unwrap_err().to_string(), expected);
            both.reverse();
        }
        let same = [OpenInstaller::open(&setup).unwrap(), OpenInstaller::open(&setup).unwrap()];
        assert_eq!(targets(&same).unwrap().len(), 1);
    }
}
