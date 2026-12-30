//! Settings ▸ Check for updates: finds a newer version, downloads its .deb
//! and installs it (the system asks for the password), then offers a restart.
//!
//! Downloads use `curl` and installing uses `pkexec apt-get install`, so no
//! password or token is ever stored in the editor.

use std::cell::Cell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::update::{self, Release};

thread_local! {
    /// True while a check, download or install is running.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// How a helper program ended.
enum Ran {
    /// It ran; exit code and what it printed.
    Done { code: i32, out: String, err: String },
    /// It could not be started (usually: not installed).
    Missing,
}

/// Runs a program without blocking the window and collects its output.
async fn run(argv: &[&str]) -> Ran {
    let args: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    let Ok(child) = gio::Subprocess::newv(&args, flags) else {
        return Ran::Missing;
    };
    let (out, err) = match child.communicate_utf8_future(None).await {
        Ok((out, err)) => (out.map(|s| s.to_string()), err.map(|s| s.to_string())),
        Err(e) => (None, Some(e.to_string())),
    };
    let code = if child.has_exited() {
        child.exit_status()
    } else {
        -1
    };
    Ran::Done {
        code,
        out: out.unwrap_or_default(),
        err: err.unwrap_or_default(),
    }
}

/// The last useful line a program printed on error.
fn last_line(err: &str) -> String {
    err.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("W:"))
        .unwrap_or("")
        .to_string()
}

impl VidCutWindow {
    /// Settings ▸ Check for updates…
    pub(super) fn check_updates(&self) {
        if BUSY.with(|b| b.replace(true)) {
            self.set_status("Already checking for updates…");
            return;
        }
        self.set_status("Checking for updates…");
        let w = self.weak();
        glib::spawn_future_local(async move {
            let url = update::source_url();
            let ran = run(&[
                "curl",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--max-time",
                "30",
                "--header",
                "Accept: application/vnd.github+json",
                &url,
            ])
            .await;
            let Some(this) = Self::from_weak(&w) else {
                BUSY.with(|b| b.set(false));
                return;
            };
            let found = match ran {
                Ran::Missing => Err((
                    "Ward's Video Editor needs curl to check for updates".to_string(),
                    "Install it with:  sudo apt install curl".to_string(),
                )),
                // curl's code 22: the server answered "not found" or similar.
                Ran::Done { code: 22, .. } => Err((
                    "No release of Ward's Video Editor was found".to_string(),
                    "There is no release to download yet, or the download page \
                     isn't public."
                        .to_string(),
                )),
                Ran::Done { code: 0, out, .. } => update::parse_release(&out, update::deb_arch())
                    .map_err(|e| ("Couldn't read the newest release".to_string(), e)),
                Ran::Done { err, .. } => Err((
                    "Couldn't reach the download page".to_string(),
                    format!("Check your internet connection.\n\n{}", last_line(&err)),
                )),
            };
            match found {
                Err((title, detail)) => {
                    BUSY.with(|b| b.set(false));
                    this.set_status("Couldn't check for updates.");
                    this.show_error(&title, &detail);
                }
                Ok(r) if !update::is_newer(&r.version, update::CURRENT) => {
                    BUSY.with(|b| b.set(false));
                    this.set_status("Ward's Video Editor is up to date.");
                    this.tell(
                        "Ward's Video Editor is up to date",
                        &format!("You have version {}, the newest.", update::CURRENT),
                    );
                }
                Ok(r) => this.offer_update(r),
            }
        });
    }

    fn tell(&self, title: &str, detail: &str) {
        gtk::AlertDialog::builder()
            .message(title)
            .detail(detail)
            .modal(true)
            .build()
            .show(Some(&self.inner.window));
    }

    fn offer_update(&self, r: Release) {
        let mut detail = format!(
            "You have version {}. Download and install version {} now?\n\
             Your computer will ask for your password.",
            update::CURRENT,
            r.version
        );
        if !r.notes.is_empty() {
            detail.push_str("\n\nWhat's new:\n");
            detail.push_str(&update::short_notes(&r.notes));
        }
        let dialog = gtk::AlertDialog::builder()
            .message(format!("Ward's Video Editor {} is available", r.version))
            .detail(detail)
            .buttons(["Not now", "Install"])
            .cancel_button(0)
            .default_button(1)
            .modal(true)
            .build();
        self.set_status(&format!("Ward's Video Editor {} is available.", r.version));
        let w = self.weak();
        dialog.choose(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |answer| match (answer, Self::from_weak(&w)) {
                (Ok(1), Some(this)) => this.download_and_install(r),
                _ => BUSY.with(|b| b.set(false)),
            },
        );
    }

    fn download_and_install(&self, r: Release) {
        let w = self.weak();
        glib::spawn_future_local(async move {
            let result = Self::download_and_install_steps(&w, &r).await;
            BUSY.with(|b| b.set(false));
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            match result {
                Ok(()) => this.offer_restart(&r.version),
                Err(None) => this.set_status("Update cancelled."),
                Err(Some((title, detail))) => {
                    this.set_status("The update didn't install.");
                    this.show_error(&title, &detail);
                }
            }
        });
    }

    /// Err(None): the person cancelled the password prompt.
    async fn download_and_install_steps(
        w: &std::rc::Weak<super::Inner>,
        r: &Release,
    ) -> Result<(), Option<(String, String)>> {
        let status = |text: &str| {
            if let Some(this) = Self::from_weak(w) {
                this.set_status(text);
            }
        };
        let dir = glib::user_cache_dir().join("vidcut").join("updates");
        std::fs::create_dir_all(&dir).map_err(|e| {
            Some((
                "Couldn't make a folder for the download".to_string(),
                format!("{}: {e}", dir.display()),
            ))
        })?;
        let file: PathBuf = dir.join(&r.deb_name);
        let part = file.with_extension("part");
        let part_str = part.to_string_lossy().to_string();

        status(&format!("Downloading Ward's Video Editor {}…", r.version));
        let ran = run(&[
            "curl",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "900",
            "--output",
            &part_str,
            &r.deb_url,
        ])
        .await;
        match ran {
            Ran::Done { code: 0, .. } => {}
            Ran::Missing => {
                return Err(Some((
                    "Ward's Video Editor needs curl to download updates".to_string(),
                    "Install it with:  sudo apt install curl".to_string(),
                )));
            }
            Ran::Done { err, .. } => {
                let _ = std::fs::remove_file(&part);
                return Err(Some((
                    "The download didn't finish".to_string(),
                    format!("Please try again later.\n\n{}", last_line(&err)),
                )));
            }
        }
        std::fs::rename(&part, &file)
            .map_err(|e| Some(("Couldn't save the download".to_string(), e.to_string())))?;

        // Save the project first, in case anything goes wrong while installing.
        if let Some(this) = Self::from_weak(w) {
            this.autosave();
        }
        status(&format!("Installing Ward's Video Editor {}…", r.version));
        let file_str = file.to_string_lossy().to_string();
        let ran = run(&["pkexec", "apt-get", "install", "-y", &file_str]).await;
        match ran {
            Ran::Done { code: 0, .. } => {
                let _ = std::fs::remove_file(&file);
                Ok(())
            }
            // pkexec: 126 = password prompt cancelled or refused, 127 = no permission.
            Ran::Done { code: 126, .. } => Err(None),
            Ran::Missing => Err(Some(manual_install(&file, "pkexec isn't installed."))),
            Ran::Done { code: 127, err, .. } => Err(Some(manual_install(
                &file,
                &format!("The system didn't allow it. {}", last_line(&err)),
            ))),
            Ran::Done { err, out, .. } => Err(Some((
                "Installing the update failed".to_string(),
                format!(
                    "{}\n\nThe downloaded package is in {}",
                    last_line(if err.trim().is_empty() { &out } else { &err }),
                    file.display()
                ),
            ))),
        }
    }

    fn offer_restart(&self, version: &str) {
        self.set_status(&format!("Ward's Video Editor {version} is installed."));
        let dialog = gtk::AlertDialog::builder()
            .message(format!("Ward's Video Editor {version} is installed"))
            .detail("Restart Ward's Video Editor to start using it. Your project is saved first.")
            .buttons(["Later", "Restart now"])
            .cancel_button(0)
            .default_button(1)
            .modal(true)
            .build();
        let w = self.weak();
        dialog.choose(
            Some(&self.inner.window),
            None::<&gio::Cancellable>,
            move |answer| {
                if let (Ok(1), Some(this)) = (answer, Self::from_weak(&w)) {
                    this.restart();
                }
            },
        );
    }

    /// Saves, closes, and starts the new version a moment later (only one
    /// copy can run at a time, so the old one has to be gone first).
    fn restart(&self) {
        // A saved project is saved; a never-saved one goes to the safe copy,
        // which the new version offers to restore.
        self.autosave();
        let exe = Path::new("/usr/bin/vidcut");
        let exe = if exe.exists() {
            exe.to_path_buf()
        } else {
            std::env::current_exe().unwrap_or_else(|_| PathBuf::from("vidcut"))
        };
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 1; exec \"$0\" \"$@\"").arg(&exe);
        if let Some(p) = self.inner.project_path.borrow().as_ref() {
            cmd.arg(p);
        }
        if let Err(e) = cmd.spawn() {
            self.show_error(
                "Couldn't restart Ward's Video Editor",
                &format!("Please start it again yourself. ({e})"),
            );
            return;
        }
        self.inner.closing.set(true);
        self.inner.window.close();
    }
}

/// The message when the editor can't install by itself: the command to run.
fn manual_install(file: &Path, why: &str) -> (String, String) {
    (
        "Please finish the update in a terminal".to_string(),
        format!(
            "The editor downloaded the update but couldn't install it: {why}\n\n\
             Open a terminal and run:\n\nsudo apt install {}",
            file.display()
        ),
    )
}
