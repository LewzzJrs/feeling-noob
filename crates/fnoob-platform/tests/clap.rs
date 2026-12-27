use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use fnoob_platform::plugin::{ClassInfo, Module, Plugin, PluginProcessor, Transport, instantiate};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetClientRect, MSG, PM_REMOVE, PeekMessageW, SendMessageW,
    WM_CLOSE,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn probe() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let target = exe.parent().unwrap().parent().unwrap();
        let built = target.join("examples").join("clap_probe.dll");
        let plugin = target.join("examples").join("clap_probe.clap");
        std::fs::copy(&built, &plugin).expect("run: cargo build -p fnoob-platform --examples");
        plugin
    })
    .clone()
}

fn open(state: Option<&[u8]>) -> (Plugin, Box<PluginProcessor>, ClassInfo) {
    let module: Arc<Module> = Module::load(&probe()).unwrap();
    let info = module.classes().remove(0);
    let state = state.map(|s| (s, None));
    let (plugin, processor) = instantiate(&module, &info, 48_000.0, 512, state).unwrap();
    (plugin, processor, info)
}

fn run(processor: &mut PluginProcessor, input: f32, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let transport = Transport {
        playing: true,
        position: 0,
        tempo: 120.0,
        numerator: 4,
        denominator: 4,
        quarter_notes: 5.0,
    };
    let (mut left, mut right) = (vec![input; frames], vec![-input; frames]);
    assert_no_alloc(|| processor.process(&mut left, &mut right, &transport));
    (left, right)
}

#[test]
fn a_clap_file_lists_its_plugins() {
    let (_, _, info) = open(None);
    assert_eq!(info.class_id, "clap:org.feeling-noob.probe");
    assert_eq!(info.name, "CLAP Probe");
    assert_eq!(info.vendor, "feeling-noob");
    assert!(info.is_instrument());
}

#[test]
fn audio_and_normalized_parameters_reach_the_plugin() {
    let (plugin, mut processor, _) = open(None);
    let params = plugin.parameters();
    assert_eq!(params.len(), 2);
    assert_eq!((params[0].id, params[0].default), (7, 0.5));
    let (left, right) = run(&mut processor, 0.4, 64);
    assert!(left.iter().all(|s| (s - 0.4).abs() < 1e-6));
    assert!(right.iter().all(|s| (s + 0.4).abs() < 1e-6));
    processor.set_param(7, 0.25);
    processor.set_param(3, 0.4);
    processor.set_param(999, 1.0);
    let (left, _) = run(&mut processor, 0.4, 64);
    assert!(left.iter().all(|s| (s - 0.2).abs() < 1e-6));
    assert_eq!(plugin.normalized(7), Some(0.25));
    assert_eq!(plugin.normalized(3), Some(0.5));
    assert_eq!(plugin.normalized(999), None);
}

#[test]
fn a_sidechain_signal_reaches_the_second_input() {
    let (plugin, mut processor, _) = open(None);
    assert!(plugin.has_sidechain());
    processor.set_param(3, 1.0);
    run(&mut processor, 0.4, 64);
    let key = [0.7f32; 64];
    processor.set_key(Some((&key, &key)), 64);
    assert_eq!(run(&mut processor, 0.4, 64).0[10], 0.7);
    assert_eq!(run(&mut processor, 0.4, 64).0[10], 0.4);
    processor.set_key(None, 64);
    assert_eq!(run(&mut processor, 0.4, 64).0[10], 0.0);
}

#[test]
fn notes_start_and_stop_at_their_sample() {
    let (_plugin, mut processor, _) = open(None);
    processor.note(48, 60, 0);
    processor.note(16, 60, 127);
    let (left, _) = run(&mut processor, 0.0, 64);
    assert!(left[..16].iter().all(|s| *s == 0.0));
    assert!(left[16..48].iter().all(|s| (s - 1.0).abs() < 1e-6));
    assert!(left[48..].iter().all(|s| *s == 0.0));
}

#[test]
fn state_survives_a_new_instance() {
    let (plugin, mut processor, _) = open(None);
    processor.set_param(7, 1.0);
    run(&mut processor, 0.1, 32);
    let (state, controller) = plugin.state().unwrap();
    assert!(controller.is_none());
    let (copy, mut processor, _) = open(Some(&state));
    assert_eq!(copy.normalized(7), Some(1.0));
    let (left, _) = run(&mut processor, 0.1, 32);
    assert!((left[0] - 0.2).abs() < 1e-6);
}

#[test]
fn a_processor_may_outlive_its_plugin_handle() {
    let (plugin, mut processor, _) = open(None);
    run(&mut processor, 0.1, 32);
    drop(plugin);
    let (left, _) = run(&mut processor, 0.1, 32);
    assert!((left[0] - 0.1).abs() < 1e-6);
}

fn pump() {
    for _ in 0..200 {
        let mut message: MSG = unsafe { std::mem::zeroed() };
        if unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            return;
        }
        unsafe { DispatchMessageW(&message) };
    }
}

fn find(title: &str) -> HWND {
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) }
}

#[test]
fn the_editor_opens_resizes_closes_and_calls_back() {
    fnoob_platform::win::move_thread_to_hidden_desktop();
    let title = "fnoob clap editor test";
    let (plugin, _processor, _) = open(None);
    plugin.take_edited();
    let editor = plugin.open_editor(title).unwrap();
    pump();
    let window = find(title);
    assert!(!window.is_null());
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetClientRect(window, &mut rect) };
    assert_eq!((rect.right, rect.bottom), (320, 200));
    assert!(!plugin.take_edited());
    plugin.idle();
    assert!(plugin.take_edited());
    assert!(!editor.is_closed());
    unsafe { SendMessageW(window, WM_CLOSE, 0, 0) };
    assert!(editor.is_closed());
    drop(editor);
    assert!(find(title).is_null());
    let again = plugin.open_editor(title).unwrap();
    assert!(!again.is_closed());
}
