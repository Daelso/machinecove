//! MachineCove's place in the desktop's list of programs.

use crate::here::APP_ID;
use crate::{Error, Result, files};
use std::path::{Path, PathBuf};

const ICON: &[u8] = include_bytes!("../art/icon.png");
const READABLE: u32 = 0o644;

fn entry_file(desktop: &Path) -> PathBuf {
    desktop.join("applications").join(format!("{APP_ID}.desktop"))
}

fn icon_file(desktop: &Path) -> PathBuf {
    desktop.join("icons/hicolor/256x256/apps").join(format!("{APP_ID}.png"))
}

/// Lists `program` among the desktop's programs, in place of an earlier entry.
pub fn add(desktop: &Path, program: &Path) -> Result<()> {
    let text = entry(program)?;
    for (file, bytes) in [(icon_file(desktop), ICON), (entry_file(desktop), text.as_bytes())] {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(|e| Error::at(folder, e))?;
        }
        let new = files::temporary_for(&file)?;
        let written = files::create(&new, bytes, READABLE).and_then(|()| std::fs::rename(&new, &file));
        written.map_err(|e| Error::at(&file, e))?;
    }
    Ok(())
}

pub fn remove(desktop: &Path) -> Result<()> {
    files::put_back(&entry_file(desktop), None)?;
    files::put_back(&icon_file(desktop), None)
}

fn entry(program: &Path) -> Result<String> {
    let path = program.to_str().filter(|p| !p.chars().any(char::is_control));
    let path = path.ok_or_else(|| Error::at(program, "a program list cannot hold this name"))?;
    // Quoted once for the command line and once more for the file.
    let mut quoted = String::new();
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => quoted.extend(["\\\\", &c.to_string()]),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=MachineCove\n\
         Comment=Add folders of Windows games to Steam\n\
         Exec=\"{quoted}\"\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Game;Utility;\n\
         Keywords=Steam;Proton;Games;Library;\n"
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_and_goes_without_touching_others() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("applications/other.desktop");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "x").unwrap();
        for program in ["/old/machinecove", "/home/a b/machinecove"] {
            add(dir.path(), Path::new(program)).unwrap();
        }
        let text = std::fs::read_to_string(entry_file(dir.path())).unwrap();
        assert!(text.contains("\nExec=\"/home/a b/machinecove\"\n") && !text.contains("/old/"));
        assert!(icon_file(dir.path()).is_file());
        remove(dir.path()).unwrap();
        remove(dir.path()).unwrap();
        assert!(!entry_file(dir.path()).exists() && !icon_file(dir.path()).exists() && other.exists());
    }

    #[test]
    fn a_strange_folder_name_cannot_change_the_command() {
        let text = entry(Path::new(r#"/a$(b)"c%f\d/machinecove"#)).unwrap();
        assert!(text.contains(r#"Exec="/a\\$(b)\\"c%%f\\\\d/machinecove""#), "{text}");
        assert!(entry(Path::new("/a\nExec=evil")).is_err());
    }
}
