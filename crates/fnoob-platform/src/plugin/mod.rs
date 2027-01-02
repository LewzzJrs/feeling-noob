mod clap;
mod com;
mod editor;
mod instance;
mod module;

pub use editor::Editor;

use clack_host::entry::PluginEntry;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassInfo {
    pub class_id: String,
    pub name: String,
    pub sub_categories: String,
    pub vendor: String,
}

impl ClassInfo {
    pub fn is_instrument(&self) -> bool {
        self.sub_categories
            .split('|')
            .any(|s| s.eq_ignore_ascii_case("instrument"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParameterInfo {
    pub id: u32,
    pub name: String,
    pub default: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transport {
    pub playing: bool,
    pub position: u64,
    pub tempo: f64,
    pub numerator: i32,
    pub denominator: i32,
    pub quarter_notes: f64,
}

enum ModuleKind {
    Vst3(Arc<module::Vst3Module>),
    Clap(PluginEntry),
}

pub struct Module(ModuleKind);

pub fn is_clap(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("clap"))
}

impl Module {
    pub fn load(path: &Path) -> Result<Arc<Self>, PluginError> {
        let kind = if is_clap(path) {
            ModuleKind::Clap(clap::load(path)?)
        } else {
            ModuleKind::Vst3(module::Vst3Module::load(path)?)
        };
        Ok(Arc::new(Self(kind)))
    }

    pub fn classes(&self) -> Vec<ClassInfo> {
        match &self.0 {
            ModuleKind::Vst3(module) => module.classes(),
            ModuleKind::Clap(entry) => clap::classes(entry),
        }
    }
}

pub fn scan(path: &Path) -> Result<Vec<ClassInfo>, PluginError> {
    Ok(Module::load(path)?.classes())
}

enum PluginKind {
    Vst3(instance::Vst3Plugin),
    Clap(clap::ClapPlugin),
}

pub struct Plugin {
    kind: PluginKind,
    pub info: ClassInfo,
    pub latency: u32,
}

pub fn instantiate(
    module: &Arc<Module>,
    info: &ClassInfo,
    sample_rate: f64,
    max_block: usize,
    state: Option<(&[u8], Option<&[u8]>)>,
) -> Result<(Plugin, Box<PluginProcessor>), PluginError> {
    let (kind, latency, processor) = match &module.0 {
        ModuleKind::Vst3(module) => {
            let (plugin, processor) =
                instance::instantiate(module, info, sample_rate, max_block, state)?;
            let latency = plugin.latency;
            (
                PluginKind::Vst3(plugin),
                latency,
                PluginProcessor::Vst3(processor),
            )
        }
        ModuleKind::Clap(entry) => {
            let state = state.map(|(component, _)| component);
            let (plugin, processor) =
                clap::instantiate(entry, info, sample_rate, max_block, state)?;
            let latency = plugin.latency;
            (
                PluginKind::Clap(plugin),
                latency,
                PluginProcessor::Clap(processor),
            )
        }
    };
    let plugin = Plugin {
        kind,
        info: info.clone(),
        latency,
    };
    Ok((plugin, Box::new(processor)))
}

fn fill_bus(channels: &mut [Vec<f32>], left: &[f32], right: &[f32], frames: usize) {
    match channels {
        [mono] => {
            for (i, sample) in mono[..frames].iter_mut().enumerate() {
                *sample = (left[i] + right[i]) * 0.5;
            }
        }
        [l, r, rest @ ..] => {
            l[..frames].copy_from_slice(&left[..frames]);
            r[..frames].copy_from_slice(&right[..frames]);
            rest.iter_mut().for_each(|c| c[..frames].fill(0.0));
        }
        [] => {}
    }
}

fn fill_key(channels: &mut [Vec<f32>], key: Option<(&[f32], &[f32])>, frames: usize) {
    match key {
        Some((left, right)) => fill_bus(channels, left, right, frames),
        None => channels.iter_mut().for_each(|c| c[..frames].fill(0.0)),
    }
}

impl Plugin {
    pub fn has_sidechain(&self) -> bool {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.sidechain,
            PluginKind::Clap(plugin) => plugin.sidechain,
        }
    }

    pub fn parameters(&self) -> Vec<ParameterInfo> {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.parameters(),
            PluginKind::Clap(plugin) => plugin.parameters(),
        }
    }

    pub fn normalized(&self, id: u32) -> Option<f64> {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.normalized(id),
            PluginKind::Clap(plugin) => plugin.normalized(id),
        }
    }

    pub fn state(&self) -> Result<(Vec<u8>, Option<Vec<u8>>), PluginError> {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.state(),
            PluginKind::Clap(plugin) => plugin.state().map(|state| (state, None)),
        }
    }

    pub fn refresh_latency(&mut self) -> bool {
        let PluginKind::Vst3(plugin) = &self.kind else {
            return false;
        };
        match plugin.changed_latency() {
            Some(latency) if latency != self.latency => {
                self.latency = latency;
                true
            }
            _ => false,
        }
    }

    pub fn take_edited(&self) -> bool {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.take_edited(),
            PluginKind::Clap(plugin) => plugin.take_edited(),
        }
    }

    pub fn idle(&self) {
        if let PluginKind::Clap(plugin) = &self.kind {
            plugin.idle();
        }
    }

    pub fn open_editor(&self, title: &str) -> Result<Editor, PluginError> {
        match &self.kind {
            PluginKind::Vst3(plugin) => plugin.open_editor(title),
            PluginKind::Clap(plugin) => plugin.open_editor(title).map(Editor::from_clap),
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub enum PluginProcessor {
    Vst3(instance::Vst3Processor),
    Clap(clap::ClapProcessor),
}

impl PluginProcessor {
    pub fn max_block(&self) -> usize {
        match self {
            Self::Vst3(plugin) => plugin.max_block(),
            Self::Clap(plugin) => plugin.max_block(),
        }
    }

    pub fn note(&self, offset: usize, pitch: u8, velocity: u8) {
        match self {
            Self::Vst3(plugin) => plugin.note(offset, pitch, velocity),
            Self::Clap(plugin) => plugin.note(offset, pitch, velocity),
        }
    }

    pub fn set_param(&mut self, id: u32, value: f64) {
        match self {
            Self::Vst3(plugin) => plugin.set_param(id, value),
            Self::Clap(plugin) => plugin.set_param(id, value),
        }
    }

    pub fn set_key(&mut self, key: Option<(&[f32], &[f32])>, frames: usize) {
        match self {
            Self::Vst3(plugin) => plugin.set_key(key, frames),
            Self::Clap(plugin) => plugin.set_key(key, frames),
        }
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], transport: &Transport) {
        match self {
            Self::Vst3(plugin) => plugin.process(left, right, transport),
            Self::Clap(plugin) => plugin.process(left, right, transport),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    Load(String),
    NoFactory,
    Create(&'static str),
    Setup(&'static str),
    State(&'static str),
    Editor(&'static str),
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(e) => write!(f, "cannot load the plugin file: {e}"),
            Self::NoFactory => write!(f, "the file is not a plugin"),
            Self::Create(what) => write!(f, "the plugin could not create its {what}"),
            Self::Setup(what) => write!(f, "the plugin refused {what}"),
            Self::State(what) => write!(f, "the plugin state could not be {what}"),
            Self::Editor(what) => write!(f, "the plugin editor failed: {what}"),
        }
    }
}

impl std::error::Error for PluginError {}

fn cid_to_hex(cid: &[u8; 16]) -> String {
    cid.iter().map(|b| format!("{b:02X}")).collect()
}

fn cid_from_hex(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.is_ascii() {
        return None;
    }
    let mut cid = [0u8; 16];
    for (i, byte) in cid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(cid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_round_trip_as_hex() {
        let cid = [0xAB, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 0xFF];
        let hex = cid_to_hex(&cid);
        assert_eq!(hex.len(), 32);
        assert_eq!(cid_from_hex(&hex), Some(cid));
        assert_eq!(cid_from_hex("xyz"), None);
        assert_eq!(cid_from_hex(&"G".repeat(32)), None);
    }
}
