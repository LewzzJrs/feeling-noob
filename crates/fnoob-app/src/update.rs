use crate::app::{App, Pending};
use crate::lang::{tr, trf};
use eframe::egui::{self, RichText};
use fnoob_core::settings::default_settings_path;
use fnoob_core::update::{UpdateInfo, check_is_due, is_sha256};
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASE_PAGE: &str = "https://github.com/LewzzJrs/feeling-noob/releases/latest";
const DOWNLOADS: &str = "https://github.com/LewzzJrs/feeling-noob/releases/latest/download";
const MANIFEST: &str = "update.json";
const ERROR_FILE: &str = "update-error.txt";
const CHECK_SECONDS: &str = "20";
const DOWNLOAD_SECONDS: &str = "3600";
const POLL: Duration = Duration::from_millis(100);

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Current,
    Available(UpdateInfo),
    Ready(UpdateInfo, PathBuf),
    Failed(String),
}

enum Done {
    Checked(UpdateInfo),
    Ready(UpdateInfo, PathBuf),
}

struct Job {
    receiver: Receiver<Result<Done, String>>,
    cancel: Arc<AtomicBool>,
    received: Arc<AtomicU64>,
    total: Option<u64>,
    quiet: bool,
}

#[derive(Default)]
pub(crate) struct Updates {
    open: bool,
    state: State,
    job: Option<Job>,
}

impl Drop for Updates {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn downloads() -> String {
    if cfg!(debug_assertions)
        && let Ok(url) = std::env::var("FNOOB_UPDATE_URL")
    {
        return url;
    }
    DOWNLOADS.to_owned()
}

fn system_tool(name: &str) -> Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut command = Command::new(Path::new(&root).join("System32").join(name));
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn update_dir() -> Option<PathBuf> {
    default_settings_path().map(|p| p.with_file_name("update"))
}

fn installed_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("uninstall.ps1")
        .is_file()
        .then(|| dir.to_path_buf())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn wait(
    mut child: Child,
    cancel: &AtomicBool,
    mut each: impl FnMut(),
) -> Result<Option<i32>, String> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code()),
            Ok(None) => each(),
            Err(e) => return Err(e.to_string()),
        }
        std::thread::sleep(POLL);
    }
}

fn fetch(
    url: &str,
    path: &Path,
    seconds: &str,
    max_bytes: u64,
    cancel: &AtomicBool,
    received: &AtomicU64,
) -> Result<(), String> {
    let protocols = if cfg!(debug_assertions) {
        "=http,https"
    } else {
        "=https"
    };
    let child = system_tool("curl.exe")
        .args(["--disable", "--fail", "--silent", "--location"])
        .args(["--proto", protocols, "--proto-redir", protocols])
        .args(["--connect-timeout", "10", "--max-time", seconds])
        .args(["--max-filesize", &max_bytes.to_string()])
        .arg("--output")
        .arg(path)
        .arg(url)
        .spawn()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => "this Windows version has no curl.exe".to_owned(),
            _ => e.to_string(),
        })?;
    let code = wait(child, cancel, || {
        if let Ok(file) = std::fs::metadata(path) {
            received.store(file.len(), Ordering::Relaxed);
        }
    })?;
    match code {
        Some(0) => Ok(()),
        Some(5..=7) => Err("no connection to the update server".into()),
        Some(22) => Err("no published version was found".into()),
        Some(28) => Err("the update server did not answer in time".into()),
        _ => Err("the download failed".into()),
    }
}

fn fresh_dir(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())
}

fn check(dir: &Path, cancel: &AtomicBool, received: &AtomicU64) -> Result<Done, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(MANIFEST);
    let url = format!("{}/{MANIFEST}", downloads());
    fetch(&url, &path, CHECK_SECONDS, 64 * 1024, cancel, received)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    UpdateInfo::read(&bytes).map(Done::Checked)
}

fn file_hash(path: &Path) -> Result<String, String> {
    let output = system_tool("certutil.exe")
        .arg("-hashfile")
        .arg(path)
        .arg("SHA256")
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.replace(' ', "").trim().to_owned())
        .find(|line| is_sha256(line))
        .ok_or_else(|| "the download could not be checked".to_owned())
}

fn download(
    dir: &Path,
    info: UpdateInfo,
    cancel: &AtomicBool,
    received: &AtomicU64,
) -> Result<Done, String> {
    fresh_dir(dir)?;
    let zip = dir.join(&info.file);
    let url = format!("{}/{}", downloads(), info.file);
    fetch(&url, &zip, DOWNLOAD_SECONDS, info.size, cancel, received)?;
    let size = std::fs::metadata(&zip).map_err(|e| e.to_string())?.len();
    if size != info.size || !file_hash(&zip)?.eq_ignore_ascii_case(&info.sha256) {
        let _ = std::fs::remove_file(&zip);
        return Err("the downloaded file is damaged or was changed".into());
    }
    let package = dir.join("package");
    std::fs::create_dir_all(&package).map_err(|e| e.to_string())?;
    let child = system_tool("tar.exe")
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(&package)
        .spawn()
        .map_err(|e| e.to_string())?;
    let complete = wait(child, cancel, || {})? == Some(0)
        && ["fnoob-app.exe", "fnoob-scan.exe", "install.ps1"]
            .iter()
            .all(|name| package.join(name).is_file());
    if !complete {
        return Err("the downloaded package cannot be opened".into());
    }
    let _ = std::fs::remove_file(&zip);
    Ok(Done::Ready(info, package))
}

fn start_installer(package: &Path, target: &Path) -> std::io::Result<Child> {
    system_tool("WindowsPowerShell\\v1.0\\powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy"])
        .args(["Bypass", "-File"])
        .arg(package.join("install.ps1"))
        .arg("-InstallDir")
        .arg(target)
        .arg("-UpdateFrom")
        .arg(std::process::id().to_string())
        .arg("-ErrorFile")
        .arg(package.with_file_name(ERROR_FILE))
        .current_dir(target)
        .spawn()
}

impl App {
    fn start_update_job(
        &mut self,
        total: Option<u64>,
        quiet: bool,
        work: impl FnOnce(&Path, &AtomicBool, &AtomicU64) -> Result<Done, String> + Send + 'static,
    ) {
        let Some(dir) = update_dir() else {
            self.updates.state = State::Failed("APPDATA is not set".into());
            return;
        };
        let (sender, receiver) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicU64::new(0));
        let (stop, count) = (cancel.clone(), received.clone());
        std::thread::spawn(move || {
            let _ = sender.send(work(&dir, &stop, &count));
        });
        self.updates.job = Some(Job {
            receiver,
            cancel,
            received,
            total,
            quiet,
        });
    }

    fn check_for_updates(&mut self, quiet: bool) {
        if self.updates.job.is_none() {
            self.start_update_job(None, quiet, check);
        }
    }

    pub(crate) fn start_updates(&mut self) {
        let Some(dir) = update_dir() else {
            return;
        };
        let error = dir.join(ERROR_FILE);
        if let Ok(text) = std::fs::read_to_string(&error) {
            let text = text.trim_start_matches('\u{feff}').trim();
            self.message = Some(format!("The update was not installed: {text}"));
            let _ = std::fs::remove_file(&error);
        }
        let _ = std::fs::remove_dir_all(dir.join("package"));
        if installed_dir().is_some()
            && !self.settings.no_update_check
            && check_is_due(self.settings.last_update_check, now())
        {
            self.check_for_updates(true);
        }
    }

    pub(crate) fn show_updates(&mut self) {
        self.updates.open = true;
        if let Some(job) = &mut self.updates.job {
            job.quiet = false;
        } else if !matches!(self.updates.state, State::Available(_) | State::Ready(_, _)) {
            self.check_for_updates(false);
        }
    }

    pub(crate) fn new_version(&self) -> Option<&str> {
        match &self.updates.state {
            State::Available(info) | State::Ready(info, _) => Some(&info.version),
            _ => None,
        }
    }

    pub(crate) fn install_update(&mut self) -> bool {
        let State::Ready(_, package) = &self.updates.state else {
            return false;
        };
        let Some(target) = installed_dir() else {
            return false;
        };
        if !package.join("install.ps1").is_file() {
            self.updates.state = State::Failed("the downloaded package is gone".into());
            return false;
        }
        match start_installer(package, &target) {
            Ok(_) => true,
            Err(e) => {
                self.updates.state = State::Failed(e.to_string());
                false
            }
        }
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.updates.job else {
            return;
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(POLL);
                return;
            }
            Err(TryRecvError::Disconnected) => Err("the download failed".into()),
        };
        let quiet = job.quiet;
        self.updates.job = None;
        self.updates.state = match result {
            Ok(Done::Checked(info)) => {
                self.settings.last_update_check = now();
                self.save_settings();
                if info.is_newer_than(VERSION) {
                    State::Available(info)
                } else {
                    State::Current
                }
            }
            Ok(Done::Ready(info, package)) => State::Ready(info, package),
            Err(_) if quiet => State::Idle,
            Err(e) if e == "cancelled" => {
                self.updates.open = false;
                State::Idle
            }
            Err(e) => State::Failed(e),
        };
    }

    pub(crate) fn update_window(&mut self, ctx: &egui::Context) {
        self.poll_updates(ctx);
        if !self.updates.open {
            return;
        }
        let mut open = true;
        let (mut retry, mut get, mut install) = (false, false, false);
        let mut automatic = !self.settings.no_update_check;
        egui::Window::new(tr("Updates"))
            .open(&mut open)
            .default_width(380.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(RichText::new(trf!("Installed version: {VERSION}")).weak());
                if let Some(job) = &self.updates.job {
                    match job.total {
                        Some(total) => {
                            ui.label(tr("Downloading the update..."));
                            let received = job.received.load(Ordering::Relaxed);
                            let part = received as f32 / total.max(1) as f32;
                            ui.add(egui::ProgressBar::new(part).show_percentage());
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr("Looking for a new version..."));
                            });
                        }
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                } else {
                    match &self.updates.state {
                        State::Idle => retry = ui.button(tr("Check Now")).clicked(),
                        State::Current => {
                            ui.label(tr("You have the newest version."));
                            retry = ui.button(tr("Check Now")).clicked();
                        }
                        State::Available(info) => {
                            ui.label(
                                RichText::new(trf!("Version {} is available.", info.version))
                                    .strong(),
                            );
                            ui.horizontal(|ui| {
                                if installed_dir().is_some() {
                                    let size = info.size as f64 / (1024.0 * 1024.0);
                                    get = ui.button(trf!("Download ({size:.1} MB)")).clicked();
                                }
                                if ui.button(tr("Release Page")).clicked() {
                                    ui.ctx()
                                        .open_url(egui::OpenUrl::new_tab(RELEASE_PAGE));
                                }
                            });
                            if installed_dir().is_none() {
                                ui.label(
                                    RichText::new(tr("This copy was not installed with the installer, so it cannot update itself."))
                                        .small()
                                        .weak(),
                                );
                            }
                        }
                        State::Ready(info, _) => {
                            ui.label(trf!("Version {} is ready to install.", info.version));
                            install = ui
                                .button(tr("Install and Restart"))
                                .on_hover_text(tr("Close the app, install the new version and start it again. Unsaved changes are asked about first."))
                                .clicked();
                        }
                        State::Failed(reason) => {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                trf!("Update problem: {reason}"),
                            );
                            retry = ui.button(tr("Check Now")).clicked();
                        }
                    }
                }
                ui.separator();
                ui.checkbox(&mut automatic, tr("Look for new versions once a day"))
                    .on_hover_text(tr("The app asks GitHub for the newest version number. Nothing about you or your projects is sent."));
            });
        if automatic == self.settings.no_update_check {
            self.settings.no_update_check = !automatic;
            self.save_settings();
        }
        if retry {
            self.check_for_updates(false);
        }
        if get && let State::Available(info) = &self.updates.state {
            let info = info.clone();
            self.start_update_job(Some(info.size), false, move |dir, cancel, received| {
                download(dir, info, cancel, received)
            });
        }
        if install {
            let recording = self.audio.as_ref().is_some_and(|(_, e)| e.is_recording());
            if recording || self.exchange.is_busy() || self.bounce.is_some() {
                self.message = Some("Finish the recording, import or export first.".into());
            } else {
                self.request(Pending::Update);
            }
        }
        self.updates.open &= open;
    }
}
