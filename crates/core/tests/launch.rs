#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::launch::{Stand, Switch, tidied};
use proptest::prelude::*;

const MODS: &str = "WINEDLLOVERRIDES=winhttp,version,winmm,dinput8=n,b";

fn on(switch: Switch, line: &str) -> String {
    assert_eq!(switch.stand(line), Some(Stand::Off), "{line}");
    let turned = switch.turned(line).unwrap();
    assert_eq!(switch.stand(&turned), Some(Stand::On), "{turned}");
    turned
}

fn off(switch: Switch, line: &str) -> String {
    assert_eq!(switch.stand(line), Some(Stand::On), "{line}");
    let turned = switch.turned(line).unwrap();
    assert_eq!(switch.stand(&turned), Some(Stand::Off), "{turned}");
    turned
}

#[test]
fn settings_go_before_the_command_and_arguments_after_it() {
    assert_eq!(on(Switch::Window, ""), "-windowed");
    assert_eq!(on(Switch::Log, ""), "PROTON_LOG=1 %command%");
    assert_eq!(on(Switch::Mods, "-windowed"), format!("{MODS} %command% -windowed"));
    assert_eq!(on(Switch::DirectX11, "PROTON_LOG=1 %command%"), "PROTON_LOG=1 %command% -dx11");
    assert_eq!(on(Switch::OldGraphics, "mangohud %command% -x"), "PROTON_USE_WINED3D=1 mangohud %command% -x");
}

#[test]
fn all_switches_go_on_and_off_in_any_order() {
    let all = Switch::ALL.iter().fold(String::new(), |line, s| on(*s, &line));
    assert_eq!(all, format!("PROTON_LOG=1 {MODS} PROTON_USE_WINED3D=1 %command% -dx11 -windowed"));
    assert_eq!(Switch::ALL.iter().fold(all.clone(), |line, s| off(*s, &line)), "");
    assert_eq!(Switch::ALL.iter().rev().fold(all, |line, s| off(*s, &line)), "");
}

#[test]
fn what_the_user_typed_stays() {
    let typed = r#"gamescope -W 1280 -- %command% -name "Big  Ox" -lang='de de'"#;
    let line = on(Switch::Window, &on(Switch::Log, typed));
    assert_eq!(line, format!("PROTON_LOG=1 {typed} -windowed"));
    assert_eq!(off(Switch::Log, &off(Switch::Window, &line)), typed);
}

#[test]
fn a_value_of_the_users_own_is_never_changed() {
    for (switch, line) in [
        (Switch::Log, "PROTON_LOG=+seh %command%"),
        (Switch::OldGraphics, "PROTON_USE_WINED3D=0 %command%"),
        (Switch::Mods, r#"WINEDLLOVERRIDES="d3d9=n" %command%"#),
        (Switch::Log, "PROTON_LOG=1 PROTON_LOG=0 %command%"),
    ] {
        assert_eq!((switch.stand(line), switch.turned(line)), (Some(Stand::Own), None), "{line}");
    }
    // Quotes around the same value make no difference.
    assert_eq!(off(Switch::Log, r#"PROTON_LOG="1" "%command%" -x"#), r#""%command%" -x"#);
}

#[test]
fn words_only_count_where_they_work() {
    assert_eq!(Switch::Log.stand("PROTON_LOG=1"), Some(Stand::Off), "without %command% it goes to the game");
    assert_eq!(Switch::Window.stand("-windowed %command%"), Some(Stand::Off));
    assert_eq!(Switch::Window.stand("-name '-windowed'"), Some(Stand::Off));
    assert_eq!(Switch::DirectX11.stand("%command% -DX11"), Some(Stand::On));
}

#[test]
fn a_line_that_is_not_understood_is_left_to_the_user() {
    for line in [
        "-name \"Ox",
        "it's",
        "bash -c 'cd /x; %command%'",
        "%command% %command%",
        "ends \\",
        "\\ ",
        "%command% | tee log",
        "cd /x && %command%",
        "%command% # note",
        "-a >log",
    ] {
        assert!(Switch::ALL.iter().all(|s| s.stand(line).is_none() && s.turned(line).is_none()), "{line}");
    }
}

#[test]
fn typed_lines_are_tidied() {
    assert_eq!(tidied("  -a \t \n -b\u{1b}\u{202e} "), "-a     -b");
    assert_eq!(tidied("\n"), "");
    assert_eq!(tidied(&"é ".repeat(3000)).chars().count(), 1999);
}

/// The line as Steam sees it: with `%command%`, and split at its spaces.
fn meaning(line: &str) -> Vec<String> {
    let line = if line.contains("%command%") { line.to_string() } else { format!("%command% {line}") };
    line.split_whitespace().map(String::from).collect()
}

proptest! {
    #[test]
    fn on_and_off_again_starts_the_game_as_before(line in r#"([a-zA-Z=/ '"\\-]|%command%| |é|-windowed|PROTON_LOG=1 ){0,12}"#) {
        for switch in Switch::ALL {
            if switch.stand(&line) == Some(Stand::Off) {
                let turned = switch.turned(&line).unwrap();
                prop_assert_eq!(switch.stand(&turned), Some(Stand::On), "{}", turned);
                let back = switch.turned(&turned).unwrap();
                prop_assert_eq!(meaning(&back), meaning(&line), "{}", turned);
            }
        }
    }
}
