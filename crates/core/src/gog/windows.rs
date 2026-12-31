//! The parts of Windows that come with an installer, and what it means that they are not installed.

use super::kinds::{FOR_WINDOWS, below};
use super::{safe_path, shown};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsPart {
    /// Proton puts its usual files into every game's data.
    Proton(&'static str),
    /// GOG's own script program, which no game needs.
    Own,
    /// The game may not start without it. The name is for the user.
    Missing(String),
}

/// How the folders of known parts begin, in small letters.
const KNOWN: &[(&str, &str)] = &[("dotnet", ".NET"), ("openal", "OpenAL"), ("physx", "PhysX"), ("xna", "XNA")];

/// Judges a path such as `MSVC2010/vcredist_x86.exe`, as [`super::Kind::WindowsPart`] has it.
pub fn windows_part(path: &str) -> WindowsPart {
    let Some((folder, _)) = path.split_once(['/', '\\']) else { return WindowsPart::Missing(shown(path)) };
    let small = folder.to_lowercase();
    // Such as "MSVC2026_x64". Something else that only sounds like it is not known.
    if small.strip_prefix("msvc").is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) {
        return WindowsPart::Proton("Visual C++");
    }
    match small.as_str() {
        "directx" => WindowsPart::Proton("DirectX"),
        "isi" => WindowsPart::Own,
        _ => {
            let known = KNOWN.iter().find(|(start, _)| small.starts_with(start));
            WindowsPart::Missing(known.map_or_else(|| shown(folder), |(_, name)| (*name).into()))
        }
    }
}

/// Judges a program that the installer would run, such as `{app}/__redist/MSVC2026/VC_redist.x86.exe`.
pub fn program_run(program: &str) -> WindowsPart {
    let path = below("{app}", program).and_then(|rest| safe_path(rest).ok());
    match path.as_deref().and_then(|path| path.split_once('/')) {
        Some((first, rest)) if first.eq_ignore_ascii_case(FOR_WINDOWS) => windows_part(rest),
        _ => WindowsPart::Missing(shown(program.rsplit(['/', '\\']).next().unwrap_or(program))),
    }
}
