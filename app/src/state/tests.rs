use super::*;
use slint::{
    ComponentHandle, PlatformError,
    platform::{
        self, Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

struct Screen;
impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn wait_for(state: &mut State, ui: &AppWindow, check: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !check(state) {
        state.tick(ui);
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "Timed out waiting for library update"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn local_navigation_radio_dedup_and_options_survive_restart() -> Result<()> {
    platform::set_platform(Box::new(Screen)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let ui = AppWindow::new()?;
    ui.show()?;
    let dir = std::env::temp_dir().join(format!("metro-ui-{:032x}", fastrand::u128(..)));
    std::fs::create_dir(&dir)?;
    let open = || State::new(dir.clone(), demo::local().clone(), Youtube::new(None)?);
    {
        let mut state = open()?;
        wait_for(&mut state, &ui, |s| s.view.library.songs.len() == 9);
        state.act(&ui, Action::Home, 0);
        assert_eq!(state.rows.row_count(), 9);
        state.act(&ui, Action::Playlists, 0);
        ui.set_dialog(5);
        state.rename(&ui, "Evening");
        wait_for(&mut state, &ui, |s| s.view.library.playlists.len() == 3);
        state.act(&ui, Action::Pick, 0);
        assert_eq!(ui.get_heading(), "Evening");
        state.act(&ui, Action::DeletePlaylist, 0);
        wait_for(&mut state, &ui, |s| s.view.library.playlists.len() == 2);
        assert_eq!(ui.get_page(), 2);
        state.act(&ui, Action::Library, 0);
        state.act(&ui, Action::Enqueue, 0);
        state.act(&ui, Action::Quality, 2);
        state.act(&ui, Action::Autoplay, 0);
        let track = state.view.library.songs[1].clone();
        state.received_radio(
            &ui,
            Ok(vec![
                state.queue.current().unwrap().track.clone(),
                track.clone(),
                track,
            ]),
        );
        assert_eq!(state.queue.entries().len(), 2);
        assert_eq!(state.successor(), Some(1));
        state.act(&ui, Action::Repeat, 0);
        state.act(&ui, Action::Repeat, 0);
        assert_eq!(state.successor(), Some(0));
        state.tick(&ui);
    }
    {
        let state = open()?;
        state.restore_controls(&ui);
        assert_eq!(ui.get_quality(), 2);
        assert!(ui.get_autoplay());
        assert!(!ui.get_playing());
        assert_eq!(state.queue.entries().len(), 2);
    }
    ui.hide()?;
    std::fs::remove_file(dir.join("library.sqlite3"))?;
    std::fs::remove_dir(dir)?;
    Ok(())
}
