use crate::app::{App, Pending};
use crate::audio::{file_stem_for, unique_audio_path};
use crate::lang::tr;
use eframe::egui;
use fnoob_core::catalog::Catalog;
use fnoob_core::io::{self, PROJECT_EXTENSION, PROJECT_FILE};
use fnoob_core::model::{PALETTE_COLORS, Project};
use fnoob_dawproject::{Archive, EXTENSION, Media, Source};
use fnoob_engine::decode;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

type Job = Box<dyn FnOnce() -> Result<Done, String> + Send>;

enum Done {
    Exported(PathBuf, Vec<String>),
    Imported(PathBuf, Vec<String>),
}

struct Report {
    title: &'static str,
    notes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Exchange {
    job: Option<Receiver<Result<Done, String>>>,
    report: Option<Report>,
}

impl Exchange {
    pub(crate) fn is_busy(&self) -> bool {
        self.job.is_some()
    }
}

fn palette() -> Vec<[u8; 3]> {
    (0..PALETTE_COLORS)
        .map(|i| {
            let c = crate::timeline::track_color(i);
            [c.r(), c.g(), c.b()]
        })
        .collect()
}

fn export_to(project: &Project, dir: Option<&Path>, path: &Path) -> Result<Vec<String>, String> {
    let part = path.with_extension(format!("{EXTENSION}.part"));
    let failed = |e: std::io::Error| format!("Cannot write {}: {e}", path.display());
    let result = File::create(&part).map_err(failed).and_then(|file| {
        let mut out = BufWriter::new(file);
        let notes = fnoob_dawproject::export(project, dir, &palette(), &mut out)?;
        out.flush().map_err(failed)?;
        drop(out);
        std::fs::rename(&part, path).map_err(failed)?;
        Ok(notes)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn add_media(
    archive: &mut Archive<BufReader<File>>,
    dir: &Path,
    media: &Media,
    rate: u32,
    taken: &mut HashSet<String>,
) -> Result<(String, u16, u64), String> {
    let name = Path::new(&media.name);
    let extension: String = name
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    let stem = name.file_stem().map_or_else(
        || "Audio".to_owned(),
        |s| file_stem_for(&s.to_string_lossy()),
    );
    let same = format!("{}/{stem}.wav", io::AUDIO_DIR);
    let rel = if taken.contains(&same) || dir.join(&same).exists() {
        unique_audio_path(dir, &stem, taken)
    } else {
        same
    };
    let target = dir.join(&rel);
    let temp = target.with_extension(format!("import.{extension}"));
    let mut work = || -> Result<(u16, u64), String> {
        let source = match &media.source {
            Source::Inside(entry) => {
                let mut out = File::create(&temp).map_err(|e| e.to_string())?;
                archive.extract(entry, &mut out)?;
                temp.as_path()
            }
            Source::Outside(path) => path.as_path(),
        };
        let convert = decode::needs_conversion(source, rate);
        let data = decode::load_any(source, rate).map_err(|e| e.to_string())?;
        if convert {
            decode::write_wav(&target, &data, rate).map_err(|e| e.to_string())?;
        } else {
            std::fs::copy(source, &target).map_err(|e| e.to_string())?;
        }
        Ok((data.channels, data.frames))
    };
    let result = work();
    let _ = std::fs::remove_file(&temp);
    let (channels, frames) = result?;
    taken.insert(rel.clone());
    Ok((rel, channels, frames))
}

fn import_to(path: &Path, dir: &Path, rate: u32, catalog: &Catalog) -> Result<Vec<String>, String> {
    let open = || {
        File::open(path)
            .map(BufReader::new)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))
    };
    let known = |id: &str| catalog.find(id).map(|e| e.path.clone());
    let base = path.parent().map(Path::to_path_buf);
    let mut result = fnoob_dawproject::import(open()?, base, &palette(), rate, &known)
        .map_err(|e| format!("Cannot import {}: {e}", path.display()))?;
    let is_new = !dir.exists();
    let mut work = || -> Result<Vec<String>, String> {
        std::fs::create_dir_all(dir.join(io::AUDIO_DIR)).map_err(|e| e.to_string())?;
        let mut archive = Archive::new(open()?)?;
        let mut taken = HashSet::new();
        let project = &mut result.project;
        for media in &result.media {
            match add_media(&mut archive, dir, media, rate, &mut taken) {
                Ok((rel, channels, frames)) => {
                    if let Some(file) = project.audio_files.iter_mut().find(|f| f.id == media.file)
                    {
                        file.path = rel;
                        file.channels = channels;
                        file.frames = frames;
                    }
                }
                Err(e) => result.notes.push(format!("audio file {}: {e}", media.name)),
            }
        }
        match fnoob_dawproject::settle(project) {
            0 => {}
            count => result
                .notes
                .push(format!("clip past the end of its audio (x{count})")),
        }
        if let Some(name) = dir.file_stem() {
            project.name = name.to_string_lossy().into_owned();
        }
        io::save(dir, project).map_err(|e| e.to_string())?;
        Ok(std::mem::take(&mut result.notes))
    };
    let done = work();
    if done.is_err() && is_new {
        let _ = std::fs::remove_dir_all(dir);
    }
    done.map_err(|e| format!("Import failed: {e}"))
}

impl App {
    fn start_exchange(&mut self, text: &str, job: Job) {
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let _ = sender.send(job());
        });
        self.exchange.job = Some(receiver);
        self.message = Some(text.to_owned());
    }

    fn exchange_free(&mut self) -> bool {
        if self.exchange.is_busy() {
            self.message = Some("Wait until the current import or export is done.".into());
        }
        !self.exchange.is_busy()
    }

    pub(crate) fn export_dawproject(&mut self) {
        if !self.exchange_free() {
            return;
        }
        let mut picker = rfd::FileDialog::new()
            .set_title(tr("Export DAWproject"))
            .add_filter(tr("DAWproject"), &[EXTENSION])
            .set_file_name(format!("{}.{EXTENSION}", self.project.name));
        if let Some(dir) = self.project_dir.as_ref().and_then(|d| d.parent()) {
            picker = picker.set_directory(dir);
        }
        let Some(path) = picker.save_file() else {
            return;
        };
        let path = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
        {
            path
        } else {
            path.with_extension(EXTENSION)
        };
        let unchanged = self.project.clone();
        self.capture_plugin_states();
        let project = std::mem::replace(&mut self.project, unchanged);
        let dir = self.project_dir.clone();
        self.start_exchange(
            "Exporting DAWproject...",
            Box::new(move || {
                let notes = export_to(&project, dir.as_deref(), &path)?;
                Ok(Done::Exported(path, notes))
            }),
        );
    }

    pub(crate) fn import_dawproject(&mut self) {
        if !self.exchange_free() {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .set_title(tr("Import DAWproject"))
            .add_filter(tr("DAWproject"), &[EXTENSION])
            .pick_file()
        else {
            return;
        };
        let stem = path
            .file_stem()
            .map_or_else(|| "Imported".to_owned(), |s| s.to_string_lossy().into());
        let mut picker = rfd::FileDialog::new()
            .set_title(tr("Save the imported project as"))
            .set_file_name(format!("{stem}.{PROJECT_EXTENSION}"));
        if let Some(parent) = path.parent() {
            picker = picker.set_directory(parent);
        }
        let Some(target) = picker.save_file() else {
            return;
        };
        let dir = target.with_extension(PROJECT_EXTENSION);
        if dir.is_file() || dir.join(PROJECT_FILE).exists() {
            self.message = Some(format!(
                "{} already exists. Choose a new name for the imported project.",
                dir.display()
            ));
            return;
        }
        let rate = self.sample_rate();
        let catalog = self.plugins.catalog.clone();
        self.start_exchange(
            "Importing DAWproject...",
            Box::new(move || {
                let notes = import_to(&path, &dir, rate, &catalog)?;
                Ok(Done::Imported(dir, notes))
            }),
        );
    }

    pub(crate) fn poll_exchange(&mut self) {
        let Some(job) = &self.exchange.job else {
            return;
        };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The import or export stopped early.".into()),
        };
        self.exchange.job = None;
        match result {
            Ok(Done::Exported(path, notes)) => {
                self.message = Some(format!("Exported {}", path.display()));
                self.report("Export finished, with these limits", notes);
            }
            Ok(Done::Imported(dir, notes)) => {
                self.message = Some(format!("Imported to {}", dir.display()));
                self.request(Pending::OpenPath(dir));
                self.report(
                    "Import finished, these parts were skipped or changed",
                    notes,
                );
            }
            Err(e) => self.message = Some(e),
        }
    }

    fn report(&mut self, title: &'static str, notes: Vec<String>) {
        self.exchange.report = (!notes.is_empty()).then_some(Report { title, notes });
    }

    pub(crate) fn exchange_window(&mut self, ctx: &egui::Context) {
        let Some(report) = &self.exchange.report else {
            return;
        };
        let mut open = true;
        let mut close = false;
        egui::Window::new(tr("DAWproject"))
            .open(&mut open)
            .default_width(460.0)
            .default_pos([420.0, 140.0])
            .show(ctx, |ui| {
                ui.label(format!("{}:", crate::lang::tr(report.title)));
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for note in &report.notes {
                            ui.label(format!("\u{2022} {}", crate::lang::trs(note)));
                        }
                    });
                close = ui.button(tr("Close")).clicked();
            });
        if !open || close {
            self.exchange.report = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnoob_core::edit;
    use fnoob_core::model::TrackKind;
    use fnoob_engine::audio_data::AudioData;

    #[test]
    fn a_project_with_audio_goes_out_and_back_in() {
        let root = std::env::temp_dir().join(format!("fnoob-dawproject-{}", std::process::id()));
        let source = root.join("A.fnoob");
        std::fs::create_dir_all(source.join("audio")).unwrap();
        let samples: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let data = AudioData::from_samples(1, samples.clone());
        decode::write_wav(&source.join("audio/Tone-01.wav"), &data, 48_000).unwrap();
        let mut p = Project::new("A", 48_000);
        let track = edit::add_track(&mut p, TrackKind::Audio);
        let file = edit::add_audio_file(&mut p, "audio/Tone-01.wav".into(), 1, 4800);
        edit::add_audio_region(&mut p, track, 960, file, 0).unwrap();

        let packed = root.join("A.dawproject");
        assert!(export_to(&p, Some(&source), &packed).unwrap().is_empty());
        let same = root.join("B.fnoob");
        let catalog = Catalog::default();
        assert!(
            import_to(&packed, &same, 48_000, &catalog)
                .unwrap()
                .is_empty()
        );
        let back = io::load(&same).unwrap();
        assert_eq!(back.name, "B");
        assert_eq!(back.audio_files[0].path, "audio/Tone-01.wav");
        let loaded = decode::load_any(&same.join(&back.audio_files[0].path), 48_000).unwrap();
        assert_eq!(loaded.samples, samples);

        let other = root.join("C.fnoob");
        import_to(&packed, &other, 96_000, &catalog).unwrap();
        let back = io::load(&other).unwrap();
        assert!(back.audio_files[0].frames.abs_diff(9600) < 8);
        assert_eq!(std::fs::read_dir(other.join("audio")).unwrap().count(), 1);

        std::fs::write(root.join("bad.dawproject"), b"nothing").unwrap();
        let bad = root.join("D.fnoob");
        assert!(import_to(&root.join("bad.dawproject"), &bad, 48_000, &catalog).is_err());
        assert!(!bad.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
