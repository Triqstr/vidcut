mod ask;
mod crop;
mod effects;
mod engine;
mod help;
mod model;
mod speech;
mod sprite;
mod timeline_view;
mod titles;
mod track;
mod update;
mod volume;
mod window;

use gtk::prelude::*;
use gtk::{gio, glib};

const APP_ID: &str = "io.github.triqstr.VidCut";

fn main() -> glib::ExitCode {
    if let Err(e) = gst::init()
        .map_err(|e| e.to_string())
        .and_then(|_| ges::init().map_err(|e| e.to_string()))
    {
        eprintln!("vidcut: GStreamer could not start: {e}");
        return glib::ExitCode::FAILURE;
    }
    // The video preview element is built into vidcut, so no extra package is needed for it.
    if let Err(e) = gstgtk4::plugin_register_static() {
        eprintln!("vidcut: could not load the video preview: {e}");
        return glib::ExitCode::FAILURE;
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_activate(|app| {
        let win = window::VidCutWindow::new(app);
        win.present();
        win.offer_recovery();
    });
    // `vidcut clip.mp4 song.mp3` or "Open with Ward's Video Editor" imports the files.
    app.connect_open(|app, files, _hint| {
        let win = window::VidCutWindow::new(app);
        win.present();
        let paths: Vec<_> = files.iter().filter_map(|f| f.path()).collect();
        // A saved project opens; video and audio files are imported.
        let (projects, media): (Vec<_>, Vec<_>) = paths
            .into_iter()
            .partition(|p| p.extension().is_some_and(|e| e == "vidcut"));
        if let Some(project) = projects.first() {
            win.open_path(project);
        }
        if !media.is_empty() {
            win.import_files(&media);
        }
    });

    app.run()
}
