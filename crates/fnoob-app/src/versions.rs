use crate::app::App;
use crate::files::ago;
use crate::lang::{tr, trf, trs};
use crate::ui_kit::hint;
use eframe::egui::{self, Button, Key, RichText, TextEdit};
use fnoob_core::versions::{self, VersionInfo, VersionList};
use std::path::PathBuf;

const OPEN_HINT: &str = "Go back to this version. The current state is kept as a version first.";
const UNSAVED_TEXT: &str = "The project is not saved yet. Saving a version saves it first.";

#[derive(Default)]
pub struct Versions {
    pub open: bool,
    name: String,
    listed: Option<PathBuf>,
    list: VersionList,
    renaming: Option<(String, String)>,
    deleting: Option<String>,
}

enum Action {
    Save,
    Open(VersionInfo),
    Rename(String, String),
    Delete(String),
}

impl App {
    pub(crate) fn show_versions(&mut self) {
        self.versions.open = true;
        self.versions.listed = None;
    }

    fn refresh_versions(&mut self) {
        self.versions.renaming = None;
        self.versions.deleting = None;
        self.versions.listed = self.project_dir.clone();
        self.versions.list = match &self.project_dir {
            Some(dir) => versions::list_versions(dir).unwrap_or_else(|e| {
                self.message = Some(format!("Versions cannot be listed: {e}"));
                VersionList::default()
            }),
            None => VersionList::default(),
        };
    }

    fn save_version(&mut self, name: &str) -> bool {
        if self.project_dir.is_none() && !self.save_as() {
            return false;
        }
        let Some(dir) = self.project_dir.clone() else {
            return false;
        };
        self.capture_plugin_states();
        match versions::save_version(&dir, &self.project, name) {
            Ok(_) => true,
            Err(e) => {
                self.message = Some(format!("The version was not saved: {e}"));
                false
            }
        }
    }

    fn open_version(&mut self, version: &VersionInfo) {
        let Some(dir) = self.project_dir.clone() else {
            return;
        };
        if self.take.is_some() || self.audio_take.is_some() {
            self.message = Some("Stop recording before opening a version.".into());
            return;
        }
        let mut project = match versions::load_version(&dir, &version.file) {
            Ok(project) => project,
            Err(e) => {
                self.message = Some(format!("\"{}\" cannot be opened: {e}", version.name));
                return;
            }
        };
        self.capture_plugin_states();
        let kept = self.versions.list.versions.iter().any(|v| {
            versions::load_version(&dir, &v.file).is_ok_and(|stored| stored == self.project)
        });
        let backup = format!("Before opening {}", version.name);
        if !kept && !self.save_version(&backup) {
            return;
        }
        project.name.clone_from(&self.project.name);
        let saved = self.saved.clone();
        self.message = None;
        self.replace_project(project, Some(dir));
        self.saved = saved;
        if self.message.is_none() {
            self.message = Some(if kept {
                format!("Opened version \"{}\".", version.name)
            } else {
                format!(
                    "Opened version \"{}\". Your work until now is kept as \"{backup}\".",
                    version.name
                )
            });
        }
    }

    pub(crate) fn versions_window(&mut self, ctx: &egui::Context) {
        if !self.versions.open {
            return;
        }
        if self.versions.listed != self.project_dir {
            self.refresh_versions();
        }
        let mut open = true;
        let mut action = None;
        let unsaved = self.project_dir.is_none();
        let state = &mut self.versions;
        egui::Window::new(tr("Project Versions"))
            .open(&mut open)
            .default_width(480.0)
            .default_pos([420.0, 140.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        TextEdit::singleline(&mut state.name)
                            .hint_text(tr("Name, for example Rough mix"))
                            .desired_width(280.0),
                    );
                    let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let save = hint(
                        ui.button(tr("Save Version")),
                        "Keep the project as it is now under this name.",
                    );
                    if entered || save.clicked() {
                        action = Some(Action::Save);
                    }
                });
                if unsaved {
                    ui.label(RichText::new(tr(UNSAVED_TEXT)).weak());
                }
                ui.separator();
                if state.list.versions.is_empty() {
                    ui.label(RichText::new(tr("No versions yet.")).weak());
                }
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for version in &state.list.versions {
                            ui.push_id(&version.file, |ui| {
                                ui.horizontal(|ui| {
                                    if let Some((file, text)) = &mut state.renaming
                                        && *file == version.file
                                    {
                                        let edit =
                                            ui.add(TextEdit::singleline(text).desired_width(240.0));
                                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                                        if ui.button(tr("OK")).clicked()
                                            || edit.lost_focus() && enter
                                        {
                                            action =
                                                Some(Action::Rename(file.clone(), text.clone()));
                                        } else if ui.button(tr("Cancel")).clicked() {
                                            state.renaming = None;
                                        }
                                        return;
                                    }
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(240.0, 18.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(240.0);
                                            ui.add(egui::Label::new(&version.name).truncate());
                                        },
                                    );
                                    if state.deleting.as_ref() == Some(&version.file) {
                                        if ui.button(tr("Delete")).clicked() {
                                            action = Some(Action::Delete(version.file.clone()));
                                        }
                                        if ui.button(tr("Keep")).clicked() {
                                            state.deleting = None;
                                        }
                                        ui.label(tr("Delete for good?"));
                                        return;
                                    }
                                    let open = hint(ui.button(tr("Open")), OPEN_HINT);
                                    if open.clicked() {
                                        action = Some(Action::Open(version.clone()));
                                    }
                                    if ui.button(tr("Rename")).clicked() {
                                        state.renaming =
                                            Some((version.file.clone(), version.name.clone()));
                                    }
                                    if ui.add(Button::new(tr("Delete..."))).clicked() {
                                        state.deleting = Some(version.file.clone());
                                    }
                                    ui.label(RichText::new(trs(&ago(version.created))).weak());
                                });
                            });
                        }
                    });
                if !state.list.unreadable.is_empty() {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        trf!("Cannot be read: {}", state.list.unreadable.join(", ")),
                    );
                }
            });
        self.versions.open = open;
        let result = match action {
            None => return,
            Some(Action::Save) => {
                let name = self.versions.name.clone();
                if self.save_version(&name) {
                    self.versions.name.clear();
                }
                Ok(())
            }
            Some(Action::Open(version)) => {
                self.open_version(&version);
                Ok(())
            }
            Some(Action::Rename(file, name)) => match &self.project_dir {
                Some(dir) => versions::rename_version(dir, &file, &name),
                None => Ok(()),
            },
            Some(Action::Delete(file)) => match &self.project_dir {
                Some(dir) => versions::delete_version(dir, &file),
                None => Ok(()),
            },
        };
        if let Err(e) = result {
            self.message = Some(format!("The version was not changed: {e}"));
        }
        self.refresh_versions();
    }
}
