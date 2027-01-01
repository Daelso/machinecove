//! Which moment asks for which sound. Nothing is played.

use super::*;
use crate::menu;
use crate::picker::{About, Picker};
use crate::saves::{Do as SavesDo, NoGeneral, SavesNews};
use crate::sound::Moment;
use machinecove_engine::art::Look;

/// What one press makes heard. More than one sound is never right.
fn press(desk: &mut Desk, press: impl FnOnce(&mut Window)) -> Option<Moment> {
    // New ones, so that no press counts as held.
    desk.window.sounds = desk.ear.sounds();
    desk.ear.heard();
    press(&mut desk.window);
    let all = desk.ear.heard();
    assert!(all.len() <= 1, "{all:?}");
    all.first().copied()
}

fn button(desk: &mut Desk, action: Action) -> Option<Moment> {
    press(desk, |w| w.act(action))
}

/// Chooses the row with this name, which the lamp is on already.
fn row(desk: &mut Desk, label: &str) -> Option<Moment> {
    let at = desk.window.sheet.rows.iter().position(|row| row.label == label);
    let at = at.unwrap_or_else(|| panic!("{label}: {:#?}", desk.window.sheet));
    desk.window.point(at);
    button(desk, Action::Choose)
}

/// A window with a game, an installer, and what the pretend Steam has.
fn some_boats() -> (World, Desk) {
    let world = World::new(&cave());
    write(world.games().join("Elk/elk.exe"), FakeExe::gui().product("Elk").build()).unwrap();
    let mut desk = world.opened();
    let window = &mut desk.window;
    assert_eq!(window.order.len(), 4);
    window.grid = Grid::new(1280.0, 800.0, window.above(), window.order.len());
    (world, desk)
}

fn at_the_game(desk: &mut Desk) -> Entry {
    let window = &mut desk.window;
    window.at = window.order.iter().position(|i| window.entries[*i].title == "Elk").unwrap();
    window.lit().unwrap().clone()
}

#[test]
fn presses_in_the_grid() {
    let (_world, mut desk) = some_boats();
    assert_eq!(button(&mut desk, Action::Back), None, "there is nothing to go back to");
    let steps = [Step::Left, Step::Up, Step::Right, Step::Down].repeat(3);
    let mut moves = 0;
    for step in steps {
        let before = desk.window.at;
        let expected = |now| (before != now).then_some(Moment::Move);
        let heard = button(&mut desk, Action::Move(step));
        assert_eq!(heard, expected(desk.window.at), "{step:?}");
        moves += usize::from(heard.is_some());
    }
    assert!(moves > 0 && moves < 12, "{moves}: some steps lead nowhere");

    let was_ticked = at_the_game(&mut desk).ticked;
    let (first, second) = if was_ticked { (Moment::Off, Moment::On) } else { (Moment::On, Moment::Off) };
    assert_eq!(button(&mut desk, Action::Choose), Some(first));
    assert_eq!(button(&mut desk, Action::Choose), Some(second));
    for action in [Action::Options, Action::Add, Action::Menu] {
        assert_eq!(button(&mut desk, action), Some(Moment::Choose), "{action:?}");
        assert_eq!(button(&mut desk, Action::Back), Some(Moment::Back));
    }
    desk.window.ready = false;
    assert_eq!(button(&mut desk, Action::Add), None, "not before the list is there");
}

#[test]
fn clicks_count_like_buttons_and_the_wheel_is_silent() {
    let (_world, mut desk) = some_boats();
    let was_ticked = at_the_game(&mut desk).ticked;
    let here = desk.window.order[desk.window.at];
    let there = *desk.window.order.iter().find(|tile| **tile != here).unwrap();
    assert_eq!(press(&mut desk, |w| w.point_at_tile(there)), Some(Moment::Move));
    assert_eq!(press(&mut desk, |w| w.point_at_tile(here)), Some(Moment::Move));
    let turned = if was_ticked { Moment::Off } else { Moment::On };
    assert_eq!(press(&mut desk, |w| w.point_at_tile(here)), Some(turned));
    assert_eq!(press(&mut desk, |w| w.wheel(50.0)), None);
    desk.window.open(Page::Main);
    assert_eq!(press(&mut desk, |w| w.point(2)), None, "the pointer only passes over it");
    assert_eq!(press(&mut desk, |w| w.choose(1)), Some(Moment::Choose));
}

#[test]
fn presses_in_the_panel() {
    let (_world, mut desk) = some_boats();
    button(&mut desk, Action::Menu);
    assert_eq!(button(&mut desk, Action::Move(Step::Up)), None, "it is at the top");
    assert_eq!(button(&mut desk, Action::Move(Step::Left)), None);
    assert_eq!(button(&mut desk, Action::Move(Step::Down)), Some(Moment::Move));
    for _ in 0..3 {
        button(&mut desk, Action::Move(Step::PageDown));
    }
    assert_eq!(button(&mut desk, Action::Move(Step::PageDown)), None, "it is at the end");
    for action in [Action::Add, Action::Options] {
        assert_eq!(button(&mut desk, action), None, "{action:?} has no job here");
    }
    assert_eq!(row(&mut desk, "Settings"), Some(Moment::Choose));
    assert_eq!(row(&mut desk, "Delete installers after installing"), Some(Moment::On));
    assert_eq!(row(&mut desk, "Delete installers after installing"), Some(Moment::Off));
    assert_eq!(row(&mut desk, "Proton for new games"), Some(Moment::Choose));
    let tool = desk.window.sheet.rows.iter().find(|row| matches!(row.act, Act::Save(..))).unwrap().label.clone();
    assert_eq!(row(&mut desk, &tool), Some(Moment::Choose), "a choice, although its page closes");
    assert_eq!(desk.page(), Some(&Page::Settings));
    assert_eq!(button(&mut desk, Action::Back), Some(Moment::Back));
    assert_eq!(button(&mut desk, Action::Menu), Some(Moment::Back), "it closes the panel");
    button(&mut desk, Action::Menu);
    assert_eq!(row(&mut desk, "Close MachineCove"), None);
}

#[test]
fn turning_sounds_off_is_silent_and_turning_them_on_is_heard() {
    let (_world, mut desk) = some_boats();
    desk.window.open(Page::Settings);
    desk.window.sounds = desk.ear.sounds();
    desk.choose("Sounds");
    assert!(desk.ear.heard().is_empty());
    desk.window.act(Action::Back);
    desk.window.act(Action::Menu);
    desk.window.hear(News::Note { title: "It".into(), text: "is over.".into(), ending: Ending::Well });
    assert!(desk.ear.heard().is_empty(), "nothing at all from now on");
    desk.window.open(Page::Settings);
    desk.choose("Sounds");
    assert_eq!(desk.ear.heard(), [Moment::On]);
}

#[test]
fn a_window_that_is_not_in_front_is_silent() {
    let (_world, mut desk) = some_boats();
    desk.window.sounds = desk.ear.sounds();
    desk.window.front(false);
    desk.window.act(Action::Menu);
    desk.window.hear(News::Note { title: "It".into(), text: "is over.".into(), ending: Ending::Well });
    assert!(desk.ear.heard().is_empty());
    desk.window.front(true);
    desk.window.act(Action::Back);
    assert_eq!(desk.ear.heard(), [Moment::Back]);
    assert!(desk.ear.is_wanted());
    desk.window.hear(News::Leave);
    assert!(!desk.ear.is_wanted(), "the output is let go before the trip to Desktop Mode");
    desk.window.front(true);
    desk.window.act(Action::Menu);
    assert!(desk.ear.heard().is_empty());
}

#[test]
fn what_each_row_does_is_what_is_heard() {
    let (world, mut desk) = some_boats();
    let key = at_the_game(&mut desk).key;
    let saves = |ask| Act::Saves(SavesDo::Ask(ask));
    let same = Box::new(desk.window.view.settings.clone());
    for (act, expected) in [
        (Act::Open(Page::Main), Some(Moment::Choose)),
        (Act::Back, Some(Moment::Back)),
        (Act::Save(same, 1), Some(Moment::Choose)),
        (Act::Scan, Some(Moment::Choose)),
        (Act::Update, Some(Moment::Choose)),
        (Act::Install(1), Some(Moment::Choose)),
        (Act::Type(key.clone()), Some(Moment::Choose)),
        (Act::Type("gone".into()), None),
        (Act::Search(key.clone()), Some(Moment::Choose)),
        (Act::TakeKey, Some(Moment::Choose)),
        (Act::ForgetKey, Some(Moment::Choose)),
        (saves(SavesAsk::FetchList), Some(Moment::Choose)),
        (saves(SavesAsk::DeclineList), Some(Moment::Back)),
        (Act::EndIntro, Some(Moment::Choose)),
        (Act::Installs(InstallsDo::Close), None),
        (Act::Quit, None),
        (Act::Nothing, None),
    ] {
        // One without a worker behind it, so that nothing is downloaded or changed.
        let window = &mut desk.window;
        window.session = Session::deaf();
        (window.busy, window.typing, window.is_closing, window.is_over) = (None, None, false, false);
        window.pages = vec![(Page::Main, 0), (Page::Settings, 0)];
        window.sheet = menu::Sheet {
            title: String::new(),
            text: String::new(),
            rows: vec![menu::Row::new("It", "", act.clone()), menu::Row::new("Other", "", Act::Nothing)],
        };
        assert_eq!(button(&mut desk, Action::Choose), expected, "{act:?}");
    }
    desk.window.pages = vec![(Page::Main, 0)];
    (desk.window.is_over, desk.window.busy) = (false, None);
    desk.window.show_sheet();
    desk.window.sheet.rows[1].act = Act::Nothing;
    assert_eq!(press(&mut desk, |w| w.choose(1)), Some(Moment::Move), "the click only took the lamp there");
    drop(world);
}

#[test]
fn typing() {
    let (_world, mut desk) = some_boats();
    let key = at_the_game(&mut desk).key;
    desk.window.open(Page::Game(key.clone()));
    for kind in [Typing::Title, Typing::Launch, Typing::Search] {
        desk.window.typing = Some(kind(key.clone()));
        assert_eq!(button(&mut desk, Action::Move(Step::Down)), None, "{kind:?}");
        assert_eq!(press(&mut desk, |w| w.choose(0)), None);
        assert_eq!(button(&mut desk, Action::Back), Some(Moment::Back), "it gives up");
        desk.window.typing = Some(kind(key.clone()));
        assert_eq!(press(&mut desk, |w| w.typed("Elk")), Some(Moment::Choose));
        assert_eq!(press(&mut desk, |w| w.typed("Elk")), None, "nobody is typing");
    }
}

#[test]
fn pictures() {
    let (_world, mut desk) = some_boats();
    let entry = at_the_game(&mut desk);
    let page = Page::Cover(entry.key.clone());
    let about = || About {
        key: entry.key.clone(),
        title: entry.title.clone(),
        look: Look::default(),
        now: entry.source.clone(),
        last_folder: None,
    };
    let open = |desk: &mut Desk| {
        desk.window.busy = None;
        desk.window.pages = vec![(Page::Game(entry.key.clone()), 0), (page.clone(), 0)];
        desk.window.pickers = vec![Picker::new(page.clone(), about(), 1, 800.0)];
    };
    open(&mut desk);
    let does: Vec<_> = desk.window.pickers[0].items().map(|i| i.does.clone()).collect();
    assert!(does.len() > 2);
    for (i, does) in does.into_iter().enumerate() {
        open(&mut desk);
        let is_lit = desk.window.pickers[0].at == i;
        if !is_lit {
            assert_eq!(press(&mut desk, |w| w.point_at_picture(i)), Some(Moment::Move));
        }
        let expected = if matches!(does, Does::Back) { Moment::Back } else { Moment::Choose };
        assert_eq!(press(&mut desk, |w| w.point_at_picture(i)), Some(expected), "{does:?}");
    }
    open(&mut desk);
    desk.window.pickers[0].point(0);
    assert_eq!(button(&mut desk, Action::Move(Step::Left)), None, "it is the first one");
    assert_eq!(button(&mut desk, Action::Move(Step::Right)), Some(Moment::Move));
    assert_eq!(press(&mut desk, |w| w.wheel_pictures(50.0)), None);
    assert_eq!(button(&mut desk, Action::Back), Some(Moment::Back));
}

#[test]
fn an_install_is_heard_when_it_is_done() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    assert_eq!(row(&mut desk, "Install"), Some(Moment::Choose));
    desk.until_step("Writing");
    assert_eq!(button(&mut desk, Action::Choose), None, "there is nothing to choose now");
    desk.until_over();
    assert_eq!(desk.ear.heard(), [Moment::Done], "once, at the end");
}

#[test]
fn what_the_user_cancels_has_the_sound_of_going_back_and_no_other() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Writing");
    assert_eq!(button(&mut desk, Action::Back), Some(Moment::Back));
    assert_eq!(button(&mut desk, Action::Back), None, "it is being cancelled already");
    desk.until_over();
    desk.says("Cancelled", "");
    assert!(desk.ear.heard().is_empty());
}

#[test]
fn an_install_that_fails_is_heard() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    let _lock = world.lock();
    desk.choose("Install");
    desk.ear.heard();
    desk.until_over();
    desk.says("That did not work", "");
    assert_eq!(desk.ear.heard(), [Moment::Failed]);
}

#[test]
fn closing_during_an_install_ends_in_silence() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Putting the game in its place");
    assert!(!desk.window.may_close());
    assert_eq!(row(&mut desk, "Cancel and close"), None);
    desk.until(|w| w.is_over);
    assert!(desk.ear.heard().is_empty());
}

#[test]
fn each_answer_is_heard_as_it_ended() {
    let (_world, mut desk) = some_boats();
    for (ending, expected) in
        [(Ending::Well, Some(Moment::Done)), (Ending::Badly, Some(Moment::Failed)), (Ending::Quietly, None)]
    {
        let (title, text) = (String::from("It"), String::from("is over."));
        for news in [
            News::Note { title: title.clone(), text: text.clone(), ending },
            News::Key { has_key: false, title: title.clone(), text: text.clone(), ending },
            News::Saves(Box::new(SavesNews::Done {
                key: None,
                title: title.clone(),
                text: String::new(),
                worked: true,
                ending,
            })),
            News::Installs(Box::new(InstallsNews::Over { title, text, worked: true, ending })),
        ] {
            let about = format!("{news:?}");
            assert_eq!(press(&mut desk, |w| w.hear(news)), expected, "{about}");
        }
    }
    let settings = Box::new(desk.window.view.settings.clone());
    for (chosen, expected) in [(Some(settings), Moment::Done), (None, Moment::Failed)] {
        let news = News::Dressed { chosen, text: "So it is.".into() };
        assert_eq!(press(&mut desk, |w| w.hear(news)), Some(expected));
    }
    let why = NoGeneral { why: "No Steam".into(), has_damaged_notes: false };
    for news in [
        News::Looking(true),
        News::Busy(Some("One moment".into())),
        News::Busy(None),
        News::Saves(Box::new(SavesNews::General(Err(why)))),
        News::Saves(Box::new(SavesNews::DriveMissing("/card".into(), SavesAsk::OwnSpot))),
        News::Saves(Box::new(SavesNews::CopyMissing("1".into(), "/card/a.zip".into()))),
    ] {
        let about = format!("{news:?}");
        assert_eq!(press(&mut desk, |w| w.hear(news)), None, "{about}");
    }
}

/// Everything that the worker notes until the list would be there.
fn notes(news: &Receiver<News>, count: usize) -> Vec<(String, Ending)> {
    let mut all = Vec::new();
    while all.len() < count {
        if let News::Note { title, ending, .. } = news.recv_timeout(Duration::from_secs(20)).expect("a note") {
            all.push((title, ending));
        }
    }
    all
}

#[test]
fn only_what_the_user_asked_for_fails_aloud() {
    let world = World::new(&cave());
    write(world.data().join("library.json"), "{").unwrap();
    write(world.data().join("report.json"), r#"{ "worked": true, "text": "All is in Steam." }"#).unwrap();
    let (send, news) = sync_channel(0);
    let session = Session::with(world.core(), move |news| drop(send.send(news)));
    // The first is what every window asks when it opens.
    for ask in [Ask::Scan, Ask::LookAgain, Ask::Scan] {
        session.ask(ask);
    }
    let failed = |ending| ("That did not work".to_string(), ending);
    let report = ("Done".to_string(), Ending::Quietly);
    let expected = [report, failed(Ending::Quietly), failed(Ending::Quietly), failed(Ending::Badly)];
    assert_eq!(notes(&news, 4), expected);
}

#[test]
fn what_the_window_notes_by_itself_fails_in_silence() {
    let world = World::new(&cave());
    write(world.data().join("library.json"), "{").unwrap();
    let (send, news) = sync_channel(0);
    let session = Session::with(world.core(), move |news| drop(send.send(news)));
    for ask in [Ask::Scan, Ask::Keep(world.settings()), Ask::Choose(world.settings())] {
        session.ask(ask);
    }
    let endings: Vec<_> = notes(&news, 3).into_iter().map(|(_, ending)| ending).collect();
    assert_eq!(endings, [Ending::Quietly, Ending::Quietly, Ending::Badly]);
}

#[test]
fn an_install_has_one_sound_even_if_it_cannot_be_noted() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Putting the game in its place");
    write(world.data().join("library.json"), "{").unwrap();
    desk.ear.heard();
    desk.until_over();
    while let Ok(news) = desk.news.recv_timeout(Duration::from_millis(300)) {
        desk.window.hear(news);
    }
    let heard = desk.ear.heard();
    assert_eq!(heard, [Moment::Done], "{:#?}", desk.window.pages);
}

#[test]
fn a_key_that_is_not_tried_has_not_failed() {
    let world = World::new(&cave());
    let (send, news) = sync_channel(0);
    let session = Session::with(world.core(), move |news| drop(send.send(news)));
    for ask in [Ask::TakeKey, Ask::ForgetKey] {
        session.ask(ask);
        let ending = loop {
            if let News::Key { ending, .. } = news.recv_timeout(Duration::from_secs(20)).expect("an answer") {
                break ending;
            }
        };
        assert_eq!(ending, Ending::Quietly);
    }
}

#[test]
fn work_on_saves_ends_as_it_should_sound() {
    let key = || "1".to_string();
    for (ask, ending) in [
        (SavesAsk::BackUp { key: key(), places: vec![], here: false }, Ending::Well),
        (SavesAsk::Delete(key(), "/a".into()), Ending::Well),
        (SavesAsk::Settle, Ending::Well),
        (SavesAsk::FetchList, Ending::Well),
        (SavesAsk::Keep(key(), "/a".into()), Ending::Quietly),
        (SavesAsk::GiveUp(key(), false), Ending::Quietly),
        (SavesAsk::NewNotes, Ending::Quietly),
        (SavesAsk::DeclineList, Ending::Quietly),
        (SavesAsk::ForgetList, Ending::Quietly),
        (SavesAsk::ChooseSpot("/card".into()), Ending::Quietly),
        (SavesAsk::OwnSpot, Ending::Quietly),
    ] {
        assert_eq!(ask.ending(), ending, "{ask:?}");
    }
    for (decision, ending) in [
        (Decision::RemoveCopy, Ending::Well),
        (Decision::DeleteInstaller, Ending::Well),
        (Decision::KeepFolder, Ending::Quietly),
        (Decision::KeepInstaller, Ending::Quietly),
    ] {
        let InstallsNews::Over { ending: now, .. } = InstallsNews::decided(decision) else { panic!() };
        assert_eq!(now, ending, "{decision:?}");
    }
}

#[test]
fn work_on_saves_that_fails_or_only_answers_says_so() {
    let world = World::new(&cave());
    let (send, news) = sync_channel(0);
    let session = Session::with(world.core(), move |news| drop(send.send(news)));
    let none = || SavesAsk::BackUp { key: "none".into(), places: vec![], here: false };
    for (ask, expected) in [(none(), Ending::Badly), (SavesAsk::DeclineList, Ending::Quietly)] {
        session.ask(Ask::Saves(ask));
        let ending = loop {
            if let News::Saves(answer) = news.recv_timeout(Duration::from_secs(20)).expect("an answer")
                && let SavesNews::Done { ending, .. } = *answer
            {
                break ending;
            }
        };
        assert_eq!(ending, expected);
    }
}
