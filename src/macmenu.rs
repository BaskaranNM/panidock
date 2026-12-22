//! Native macOS menu bar: app menu with About/Hide/Quit, the shared menus from `menu::MENUS`,
//! and a Window menu. Items only push actions; see `menu`.

use crate::menu::{Action, Item, MENUS, push};
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{AboutMetadata, CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::cell::RefCell;
use std::ffi::{CStr, c_char};

thread_local! {
    /// Theme check items in system/light/dark order, kept to update the check mark.
    static THEME_ITEMS: RefCell<Vec<CheckMenuItem>> = const { RefCell::new(Vec::new()) };
    static LOGIN_ITEM: RefCell<Option<CheckMenuItem>> = const { RefCell::new(None) };
    static TOGGLE_ITEMS: RefCell<Vec<(Action, &'static str, MenuItem)>> = const { RefCell::new(Vec::new()) };
}

fn accelerator(a: Action) -> Option<Accelerator> {
    let cmd = Modifiers::META;
    match a {
        Action::NewCommand => Some(Accelerator::new(cmd, Code::KeyN)),
        Action::Import => Some(Accelerator::new(cmd, Code::KeyO)),
        Action::ExportAll => Some(Accelerator::new(Modifiers::META | Modifiers::SHIFT, Code::KeyE)),
        Action::Settings => Some(Accelerator::new(cmd, Code::Comma)),
        Action::Quit => Some(Accelerator::new(cmd, Code::KeyQ)),
        _ => None,
    }
}

/// `wake` is called after a menu click so the front-end redraws and drains the queue.
pub fn install(wake: impl Fn() + Send + Sync + 'static) {
    let menu = Menu::new();
    let quit = MenuItem::with_id(Action::Quit.id(), "Quit Panidock", true, accelerator(Action::Quit));
    let about = PredefinedMenuItem::about(
        Some("About Panidock"),
        Some(AboutMetadata {
            name: Some("Panidock".into()),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            comments: Some("Run, group and watch long-lived commands such as SSH tunnels.".into()),
            ..Default::default()
        }),
    );
    let sep = PredefinedMenuItem::separator();
    let app = Submenu::with_items(
        "Panidock",
        true,
        &[
            &about,
            &sep,
            &PredefinedMenuItem::services(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &PredefinedMenuItem::separator(),
            &quit,
        ],
    );
    let _ = menu.append(&app.expect("app menu"));

    let mut help_menu = None;
    for (title, items) in MENUS {
        let sub = Submenu::new(*title, true);
        for item in *items {
            match item {
                Item::Sep => {
                    let _ = sub.append(&PredefinedMenuItem::separator());
                }
                // Both live in the app menu on macOS.
                Item::Act(Action::Quit | Action::About, _) => {}
                Item::Act(a, label) if a.theme().is_some() => {
                    let check = CheckMenuItem::with_id(a.id(), *label, true, false, None);
                    let _ = sub.append(&check);
                    THEME_ITEMS.with(|t| t.borrow_mut().push(check));
                }
                Item::Act(Action::ToggleLogin, label) => {
                    let check = CheckMenuItem::with_id(Action::ToggleLogin.id(), *label, true, false, None);
                    let _ = sub.append(&check);
                    LOGIN_ITEM.with(|l| *l.borrow_mut() = Some(check));
                }
                // Install/Uninstall switches: the title says what a click would do.
                Item::Act(a @ (Action::ToggleCli | Action::ToggleSkill), label) => {
                    let item = MenuItem::with_id(a.id(), *label, true, None);
                    let _ = sub.append(&item);
                    TOGGLE_ITEMS.with(|t| t.borrow_mut().push((*a, *label, item)));
                }
                Item::Act(a, label) => {
                    let _ = sub.append(&MenuItem::with_id(a.id(), *label, true, accelerator(*a)));
                }
            }
        }
        let _ = menu.append(&sub);
        if *title == "Help" {
            help_menu = Some(sub);
        }
    }

    let window = Submenu::with_items(
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::maximize(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::bring_all_to_front(None),
        ],
    );
    if let Ok(window) = window {
        let _ = menu.append(&window);
        window.set_as_windows_menu_for_nsapp();
    }
    if let Some(help) = help_menu {
        help.set_as_help_menu_for_nsapp();
    }
    menu.init_for_nsapp();
    // The menu must outlive the app; AppKit keeps pointing at it.
    std::mem::forget(menu);

    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if let Some(a) = Action::from_id(&e.id.0) {
            push(a);
            wake();
        }
    }));
}

/// Keep the View > Theme check marks in step with the chosen preference.
pub fn sync_theme(pref: u8) {
    THEME_ITEMS.with(|t| {
        for (i, item) in t.borrow().iter().enumerate() {
            item.set_checked(i as u8 == pref);
        }
    });
}

/// Keep File > Start at Login checked only while the login entry exists.
pub fn sync_login(enabled: bool) {
    LOGIN_ITEM.with(|l| {
        if let Some(item) = l.borrow().as_ref() {
            item.set_checked(enabled);
        }
    });
}

/// Keep the Install/Uninstall titles in the Agent menu saying what a click would do.
pub fn sync_toggles(cli_installed: bool, skill_installed: bool) {
    TOGGLE_ITEMS.with(|t| {
        for (action, base, item) in t.borrow().iter() {
            let on = if *action == Action::ToggleCli { cli_installed } else { skill_installed };
            item.set_text(crate::menu::label(*action, base, on));
        }
    });
}

/// Whether the system is set to dark mode. The setting is global, so it is unaffected by the
/// appearance chosen for this window.
pub fn system_dark() -> bool {
    unsafe {
        let defaults: *mut AnyObject = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"AppleInterfaceStyle".as_ptr()];
        let value: *mut AnyObject = msg_send![defaults, stringForKey: key];
        if value.is_null() {
            return false;
        }
        let text: *const c_char = msg_send![value, UTF8String];
        !text.is_null() && CStr::from_ptr(text).to_bytes() == b"Dark"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerators_for_the_shortcut_actions() {
        let cmd = Modifiers::META;
        assert_eq!(accelerator(Action::NewCommand), Some(Accelerator::new(cmd, Code::KeyN)));
        assert_eq!(accelerator(Action::Import), Some(Accelerator::new(cmd, Code::KeyO)));
        assert_eq!(accelerator(Action::ExportAll), Some(Accelerator::new(cmd | Modifiers::SHIFT, Code::KeyE)));
        assert_eq!(accelerator(Action::Quit), Some(Accelerator::new(cmd, Code::KeyQ)));
    }

    #[test]
    fn other_actions_have_no_accelerator() {
        use Action::*;
        for a in
            [StartAll, StopAll, RestartAll, ThemeSystem, ThemeLight, ThemeDark, ToggleSkill, ToggleCli, CliHelp, About]
        {
            assert!(accelerator(a).is_none(), "{a:?}");
        }
    }

    #[test]
    fn accelerators_are_distinct() {
        let all = [Action::NewCommand, Action::Import, Action::ExportAll, Action::Quit];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(accelerator(*a), accelerator(*b), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn toggle_login_has_no_accelerator() {
        assert_eq!(accelerator(Action::ToggleLogin), None);
    }

    #[test]
    fn only_the_five_shortcut_actions_have_an_accelerator() {
        use crate::menu::{Item, MENUS};
        let with = [Action::NewCommand, Action::Import, Action::ExportAll, Action::Settings, Action::Quit];
        for (_, items) in MENUS {
            for item in *items {
                if let Item::Act(a, label) = item {
                    assert_eq!(accelerator(*a).is_some(), with.contains(a), "{a:?} ({label})");
                }
            }
        }
    }

    #[test]
    fn the_login_menu_event_id_maps_back_to_its_action() {
        // `install` creates the check item with this id and the event handler maps it back.
        assert_eq!(Action::ToggleLogin.id(), "toggle-login");
        assert_eq!(Action::from_id(Action::ToggleLogin.id()), Some(Action::ToggleLogin));
    }

    #[test]
    fn sync_login_with_no_item_is_a_noop() {
        // LOGIN_ITEM is thread-local and only filled by `install`, so on a test thread it is empty.
        sync_login(true);
        sync_login(false);
        LOGIN_ITEM.with(|l| assert!(l.borrow().is_none()));
    }

    #[test]
    fn sync_toggles_with_no_items_is_a_noop() {
        sync_toggles(true, false);
        sync_toggles(false, true);
        TOGGLE_ITEMS.with(|t| assert!(t.borrow().is_empty()));
    }

    #[test]
    fn sync_theme_with_no_items_is_a_noop() {
        // THEME_ITEMS is thread-local and only filled by `install`, so on a test thread it is empty.
        sync_theme(1);
        THEME_ITEMS.with(|t| assert!(t.borrow().is_empty()));
    }
}
