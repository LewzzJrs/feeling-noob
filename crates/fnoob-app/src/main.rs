#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod arrange;
mod audio;
mod bounce;
mod browser;
mod chain;
mod controlbar;
mod dawproject;
mod detail;
mod devices;
mod envelope_view;
mod event_list;
mod files;
mod generate;
mod groove;
mod inspector;
mod instrument;
mod keys;
mod lang;
mod midi;
mod midi_files;
mod midi_map;
mod midi_out;
mod mixer;
mod musical;
mod piano_roll;
mod plugins;
mod quantize;
mod session;
mod timeline;
mod ui_kit;
mod update;
mod versions;
mod waveform;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("feeling-noob")
            .with_inner_size([1280.0, 760.0])
            .with_maximized(true)
            .with_min_inner_size([640.0, 360.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png"))
                    .unwrap_or_default(),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "feeling-noob",
        options,
        Box::new(|_cc| {
            Ok(Box::new(app::App::new(
                std::env::args_os().nth(1).map(Into::into),
            )))
        }),
    )
}
