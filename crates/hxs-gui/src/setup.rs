//! The first-run screen: makes the model catalog from the user's firmware file.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;
use hxs_core::{Error, Result, extract};

use crate::theme;

#[derive(Default)]
pub struct Setup {
    firmware: String,
    stock: String,
    running: Option<Receiver<Result<PathBuf>>>,
    problem: Option<String>,
}

/// What the user did with the screen.
pub enum Outcome {
    Waiting,
    /// The catalog was written here.
    Created(PathBuf),
    Left,
}

impl Setup {
    /// The screen, opened saying why the catalog in place could not be used.
    pub fn new(problem: Option<String>) -> Self {
        Self { problem, ..Self::default() }
    }

    /// Draw the screen. `leave` labels the button that closes it without a new catalog.
    pub fn show(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, leave: &str) -> Outcome {
        if let Some(path) = self.finished() {
            return Outcome::Created(path);
        }
        let mut left = false;
        ui.vertical_centered(|ui| {
            ui.set_max_width(640.0);
            ui.add_space(48.0);
            ui.heading("Set up the model catalog");
            ui.add_space(8.0);
            ui.label("The names of the models and parameters come from your own HX Stomp firmware file. The editor reads it on this computer and keeps only the catalog.");
            ui.add_space(20.0);
            ui.add_enabled_ui(self.running.is_none(), |ui| {
                file_row(ui, frame, "Firmware on your pedal (.hxf)", "the HXtra build, or the stock 3.80.0 file", &mut self.firmware);
                ui.add_space(12.0);
                file_row(ui, frame, "Stock firmware (.hxf), optional", "with HXtra: the official file it was built from, to mark what HXtra adds", &mut self.stock);
                ui.add_space(20.0);
                let ready = !self.firmware.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Create the catalog")).clicked() {
                    self.start(ui.ctx().clone());
                }
            });
            ui.add_space(8.0);
            match (&self.running, &self.problem) {
                (Some(_), _) => {
                    ui.spinner();
                    ui.label("reading the firmware...");
                }
                (None, Some(problem)) => {
                    ui.colored_label(ui.visuals().error_fg_color, problem);
                }
                (None, None) => {}
            }
            ui.add_space(24.0);
            left = ui.add_enabled(self.running.is_none(), egui::Button::new(egui::RichText::new(leave).color(theme::MUTED)).frame(false)).clicked();
        });
        match left {
            true => Outcome::Left,
            false => Outcome::Waiting,
        }
    }

    fn finished(&mut self) -> Option<PathBuf> {
        let result = match self.running.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(Error::Catalog("reading the firmware stopped unexpectedly".into())),
            Ok(result) => result,
        };
        self.running = None;
        match result {
            Ok(path) => Some(path),
            Err(e) => {
                self.problem = Some(e.to_string());
                None
            }
        }
    }

    fn start(&mut self, ctx: egui::Context) {
        let firmware = typed_path(&self.firmware);
        let stock = Some(&self.stock).filter(|s| !s.trim().is_empty()).map(|s| typed_path(s));
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(create(&firmware, stock.as_deref()));
            ctx.request_repaint();
        });
        self.problem = None;
        self.running = Some(receive);
    }
}

fn create(firmware: &Path, stock: Option<&Path>) -> Result<PathBuf> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| Error::Catalog(format!("reading {}: {e}", path.display())));
    let stock = stock.map(read).transpose()?;
    extract::catalog(&read(firmware)?, stock.as_deref())?.save_to_data_folder()
}

/// A path as typed or pasted: Explorer's "Copy as path" wraps it in quotes.
fn typed_path(text: &str) -> PathBuf {
    PathBuf::from(text.trim().trim_matches('"'))
}

fn file_row(ui: &mut egui::Ui, frame: &eframe::Frame, label: &str, hint: &str, path: &mut String) {
    ui.label(egui::RichText::new(label).strong());
    ui.label(egui::RichText::new(hint).color(theme::MUTED));
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(path).desired_width(520.0).hint_text("file path"));
        browse_button(ui, frame, path);
    });
}

#[cfg(windows)]
fn browse_button(ui: &mut egui::Ui, frame: &eframe::Frame, path: &mut String) {
    if !ui.button("Browse...").clicked() {
        return;
    }
    let dialog = rfd::FileDialog::new().add_filter("HX Stomp firmware", &["hxf"]).set_parent(frame);
    if let Some(chosen) = dialog.pick_file() {
        *path = chosen.display().to_string();
    }
}

#[cfg(not(windows))]
fn browse_button(_ui: &mut egui::Ui, _frame: &eframe::Frame, _path: &mut String) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_path_is_unquoted() {
        assert_eq!(typed_path(" \"C:\\a b\\x.hxf\" "), PathBuf::from("C:\\a b\\x.hxf"));
    }
}
