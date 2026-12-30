//! Saving and opening projects, and exporting the finished MP4.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gst::prelude::*;
use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::engine::Export;
use crate::model::{Model, ProjectFile};

const PROJECT_EXT: &str = "vidcut";

/// How long after the last change automatic saving happens.
const AUTOSAVE_DELAY: Duration = Duration::from_secs(2);

/// An export in progress and its progress window.
pub struct Exporting {
    export: Export,
    out: PathBuf,
    dialog: gtk::Window,
    bar: gtk::ProgressBar,
    _bus_watch: gst::bus::BusWatchGuard,
}

impl VidCutWindow {
    pub(super) fn set_dirty(&self, dirty: bool) {
        self.inner.dirty.set(dirty);
        self.update_title();
        if dirty {
            self.schedule_autosave();
        }
    }

    // ----- Automatic saving -----

    /// Where an edit that was never saved is kept, in case the editor is closed
    /// by accident or the computer stops.
    fn recovery_path() -> PathBuf {
        glib::user_data_dir().join("vidcut").join("unsaved.vidcut")
    }

    fn forget_recovery() {
        let _ = std::fs::remove_file(Self::recovery_path());
    }

    /// Saves 2 seconds after the last change: a saved project into its own
    /// file, a project that was never saved into a recovery copy.
    fn schedule_autosave(&self) {
        let n = self.inner.autosave_count.get() + 1;
        self.inner.autosave_count.set(n);
        let w = self.weak();
        glib::timeout_add_local_once(AUTOSAVE_DELAY, move || {
            if let Some(this) = Self::from_weak(&w)
                && this.inner.autosave_count.get() == n
            {
                this.autosave();
            }
        });
    }

    pub(super) fn autosave(&self) {
        if !self.inner.dirty.get() || self.inner.closing.get() {
            return;
        }
        let path = self.inner.project_path.borrow().clone();
        match path {
            Some(path) => {
                if self.write_project(&path).is_ok() {
                    self.set_dirty(false);
                }
            }
            None => {
                let path = Self::recovery_path();
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = self.write_project(&path) {
                    eprintln!("vidcut: could not keep a recovery copy: {e}");
                }
            }
        }
    }

    /// At start: if an unsaved project was left behind, offer to bring it back.
    pub fn offer_recovery(&self) {
        let path = Self::recovery_path();
        if !path.exists() {
            return;
        }
        let dialog = gtk::AlertDialog::builder()
            .message("Restore your unsaved project?")
            .detail(
                "Ward's Video Editor closed last time with a project that was never saved. \
                 You can bring it back and save it now.",
            )
            .buttons(["Throw it away", "Restore"])
            .cancel_button(0)
            .default_button(1)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.choose(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |answer| {
                let Some(this) = Self::from_weak(&w) else {
                    return;
                };
                if answer == Ok(1) {
                    this.open_path(&path);
                    // It is still unsaved: Save asks for a name.
                    *this.inner.project_path.borrow_mut() = None;
                    this.set_dirty(true);
                    this.set_status("Unsaved project restored. Press Ctrl+S to save it.");
                } else {
                    Self::forget_recovery();
                }
            },
        );
    }

    fn update_title(&self) {
        let inner = &self.inner;
        let name = inner
            .project_path
            .borrow()
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        let mark = if inner.dirty.get() { "• " } else { "" };
        inner
            .window
            .set_title(Some(&format!("{mark}{name} – Ward's Video Editor")));
    }

    /// Asks before throwing away unsaved changes; runs `then` if the user agrees.
    /// Asks what to do with unsaved changes: Save (then go on), go on
    /// without saving, or Cancel.
    pub(super) fn confirm_discard(&self, question: &str, button: &str, then: fn(&VidCutWindow)) {
        let dialog = gtk::AlertDialog::builder()
            .message(question)
            .detail("This project has changes that are not saved yet.")
            .buttons(["Cancel", button, "Save"])
            .cancel_button(0)
            .default_button(2)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.choose(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |answer| {
                let Some(this) = Self::from_weak(&w) else {
                    return;
                };
                match answer {
                    Ok(1) => {
                        Self::forget_recovery();
                        then(&this);
                    }
                    Ok(2) => this.save_then(false, Some(then)),
                    _ => {}
                }
            },
        );
    }

    fn project_filters() -> (gio::ListStore, gtk::FileFilter) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Ward's Video Editor projects"));
        filter.add_pattern(&format!("*.{PROJECT_EXT}"));
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        (filters, filter)
    }

    // ----- Save -----

    pub(super) fn save(&self, choose_name: bool) {
        self.save_then(choose_name, None);
    }

    /// Saves, asking for a name if needed, then runs `then` if it worked.
    fn save_then(&self, choose_name: bool, then: Option<fn(&VidCutWindow)>) {
        let current = self.inner.project_path.borrow().clone();
        match current {
            Some(path) if !choose_name => {
                if self.save_to(&path)
                    && let Some(then) = then
                {
                    then(self);
                }
            }
            _ => {
                let (filters, filter) = Self::project_filters();
                let name = current
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Untitled.{PROJECT_EXT}"));
                let dialog = gtk::FileDialog::builder()
                    .title("Save project")
                    .filters(&filters)
                    .default_filter(&filter)
                    .initial_name(name)
                    .modal(true)
                    .build();
                let w = self.weak();
                dialog.save(
                    Some(&self.inner.window),
                    None::<&gio::Cancellable>,
                    move |result| {
                        let (Some(this), Ok(file)) = (Self::from_weak(&w), result) else {
                            return;
                        };
                        if let Some(mut path) = file.path() {
                            if path.extension().is_none() {
                                path.set_extension(PROJECT_EXT);
                            }
                            if this.save_to(&path)
                                && let Some(then) = then
                            {
                                then(&this);
                            }
                        }
                    },
                );
            }
        }
    }

    fn write_project(&self, path: &Path) -> Result<(), String> {
        let file = self.inner.model.borrow().to_file();
        let json = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
        // Write a new file and then swap it in, so a crash mid-save can't
        // leave a half-written project.
        let tmp = path.with_extension("vidcut-saving");
        std::fs::write(&tmp, json + "\n").map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    fn save_to(&self, path: &Path) -> bool {
        match self.write_project(path) {
            Ok(()) => {
                *self.inner.project_path.borrow_mut() = Some(path.to_path_buf());
                self.set_dirty(false);
                Self::forget_recovery();
                self.set_status(&format!(
                    "Saved {}. From now on changes are saved automatically.",
                    path.display()
                ));
                true
            }
            Err(e) => {
                self.show_error("Could not save the project", &e);
                false
            }
        }
    }

    // ----- Open -----

    pub(super) fn open(&self) {
        if self.inner.dirty.get() {
            self.confirm_discard("Open another project?", "Open without saving", |w| {
                w.choose_project()
            });
        } else {
            self.choose_project();
        }
    }

    fn choose_project(&self) {
        let (filters, filter) = Self::project_filters();
        let dialog = gtk::FileDialog::builder()
            .title("Open project")
            .filters(&filters)
            .default_filter(&filter)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.open(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |result| {
                let (Some(this), Ok(file)) = (Self::from_weak(&w), result) else {
                    return;
                };
                if let Some(path) = file.path() {
                    this.open_path(&path);
                }
            },
        );
    }

    pub fn open_path(&self, path: &Path) {
        match self.load_project(path) {
            Ok(model) => {
                let inner = &self.inner;
                // Start playback afresh with the new project.
                let _ = inner.pipeline.set_state(gst::State::Null);
                inner.started.set(false);
                self.set_playing(false);
                {
                    let mut view = inner.view.borrow_mut();
                    view.selection.clear();
                    view.gap = None;
                    (view.mark_in, view.mark_out) = (None, None);
                    view.playhead = 0;
                    view.peaks.clear();
                }
                let waveforms: Vec<(usize, String)> = model
                    .sources
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.has_audio)
                    .map(|(i, s)| (i, s.uri.clone()))
                    .collect();
                *inner.model.borrow_mut() = model;
                *inner.project_path.borrow_mut() = Some(path.to_path_buf());
                for (i, uri) in waveforms {
                    self.load_waveform(i, uri);
                }
                self.after_edit();
                self.set_dirty(false);
                self.zoom_fit();
                self.set_status(&format!("Opened {}.", path.display()));
            }
            Err(e) => self.show_error("Could not open the project", &e),
        }
    }

    fn load_project(&self, path: &Path) -> Result<Model, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let file: ProjectFile =
            serde_json::from_str(&text).map_err(|_| "This is not a project from Ward's Video Editor.".to_string())?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut sources = Vec::new();
        let mut missing = Vec::new();
        for saved in &file.sources {
            // If the files were moved together with the project, look next to it.
            let candidates = [
                saved.clone(),
                dir.join(saved.file_name().unwrap_or_default()),
            ];
            let found = candidates.iter().find(|p| p.is_file());
            match found.map(|p| self.inner.engine.borrow_mut().probe(p)) {
                Some(Ok(source)) => sources.push(source),
                Some(Err(e)) => missing.push(e),
                None => missing.push(format!("{} is missing.", saved.display())),
            }
        }
        if !missing.is_empty() {
            return Err(missing.join("\n"));
        }
        Model::from_file(&file, sources)
    }

    // ----- Export -----

    pub(super) fn export(&self) {
        let inner = &self.inner;
        if inner.model.borrow().is_empty() || inner.export.borrow().is_some() {
            return;
        }
        // Name it after the project, or else after the first file.
        let project = inner.project_path.borrow().clone();
        let first = inner.model.borrow().sources.first().map(|s| s.path.clone());
        let stem = match (project, first) {
            (Some(p), _) => stem_of(&p),
            (None, Some(f)) => format!("{}-edit", stem_of(&f)),
            (None, None) => "video".into(),
        };

        let filter = gtk::FileFilter::new();
        filter.set_name(Some("MP4 video"));
        filter.add_pattern("*.mp4");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Export MP4")
            .filters(&filters)
            .default_filter(&filter)
            .initial_name(format!("{stem}.mp4"))
            .modal(true)
            .build();
        let w = self.weak();
        dialog.save(
            Some(&inner.window),
            None::<&gio::Cancellable>,
            move |result| {
                let (Some(this), Ok(file)) = (Self::from_weak(&w), result) else {
                    return;
                };
                if let Some(mut path) = file.path() {
                    if path.extension().is_none() {
                        path.set_extension("mp4");
                    }
                    this.start_export(path);
                }
            },
        );
    }

    pub(super) fn start_export(&self, out: PathBuf) {
        let inner = &self.inner;
        if inner.playing.get() {
            let _ = inner.pipeline.set_state(gst::State::Paused);
            self.set_playing(false);
        }
        let export = match Export::start(&inner.model.borrow(), &out) {
            Ok(e) => e,
            Err(e) => {
                self.show_error("Could not export", &e);
                return;
            }
        };

        // Progress window.
        let name = out
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bar = gtk::ProgressBar::builder().show_text(true).build();
        let cancel = gtk::Button::with_label("Cancel");
        cancel.set_halign(gtk::Align::End);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&gtk::Label::new(Some(&format!("Exporting {name}…"))));
        content.append(&bar);
        content.append(&cancel);
        let dialog = gtk::Window::builder()
            .title("Export")
            .transient_for(&inner.window)
            .modal(true)
            .default_width(380)
            .resizable(false)
            .deletable(false)
            .child(&content)
            .build();
        let w = self.weak();
        cancel.connect_clicked(move |_| {
            if let Some(this) = Self::from_weak(&w) {
                this.cancel_export();
                this.set_status("Export cancelled.");
            }
        });

        // Finish or fail.
        let w = self.weak();
        let bus_watch = export
            .pipeline()
            .bus()
            .expect("pipelines have a bus")
            .add_watch_local(move |_, msg| {
                let Some(this) = Self::from_weak(&w) else {
                    return glib::ControlFlow::Break;
                };
                match msg.view() {
                    gst::MessageView::Eos(_) => {
                        this.finish_export(None);
                        glib::ControlFlow::Break
                    }
                    gst::MessageView::Error(err) => {
                        let detail = match err.debug() {
                            Some(d) => format!("{}\n\n{d}", err.error()),
                            None => err.error().to_string(),
                        };
                        this.finish_export(Some(detail));
                        glib::ControlFlow::Break
                    }
                    _ => glib::ControlFlow::Continue,
                }
            })
            .expect("a new pipeline has no bus watch");

        // Move the progress bar.
        let w = self.weak();
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(this) = Self::from_weak(&w) else {
                return glib::ControlFlow::Break;
            };
            match this.inner.export.borrow().as_ref() {
                Some(e) => {
                    let p = e.export.progress();
                    e.bar.set_fraction(p);
                    e.bar.set_text(Some(&format!("{:.0}%", p * 100.0)));
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });

        dialog.present();
        *inner.export.borrow_mut() = Some(Exporting {
            export,
            out,
            dialog,
            bar,
            _bus_watch: bus_watch,
        });
        self.update_actions();
        self.set_status(&format!("Exporting {name}…"));
    }

    fn finish_export(&self, error: Option<String>) {
        let Some(done) = self.inner.export.borrow_mut().take() else {
            return;
        };
        done.export.stop();
        done.dialog.destroy();
        self.update_actions();
        match error {
            None => self.set_status(&format!("Exported {}.", done.out.display())),
            Some(e) => {
                let _ = std::fs::remove_file(&done.out);
                self.set_status("Export failed.");
                self.show_error("Export failed", &e);
            }
        }
    }

    /// Stops an export in progress and removes the half-written file.
    pub(super) fn cancel_export(&self) {
        let Some(running) = self.inner.export.borrow_mut().take() else {
            return;
        };
        running.export.stop();
        running.dialog.destroy();
        let _ = std::fs::remove_file(&running.out);
        self.update_actions();
    }
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into())
}
