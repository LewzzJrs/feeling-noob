use super::editor::HostWindow;
use super::{ClassInfo, ParameterInfo, PluginError, Transport};
use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiSize, HostGui, HostGuiImpl, PluginGui, Window,
};
use clack_extensions::latency::PluginLatency;
use clack_extensions::note_ports::{NoteDialect, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamInfoBuffer,
    ParamInfoFlags, ParamRescanFlags, PluginParams,
};
use clack_extensions::state::{HostState, HostStateImpl, PluginState};
use clack_host::events::event_types::{
    MidiEvent, NoteOffEvent, NoteOnEvent, ParamGestureBeginEvent, ParamGestureEndEvent,
    ParamValueEvent, TransportEvent, TransportFlags,
};
use clack_host::events::io::{OutputEventBuffer, TryPushError};
use clack_host::events::{EventFlags, Match};
use clack_host::prelude::*;
use clack_host::utils::{BeatTime, SecondsTime};
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;

const CLASS_PREFIX: &str = "clap:";
const MAX_NOTES: usize = 512;
const MAX_PARAM_CHANGES: usize = 512;

#[derive(Default)]
pub(super) struct HostFlags {
    callback: AtomicBool,
    edited: AtomicBool,
    closed: AtomicBool,
    window: AtomicIsize,
}

pub(super) struct ClapShared(Arc<HostFlags>);

impl SharedHandler<'_> for ClapShared {
    fn request_restart(&self) {}

    fn request_process(&self) {}

    fn request_callback(&self) {
        self.0.callback.store(true, Ordering::Release);
    }
}

impl HostParamsImplShared for ClapShared {
    fn request_flush(&self) {}
}

impl HostGuiImpl for ClapShared {
    fn resize_hints_changed(&self) {}

    fn request_resize(&self, size: GuiSize) -> Result<(), HostError> {
        let hwnd = self.0.window.load(Ordering::Acquire) as HWND;
        if hwnd.is_null() {
            return Err(HostError::Message("the editor window is not open"));
        }
        HostWindow::resize_handle(hwnd, size.width as i32, size.height as i32);
        Ok(())
    }

    fn request_show(&self) -> Result<(), HostError> {
        Err(HostError::Message("only the host opens editors"))
    }

    fn request_hide(&self) -> Result<(), HostError> {
        self.0.closed.store(true, Ordering::Release);
        Ok(())
    }

    fn closed(&self, _was_destroyed: bool) {
        self.0.closed.store(true, Ordering::Release);
    }
}

pub(super) struct ClapMain(Arc<HostFlags>);

impl MainThreadHandler<'_> for ClapMain {}

impl HostStateImpl for ClapMain {
    fn mark_dirty(&self) {
        self.0.edited.store(true, Ordering::Release);
    }
}

impl HostParamsImplMainThread for ClapMain {
    fn rescan(&self, flags: ParamRescanFlags) {
        if flags.contains(ParamRescanFlags::VALUES) {
            self.0.edited.store(true, Ordering::Release);
        }
    }

    fn clear(&self, _param_id: ClapId, _flags: ParamClearFlags) {}
}

pub(super) struct ClapHost;

impl HostHandlers for ClapHost {
    type Shared<'a> = ClapShared;
    type MainThread<'a> = ClapMain;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder
            .register::<HostParams>()
            .register::<HostState>()
            .register::<HostGui>();
    }
}

fn text(value: Option<&CStr>) -> String {
    value.map_or_else(String::new, |t| t.to_string_lossy().into_owned())
}

pub(super) fn load(path: &Path) -> Result<PluginEntry, PluginError> {
    unsafe { PluginEntry::load(path) }.map_err(|e| PluginError::Load(e.to_string()))
}

pub(super) fn classes(entry: &PluginEntry) -> Vec<ClassInfo> {
    let Some(factory) = entry.get_plugin_factory() else {
        return Vec::new();
    };
    factory
        .plugin_descriptors()
        .filter_map(|d| {
            let id = d.id()?.to_str().ok()?;
            let features: Vec<String> = d
                .features()
                .map(|f| f.to_string_lossy().into_owned())
                .collect();
            Some(ClassInfo {
                class_id: format!("{CLASS_PREFIX}{id}"),
                name: text(d.name()),
                sub_categories: features.join("|"),
                vendor: text(d.vendor()),
            })
        })
        .collect()
}

type Instance = Rc<RefCell<PluginInstance<ClapHost>>>;

#[derive(Debug, Clone, Copy)]
struct Range {
    id: u32,
    min: f64,
    max: f64,
    stepped: bool,
}

impl Range {
    fn plain(&self, normal: f64) -> f64 {
        let value = self.min + (self.max - self.min) * normal.clamp(0.0, 1.0);
        if self.stepped { value.round() } else { value }
    }

    fn normal(&self, plain: f64) -> f64 {
        if self.max > self.min {
            ((plain - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

fn read_parameters(instance: &mut PluginInstance<ClapHost>) -> (Vec<ParameterInfo>, Vec<Range>) {
    let handle = instance.plugin_handle();
    let Some(params) = handle.get_extension::<PluginParams>() else {
        return (Vec::new(), Vec::new());
    };
    let mut infos = Vec::new();
    let mut ranges = Vec::new();
    let mut buffer = ParamInfoBuffer::new();
    for index in 0..params.count(&handle) {
        let Some(info) = params.get_info(&handle, index, &mut buffer) else {
            continue;
        };
        let range = Range {
            id: info.id.get(),
            min: info.min_value,
            max: info.max_value,
            stepped: info.flags.contains(ParamInfoFlags::IS_STEPPED),
        };
        ranges.push(range);
        let blocked = ParamInfoFlags::IS_HIDDEN | ParamInfoFlags::IS_READONLY;
        if info.flags.contains(ParamInfoFlags::IS_AUTOMATABLE) && !info.flags.intersects(blocked) {
            infos.push(ParameterInfo {
                id: range.id,
                name: String::from_utf8_lossy(info.name).into_owned(),
                default: range.normal(info.default_value),
            });
        }
    }
    ranges.sort_by_key(|r| r.id);
    (infos, ranges)
}

fn port_channels(instance: &mut PluginInstance<ClapHost>, input: bool) -> Vec<usize> {
    let handle = instance.plugin_handle();
    let Some(ports) = handle.get_extension::<PluginAudioPorts>() else {
        return Vec::new();
    };
    let mut buffer = AudioPortInfoBuffer::new();
    (0..ports.count(&handle, input))
        .map(|index| {
            ports
                .get(&handle, index, input, &mut buffer)
                .map_or(0, |info| info.channel_count as usize)
        })
        .collect()
}

fn wants_midi(instance: &mut PluginInstance<ClapHost>) -> bool {
    let handle = instance.plugin_handle();
    let Some(ports) = handle.get_extension::<PluginNotePorts>() else {
        return false;
    };
    let mut buffer = NotePortInfoBuffer::new();
    ports
        .get(&handle, 0, true, &mut buffer)
        .is_some_and(|info| {
            !info.supported_dialects.supports(NoteDialect::Clap)
                && info.supported_dialects.supports(NoteDialect::Midi)
        })
}

type Ports = Vec<Vec<Vec<f32>>>;

fn buffers(channels: &[usize], max_block: usize) -> (Ports, AudioPorts) {
    let ports = channels
        .iter()
        .map(|&count| vec![vec![0.0; max_block]; count])
        .collect();
    (
        ports,
        AudioPorts::with_capacity(channels.iter().sum(), channels.len()),
    )
}

pub(super) struct ClapPlugin {
    instance: Instance,
    flags: Arc<HostFlags>,
    ranges: Vec<Range>,
    parameters: Vec<ParameterInfo>,
    pub latency: u32,
    pub sidechain: bool,
}

pub(super) fn instantiate(
    entry: &PluginEntry,
    info: &ClassInfo,
    sample_rate: f64,
    max_block: usize,
    state: Option<&[u8]>,
) -> Result<(ClapPlugin, ClapProcessor), PluginError> {
    let id = info
        .class_id
        .strip_prefix(CLASS_PREFIX)
        .and_then(|id| CString::new(id).ok())
        .ok_or(PluginError::Create("instance"))?;
    let host = HostInfo::new(
        "feeling-noob",
        "feeling-noob",
        "",
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|_| PluginError::Setup("the host information"))?;
    let flags = Arc::new(HostFlags::default());
    let (shared, main) = (Arc::clone(&flags), Arc::clone(&flags));
    let mut instance = PluginInstance::<ClapHost>::new(
        move |_| ClapShared(shared),
        move |_| ClapMain(main),
        entry,
        &id,
        &host,
    )
    .map_err(|_| PluginError::Create("instance"))?;
    if let Some(mut bytes) = state {
        let handle = instance.plugin_handle();
        if let Some(extension) = handle.get_extension::<PluginState>() {
            extension
                .load(&handle, &mut bytes)
                .map_err(|_| PluginError::State("restored"))?;
        }
    }
    let input_channels = port_channels(&mut instance, true);
    let output_channels = port_channels(&mut instance, false);
    if output_channels.first().is_none_or(|&count| count == 0) {
        return Err(PluginError::Setup("to provide an audio output"));
    }
    let midi = wants_midi(&mut instance);
    let (parameters, ranges) = read_parameters(&mut instance);
    let processor = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate,
                min_frames_count: 1,
                max_frames_count: max_block as u32,
            },
        )
        .map_err(|_| PluginError::Setup("the sample rate or block size"))?;
    let latency = {
        let handle = instance.plugin_handle();
        handle
            .get_extension::<PluginLatency>()
            .map_or(0, |l| l.get(&handle))
    };
    let (inputs, input_ports) = buffers(&input_channels, max_block);
    let (outputs, output_ports) = buffers(&output_channels, max_block);
    let processor = ClapProcessor {
        processor: processor.into(),
        flags: Arc::clone(&flags),
        inputs,
        outputs,
        input_ports,
        output_ports,
        notes: RefCell::new(Vec::with_capacity(MAX_NOTES)),
        changes: Vec::with_capacity(MAX_PARAM_CHANGES),
        events: EventBuffer::with_capacity(MAX_NOTES + MAX_PARAM_CHANGES),
        ranges: ranges.clone(),
        midi,
        steady: 0,
        sample_rate,
        max_block,
        keyed: false,
    };
    let plugin = ClapPlugin {
        instance: Rc::new(RefCell::new(instance)),
        flags,
        ranges,
        parameters,
        latency,
        sidechain: input_channels.get(1).is_some_and(|&count| count > 0),
    };
    plugin.idle();
    Ok((plugin, processor))
}

impl ClapPlugin {
    pub fn parameters(&self) -> Vec<ParameterInfo> {
        self.parameters.clone()
    }

    pub fn normalized(&self, id: u32) -> Option<f64> {
        let range = self.ranges.iter().find(|r| r.id == id)?;
        let mut instance = self.instance.try_borrow_mut().ok()?;
        let handle = instance.plugin_handle();
        let params = handle.get_extension::<PluginParams>()?;
        let value = params.get_value(&handle, ClapId::from_raw(id)?)?;
        Some(range.normal(value))
    }

    pub fn state(&self) -> Result<Vec<u8>, PluginError> {
        let mut instance = self
            .instance
            .try_borrow_mut()
            .map_err(|_| PluginError::State("saved"))?;
        let handle = instance.plugin_handle();
        let mut bytes = Vec::new();
        if let Some(extension) = handle.get_extension::<PluginState>() {
            extension
                .save(&handle, &mut bytes)
                .map_err(|_| PluginError::State("saved"))?;
        }
        Ok(bytes)
    }

    pub fn take_edited(&self) -> bool {
        self.flags.edited.swap(false, Ordering::AcqRel)
    }

    pub fn idle(&self) {
        if self.flags.callback.swap(false, Ordering::AcqRel) {
            match self.instance.try_borrow_mut() {
                Ok(mut instance) => instance.call_on_main_thread_callback(),
                Err(_) => self.flags.callback.store(true, Ordering::Release),
            }
        }
    }

    pub fn open_editor(&self, title: &str) -> Result<(ClapView, Option<HostWindow>), PluginError> {
        let mut instance = self
            .instance
            .try_borrow_mut()
            .map_err(|_| PluginError::Editor("the plugin is busy"))?;
        let handle = instance.plugin_handle();
        let gui = handle
            .get_extension::<PluginGui>()
            .ok_or(PluginError::Editor("the plugin has no editor"))?;
        let api = |is_floating| GuiConfiguration {
            api_type: GuiApiType::WIN32,
            is_floating,
        };
        let floating = if gui.is_api_supported(&handle, api(false)) {
            false
        } else if gui.is_api_supported(&handle, api(true)) {
            true
        } else {
            return Err(PluginError::Editor("Windows editors are not supported"));
        };
        gui.create(&handle, api(floating))
            .map_err(|_| PluginError::Editor("the editor could not open"))?;
        self.flags.closed.store(false, Ordering::Release);
        let view = ClapView {
            instance: Rc::clone(&self.instance),
            gui,
            flags: Arc::clone(&self.flags),
        };
        let opened = if floating {
            if let Ok(title) = CString::new(title) {
                gui.suggest_title(&handle, &title);
            }
            Ok(None)
        } else {
            let scale = f64::from(unsafe { GetDpiForSystem() }) / 96.0;
            let _ = gui.set_scale(&handle, scale);
            let size = gui.get_size(&handle).unwrap_or(GuiSize {
                width: 400,
                height: 300,
            });
            HostWindow::open(title, size.width as i32, size.height as i32).and_then(|window| {
                self.flags
                    .window
                    .store(window.handle() as isize, Ordering::Release);
                let parent = unsafe { Window::from_win32_hwnd(window.handle()) };
                unsafe { gui.set_parent(&handle, parent) }
                    .map_err(|_| PluginError::Editor("the editor could not open"))?;
                Ok(Some(window))
            })
        };
        let window = match opened {
            Ok(window) => window,
            Err(e) => {
                drop(instance);
                drop(view);
                return Err(e);
            }
        };
        let _ = gui.show(&handle);
        if let Some(window) = &window {
            window.focus();
        }
        drop(instance);
        Ok((view, window))
    }
}

pub(super) struct ClapView {
    instance: Instance,
    gui: PluginGui,
    flags: Arc<HostFlags>,
}

impl ClapView {
    pub fn is_closed(&self) -> bool {
        self.flags.closed.load(Ordering::Acquire)
    }

    pub fn show(&self) {
        if let Ok(mut instance) = self.instance.try_borrow_mut() {
            let _ = self.gui.show(&instance.plugin_handle());
        }
    }
}

impl Drop for ClapView {
    fn drop(&mut self) {
        self.flags.window.store(0, Ordering::Release);
        if let Ok(mut instance) = self.instance.try_borrow_mut() {
            self.gui.destroy(&instance.plugin_handle());
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Note {
    offset: u32,
    pitch: u8,
    velocity: u8,
}

struct Sink {
    edited: bool,
}

impl OutputEventBuffer for Sink {
    fn try_push(&mut self, event: &UnknownEvent) -> Result<(), TryPushError> {
        self.edited |= event.as_event::<ParamValueEvent>().is_some()
            || event.as_event::<ParamGestureBeginEvent>().is_some()
            || event.as_event::<ParamGestureEndEvent>().is_some();
        Ok(())
    }
}

pub struct ClapProcessor {
    processor: PluginAudioProcessor<ClapHost>,
    flags: Arc<HostFlags>,
    inputs: Ports,
    outputs: Ports,
    input_ports: AudioPorts,
    output_ports: AudioPorts,
    notes: RefCell<Vec<Note>>,
    changes: Vec<(u32, f64)>,
    events: EventBuffer,
    ranges: Vec<Range>,
    midi: bool,
    steady: u64,
    sample_rate: f64,
    max_block: usize,
    keyed: bool,
}

impl ClapProcessor {
    pub fn max_block(&self) -> usize {
        self.max_block
    }

    pub fn note(&self, offset: usize, pitch: u8, velocity: u8) {
        if let Ok(mut notes) = self.notes.try_borrow_mut()
            && notes.len() < MAX_NOTES
        {
            notes.push(Note {
                offset: offset as u32,
                pitch: pitch.min(127),
                velocity: velocity.min(127),
            });
        }
    }

    pub fn set_param(&mut self, id: u32, value: f64) {
        let Ok(index) = self.ranges.binary_search_by_key(&id, |r| r.id) else {
            return;
        };
        let plain = self.ranges[index].plain(value);
        if let Some(change) = self.changes.iter_mut().find(|c| c.0 == id) {
            change.1 = plain;
        } else if self.changes.len() < MAX_PARAM_CHANGES {
            self.changes.push((id, plain));
        }
    }

    fn collect_events(&mut self, frames: usize) {
        self.events.clear();
        for &(id, value) in &self.changes {
            if let Some(id) = ClapId::from_raw(id) {
                self.events
                    .push(&ParamValueEvent::new(0, id, Pckn::match_all(), value));
            }
        }
        let last = frames.saturating_sub(1) as u32;
        for note in self.notes.get_mut().drain(..) {
            let time = note.offset.min(last);
            if self.midi {
                let status = if note.velocity > 0 { 0x90 } else { 0x80 };
                self.events.push(&MidiEvent::new(
                    time,
                    0,
                    [status, note.pitch, note.velocity],
                ));
                continue;
            }
            let target = Pckn::new(0u16, 0u16, u16::from(note.pitch), Match::All);
            if note.velocity > 0 {
                let velocity = f64::from(note.velocity) / 127.0;
                self.events.push(&NoteOnEvent::new(time, target, velocity));
            } else {
                self.events.push(&NoteOffEvent::new(time, target, 0.0));
            }
        }
        self.events.sort();
    }

    pub fn set_key(&mut self, key: Option<(&[f32], &[f32])>, frames: usize) {
        let frames = frames.min(self.max_block);
        if let Some(port) = self.inputs.get_mut(1) {
            super::fill_key(port, key, frames);
            self.keyed = true;
        }
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], transport: &Transport) {
        let frames = left.len().min(right.len()).min(self.max_block);
        if frames == 0 {
            return;
        }
        self.collect_events(frames);
        let automated = !self.changes.is_empty();
        self.changes.clear();
        let keyed = std::mem::take(&mut self.keyed);
        for (index, port) in self.inputs.iter_mut().enumerate() {
            if index == 1 {
                if !keyed {
                    super::fill_bus(port, left, right, frames);
                }
                continue;
            }
            match port.as_mut_slice() {
                [mono] if index == 0 => {
                    for (i, sample) in mono[..frames].iter_mut().enumerate() {
                        *sample = (left[i] + right[i]) * 0.5;
                    }
                }
                [l, r, rest @ ..] if index == 0 => {
                    l[..frames].copy_from_slice(&left[..frames]);
                    r[..frames].copy_from_slice(&right[..frames]);
                    rest.iter_mut().for_each(|c| c[..frames].fill(0.0));
                }
                channels => channels.iter_mut().for_each(|c| c[..frames].fill(0.0)),
            }
        }
        let event = transport_event(transport, self.sample_rate);
        let Ok(processor) = self.processor.ensure_processing_started() else {
            return;
        };
        let inputs = self
            .input_ports
            .with_input_buffers(self.inputs.iter_mut().map(|port| {
                AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_input_only(
                        port.iter_mut()
                            .map(|c| InputChannel::variable(&mut c[..frames])),
                    ),
                }
            }));
        let mut outputs = self
            .output_ports
            .with_output_buffers(self.outputs.iter_mut().map(|port| AudioPortBuffer {
                latency: 0,
                channels: AudioPortBufferType::f32_output_only(
                    port.iter_mut().map(|c| &mut c[..frames]),
                ),
            }));
        let mut sink = Sink { edited: false };
        let result = processor.process(
            &inputs,
            &mut outputs,
            &InputEvents::from_buffer(&self.events),
            &mut OutputEvents::from_buffer(&mut sink),
            Some(self.steady),
            Some(&event),
        );
        self.steady += frames as u64;
        if sink.edited && !automated {
            self.flags.edited.store(true, Ordering::Release);
        }
        if result.is_err() {
            return;
        }
        match self.outputs.first().map(Vec::as_slice) {
            Some([mono]) => {
                left[..frames].copy_from_slice(&mono[..frames]);
                right[..frames].copy_from_slice(&mono[..frames]);
            }
            Some([l, r, ..]) => {
                left[..frames].copy_from_slice(&l[..frames]);
                right[..frames].copy_from_slice(&r[..frames]);
            }
            _ => {}
        }
    }
}

fn transport_event(transport: &Transport, sample_rate: f64) -> TransportEvent {
    let mut flags = TransportFlags::HAS_TEMPO
        | TransportFlags::HAS_BEATS_TIMELINE
        | TransportFlags::HAS_SECONDS_TIMELINE
        | TransportFlags::HAS_TIME_SIGNATURE;
    if transport.playing {
        flags |= TransportFlags::IS_PLAYING;
    }
    let bar = f64::from(transport.numerator.max(1)) * 4.0 / f64::from(transport.denominator.max(1));
    let number = (transport.quarter_notes / bar).floor();
    TransportEvent {
        header: EventHeader::new_core(0, EventFlags::empty()),
        flags,
        song_pos_beats: BeatTime::from_float(transport.quarter_notes),
        song_pos_seconds: SecondsTime::from_float(transport.position as f64 / sample_rate),
        tempo: transport.tempo,
        tempo_inc: 0.0,
        loop_start_beats: BeatTime::from_int(0),
        loop_end_beats: BeatTime::from_int(0),
        loop_start_seconds: SecondsTime::from_int(0),
        loop_end_seconds: SecondsTime::from_int(0),
        bar_start: BeatTime::from_float(number * bar),
        bar_number: number as i32,
        time_signature_numerator: transport.numerator.clamp(1, 255) as u16,
        time_signature_denominator: transport.denominator.clamp(1, 255) as u16,
    }
}
