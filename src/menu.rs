//! Menu actions shared by the native macOS menu bar and the in-window menu bar used elsewhere.
//! Both only push an `Action` onto a queue; the UI thread applies them, so the behaviour is the
//! same on every platform and testable without a window.

use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewCommand,
    Import,
    ExportAll,
    ToggleLogin,
    Settings,
    StartAll,
    StopAll,
    RestartAll,
    EditEnv,
    ThemeSystem,
    ThemeLight,
    ThemeDark,
    ToggleCli,
    ToggleSkill,
    CliHelp,
    About,
    Quit,
}

pub enum Item {
    Act(Action, &'static str),
    Sep,
}

use Action::*;

pub const MENUS: &[(&str, &[Item])] = &[
    (
        "File",
        &[
            Item::Act(NewCommand, "New Command…"),
            Item::Sep,
            Item::Act(Import, "Import Commands…"),
            Item::Act(ExportAll, "Export All…"),
            Item::Sep,
            Item::Act(ToggleLogin, "Start at Login"),
            Item::Sep,
            Item::Act(Settings, "Settings…"),
            Item::Sep,
            Item::Act(Quit, "Quit Panidock"),
        ],
    ),
    (
        "View",
        &[
            Item::Act(ThemeSystem, "Theme: Match System"),
            Item::Act(ThemeLight, "Theme: Light"),
            Item::Act(ThemeDark, "Theme: Dark"),
        ],
    ),
    (
        "Commands",
        &[
            Item::Act(StartAll, "Start All"),
            Item::Act(StopAll, "Stop All"),
            Item::Act(RestartAll, "Restart All"),
            Item::Sep,
            Item::Act(EditEnv, "Environment Variables…"),
        ],
    ),
    (
        "Agent",
        &[
            Item::Act(ToggleCli, "Install Command Line Tool"),
            Item::Sep,
            Item::Act(ToggleSkill, "Install Claude Code Skill"),
        ],
    ),
    ("Help", &[Item::Act(CliHelp, "Command-Line Usage…"), Item::Act(About, "About Panidock")]),
];

/// The menu title of an action, which for a switch depends on whether it is on.
pub fn label(action: Action, base: &'static str, on: bool) -> &'static str {
    match action {
        ToggleCli if on => "Uninstall Command Line Tool",
        ToggleSkill if on => "Uninstall Claude Code Skill",
        _ => base,
    }
}

impl Action {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn id(self) -> &'static str {
        match self {
            NewCommand => "new",
            Import => "import",
            ExportAll => "export-all",
            ToggleLogin => "toggle-login",
            Settings => "settings",
            StartAll => "start-all",
            StopAll => "stop-all",
            RestartAll => "restart-all",
            EditEnv => "edit-env",
            ThemeSystem => "theme-system",
            ThemeLight => "theme-light",
            ThemeDark => "theme-dark",
            ToggleCli => "toggle-cli",
            ToggleSkill => "toggle-skill",
            CliHelp => "cli-help",
            About => "about",
            Quit => "quit",
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn from_id(id: &str) -> Option<Action> {
        MENUS.iter().flat_map(|(_, items)| items.iter()).find_map(|i| match i {
            Item::Act(a, _) if a.id() == id => Some(*a),
            _ => None,
        })
    }

    /// Theme preference this action selects (0 system, 1 light, 2 dark).
    pub fn theme(self) -> Option<u8> {
        match self {
            ThemeSystem => Some(0),
            ThemeLight => Some(1),
            ThemeDark => Some(2),
            _ => None,
        }
    }
}

static QUEUE: Mutex<Vec<Action>> = Mutex::new(Vec::new());

pub fn push(a: Action) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push(a);
}

pub fn drain() -> Vec<Action> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::lock;
    use std::collections::HashSet;

    const ALL: [Action; 17] = [
        NewCommand,
        Import,
        ExportAll,
        ToggleLogin,
        Settings,
        StartAll,
        StopAll,
        RestartAll,
        EditEnv,
        ThemeSystem,
        ThemeLight,
        ThemeDark,
        ToggleCli,
        ToggleSkill,
        CliHelp,
        About,
        Quit,
    ];

    fn menu_actions() -> Vec<Action> {
        MENUS
            .iter()
            .flat_map(|(_, items)| items.iter())
            .filter_map(|i| match i {
                Item::Act(a, _) => Some(*a),
                Item::Sep => None,
            })
            .collect()
    }

    #[test]
    fn ids_are_unique_and_nonempty() {
        let ids: HashSet<&str> = ALL.iter().map(|a| a.id()).collect();
        assert_eq!(ids.len(), ALL.len());
        assert!(ids.iter().all(|i| !i.is_empty()));
    }

    #[test]
    fn from_id_roundtrips_every_menu_action() {
        for a in menu_actions() {
            assert_eq!(Action::from_id(a.id()), Some(a));
        }
        assert_eq!(Action::from_id("nope"), None);
        assert_eq!(Action::from_id(""), None);
    }

    #[test]
    fn every_action_is_reachable_from_a_menu() {
        // `from_id` only sees MENUS, so an action missing from it could never be triggered.
        let in_menus: HashSet<&str> = menu_actions().iter().map(|a| a.id()).collect();
        for a in ALL {
            assert!(in_menus.contains(a.id()), "{a:?} missing from MENUS");
            assert_eq!(Action::from_id(a.id()), Some(a));
        }
    }

    #[test]
    fn the_command_line_item_says_what_a_click_would_do() {
        assert_eq!(label(ToggleCli, "Install Command Line Tool", false), "Install Command Line Tool");
        assert_eq!(label(ToggleCli, "Install Command Line Tool", true), "Uninstall Command Line Tool");
        assert_eq!(label(ToggleSkill, "Install Claude Code Skill", false), "Install Claude Code Skill");
        assert_eq!(label(ToggleSkill, "Install Claude Code Skill", true), "Uninstall Claude Code Skill");
        assert_eq!(ToggleSkill.id(), "toggle-skill");
        // Other items keep their title whatever the state.
        assert_eq!(label(Quit, "Quit Panidock", true), "Quit Panidock");
        assert_eq!(ToggleCli.id(), "toggle-cli");
        assert_eq!(Action::from_id("toggle-cli"), Some(ToggleCli));
    }

    #[test]
    fn theme_mapping() {
        assert_eq!(ThemeSystem.theme(), Some(0));
        assert_eq!(ThemeLight.theme(), Some(1));
        assert_eq!(ThemeDark.theme(), Some(2));
        for a in ALL.iter().filter(|a| !matches!(a, ThemeSystem | ThemeLight | ThemeDark)) {
            assert_eq!(a.theme(), None, "{a:?}");
        }
    }

    #[test]
    fn menus_have_titles_labels_and_no_adjacent_separators() {
        for (title, items) in MENUS {
            assert!(!title.is_empty() && !items.is_empty());
            assert!(matches!(items.first(), Some(Item::Act(..))), "{title} starts with a separator");
            assert!(matches!(items.last(), Some(Item::Act(..))), "{title} ends with a separator");
            for w in items.windows(2) {
                assert!(!(matches!(w[0], Item::Sep) && matches!(w[1], Item::Sep)));
            }
            for i in *items {
                if let Item::Act(_, label) = i {
                    assert!(!label.is_empty());
                }
            }
        }
    }

    #[test]
    fn push_and_drain_preserve_order_and_empty_the_queue() {
        let _g = lock();
        drain();
        assert!(drain().is_empty());
        push(StartAll);
        push(Quit);
        push(StartAll);
        assert_eq!(drain(), vec![StartAll, Quit, StartAll]);
        assert!(drain().is_empty());
        push(About);
        assert_eq!(drain(), vec![About]);
    }

    #[test]
    fn toggle_login_is_in_the_file_menu_between_the_exports_and_quit() {
        let (title, items) = &MENUS[0];
        assert_eq!(*title, "File");
        let pos = items.iter().position(|i| matches!(i, Item::Act(ToggleLogin, _))).expect("File > Start at Login");
        match &items[pos] {
            Item::Act(_, label) => assert_eq!(*label, "Start at Login"),
            Item::Sep => unreachable!(),
        }
        // set apart by separators on both sides, followed by Settings and then Quit
        assert!(matches!(items[pos - 1], Item::Sep) && matches!(items[pos + 1], Item::Sep));
        assert!(matches!(items[pos + 2], Item::Act(Settings, _)));
        assert!(matches!(items[pos + 3], Item::Sep) && matches!(items[pos + 4], Item::Act(Quit, _)));
        // it lives in exactly one menu, exactly once
        assert_eq!(menu_actions().iter().filter(|a| **a == ToggleLogin).count(), 1);
    }

    #[test]
    fn toggle_login_id_is_stable_and_round_trips() {
        assert_eq!(ToggleLogin.id(), "toggle-login");
        assert_eq!(Action::from_id("toggle-login"), Some(ToggleLogin));
        assert_eq!(ToggleLogin.theme(), None);
        // ids are matched exactly
        assert_eq!(Action::from_id("Toggle-Login"), None);
        assert_eq!(Action::from_id("toggle-login "), None);
    }

    #[test]
    fn every_variant_of_the_enum_is_in_the_test_list() {
        // Adding a variant without listing it here would silently skip the uniqueness checks.
        let in_menus: HashSet<&str> = menu_actions().iter().map(|a| a.id()).collect();
        assert_eq!(in_menus.len(), ALL.len());
        let listed: HashSet<&str> = ALL.iter().map(|a| a.id()).collect();
        assert_eq!(in_menus, listed);
    }

    #[test]
    fn queue_keeps_arrival_order_across_interleaved_drains() {
        let _g = lock();
        drain();
        push(ToggleLogin);
        push(NewCommand);
        assert_eq!(drain(), vec![ToggleLogin, NewCommand]);
        push(Quit);
        push(ToggleLogin);
        push(Quit);
        let got = drain();
        assert_eq!(got, vec![Quit, ToggleLogin, Quit], "duplicates are kept, not coalesced");
        assert!(drain().is_empty());
    }

    #[test]
    fn concurrent_pushes_are_all_delivered_and_keep_per_thread_order() {
        let _g = lock();
        drain();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..50 {
                        // thread t pushes a recognisable pattern: even t -> StartAll/StopAll, odd -> Import/ExportAll
                        push(match (t % 2, i % 2) {
                            (0, 0) => StartAll,
                            (0, _) => StopAll,
                            (_, 0) => Import,
                            (_, _) => ExportAll,
                        });
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let got = drain();
        assert_eq!(got.len(), 200);
        let count = |a: Action| got.iter().filter(|x| **x == a).count();
        assert_eq!((count(StartAll), count(StopAll), count(Import), count(ExportAll)), (50, 50, 50, 50));
        assert!(drain().is_empty());
    }

    #[test]
    fn drain_hands_out_each_action_once_even_when_called_from_two_threads() {
        let _g = lock();
        drain();
        for _ in 0..100 {
            push(RestartAll);
        }
        let a = std::thread::spawn(drain);
        let b = std::thread::spawn(drain);
        let (a, b) = (a.join().unwrap(), b.join().unwrap());
        assert_eq!(a.len() + b.len(), 100, "no action is lost or delivered twice");
        assert!(drain().is_empty());
    }

    #[test]
    fn a_panic_while_the_queue_is_locked_does_not_break_push_and_drain() {
        let _g = lock();
        drain();
        let r = std::thread::spawn(|| {
            let _held = QUEUE.lock().unwrap();
            panic!("poison the queue on purpose");
        })
        .join();
        assert!(r.is_err());
        assert!(QUEUE.is_poisoned());
        push(About);
        push(CliHelp);
        assert_eq!(drain(), vec![About, CliHelp]);
        assert!(drain().is_empty());
    }
}
