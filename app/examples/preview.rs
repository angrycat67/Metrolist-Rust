//! Render documentation artwork using the compiled Slint screen and the sample catalog.
use metro_audio::Queue;
use metro_library::View;
use rows::{Catalog, List, Rows};
use slint::{
    ComponentHandle, Model, PlatformError,
    platform::{
        self, Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

#[path = "../src/artwork.rs"]
mod artwork;
#[path = "../src/rows.rs"]
#[allow(dead_code)]
mod rows;

#[path = "../src/demo.rs"]
#[allow(dead_code)]
mod demo;
slint::include_modules!();

struct Canvas;
impl Platform for Canvas {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn main() -> anyhow::Result<()> {
    let output = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "target/preview.png".into()),
    );
    platform::set_platform(Box::new(Canvas)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let ui = AppWindow::new()?;
    let mut library = demo::library();
    let large = std::env::args().any(|s| s == "--large");
    if large {
        let samples = std::mem::take(&mut library.songs);
        library.songs = samples
            .iter()
            .cycle()
            .take(50_000)
            .enumerate()
            .map(|(i, t)| {
                let mut track = t.clone();
                if i >= samples.len() {
                    track.id = format!("preview:{i}").into();
                    track.title = format!("{} · {}", track.title, i + 1).into();
                    track.artwork = format!("art:{i}").into();
                }
                track
            })
            .collect();
    }
    let catalog = Arc::new(Catalog::from(View {
        library,
        edits: vec![],
    }));
    let art = artwork::Covers::start();
    let rows = Rows::new(art.clone(), catalog.clone(), List::Songs);
    let mut queue = Queue::default();
    queue.replace(rows.tracks(), 0);
    let queued = Rows::new(art.clone(), catalog, List::Queue(queue));
    let start = Instant::now();
    ui.set_heading("Library".into());
    ui.set_has_songs(true);
    ui.set_account_label("Sign in".into());
    ui.set_status("Local library".into());
    ui.set_subheading(format!("{} songs  ·  On this PC", rows.row_count()).into());
    let current = rows.row_data(0).unwrap();
    ui.set_total(current.time.clone());
    ui.set_current(current);
    ui.set_length(64.);
    ui.set_elapsed("0:19".into());
    ui.set_position(19.);
    ui.set_playing(true);
    ui.set_rows(rows.clone().into());
    ui.set_queue(queued.clone().into());
    ui.set_queue_index(0);
    ui.set_show_queue(std::env::args().any(|s| s == "--queue"));
    ui.show()?;
    let flag = |s: &str| std::env::args().any(|arg| arg == s);
    let size = if flag("--compact") {
        slint::PhysicalSize::new(840, 560)
    } else {
        slint::PhysicalSize::new(1210, 820)
    };
    ui.window().set_size(size);
    if flag("--lyrics") {
        ui.set_show_queue(false);
        ui.set_show_lyrics(true);
        let lines: Vec<slint::SharedString> = [
            "The fog has lifted",
            "A streetlight blinks",
            "And here we are",
            "Waiting on the morning",
            "Blue light on the water",
            "The last train rolls in",
            "The city wakes again",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        ui.set_lines(Rc::new(slint::VecModel::from(lines)).into());
        ui.set_lyric_line(3);
    }
    if flag("--options") {
        ui.set_dialog(7);
    }
    if flag("--explore") {
        ui.set_page(7);
        ui.set_heading("Explore".into());
        ui.set_subheading("9 results".into());
    }
    if flag("--playlist") {
        ui.set_page(3);
        ui.set_heading("My favorite playlist".into());
        ui.set_editable(true);
    }
    ui.window().take_snapshot()?;
    println!(
        "{} songs. Off-screen first frame after model construction: {:?}",
        rows.row_count(),
        start.elapsed()
    );
    // Let both workers paint the visible covers before saving the documentation image.
    let deadline = Instant::now() + Duration::from_secs(5);
    while art.loading() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        if art.drain(&[&rows, &queued]) {
            ui.set_current(rows.row_data(0).unwrap());
            ui.window().take_snapshot()?;
        }
    }
    let pixels = ui.window().take_snapshot()?;
    image::save_buffer(
        output,
        pixels.as_bytes(),
        pixels.width(),
        pixels.height(),
        image::ColorType::Rgba8,
    )?;
    Ok(())
}
