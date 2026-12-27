use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
    PluginAudioPortsImpl,
};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiSize, HostGui, PluginGui, PluginGuiImpl, Window,
};
use clack_extensions::note_ports::{
    NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePorts,
    PluginNotePortsImpl,
};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_extensions::state::{HostState, PluginState, PluginStateImpl};
use clack_plugin::events::event_types::{NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use clack_plugin::utils::Cookie;
use std::cell::Cell;
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_CHILD, WS_VISIBLE,
};

const GAIN: u32 = 7;
const MODE: u32 = 3;
const SIZE: GuiSize = GuiSize {
    width: 320,
    height: 120,
};

struct Probe;

struct Shared<'a> {
    host: HostSharedHandle<'a>,
    gain: AtomicU64,
    mode: AtomicU64,
}

impl Shared<'_> {
    fn value(&self, id: u32) -> Option<&AtomicU64> {
        match id {
            GAIN => Some(&self.gain),
            MODE => Some(&self.mode),
            _ => None,
        }
    }

    fn read(&self, events: &InputEvents) {
        for event in events {
            self.apply(event);
        }
    }

    fn apply(&self, event: &UnknownEvent) {
        if let Some(change) = event.as_event::<ParamValueEvent>()
            && let Some(target) = change.param_id().and_then(|id| self.value(id.get()))
        {
            target.store(change.value().to_bits(), Ordering::Relaxed);
        }
    }
}

impl<'a> PluginShared<'a> for Shared<'a> {}

struct Main<'a> {
    host: HostMainThreadHandle<'a>,
    shared: &'a Shared<'a>,
    label: Cell<HWND>,
}

impl<'a> PluginMainThread<'a, Shared<'a>> for Main<'a> {
    fn on_main_thread(&self) {
        if let Some(state) = self.host.get_extension::<HostState>() {
            state.mark_dirty(&self.host);
        }
    }
}

impl Plugin for Probe {
    type AudioProcessor<'a> = Audible<'a>;
    type Shared<'a> = Shared<'a>;
    type MainThread<'a> = Main<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared<'_>>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginGui>();
    }
}

impl DefaultPluginFactory for Probe {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("org.feeling-noob.probe", "CLAP Probe")
            .with_vendor("feeling-noob")
            .with_features([c"instrument", c"synthesizer"])
    }

    fn new_shared(host: HostSharedHandle<'_>) -> Result<Shared<'_>, PluginError> {
        Ok(Shared {
            host,
            gain: AtomicU64::new(1f64.to_bits()),
            mode: AtomicU64::new(0f64.to_bits()),
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared<'a>,
    ) -> Result<Main<'a>, PluginError> {
        Ok(Main {
            host,
            shared,
            label: Cell::new(std::ptr::null_mut()),
        })
    }
}

struct Audible<'a> {
    shared: &'a Shared<'a>,
    level: f32,
}

impl<'a> PluginAudioProcessor<'a, Shared<'a>, Main<'a>> for Audible<'a> {
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main: &Main<'a>,
        shared: &'a Shared<'a>,
        _config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        Ok(Self { shared, level: 0.0 })
    }

    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        let keyed = f64::from_bits(self.shared.mode.load(Ordering::Relaxed)) >= 4.0;
        let key = if keyed {
            audio
                .input_port(1)
                .and_then(|port| port.channels().ok()?.into_f32()?.channel(0).map(|c| c[0]))
                .unwrap_or(-1.0)
        } else {
            0.0
        };
        let mut pair = audio.port_pair(0).ok_or(PluginError::Message("no port"))?;
        let mut channels = pair
            .channels()?
            .into_f32()
            .ok_or(PluginError::Message("no f32"))?;
        let frames = channels.frames_count() as usize;
        for batch in events.input.batch() {
            for event in batch.events() {
                self.shared.apply(event);
                if let Some(on) = event.as_event::<NoteOnEvent>() {
                    self.level = on.velocity() as f32;
                } else if event.as_event::<NoteOffEvent>().is_some() {
                    self.level = 0.0;
                }
            }
            let gain = f64::from_bits(self.shared.gain.load(Ordering::Relaxed)) as f32;
            let from = batch.first_sample();
            let to = batch.next_batch_first_sample().unwrap_or(frames);
            for channel in channels.iter_mut() {
                if let ChannelPair::InputOutput(input, output) = channel {
                    for i in from..to.min(frames) {
                        output[i] = if keyed {
                            key
                        } else {
                            input[i] * gain + self.level
                        };
                    }
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}

impl PluginAudioProcessorParams for Audible<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        self.shared.read(input);
    }
}

impl PluginMainThreadParams for Main<'_> {
    fn count(&self) -> u32 {
        2
    }

    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        let (id, name, max, default, extra) = match index {
            0 => (GAIN, "Gain", 2.0, 1.0, ParamInfoFlags::empty()),
            1 => (MODE, "Mode", 4.0, 0.0, ParamInfoFlags::IS_STEPPED),
            _ => return,
        };
        writer.set(&ParamInfo {
            id: ClapId::new(id),
            flags: ParamInfoFlags::IS_AUTOMATABLE | extra,
            cookie: Cookie::empty(),
            name: name.as_bytes(),
            module: b"",
            min_value: 0.0,
            max_value: max,
            default_value: default,
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        let value = self.shared.value(id.get())?;
        Some(f64::from_bits(value.load(Ordering::Relaxed)))
    }

    fn value_to_text(
        &self,
        _id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        write!(writer, "{value:.2}")
    }

    fn text_to_value(&self, _id: ClapId, text: &CStr) -> Option<f64> {
        text.to_str().ok()?.trim().parse().ok()
    }

    fn flush(&self, input: &InputEvents, _output: &mut OutputEvents) {
        self.shared.read(input);
    }
}

impl PluginStateImpl for Main<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        output.write_all(&self.shared.gain.load(Ordering::Relaxed).to_le_bytes())?;
        output.write_all(&self.shared.mode.load(Ordering::Relaxed).to_le_bytes())?;
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        for target in [&self.shared.gain, &self.shared.mode] {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            target.store(u64::from_le_bytes(bytes), Ordering::Relaxed);
        }
        Ok(())
    }
}

impl PluginAudioPortsImpl for Main<'_> {
    fn count(&self, is_input: bool) -> u32 {
        1 + u32::from(is_input)
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index == 1 && is_input {
            writer.set(&AudioPortInfo {
                id: ClapId::new(1),
                name: b"sidechain",
                channel_count: 2,
                flags: AudioPortFlags::empty(),
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
        if index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(0),
                name: b"main",
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl PluginNotePortsImpl for Main<'_> {
    fn count(&self, is_input: bool) -> u32 {
        u32::from(is_input)
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
        if index == 0 && is_input {
            writer.set(&NotePortInfo {
                id: ClapId::new(0),
                name: b"notes",
                supported_dialects: NoteDialects::CLAP,
                preferred_dialect: Some(NoteDialect::Clap),
            });
        }
    }
}

impl PluginGuiImpl for Main<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        configuration.api_type == GuiApiType::WIN32 && !configuration.is_floating
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration {
            api_type: GuiApiType::WIN32,
            is_floating: false,
        })
    }

    fn create(&self, _configuration: GuiConfiguration) -> Result<(), PluginError> {
        Ok(())
    }

    fn destroy(&self) {
        let label = self.label.replace(std::ptr::null_mut());
        if !label.is_null() {
            unsafe { DestroyWindow(label) };
        }
    }

    fn set_scale(&self, _scale: f64) -> Result<(), PluginError> {
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        Some(SIZE)
    }

    fn set_size(&self, _size: GuiSize) -> Result<(), PluginError> {
        Ok(())
    }

    fn set_parent(&self, window: Window) -> Result<(), PluginError> {
        let parent = window
            .as_win32_hwnd()
            .ok_or(PluginError::Message("not a Windows window"))?;
        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
        let (class, text) = (wide("STATIC"), wide("CLAP Probe editor"));
        let label = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                SIZE.width as i32,
                SIZE.height as i32,
                parent,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        self.label.set(label);
        Ok(())
    }

    fn set_transient(&self, _window: Window) -> Result<(), PluginError> {
        Ok(())
    }

    fn show(&self) -> Result<(), PluginError> {
        if let Some(gui) = self.shared.host.get_extension::<HostGui>() {
            gui.request_resize(&self.shared.host, SIZE.width, SIZE.height + 80)?;
        }
        self.shared.host.request_callback();
        Ok(())
    }

    fn hide(&self) -> Result<(), PluginError> {
        Ok(())
    }
}

clack_export_entry!(SinglePluginEntry<Probe>);
