#[cfg(not(unix))]
compile_error!("Panidock supports macOS and Linux only");

mod agent;
mod ansi;
mod clilink;
mod core;
mod ctl;
mod guard;
mod gui;
mod icon;
mod login;
mod look;
#[cfg(target_os = "macos")]
mod macicon;
#[cfg(target_os = "macos")]
mod macmenu;
#[cfg(target_os = "macos")]
mod macquit;
mod menu;
mod model;
mod runner;
#[cfg(test)]
mod testutil;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some(guard::GUARDIAN_FLAG) => guard::guardian_main(),
        Some(_) => std::process::exit(ctl::cli(args)),
        None => {}
    }

    runner::stop_children_on_signal();
    guard::init();
    let options = rust_glass::Options {
        title: "Panidock".into(),
        size: (980.0, 680.0),
        min_size: (880.0, 420.0),
        low_power: true,
        icon: Some(icon::window_icon()),
        ..Default::default()
    };
    let result = rust_glass::run(options, gui::Gui::new());
    ctl::cleanup();
    // Everything that exists, including commands whose row was deleted while they stopped.
    runner::shutdown_all();
    if let Err(e) = result {
        eprintln!("panidock: {e}");
        std::process::exit(1);
    }
}
