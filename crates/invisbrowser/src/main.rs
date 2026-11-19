//! InvisBrowser.
//!
//!   invisbrowser [address]                       open a window
//!   invisbrowser --screenshot <address> <png>    render one page without a window (see headless.rs)

mod app;
mod app_fonts;
mod app_nav;
mod app_news;
#[cfg(test)]
mod app_tests;
mod edit_keys;
#[cfg(test)]
mod edit_tests;
mod filedialog;
mod glproxy;
mod glwire;
mod headless;
mod host;
mod host_run;
mod internal;
mod loader;
mod msg;
mod pages;
mod pagethread;
#[cfg(test)]
mod pagethread_tests;
mod scroll_plan;
#[cfg(test)]
mod scroll_tests;
mod settings;
mod watchdog;
mod window;
mod worker_debug;
mod worker_thread;
mod workers;
#[cfg(test)]
mod workers_tests;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().position(|a| a == "--screenshot") {
        Some(i) => headless::run(&args[i + 1..]),
        None => window::run(args.into_iter().find(|a| !a.starts_with("--"))),
    };
    std::process::exit(code);
}
