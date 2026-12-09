//! InvisBrowser.
//!
//!   invisbrowser [address]                       open a window
//!   invisbrowser --screenshot <address> <png>    render one page without a window (see headless.rs)

mod app;
mod app_fonts;
mod app_library;
mod app_nav;
mod app_news;
#[cfg(test)]
mod app_tests;
mod bookmarks;
mod context_menu;
mod edit_keys;
#[cfg(test)]
mod edit_tests;
mod failures;
mod filedialog;
mod find;
#[cfg(test)]
mod find_tests;
mod glproxy;
mod glwire;
mod headless;
mod history;
mod host;
mod host_run;
mod internal;
mod internal_guard;
mod library;
#[cfg(test)]
mod library_fix_tests;
mod library_pages;
#[cfg(test)]
mod library_tests;
mod loader;
mod local_time;
mod downloads_view;
mod msg;
mod nav_referrer;
mod nav_by;
mod doc_facts;
#[cfg(test)]
mod nav_asker_tests;
#[cfg(test)]
mod nav_by_tests;
mod pages;
mod pagethread;
#[cfg(test)]
mod pagethread_tests;
mod save_image;
mod scroll_plan;
mod viewport;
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
mod app_dropdown;
mod app_history;
mod tab_history;
mod app_pending;
mod host_history;
mod host_keys;
mod host_redraw;
#[cfg(test)]
mod pagefix_tests;
#[cfg(test)]
mod pagefix_model_tests;
mod page_target;
#[cfg(test)]
mod page_target_tests;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().position(|a| a == "--screenshot") {
        Some(i) => headless::run(&args[i + 1..]),
        None => window::run(args.into_iter().find(|a| !a.starts_with("--"))),
    };
    std::process::exit(code);
}
