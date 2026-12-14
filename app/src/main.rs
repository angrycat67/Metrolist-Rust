#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod artwork;
mod demo;
mod login;
mod lyrics;
mod rows;
mod service;
mod state;

use anyhow::{Context, Result};
use metro_youtube::Youtube;
use slint::{ComponentHandle, Timer, TimerMode};
use state::State;
use std::{cell::RefCell, rc::Rc, time::Duration};

slint::include_modules!();

fn main() {
    if let Err(e) = run() {
        rfd::MessageDialog::new()
            .set_title("Metrolist Rust")
            .set_description(e.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn run() -> Result<()> {
    metro_platform::identify_app();
    let folder = metro_platform::data_dir()?;
    let profile_lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(folder.join("profile.lock"))?;
    profile_lock.try_lock().context("This profile is already open or cannot be locked. Close the other Metrolist Rust window and try again.")?;
    let ui = AppWindow::new()?;
    let mut warning = None;
    let (user, client) = match metro_platform::restore(&folder) {
        Ok(Some(session)) => (session.account, Youtube::new(Some(session.credentials))?),
        session => {
            if session.is_err() {
                warning = Some("Could not restore your session. Please sign in again.");
            }
            (demo::local().clone(), Youtube::new(None)?)
        }
    };
    let mut app = State::new(folder, user, client)?;
    app.restore_controls(&ui);
    app.render(&ui);
    app.tick(&ui);
    if let Some(text) = warning {
        app.notice(&ui, text);
    }
    let state = Rc::new(RefCell::new(app));
    let weak = ui.as_weak();
    let app = state.clone();
    ui.on_act(move |action, i| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().act(&window, action, i.max(0) as usize);
        }
    });
    let weak = ui.as_weak();
    let app = state.clone();
    ui.on_suggest(move |query| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().suggest(&window, &query);
        }
    });
    let weak = ui.as_weak();
    let app = state.clone();
    ui.on_search(move |query| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().search(&window, &query);
        }
    });
    let weak = ui.as_weak();
    let app = state.clone();
    ui.on_rename(move |name| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().rename(&window, &name);
        }
    });
    let weak = ui.as_weak();
    let app = state.clone();
    ui.on_submit_token(move |token| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().login_token(&window, &token);
        }
    });
    let app = state.clone();
    let weak = ui.as_weak();
    ui.on_seek(move |value| {
        if let Some(window) = weak.upgrade() {
            app.borrow_mut().seek(&window, value);
        }
    });
    let app = state.clone();
    ui.on_loudness(move |value| app.borrow_mut().volume(value));
    let weak = ui.as_weak();
    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_millis(90), move || {
        if let Some(window) = weak.upgrade() {
            state.borrow_mut().tick(&window);
        }
    });
    ui.run()?;
    Ok(())
}
