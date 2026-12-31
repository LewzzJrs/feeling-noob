use crate::native::{self, Conv};
use crate::{
    APP_NAME, EFFECT_ID, INSTRUMENT_ID, InstrumentState, METADATA_XML, MIDI_ID, PROJECT_XML,
    nearest_color, preset,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fnoob_core::edit;
use fnoob_core::effects::BuiltinEffect;
use fnoob_core::midi_fx::{MAX_MIDI_EFFECTS, MidiDevice};
use fnoob_core::model::{
    AutomationParam, AutomationPoint, CLAP_CLASS_PREFIX, FULL_CHANCE, Id, Instrument, MAX_FADER_DB,
    MAX_GAIN_DB, MAX_INSERTS, MAX_RETURNS, MAX_WARP_BPM, MIN_GAIN_DB, MIN_WARP_BPM, Marker,
    MeterChange, Note, Output, PluginSlot, Project, Region, RegionContent, ReturnTrack, SILENT_DB,
    Send, TempoChange, TimeSignature, TrackKind, Warp, WarpMap, WarpMarker, WarpMode,
};
use fnoob_core::session::{MAX_SCENES, Scene, SessionClip};
use fnoob_core::time::{
    MAX_METER_CHANGES, MAX_TEMPO_CHANGES, PPQ, Timeline, clamp_bpm, ticks_per_bar,
};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek, Write};
use std::path::PathBuf;
use zip::ZipArchive;

const MAX_XML: u64 = 256 << 20;
const MAX_STATE: u64 = 256 << 20;
const MAX_DEPTH: usize = 16;
const MAX_TRACK_DEPTH: usize = 32;
const MAX_WORK: usize = 2_000_000;
const MAX_REGIONS: usize = 50_000;
const MAX_PASSES: usize = 512;
const EPS: f64 = 0.01;
const LAST_TICK: f64 = 1e9;
const TIMELINES: [&str; 7] = [
    "Lanes", "Notes", "Clips", "Warps", "Audio", "Points", "Video",
];
const DEVICES: [&str; 6] = [
    "Vst3Plugin",
    "ClapPlugin",
    "Equalizer",
    "Compressor",
    "NoiseGate",
    "Limiter",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    Inside(String),
    Outside(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub file: Id,
    pub source: Source,
    pub name: String,
}

#[derive(Debug)]
pub struct Imported {
    pub project: Project,
    pub media: Vec<Media>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Beats,
    Seconds,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Track(Id),
    Return(usize),
    Master,
}

#[derive(Clone)]
enum Target {
    Fader(Id, AutomationParam),
    Device {
        track: Id,
        slot: Id,
        param: u32,
        range: (f64, f64),
        native: Option<(BuiltinEffect, Conv)>,
    },
}

#[derive(Clone)]
struct NoteAt {
    start: f64,
    length: f64,
    pitch: u8,
    velocity: u8,
}

#[derive(Clone)]
enum Body {
    Notes(Vec<NoteAt>),
    Audio {
        file: Id,
        offset: f64,
        warp: Option<(Warp, Vec<WarpMarker>)>,
        gain: f64,
    },
}

#[derive(Clone)]
struct Piece {
    start: f64,
    len: f64,
    looped: Option<f64>,
    name: Option<String>,
    muted: bool,
    fade_in: f64,
    fade_out: f64,
    body: Body,
}

impl Piece {
    fn new(start: f64, len: f64, body: Body) -> Self {
        Self {
            start,
            len,
            looped: None,
            name: None,
            muted: false,
            fade_in: 0.0,
            fade_out: 0.0,
            body,
        }
    }

    fn kind(&self) -> TrackKind {
        match self.body {
            Body::Notes(_) => TrackKind::Instrument,
            Body::Audio { .. } => TrackKind::Audio,
        }
    }
}

struct Reader<'a, 'i, R> {
    zip: &'a mut ZipArchive<R>,
    ids: HashMap<&'a str, Node<'a, 'i>>,
    palette: &'a [[u8; 3]],
    base: Option<PathBuf>,
    known: &'a dyn Fn(&str) -> Option<String>,
    ours: bool,
    project: Project,
    timeline: Timeline,
    files: HashMap<Source, Id>,
    media: Vec<Media>,
    notes: BTreeMap<String, usize>,
    places: HashMap<String, Place>,
    returns: Vec<String>,
    targets: HashMap<String, Target>,
    companions: HashMap<(Id, bool), Id>,
    noted: HashSet<&'a str>,
    work: usize,
    regions: usize,
}

fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == tag)
}

fn children<'a, 'i>(node: Node<'a, 'i>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == tag)
}

fn tag<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

fn num(node: Node, attr: &str) -> Option<f64> {
    node.attribute(attr)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| !v.is_nan())
}

fn finite(node: Node, attr: &str) -> Option<f64> {
    num(node, attr).filter(|v| v.is_finite())
}

fn flag(node: Node, attr: &str) -> Option<bool> {
    match node.attribute(attr)?.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn unit_of(node: Node, attr: &str, default: Unit) -> Unit {
    match node.attribute(attr) {
        Some("seconds") => Unit::Seconds,
        Some("beats") => Unit::Beats,
        _ => default,
    }
}

fn gain_to_db(gain: f64) -> f32 {
    if gain <= 1e-7 {
        SILENT_DB
    } else {
        ((20.0 * gain.log10()) as f32).clamp(SILENT_DB, MAX_FADER_DB)
    }
}

fn level_db(value: f64, unit: Option<&str>) -> f32 {
    match unit {
        Some("decibel") => (value as f32).clamp(SILENT_DB, MAX_FADER_DB),
        Some("percent") => gain_to_db(value / 100.0),
        _ => gain_to_db(value),
    }
}

fn pan_in(value: f64, unit: Option<&str>) -> f32 {
    (match unit {
        Some("linear") => value,
        Some("percent") => value / 100.0,
        _ => value * 2.0 - 1.0,
    })
    .clamp(-1.0, 1.0) as f32
}

fn channel_of<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    if tag(node) == "Channel" {
        Some(node)
    } else {
        child(node, "Channel")
    }
}

fn read_entry<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let file = zip
        .by_name(name)
        .map_err(|e| format!("cannot read {name}: {e}"))?;
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("cannot read {name}: {e}"))?;
    if data.len() as u64 > limit {
        return Err(format!("{name} is too large"));
    }
    Ok(data)
}

fn is_network(path: &str) -> bool {
    let mut chars = path.chars();
    let slash = |c: Option<char>| matches!(c, Some('\\' | '/'));
    slash(chars.next()) && slash(chars.next())
}

fn warp_from(points: &[(f64, f64)], rate: u32) -> Option<(f64, Vec<WarpMarker>, f64)> {
    let mut clean: Vec<(f64, f64)> = Vec::new();
    for &(tick, frame) in points {
        if clean
            .last()
            .is_none_or(|l| tick > l.0 + 1e-6 && frame > l.1 + 1e-6)
        {
            clean.push((tick, frame));
        }
    }
    let n = clean.len();
    if n < 2 {
        return None;
    }
    let first = (clean[1].0 - clean[0].0) / (clean[1].1 - clean[0].1);
    let shift = clean[0].0 - clean[0].1 * first;
    let speed = (clean[n - 1].1 - clean[n - 2].1) / (clean[n - 1].0 - clean[n - 2].0);
    let bpm = f64::from(rate) * 60.0 / (PPQ as f64 * speed);
    if !(MIN_WARP_BPM..=MAX_WARP_BPM).contains(&bpm) {
        return None;
    }
    let markers = clean[1..n - 1]
        .iter()
        .filter(|p| p.1 >= 1.0)
        .map(|p| WarpMarker {
            frame: p.1.round() as u64,
            tick: p.0 - shift,
        })
        .collect();
    Some((bpm, markers, shift))
}

impl<'a, 'i, R: Read + Seek> Reader<'a, 'i, R> {
    fn skip(&mut self, what: impl Into<String>) {
        *self.notes.entry(what.into()).or_default() += 1;
    }

    fn spend(&mut self) -> bool {
        self.work += 1;
        if self.work == MAX_WORK {
            self.skip("part of a very large file");
        }
        self.work < MAX_WORK
    }

    fn span(&self, at: f64, value: f64, unit: Unit) -> f64 {
        let ticks = match unit {
            Unit::Beats => value * PPQ as f64,
            Unit::Seconds => {
                let from = self.timeline.tick_to_sample_f64(at);
                let frames = value * f64::from(self.project.sample_rate);
                self.timeline.sample_to_tick_f64(from + frames) - at
            }
        };
        ticks.clamp(-LAST_TICK, LAST_TICK)
    }

    fn seconds(&self, at: f64, ticks: f64) -> f64 {
        (self.timeline.tick_to_sample_f64(at + ticks) - self.timeline.tick_to_sample_f64(at))
            / f64::from(self.project.sample_rate)
    }

    fn in_unit(&self, at: f64, ticks: f64, unit: Unit) -> f64 {
        match unit {
            Unit::Beats => ticks / PPQ as f64,
            Unit::Seconds => self.seconds(at, ticks),
        }
    }

    fn transport(&mut self, root: Node<'a, 'i>) {
        let transport = child(root, "Transport");
        let tempo = transport.and_then(|t| child(t, "Tempo"));
        if let Some(bpm) = tempo.and_then(|t| finite(t, "value")) {
            self.project.tempo_bpm = clamp_bpm(bpm);
        }
        let signature = |node: Node| -> Option<TimeSignature> {
            let ts = TimeSignature {
                numerator: node.attribute("numerator")?.trim().parse().ok()?,
                denominator: node.attribute("denominator")?.trim().parse().ok()?,
            };
            ((1..=16).contains(&ts.numerator) && matches!(ts.denominator, 2 | 4 | 8 | 16))
                .then_some(ts)
        };
        if let Some(node) = transport.and_then(|t| child(t, "TimeSignature")) {
            match signature(node) {
                Some(ts) => self.project.time_signature = ts,
                None => self.skip("unsupported time signature"),
            }
        }
        let Some(arrangement) = child(root, "Arrangement") else {
            self.timeline = self.project.timeline(self.project.sample_rate);
            return;
        };
        if let Some(points) = child(arrangement, "TempoAutomation") {
            self.tempo(points);
        }
        self.timeline = self.project.timeline(self.project.sample_rate);
        if let Some(points) = child(arrangement, "TimeSignatureAutomation") {
            let unit = unit_of(points, "timeUnit", Unit::Beats);
            let mut list: Vec<(u64, TimeSignature)> = Vec::new();
            for node in children(points, "TimeSignaturePoint") {
                match (finite(node, "time"), signature(node)) {
                    (Some(time), Some(ts)) => {
                        list.push((self.span(0.0, time, unit).max(0.0).round() as u64, ts));
                    }
                    _ => self.skip("unsupported time signature"),
                }
            }
            list.sort_by_key(|p| p.0);
            let (mut bar, mut last) = (1u64, 0u64);
            for (tick, ts) in list {
                let length = ticks_per_bar(
                    self.project
                        .meter_changes
                        .last()
                        .map_or(self.project.time_signature, |c| c.signature),
                );
                let bars = (tick - last + length / 2) / length;
                if bars * length != tick - last {
                    self.skip("time signature moved to a bar line");
                }
                bar += bars;
                last += bars * length;
                if bar == 1 {
                    self.project.time_signature = ts;
                } else if self.project.meter_changes.len() < MAX_METER_CHANGES {
                    self.project.meter_changes.retain(|c| c.bar != bar);
                    self.project
                        .meter_changes
                        .push(MeterChange { bar, signature: ts });
                } else {
                    self.skip("time signature change over the limit");
                }
            }
        }
    }

    fn tempo(&mut self, points: Node<'a, 'i>) {
        if unit_of(points, "timeUnit", Unit::Beats) == Unit::Seconds {
            self.skip("tempo changes timed in seconds");
            return;
        }
        let mut list: Vec<(u64, f64, bool)> = children(points, "RealPoint")
            .filter_map(|n| {
                let time = (finite(n, "time")?.max(0.0) * PPQ as f64).min(LAST_TICK);
                let hold = n.attribute("interpolation") == Some("hold");
                Some((time.round() as u64, clamp_bpm(finite(n, "value")?), !hold))
            })
            .collect();
        list.sort_by_key(|p| p.0);
        let Some(first) = list.first() else {
            return;
        };
        self.project.tempo_bpm = first.1;
        let mut last = 0;
        for (i, &(tick, bpm, _)) in list.iter().enumerate() {
            if i == 0 && tick == 0 {
                continue;
            }
            if self.project.tempo_changes.len() >= MAX_TEMPO_CHANGES {
                self.skip("tempo change over the limit");
                break;
            }
            let ramp = i > 0 && list[i - 1].2 && list[i - 1].1 != bpm;
            last = tick.max(last + 1);
            self.project.tempo_changes.push(TempoChange {
                tick: last,
                bpm,
                ramp,
            });
        }
    }

    fn find_returns(&mut self, node: Node<'a, 'i>, depth: usize) {
        for item in node.children().filter(Node::is_element) {
            let lone = tag(item) == "Channel" && depth == 0;
            if !(lone || tag(item) == "Track") || depth > MAX_TRACK_DEPTH {
                continue;
            }
            if let Some(channel) = channel_of(item)
                && channel.attribute("role") == Some("effect")
            {
                if self.project.returns.len() >= MAX_RETURNS {
                    self.skip("return track over the limit");
                } else {
                    let index = self.project.returns.len();
                    self.returns
                        .push(channel.attribute("id").unwrap_or_default().to_owned());
                    self.project.returns.push(ReturnTrack {
                        name: item
                            .attribute("name")
                            .or(channel.attribute("name"))
                            .unwrap_or("Return")
                            .to_owned(),
                        ..Default::default()
                    });
                    self.place(item, channel, Place::Return(index));
                }
            }
            if tag(item) == "Track" {
                self.find_returns(item, depth + 1);
            }
        }
    }

    fn place(&mut self, item: Node, channel: Node, place: Place) {
        for node in [item, channel] {
            if let Some(id) = node.attribute("id") {
                self.places.insert(id.to_owned(), place);
            }
        }
    }

    fn volume(&self, channel: Node) -> Option<f32> {
        let volume = child(channel, "Volume")?;
        Some(level_db(num(volume, "value")?, volume.attribute("unit")))
    }

    fn pan(&self, channel: Node) -> Option<f32> {
        let pan = child(channel, "Pan")?;
        Some(pan_in(finite(pan, "value")?, pan.attribute("unit")))
    }

    fn mute(&self, channel: Node) -> bool {
        child(channel, "Mute").and_then(|m| flag(m, "value")) == Some(true)
    }

    fn tracks(&mut self, node: Node<'a, 'i>, group: Option<Id>, depth: usize) {
        for item in node.children().filter(Node::is_element) {
            let lone = tag(item) == "Channel" && depth == 0;
            if !lone && tag(item) != "Track" {
                continue;
            }
            if depth > MAX_TRACK_DEPTH {
                self.skip("track nested too deeply");
                continue;
            }
            let channel = channel_of(item);
            let role = channel.and_then(|c| c.attribute("role"));
            if let Some(channel) = channel {
                match role {
                    Some("master") => {
                        self.place(item, channel, Place::Master);
                        if let Some(db) = self.volume(channel) {
                            self.project.master.volume_db = db;
                        }
                        if child(channel, "Devices")
                            .is_some_and(|d| d.children().any(|c| c.is_element()))
                        {
                            self.skip("device on the main track");
                        }
                        self.tracks(item, group, depth + 1);
                        continue;
                    }
                    Some("effect") => {
                        let found = channel
                            .attribute("id")
                            .or(item.attribute("id"))
                            .and_then(|id| self.places.get(id).copied());
                        if let Some(Place::Return(index)) = found {
                            self.return_track(channel, index);
                        }
                        self.tracks(item, group, depth + 1);
                        continue;
                    }
                    Some("vca") => {
                        self.skip("VCA track");
                        continue;
                    }
                    _ => {}
                }
            }
            if tag(item) == "Channel" {
                self.skip("mixer channel without a track");
                continue;
            }
            let id = self.track(item, channel, role, group);
            self.tracks(item, id.or(group), depth + 1);
        }
    }

    fn return_track(&mut self, channel: Node<'a, 'i>, index: usize) {
        let (volume, pan, mute) = (self.volume(channel), self.pan(channel), self.mute(channel));
        let mut inserts = Vec::new();
        if let Some(devices) = child(channel, "Devices") {
            for device in devices.children().filter(Node::is_element) {
                if let Some(slot) = self.slot(device, None) {
                    if inserts.len() < MAX_INSERTS {
                        inserts.push(slot);
                    } else {
                        self.skip("device over the limit of 8 per track");
                    }
                }
            }
        }
        if child(channel, "Sends").is_some_and(|s| children(s, "Send").next().is_some()) {
            self.skip("send on a return track");
        }
        let ret = &mut self.project.returns[index];
        ret.volume_db = volume.unwrap_or(0.0);
        ret.pan = pan.unwrap_or(0.0);
        ret.mute = mute;
        ret.inserts = inserts;
    }

    fn track(
        &mut self,
        item: Node<'a, 'i>,
        channel: Option<Node<'a, 'i>>,
        role: Option<&str>,
        group: Option<Id>,
    ) -> Option<Id> {
        let content = item.attribute("contentType").unwrap_or_default();
        let has = |kind: &str| content.split_whitespace().any(|c| c == kind);
        let nested = children(item, "Track").next().is_some();
        let instrument = channel.and_then(|c| child(c, "Devices")).is_some_and(|d| {
            d.children()
                .any(|n| n.attribute("deviceRole") == Some("instrument"))
        });
        let kind = if has("tracks") || nested || role == Some("submix") {
            TrackKind::Group
        } else if instrument || has("notes") && (!has("audio") || self.has_notes(item)) {
            TrackKind::Instrument
        } else if has("audio") || content.is_empty() {
            TrackKind::Audio
        } else {
            self.skip(format!("{content} track"));
            return None;
        };
        let id = edit::add_track(&mut self.project, kind);
        if let Some(xml) = item.attribute("id") {
            self.places.insert(xml.to_owned(), Place::Track(id));
        }
        let color = item
            .attribute("color")
            .and_then(|c| nearest_color(c, self.palette));
        let (volume, pan, mute, solo) = channel.map_or((None, None, false, false), |c| {
            (
                self.volume(c),
                self.pan(c),
                self.mute(c),
                flag(c, "solo") == Some(true),
            )
        });
        if let Some(track) = self.project.track_mut(id) {
            if let Some(name) = item.attribute("name").filter(|n| !n.trim().is_empty()) {
                track.name = name.to_owned();
            }
            if let Some(color) = color {
                track.color = color;
            }
            track.group = group;
            track.mute = mute;
            track.solo = solo;
            track.strip.volume_db = volume.unwrap_or(0.0);
            track.strip.pan = pan.unwrap_or(0.0);
        }
        let Some(channel) = channel else {
            return Some(id);
        };
        self.place(item, channel, Place::Track(id));
        for (tag, param) in [
            ("Volume", AutomationParam::Volume),
            ("Pan", AutomationParam::Pan),
        ] {
            if let Some(xml) = child(channel, tag).and_then(|n| n.attribute("id")) {
                self.targets
                    .insert(xml.to_owned(), Target::Fader(id, param));
            }
        }
        self.sends(channel, id);
        if let Some(devices) = child(channel, "Devices") {
            for device in devices.children().filter(Node::is_element) {
                self.device(device, id, kind);
            }
        }
        Some(id)
    }

    fn has_notes(&self, item: Node) -> bool {
        item.attribute("id")
            .is_some_and(|id| self.noted.contains(id))
    }

    fn finish_companions(&mut self) {
        let pairs: Vec<(Id, Id)> = self
            .companions
            .iter()
            .map(|((from, _), to)| (*from, *to))
            .collect();
        for (from, to) in pairs {
            let Some(own) = self.project.track(from).cloned() else {
                continue;
            };
            if own.kind == TrackKind::Group {
                continue;
            }
            let mut automation = own.automation;
            let mut inserts = own.strip.inserts;
            automation
                .devices
                .retain(|l| inserts.iter().any(|s| s.id == l.slot));
            for slot in &mut inserts {
                let id = self.project.alloc_id();
                for lane in &mut automation.devices {
                    if lane.slot == slot.id {
                        lane.slot = id;
                    }
                }
                slot.id = id;
            }
            if let Some(track) = self.project.track_mut(to) {
                track.output = own.output;
                track.automation = automation;
                track.strip.inserts = inserts;
            }
        }
    }

    fn sends(&mut self, channel: Node<'a, 'i>, track: Id) {
        let Some(sends) = child(channel, "Sends") else {
            return;
        };
        for (order, send) in children(sends, "Send").enumerate() {
            let index = match send.attribute("destination") {
                Some(id) => self.returns.iter().position(|r| r == id),
                None => (order < self.returns.len()).then_some(order),
            };
            let Some(index) = index else {
                self.skip("send without a return track");
                continue;
            };
            let on = child(send, "Enable").and_then(|e| flag(e, "value")) != Some(false);
            let level_db = self.volume(send).filter(|_| on).unwrap_or(SILENT_DB);
            let pre_fader = send.attribute("type") == Some("pre");
            if let Some(track) = self.project.track_mut(track) {
                *track.strip.send_mut(index) = Send {
                    level_db,
                    pre_fader,
                };
            }
            if let Some(xml) = child(send, "Volume").and_then(|n| n.attribute("id")) {
                self.targets.insert(
                    xml.to_owned(),
                    Target::Fader(track, AutomationParam::Send(index as u8)),
                );
            }
        }
    }

    fn state(&mut self, device: Node) -> Option<Vec<u8>> {
        let state = child(device, "State")?;
        if flag(state, "external") == Some(true) {
            self.skip("plugin state outside the file");
            return None;
        }
        let path = state.attribute("path")?;
        match read_entry(self.zip, path, MAX_STATE) {
            Ok(data) => Some(data),
            Err(_) => {
                self.skip("plugin state that cannot be read");
                None
            }
        }
    }

    fn device(&mut self, device: Node<'a, 'i>, track: Id, kind: TrackKind) {
        let role = device.attribute("deviceRole");
        let id = device.attribute("deviceID").unwrap_or_default();
        let on = child(device, "Enabled").and_then(|e| flag(e, "value")) != Some(false);
        if id == MIDI_ID {
            let read = self
                .state(device)
                .and_then(|s| serde_json::from_slice::<MidiDevice>(&s).ok())
                .filter(|d| d.effect.is_valid());
            match (read, self.project.track_mut(track)) {
                (Some(effect), Some(t)) if t.midi_effects.len() < MAX_MIDI_EFFECTS => {
                    t.midi_effects.push(effect);
                }
                _ => self.skip("MIDI effect"),
            }
            return;
        }
        if id == INSTRUMENT_ID && kind == TrackKind::Instrument {
            let instrument = self
                .state(device)
                .and_then(|s| serde_json::from_slice::<InstrumentState>(&s).ok())
                .and_then(|s| self.own_instrument(s));
            match (instrument, self.project.track_mut(track)) {
                (Some(instrument), Some(t)) => t.instrument = Some(instrument),
                _ => self.skip("instrument"),
            }
            return;
        }
        if role == Some("noteFX") {
            let name = device.attribute("deviceName").unwrap_or("?");
            self.skip(format!("note effect \"{name}\""));
            return;
        }
        let Some(slot) = self.slot(device, Some(track)) else {
            return;
        };
        if role == Some("instrument") {
            let first = matches!(
                self.project
                    .track(track)
                    .and_then(|t| t.instrument.as_ref()),
                Some(Instrument::BasicSynth(_)) | None
            );
            if kind != TrackKind::Instrument || slot.builtin.is_some() || !first {
                self.skip(format!("extra instrument \"{}\"", slot.name));
                return;
            }
            if !on {
                self.skip("switched-off instrument (now on)");
            }
            if let Some(t) = self.project.track_mut(track) {
                t.instrument = Some(Instrument::Vst3(PluginSlot {
                    bypass: false,
                    ..slot
                }));
            }
            return;
        }
        match self.project.track_mut(track) {
            Some(t) if t.strip.inserts.len() < MAX_INSERTS => t.strip.inserts.push(slot),
            _ => self.skip("device over the limit of 8 per track"),
        }
    }

    fn own_instrument(&mut self, state: InstrumentState) -> Option<Instrument> {
        let mut instrument = state.instrument;
        let map: HashMap<Id, Id> = state
            .files
            .iter()
            .map(|f| {
                let seconds = f.frames as f64 / f64::from(self.project.sample_rate);
                let id = self.file(Source::Inside(f.path.clone()), f.channels, seconds);
                (f.id, id)
            })
            .collect();
        let swap = |file: &mut Option<Id>| *file = file.and_then(|id| map.get(&id).copied());
        match &mut instrument {
            Instrument::Sampler(p) => swap(&mut p.file),
            Instrument::DrumSampler(p) => p.pads.iter_mut().for_each(|pad| swap(&mut pad.file)),
            Instrument::BasicSynth(_) | Instrument::FmSynth(_) => {}
            Instrument::Vst3(_) => return None,
        }
        let valid = match &instrument {
            Instrument::Sampler(p) => p.is_valid(),
            Instrument::DrumSampler(p) => p.is_valid(),
            Instrument::BasicSynth(p) => p.is_valid(),
            Instrument::FmSynth(p) => p.is_valid(),
            Instrument::Vst3(_) => false,
        };
        valid.then_some(instrument)
    }

    fn slot(&mut self, device: Node<'a, 'i>, track: Option<Id>) -> Option<PluginSlot> {
        let kind = tag(device);
        let name = device
            .attribute("deviceName")
            .or(device.attribute("name"))
            .unwrap_or("Plugin")
            .to_owned();
        let device_id = device.attribute("deviceID").unwrap_or_default();
        let own = device_id == EFFECT_ID;
        if !own && !DEVICES.contains(&kind) {
            self.skip(format!("device \"{name}\""));
            return None;
        }
        let state = self.state(device);
        let slot_id = self.project.alloc_id();
        let mut slot = if own || native::from_tag(kind).is_some() {
            let stored = own
                .then(|| {
                    state
                        .as_deref()
                        .and_then(|s| serde_json::from_slice(s).ok())
                })
                .flatten()
                .filter(BuiltinEffect::is_valid);
            let effect = match stored.or_else(|| native::from_tag(kind)) {
                Some(effect) if stored.is_some() => effect,
                Some(effect) => self.native(device, effect),
                None => {
                    self.skip(format!("device \"{name}\""));
                    return None;
                }
            };
            let mut slot = PluginSlot::builtin(slot_id, effect);
            if own && !name.is_empty() {
                slot.name = name;
            }
            slot
        } else {
            self.plugin(device, kind, slot_id, name, state)?
        };
        slot.bypass = child(device, "Enabled").and_then(|e| flag(e, "value")) == Some(false);
        if let Some(track) = track {
            self.device_targets(device, track, &slot);
        }
        Some(slot)
    }

    fn plugin(
        &mut self,
        device: Node,
        kind: &str,
        id: Id,
        name: String,
        state: Option<Vec<u8>>,
    ) -> Option<PluginSlot> {
        let device_id = device.attribute("deviceID").unwrap_or_default();
        let mut component = String::new();
        let mut controller = None;
        let mut candidates = Vec::new();
        if kind == "ClapPlugin" {
            if !device_id.is_empty() {
                candidates.push(format!("{CLAP_CLASS_PREFIX}{device_id}"));
            }
            if let Some(state) = &state {
                component = STANDARD.encode(preset::read_clap(state, device_id));
            }
        } else {
            let parsed = state.as_deref().and_then(preset::read_vst3);
            if state.is_some() && parsed.is_none() {
                self.skip(format!("settings of \"{name}\""));
            }
            let hex: String = device_id.chars().filter(char::is_ascii_hexdigit).collect();
            for text in [
                Some(hex.as_str()),
                parsed.as_ref().map(|p| p.class_id.as_str()),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(swapped) = preset::swap_guid(text) {
                    candidates.push(swapped);
                    candidates.push(text.to_ascii_uppercase());
                }
            }
            if let Some(parsed) = parsed {
                component = STANDARD.encode(parsed.component);
                controller = parsed.controller.map(|c| STANDARD.encode(c));
            }
        }
        let found = candidates
            .iter()
            .find_map(|c| (self.known)(c).map(|path| (c.clone(), path)));
        if found.is_none() {
            self.skip(format!("plugin \"{name}\" (not installed here)"));
        }
        let (class_id, path_hint) =
            found.or_else(|| Some((candidates.first()?.clone(), String::new())))?;
        Some(PluginSlot {
            id,
            class_id,
            name,
            path_hint,
            bypass: false,
            component_state: component,
            controller_state: controller,
            builtin: None,
            sidechain: None,
        })
    }

    fn native(&mut self, device: Node<'a, 'i>, mut effect: BuiltinEffect) -> BuiltinEffect {
        let mut used: Vec<&str> = Vec::new();
        for node in device.children().filter(Node::is_element) {
            if tag(node) == "Band" {
                let kind = node.attribute("type").unwrap_or_default();
                if child(node, "Enabled").and_then(|e| flag(e, "value")) == Some(false) {
                    continue;
                }
                let known = matches!(kind, "highPass" | "lowShelf" | "bell" | "highShelf");
                if !known || used.contains(&kind) {
                    self.skip(format!("equalizer band ({kind})"));
                    continue;
                }
                used.push(kind);
                for part in node.children().filter(Node::is_element) {
                    if let Some(value) = finite(part, "value") {
                        native::set(&mut effect, Some(kind), tag(part), value);
                    }
                }
            } else if let Some(value) = num(node, "value") {
                native::set(&mut effect, None, tag(node), value);
            }
        }
        effect
    }

    fn device_targets(&mut self, device: Node<'a, 'i>, track: Id, slot: &PluginSlot) {
        let mut add = |xml: Option<&str>, param: u32, range, native| {
            if let Some(xml) = xml {
                self.targets.insert(
                    xml.to_owned(),
                    Target::Device {
                        track,
                        slot: slot.id,
                        param,
                        range,
                        native,
                    },
                );
            }
        };
        if let Some(params) = child(device, "Parameters") {
            for node in children(params, "RealParameter") {
                let Some(param) = node
                    .attribute("parameterID")
                    .and_then(|p| p.trim().parse::<i64>().ok())
                else {
                    continue;
                };
                let normalized = matches!(node.attribute("unit"), Some("normalized") | None);
                let range = match (finite(node, "min"), finite(node, "max")) {
                    (Some(min), Some(max)) if max > min && !normalized => (min, max),
                    _ => (0.0, 1.0),
                };
                add(node.attribute("id"), param as u32, range, None);
            }
        }
        let Some(effect) = slot.builtin else {
            return;
        };
        for field in native::fields(&effect) {
            let Some(param) = field.param else {
                continue;
            };
            let owner = match field.band {
                Some(kind) => children(device, "Band").find(|b| b.attribute("type") == Some(kind)),
                None => Some(device),
            };
            let node = owner.and_then(|o| child(o, field.tag));
            add(
                node.and_then(|n| n.attribute("id")),
                u32::from(param),
                (0.0, 1.0),
                Some((effect, field.conv)),
            );
        }
    }

    fn routing(&mut self, node: Node<'a, 'i>, depth: usize) {
        for item in node.children().filter(Node::is_element) {
            if tag(item) != "Track" || depth > MAX_TRACK_DEPTH {
                continue;
            }
            self.routing(item, depth + 1);
            let place = item.attribute("id").and_then(|i| self.places.get(i));
            let (Some(channel), Some(Place::Track(id))) = (channel_of(item), place.copied()) else {
                continue;
            };
            let group = self.project.track(id).and_then(|t| t.group);
            let output = match channel.attribute("destination") {
                None if self.ours => Output::None,
                None => Output::Main,
                Some(to) => match self.places.get(to).copied() {
                    Some(Place::Track(to)) if Some(to) == group || to == id => Output::Main,
                    Some(Place::Track(to)) => {
                        let audio = self
                            .project
                            .track(to)
                            .is_some_and(|t| t.kind != TrackKind::Instrument);
                        if audio && self.ours {
                            Output::Track(to)
                        } else {
                            self.skip("output to another track (now Main)");
                            Output::Main
                        }
                    }
                    Some(Place::Return(_)) => {
                        self.skip("output to a return track (now Main)");
                        Output::Main
                    }
                    Some(Place::Master) | None => Output::Main,
                },
            };
            if let Some(track) = self.project.track_mut(id) {
                track.output = output;
            }
        }
    }

    fn file(&mut self, source: Source, channels: u16, seconds: f64) -> Id {
        if let Some(id) = self.files.get(&source) {
            return *id;
        }
        let name = match &source {
            Source::Inside(path) => path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("Audio")
                .to_owned(),
            Source::Outside(path) => path
                .file_name()
                .map_or_else(|| "Audio".to_owned(), |n| n.to_string_lossy().into_owned()),
        };
        let frames = (seconds * f64::from(self.project.sample_rate)).round() as u64;
        let number = self.media.len() + 1;
        let id = edit::add_audio_file(
            &mut self.project,
            format!("audio/missing-{number:03}.wav"),
            channels.clamp(1, 2),
            frames.max(1),
        );
        self.files.insert(source.clone(), id);
        self.media.push(Media {
            file: id,
            source,
            name,
        });
        id
    }

    fn audio_file(&mut self, audio: Node) -> Option<Id> {
        let file = child(audio, "File")?;
        let path = file.attribute("path")?;
        let source = if flag(file, "external") == Some(true) {
            let base = self.base.clone().filter(|_| !is_network(path));
            let Some(base) = base else {
                self.skip("audio on a network path");
                return None;
            };
            Source::Outside(base.join(path))
        } else {
            Source::Inside(path.to_owned())
        };
        let channels = audio
            .attribute("channels")
            .and_then(|c| c.trim().parse().ok())
            .unwrap_or(2);
        let seconds = finite(audio, "duration").unwrap_or(0.0).max(0.0);
        Some(self.file(source, channels, seconds))
    }

    fn extent(&self, node: Node<'a, 'i>, depth: usize) -> f64 {
        if depth > MAX_DEPTH {
            return 0.0;
        }
        let max = |values: &mut dyn Iterator<Item = f64>| values.fold(0.0, f64::max);
        match tag(node) {
            "Notes" => max(&mut children(node, "Note")
                .map(|n| finite(n, "time").unwrap_or(0.0) + finite(n, "duration").unwrap_or(0.0))),
            "Audio" => finite(node, "duration").unwrap_or(0.0),
            "Warps" => max(&mut children(node, "Warp").filter_map(|w| finite(w, "time"))),
            "Clips" => max(&mut children(node, "Clip")
                .map(|c| finite(c, "time").unwrap_or(0.0) + finite(c, "duration").unwrap_or(0.0))),
            "Lanes" => max(&mut node
                .children()
                .filter(Node::is_element)
                .map(|c| self.extent(c, depth + 1))),
            _ => 0.0,
        }
    }

    fn advance(&self, body: &mut Body, by: f64, at: f64) {
        match body {
            Body::Notes(notes) => {
                notes.iter_mut().for_each(|n| n.start -= by);
                notes.retain(|n| n.start > -EPS);
            }
            Body::Audio { offset, warp, .. } => match warp {
                Some((warp, markers)) => {
                    let map = WarpMap::new(*warp, markers, self.project.sample_rate);
                    *offset = map.frame(map.tick(*offset) + by);
                }
                None => *offset += self.seconds(at, by) * f64::from(self.project.sample_rate),
            },
        }
    }

    fn trim(&self, piece: Piece, end: f64, at: f64) -> Vec<Piece> {
        let stop = (piece.start + piece.len).min(end);
        let start = piece.start.max(0.0);
        if stop - start < EPS {
            return Vec::new();
        }
        let cut = start - piece.start;
        let mut out = Vec::new();
        let mut rest = piece;
        rest.fade_out = (rest.fade_out - (rest.start + rest.len - stop)).max(0.0);
        rest.len = stop - start;
        rest.start = start;
        if cut > 0.0 {
            rest.fade_in = (rest.fade_in - cut).max(0.0);
            let phase = rest.looped.map_or(cut, |l| cut % l);
            match rest.looped {
                Some(l) if phase > EPS && l - phase > EPS => {
                    let mut head = rest.clone();
                    head.looped = None;
                    head.len = (l - phase).min(rest.len);
                    self.advance(&mut head.body, phase, at + start);
                    rest.start += head.len;
                    rest.len -= head.len;
                    rest.fade_in = 0.0;
                    if rest.len > EPS {
                        head.fade_out = 0.0;
                    }
                    out.push(head);
                }
                Some(_) => {}
                None => self.advance(&mut rest.body, cut, at + start),
            }
        }
        if rest.looped.is_some_and(|l| rest.len <= l + EPS) {
            rest.looped = None;
        }
        if rest.len > EPS {
            out.push(rest);
        }
        out
    }

    fn content(
        &mut self,
        node: Node<'a, 'i>,
        unit: Unit,
        from: f64,
        len: f64,
        at: f64,
        depth: usize,
    ) -> Vec<Piece> {
        if depth > MAX_DEPTH || len < EPS || !self.spend() {
            return Vec::new();
        }
        let outer = unit;
        let unit = unit_of(node, "timeUnit", outer);
        let from = if unit == outer {
            from
        } else {
            self.in_unit(at, self.span(at, from, outer), unit)
        };
        match tag(node) {
            "Notes" => {
                let mut notes = Vec::new();
                for note in children(node, "Note") {
                    let (Some(time), Some(duration), Some(key)) = (
                        finite(note, "time"),
                        finite(note, "duration"),
                        finite(note, "key"),
                    ) else {
                        self.skip("damaged note");
                        continue;
                    };
                    let start = self.span(at, time - from, unit);
                    if start < -EPS || start >= len - EPS || !(0.0..=127.0).contains(&key) {
                        continue;
                    }
                    let end = self.span(at, time - from + duration, unit);
                    let velocity = finite(note, "vel").unwrap_or(0.8);
                    notes.push(NoteAt {
                        start,
                        length: end - start,
                        pitch: key as u8,
                        velocity: (velocity * 127.0).round().clamp(1.0, 127.0) as u8,
                    });
                }
                vec![Piece::new(0.0, len, Body::Notes(notes))]
            }
            "Audio" => {
                let Some(file) = self.audio_file(node) else {
                    return Vec::new();
                };
                let seconds = match unit {
                    Unit::Seconds => from,
                    Unit::Beats => self.seconds(at, self.span(at, from, unit)),
                };
                let lead = self.span(at, (-seconds).max(0.0), Unit::Seconds);
                if lead >= len {
                    return Vec::new();
                }
                let offset = seconds.max(0.0) * f64::from(self.project.sample_rate);
                vec![Piece::new(
                    lead,
                    len - lead,
                    Body::Audio {
                        file,
                        offset,
                        warp: None,
                        gain: 1.0,
                    },
                )]
            }
            "Warps" => self.warps(node, unit, from, len, at),
            "Clips" => {
                let mut out = Vec::new();
                for clip in children(node, "Clip") {
                    let Some(time) = finite(clip, "time") else {
                        continue;
                    };
                    let start = self.span(at, time - from, unit);
                    if start >= len {
                        continue;
                    }
                    for mut piece in self.clip(clip, unit, at + start, depth + 1) {
                        piece.start += start;
                        out.extend(self.trim(piece, len, at));
                    }
                }
                out
            }
            "Lanes" => {
                let mut out = Vec::new();
                let mut gain = 1.0;
                for lane in node.children().filter(Node::is_element) {
                    if tag(lane) == "Points" {
                        match self.fixed_gain(lane) {
                            Some(value) => gain *= value,
                            None => self.skip("automation inside a clip"),
                        }
                    } else {
                        out.extend(self.content(lane, unit, from, len, at, depth + 1));
                    }
                }
                for piece in &mut out {
                    if let Body::Audio { gain: own, .. } = &mut piece.body {
                        *own *= gain;
                    }
                }
                out
            }
            "Points" => {
                self.skip("automation inside a clip");
                Vec::new()
            }
            other => {
                self.skip(format!("{other} content"));
                Vec::new()
            }
        }
    }

    fn fixed_gain(&self, points: Node) -> Option<f64> {
        let target = child(points, "Target")?;
        if target.attribute("expression") != Some("gain") {
            return None;
        }
        let mut values = children(points, "RealPoint").filter_map(|p| num(p, "value"));
        let first = values.next()?;
        if values.any(|v| (v - first).abs() > 1e-6) {
            return None;
        }
        Some(match points.attribute("unit") {
            Some("decibel") => 10f64.powf(first / 20.0),
            _ => first,
        })
    }

    fn warps(
        &mut self,
        node: Node<'a, 'i>,
        unit: Unit,
        from: f64,
        len: f64,
        at: f64,
    ) -> Vec<Piece> {
        let Some(audio) = child(node, "Audio") else {
            self.skip("warped content that is not audio");
            return Vec::new();
        };
        let Some(file) = self.audio_file(audio) else {
            return Vec::new();
        };
        let rate = f64::from(self.project.sample_rate);
        let content = unit_of(node, "contentTimeUnit", Unit::Seconds);
        let position = |value: f64| match unit {
            Unit::Beats => value * PPQ as f64,
            Unit::Seconds => {
                value * self.timeline.bpm_at_tick(at.max(0.0) as u64) / 60.0 * PPQ as f64
            }
        };
        let points: Vec<(f64, f64)> = children(node, "Warp")
            .filter_map(|w| {
                let time = finite(w, "contentTime")?;
                let seconds = match content {
                    Unit::Seconds => time,
                    Unit::Beats => time * 60.0 / self.timeline.bpm,
                };
                Some((position(finite(w, "time")?), seconds * rate))
            })
            .collect();
        let origin = position(from);
        let Some((bpm, markers, shift)) = warp_from(&points, self.project.sample_rate) else {
            self.skip("warp markers that cannot be used");
            let offset = (origin / PPQ as f64 * 60.0 / self.timeline.bpm * rate).max(0.0);
            return vec![Piece::new(
                0.0,
                len,
                Body::Audio {
                    file,
                    offset,
                    warp: None,
                    gain: 1.0,
                },
            )];
        };
        let algorithm = audio
            .attribute("algorithm")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mode = if algorithm.contains("repitch") {
            WarpMode::Repitch
        } else if algorithm.contains("beat") || algorithm.contains("slice") {
            WarpMode::Beats
        } else {
            WarpMode::Stretch
        };
        let warp = Warp { bpm, mode };
        let map = WarpMap::new(warp, &markers, self.project.sample_rate);
        let origin = origin - shift;
        let lead = (-origin).max(0.0);
        if lead >= len {
            return Vec::new();
        }
        let natural = !self.ours
            && markers.is_empty()
            && self.project.tempo_changes.is_empty()
            && (bpm / self.project.tempo_bpm - 1.0).abs() < 1e-5;
        vec![Piece::new(
            lead,
            len - lead,
            Body::Audio {
                file,
                offset: map.frame(origin.max(0.0)),
                warp: (!natural).then_some((warp, markers)),
                gain: 1.0,
            },
        )]
    }

    fn source(&self, clip: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
        clip.children()
            .find(|c| c.is_element() && TIMELINES.contains(&tag(*c)))
            .or_else(|| self.ids.get(clip.attribute("reference")?).copied())
    }

    fn window(&self, clip: Node<'a, 'i>, unit: Unit, at: f64) -> Option<ClipWindow<'a, 'i>> {
        let node = self.source(clip)?;
        let content = unit_of(clip, "contentTimeUnit", unit_of(node, "timeUnit", unit));
        let start = finite(clip, "playStart").unwrap_or(0.0);
        let looped = match (finite(clip, "loopStart"), finite(clip, "loopEnd")) {
            (from, Some(to)) if to > from.unwrap_or(0.0) => Some((from.unwrap_or(0.0), to)),
            _ => None,
        };
        let len = match (finite(clip, "duration"), finite(clip, "playStop")) {
            (Some(duration), _) => self.span(at, duration, unit),
            (None, Some(stop)) => self.span(at, stop - start, content),
            (None, None) => self.span(at, self.extent(node, 0) - start, content),
        };
        Some(ClipWindow {
            node,
            unit: content,
            start,
            looped,
            len,
        })
    }

    fn clip(&mut self, clip: Node<'a, 'i>, unit: Unit, at: f64, depth: usize) -> Vec<Piece> {
        if depth > MAX_DEPTH || !self.spend() {
            return Vec::new();
        }
        let Some(w) = self.window(clip, unit, at) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match w.looped {
            Some((from, to)) if w.start < to => {
                let mut done = 0.0;
                if (w.start - from).abs() > 1e-6 {
                    let intro = self.span(at, to - w.start, w.unit).min(w.len);
                    out = self.content(w.node, w.unit, w.start, intro, at, depth + 1);
                    done = intro;
                }
                let rest = w.len - done;
                let length = self.span(at + done, to - from, w.unit);
                if rest <= length + EPS {
                    let tail = self.content(w.node, w.unit, from, rest, at + done, depth + 1);
                    out.extend(tail.into_iter().map(|p| shifted(p, done)));
                } else if length > EPS {
                    let pass = self.content(w.node, w.unit, from, length, at + done, depth + 1);
                    match pass.as_slice() {
                        [one]
                            if one.start < EPS
                                && one.looped.is_none()
                                && one.len >= length - EPS =>
                        {
                            let mut one = one.clone();
                            one.start = done;
                            one.len = rest;
                            one.looped = Some(length);
                            out.push(one);
                        }
                        _ => {
                            let passes = (rest / length).ceil() as usize;
                            if passes > MAX_PASSES {
                                self.skip("loop passes over the limit");
                            }
                            for i in 0..passes.min(MAX_PASSES) {
                                if !self.spend() {
                                    break;
                                }
                                let offset = i as f64 * length;
                                for piece in &pass {
                                    let cut =
                                        self.trim(piece.clone(), rest - offset, at + done + offset);
                                    out.extend(cut.into_iter().map(|p| shifted(p, done + offset)));
                                }
                            }
                        }
                    }
                }
            }
            _ => out = self.content(w.node, w.unit, w.start, w.len, at, depth + 1),
        }
        self.dress(clip, unit, at, w.len, &mut out);
        out
    }

    fn dress(&self, clip: Node, unit: Unit, at: f64, len: f64, pieces: &mut [Piece]) {
        let muted = flag(clip, "enable") == Some(false);
        let name = clip.attribute("name").filter(|n| !n.trim().is_empty());
        let fade_unit = unit_of(clip, "fadeTimeUnit", unit);
        let fade = |attr: &str| {
            finite(clip, attr).map_or(0.0, |v| self.span(at, v.abs(), fade_unit).max(0.0))
        };
        let (fade_in, fade_out) = (fade("fadeInTime"), fade("fadeOutTime"));
        for piece in pieces {
            piece.muted |= muted;
            if let Some(name) = name {
                piece.name = Some(name.to_owned());
            }
            if piece.start < EPS && fade_in > 0.0 {
                piece.fade_in = fade_in;
            }
            if piece.start + piece.len > len - EPS && fade_out > 0.0 {
                piece.fade_out = fade_out;
            }
        }
    }

    fn region(&mut self, piece: Piece, start: f64, fallback: &str) -> Option<Region> {
        let start_tick = start.max(0.0).round() as u64;
        let length_tick = ((start + piece.len).round() as u64)
            .saturating_sub(start_tick)
            .max(1);
        let loop_ticks = piece
            .looped
            .map(|l| (l.round() as u64).max(1))
            .filter(|l| *l < length_tick);
        let mut warp = None;
        let mut warp_markers = Vec::new();
        let mut file_name = None;
        let content = match piece.body {
            Body::Notes(notes) => {
                let limit = piece.looped.unwrap_or(piece.len);
                let mut notes: Vec<Note> = notes
                    .into_iter()
                    .filter(|n| n.start < limit - EPS)
                    .map(|n| Note {
                        pitch: n.pitch.min(127),
                        velocity: n.velocity,
                        start_tick: n.start.max(0.0).round() as u64,
                        length_tick: (n.length.round() as u64).max(1),
                        chance: FULL_CHANCE,
                    })
                    .collect();
                notes.sort_by_key(|n| (n.start_tick, n.pitch));
                RegionContent::Midi { notes }
            }
            Body::Audio {
                file,
                offset,
                warp: warped,
                gain,
            } => {
                if let Some((w, m)) = warped {
                    warp = Some(w);
                    warp_markers = m;
                }
                file_name = self
                    .media
                    .iter()
                    .find(|m| m.file == file)
                    .map(|m| m.name.clone());
                RegionContent::Audio {
                    file_id: file,
                    offset_frames: offset.max(0.0).round() as u64,
                    gain_db: ((20.0 * gain.max(1e-6).log10()) as f32)
                        .clamp(MIN_GAIN_DB, MAX_GAIN_DB),
                }
            }
        };
        self.regions += 1;
        if self.regions > MAX_REGIONS {
            self.skip("clip over the limit");
            return None;
        }
        let fade_in_tick = (piece.fade_in.round() as u64).min(length_tick);
        let fade_out_tick = (piece.fade_out.round() as u64).min(length_tick - fade_in_tick);
        Some(Region {
            id: self.project.alloc_id(),
            name: piece
                .name
                .or(file_name)
                .unwrap_or_else(|| fallback.to_owned()),
            start_tick,
            length_tick,
            muted: piece.muted,
            fade_in_tick,
            fade_out_tick,
            content,
            loop_ticks,
            warp,
            fade_in_curve: 0.0,
            fade_out_curve: 0.0,
            warp_markers,
            envelopes: Default::default(),
            groove: None,
        })
    }

    fn home(&mut self, track: Id, kind: TrackKind) -> Option<Id> {
        let own = self.project.track(track)?;
        if own.kind == kind {
            return Some(track);
        }
        let key = (track, kind == TrackKind::Audio);
        if let Some(id) = self.companions.get(&key) {
            return Some(*id);
        }
        let own = own.clone();
        let id = edit::add_track(&mut self.project, kind);
        let mut added = self.project.tracks.pop()?;
        let word = if kind == TrackKind::Audio {
            "Audio"
        } else {
            "MIDI"
        };
        added.name = format!("{} {word}", own.name);
        added.color = own.color;
        added.strip.volume_db = own.strip.volume_db;
        added.strip.pan = own.strip.pan;
        added.strip.sends = own.strip.sends.clone();
        added.mute = own.mute;
        added.group = if own.kind == TrackKind::Group {
            added.strip = Default::default();
            Some(own.id)
        } else {
            own.group
        };
        let index = self.project.tracks.iter().position(|t| t.id == track)?;
        self.project.tracks.insert(index + 1, added);
        self.companions.insert(key, id);
        self.skip("mixed audio and MIDI track (split in two)");
        Some(id)
    }

    fn lay(&mut self, track: Option<&str>, pieces: Vec<Piece>, at: f64) {
        if pieces.is_empty() {
            return;
        }
        let Some(Place::Track(track)) = track.and_then(|t| self.places.get(t).copied()) else {
            self.skip("clip without a usable track");
            return;
        };
        for piece in pieces {
            let Some(id) = self.home(track, piece.kind()) else {
                continue;
            };
            let start = at + piece.start;
            if start + piece.len < EPS {
                continue;
            }
            if let Some(region) = self.region(piece, start, "Clip")
                && let Some(t) = self.project.track_mut(id)
            {
                t.regions.push(region);
            }
        }
    }

    fn walk(&mut self, node: Node<'a, 'i>, unit: Unit, track: Option<&'a str>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let unit = unit_of(node, "timeUnit", unit);
        let track = node.attribute("track").or(track);
        match tag(node) {
            "Lanes" => {
                for lane in node.children().filter(Node::is_element) {
                    self.walk(lane, unit, track, depth + 1);
                }
            }
            "Clips" => {
                for clip in children(node, "Clip") {
                    let Some(time) = finite(clip, "time") else {
                        self.skip("damaged clip");
                        continue;
                    };
                    let at = self.span(0.0, time, unit);
                    let pieces = self.clip(clip, unit, at, 0);
                    self.lay(track, pieces, at);
                }
            }
            "Points" => self.points(node, unit),
            "Markers" | "markers" => self.markers(node, unit),
            "Notes" | "Audio" | "Warps" => {
                let len = self.span(0.0, self.extent(node, 0), unit);
                let pieces = self.content(node, unit, 0.0, len, 0.0, 0);
                self.lay(track, pieces, 0.0);
            }
            other => self.skip(format!("{other} lane")),
        }
    }

    fn markers(&mut self, node: Node<'a, 'i>, unit: Unit) {
        let unit = unit_of(node, "timeUnit", unit);
        for marker in children(node, "Marker") {
            if let Some(time) = finite(marker, "time") {
                let tick = self.span(0.0, time, unit).max(0.0).round() as u64;
                let id = self.project.alloc_id();
                self.project.markers.push(Marker {
                    id,
                    tick,
                    name: marker.attribute("name").unwrap_or("Marker").to_owned(),
                });
            }
        }
        self.project.markers.sort_by_key(|m| m.tick);
    }

    fn points(&mut self, node: Node<'a, 'i>, unit: Unit) {
        let target = child(node, "Target")
            .and_then(|t| t.attribute("parameter"))
            .and_then(|id| Some((self.targets.get(id)?.clone(), self.ids.get(id).copied())));
        let Some((target, parameter)) = target else {
            if node.children().filter(Node::is_element).count() > 1 {
                self.skip("automation of an unsupported setting");
            }
            return;
        };
        let value_unit = node
            .attribute("unit")
            .or(parameter.and_then(|p| p.attribute("unit")));
        let convert = |value: f64| -> f32 {
            match &target {
                Target::Fader(_, AutomationParam::Pan) => pan_in(value, value_unit),
                Target::Fader(..) => level_db(value, value_unit),
                Target::Device { range, native, .. } => match native {
                    Some((effect, conv)) => {
                        let Target::Device { param, .. } = &target else {
                            return 0.0;
                        };
                        effect
                            .params()
                            .get(*param as usize)
                            .map_or(0.0, |info| info.to_normal(conv.back(value)))
                    }
                    None => (((value - range.0) / (range.1 - range.0)) as f32).clamp(0.0, 1.0),
                },
            }
        };
        let mut raw: Vec<(f64, f32, bool)> = children(node, "RealPoint")
            .filter_map(|p| {
                Some((
                    self.span(0.0, finite(p, "time")?, unit).max(0.0),
                    convert(num(p, "value")?),
                    p.attribute("interpolation") == Some("hold"),
                ))
            })
            .collect();
        raw.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut points: Vec<AutomationPoint> = Vec::with_capacity(raw.len());
        let mut push = |tick: u64, value: f32| {
            points.push(AutomationPoint {
                tick: points.last().map_or(tick, |l| tick.max(l.tick + 1)),
                value,
                curve: 0.0,
            });
        };
        let mut held: Option<(u64, f32)> = None;
        for (tick, value, hold) in raw {
            let tick = tick.round() as u64;
            if let Some((from, old)) = held
                && old != value
                && tick > from + 1
            {
                push(tick - 1, old);
            }
            push(tick, value);
            held = hold.then_some((tick, value));
        }
        if points.is_empty() {
            return;
        }
        let (track, param) = match target {
            Target::Fader(track, param) => (track, param),
            Target::Device {
                track, slot, param, ..
            } => (track, AutomationParam::Device(slot, param)),
        };
        if let Some(t) = self.project.track_mut(track) {
            *t.automation.lane_mut(param) = points;
        }
    }

    fn scenes(&mut self, node: Node<'a, 'i>) {
        let scenes: Vec<Node> = children(node, "Scene").collect();
        if scenes.is_empty() {
            return;
        }
        if scenes.len() > MAX_SCENES {
            self.skip("scene over the limit");
        }
        self.project.scenes = scenes
            .iter()
            .take(MAX_SCENES)
            .enumerate()
            .map(|(i, scene)| Scene {
                name: scene
                    .attribute("name")
                    .filter(|n| !n.is_empty())
                    .map_or_else(|| (i + 1).to_string(), str::to_owned),
            })
            .collect();
        for (index, scene) in scenes.into_iter().take(MAX_SCENES).enumerate() {
            self.slots(scene, Unit::Beats, None, index, 0);
        }
    }

    fn slots(
        &mut self,
        node: Node<'a, 'i>,
        unit: Unit,
        track: Option<&'a str>,
        scene: usize,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for item in node.children().filter(Node::is_element) {
            let unit = unit_of(item, "timeUnit", unit);
            let track = item.attribute("track").or(track);
            if tag(item) == "Lanes" {
                self.slots(item, unit, track, scene, depth + 1);
                continue;
            }
            if tag(item) != "ClipSlot" {
                continue;
            }
            let place = track.and_then(|t| self.places.get(t).copied());
            if flag(item, "hasStop") == Some(false)
                && let Some(Place::Track(id)) = place
                && let Some(t) = self.project.track_mut(id)
                && !t.no_stop.contains(&scene)
            {
                t.no_stop.push(scene);
            }
            if let Some(clip) = child(item, "Clip") {
                match place {
                    Some(Place::Track(id)) => self.session_clip(clip, unit, id, scene),
                    _ => self.skip("clip without a usable track"),
                }
            }
        }
    }

    fn session_clip(&mut self, clip: Node<'a, 'i>, unit: Unit, track: Id, scene: usize) {
        let Some(w) = self.window(clip, unit, 0.0) else {
            return;
        };
        let (start, len) = match w.looped {
            Some((from, to)) => (from, self.span(0.0, to - from, w.unit)),
            None => (w.start, w.len),
        };
        let mut pieces = self.content(w.node, w.unit, start, len, 0.0, 0);
        self.dress(clip, unit, 0.0, len, &mut pieces);
        let mut pieces = pieces.into_iter();
        let Some(mut first) = pieces.next() else {
            return;
        };
        for mut other in pieces {
            let (from, end) = (other.start, other.start + other.len);
            match (&mut first.body, &mut other.body) {
                (Body::Notes(all), Body::Notes(more))
                    if first.looped.is_none() && other.looped.is_none() =>
                {
                    let base = first.start;
                    all.extend(more.drain(..).map(|mut n| {
                        n.start += from - base;
                        n
                    }));
                    first.len = first.len.max(end - base);
                }
                _ => self.skip("extra part of a Clip Grid clip"),
            }
        }
        if let Body::Notes(notes) = &mut first.body {
            notes.iter_mut().for_each(|n| n.start += first.start);
            first.len = len;
        } else if first.start > EPS {
            self.skip("gap at the start of a Clip Grid clip");
        }
        let Some(id) = self.home(track, first.kind()) else {
            return;
        };
        let Some(region) = self.region(first, 0.0, "Clip") else {
            return;
        };
        if let Some(t) = self.project.track_mut(id) {
            if t.session.len() <= scene {
                t.session.resize(scene + 1, None);
            }
            t.session[scene] = Some(SessionClip {
                region,
                looping: w.looped.is_some(),
                launch: Default::default(),
                follow: Default::default(),
                legato: false,
                quantize: None,
            });
        }
    }
}

struct ClipWindow<'a, 'i> {
    node: Node<'a, 'i>,
    unit: Unit,
    start: f64,
    looped: Option<(f64, f64)>,
    len: f64,
}

fn shifted(mut piece: Piece, by: f64) -> Piece {
    piece.start += by;
    piece
}

fn with_notes<'a>(root: Node<'a, '_>) -> HashSet<&'a str> {
    root.descendants()
        .filter(|n| tag(*n) == "Notes")
        .filter_map(|n| n.ancestors().find_map(|a| a.attribute("track")))
        .collect()
}

fn title<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<String> {
    let data = read_entry(zip, METADATA_XML, 1 << 20).ok()?;
    let text = String::from_utf8(data).ok()?;
    let doc = Document::parse(text.trim_start_matches('\u{FEFF}')).ok()?;
    let title = child(doc.root_element(), "Title")?.text()?.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

pub fn import<R: Read + Seek>(
    file: R,
    base: Option<PathBuf>,
    palette: &[[u8; 3]],
    rate: u32,
    known: &dyn Fn(&str) -> Option<String>,
) -> Result<Imported, String> {
    let mut zip = ZipArchive::new(file).map_err(|e| format!("not a DAWproject file: {e}"))?;
    let data = read_entry(&mut zip, PROJECT_XML, MAX_XML)?;
    let text = String::from_utf8(data).map_err(|_| format!("{PROJECT_XML} is not UTF-8"))?;
    let doc = Document::parse(text.trim_start_matches('\u{FEFF}'))
        .map_err(|e| format!("{PROJECT_XML} is damaged: {e}"))?;
    let root = doc.root_element();
    if tag(root) != "Project" {
        return Err(format!("{PROJECT_XML} has no project"));
    }
    let name = title(&mut zip).unwrap_or_else(|| "Imported".to_owned());
    let project = Project::new(name, rate);
    let ids = root
        .descendants()
        .filter_map(|n| Some((n.attribute("id")?, n)))
        .collect();
    let mut reader = Reader {
        zip: &mut zip,
        ids,
        palette,
        base,
        known,
        ours: child(root, "Application").and_then(|a| a.attribute("name")) == Some(APP_NAME),
        timeline: project.timeline(project.sample_rate),
        project,
        files: HashMap::new(),
        media: Vec::new(),
        notes: BTreeMap::new(),
        places: HashMap::new(),
        returns: Vec::new(),
        targets: HashMap::new(),
        companions: HashMap::new(),
        noted: with_notes(root),
        work: 0,
        regions: 0,
    };
    reader.transport(root);
    if let Some(structure) = child(root, "Structure") {
        reader.find_returns(structure, 0);
        reader.tracks(structure, None, 0);
        reader.routing(structure, 0);
    }
    if let Some(arrangement) = child(root, "Arrangement") {
        for node in arrangement.children().filter(Node::is_element) {
            if matches!(tag(node), "Lanes" | "Markers" | "markers") {
                reader.walk(node, Unit::Beats, None, 0);
            }
        }
    }
    if let Some(scenes) = child(root, "Scenes") {
        reader.scenes(scenes);
    }
    reader.finish_companions();
    let Reader {
        mut project,
        media,
        notes,
        ..
    } = reader;
    for track in &mut project.tracks {
        track.regions.sort_by_key(|r| r.start_tick);
    }
    let notes = notes
        .into_iter()
        .map(|(what, count)| match count {
            1 => what,
            n => format!("{what} (x{n})"),
        })
        .collect();
    Ok(Imported {
        project,
        media,
        notes,
    })
}

pub struct Archive<R>(ZipArchive<R>);

impl<R: Read + Seek> Archive<R> {
    pub fn new(file: R) -> Result<Self, String> {
        ZipArchive::new(file)
            .map(Self)
            .map_err(|e| format!("not a DAWproject file: {e}"))
    }

    pub fn extract(&mut self, name: &str, out: &mut impl Write) -> Result<(), String> {
        let mut file = self
            .0
            .by_name(name)
            .map_err(|e| format!("cannot read {name}: {e}"))?;
        std::io::copy(&mut file, out)
            .map(|_| ())
            .map_err(|e| format!("cannot copy {name}: {e}"))
    }
}

pub fn settle(project: &mut Project) -> usize {
    let frames: HashMap<Id, u64> = project
        .audio_files
        .iter()
        .map(|f| (f.id, f.frames))
        .collect();
    let fits = |region: &Region| match region.content {
        RegionContent::Audio {
            file_id,
            offset_frames,
            ..
        } => frames.get(&file_id).is_some_and(|f| offset_frames < *f),
        RegionContent::Midi { .. } => true,
    };
    let mut removed = 0;
    for track in &mut project.tracks {
        let before = track.regions.len();
        track.regions.retain(fits);
        removed += before - track.regions.len();
        for slot in &mut track.session {
            if slot.as_ref().is_some_and(|c| !fits(&c.region)) {
                *slot = None;
                removed += 1;
            }
        }
    }
    removed
}
