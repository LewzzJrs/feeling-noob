mod export;
mod import;
mod native;
mod preset;
mod xml;

pub use export::export;
pub use import::{Archive, Imported, Media, Source, import, settle};

pub const EXTENSION: &str = "dawproject";
pub const APP_NAME: &str = "feeling-noob";

pub(crate) const PROJECT_XML: &str = "project.xml";
pub(crate) const METADATA_XML: &str = "metadata.xml";
pub(crate) const EFFECT_ID: &str = "feeling-noob.effect";
pub(crate) const INSTRUMENT_ID: &str = "feeling-noob.instrument";
pub(crate) const MIDI_ID: &str = "feeling-noob.midi";

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct InstrumentState {
    pub instrument: fnoob_core::model::Instrument,
    pub files: Vec<SampleFile>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SampleFile {
    pub id: fnoob_core::model::Id,
    pub path: String,
    pub channels: u16,
    pub frames: u64,
}

pub(crate) fn hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

pub(crate) fn nearest_color(text: &str, palette: &[[u8; 3]]) -> Option<u8> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() < 6 || !hex.is_ascii() {
        return None;
    }
    let part = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    let rgb = [part(0)?, part(2)?, part(4)?];
    let distance = |c: &[u8; 3]| -> i32 {
        c.iter()
            .zip(rgb)
            .map(|(a, b)| (i32::from(*a) - i32::from(b)).pow(2))
            .sum()
    };
    let (index, _) = palette
        .iter()
        .enumerate()
        .min_by_key(|(_, c)| distance(c))?;
    u8::try_from(index).ok()
}

#[cfg(test)]
mod tests;
