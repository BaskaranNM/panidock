#[cfg(not(unix))]
compile_error!("Panidock supports macOS and Linux only");

mod agent;
mod ansi;
mod app;
mod core;
mod ctl;
mod guard;
mod login;
#[cfg(target_os = "macos")]
mod macmenu;
mod menu;
#[cfg(target_os = "macos")]
mod macquit;
mod model;
mod runner;
#[cfg(test)]
mod testutil;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some(guard::GUARDIAN_FLAG) => guard::guardian_main(),
        Some(_) => std::process::exit(ctl::cli(args)),
        None => {}
    }

    runner::stop_children_on_signal();
    guard::init();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([980.0, 680.0])
            .with_min_inner_size([880.0, 420.0])
            .with_title("Panidock"),
        ..Default::default()
    };
    eframe::run_native("Panidock", options, Box::new(|cc| {
            #[cfg(target_os = "macos")]
            {
                let ctx = cc.egui_ctx.clone();
                macquit::install(move || ctx.request_repaint());
            }
            #[cfg(target_os = "macos")]
            {
                let ctx = cc.egui_ctx.clone();
                macmenu::install(move || ctx.request_repaint());
            }
            Ok(Box::new(app::App::new(&cc.egui_ctx)))
        }))
}
