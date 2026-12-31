use super::*;
use fnoob_core::edit;
use fnoob_core::effects::BuiltinEffect;
use fnoob_core::model::*;
use std::io::{Cursor, Write};

const PALETTE: [[u8; 3]; 3] = [[200, 0, 0], [0, 200, 0], [0, 0, 200]];
const CID: &str = "00112233445566778899AABBCCDDEEFF";

fn point(tick: u64, value: f32) -> AutomationPoint {
    AutomationPoint {
        tick,
        value,
        curve: 0.0,
    }
}

fn plugin(id: Id, class_id: &str) -> PluginSlot {
    PluginSlot {
        id,
        class_id: class_id.into(),
        name: "Verb <1> & \"2\"".into(),
        path_hint: String::new(),
        bypass: true,
        component_state: "AAECAw==".into(),
        controller_state: (!class_id.starts_with("clap:")).then(|| "BAUG".into()),
        builtin: None,
        sidechain: None,
    }
}

fn song() -> Project {
    let mut p = Project::new("Song", 48_000);
    p.tempo_bpm = 100.0;
    p.time_signature = TimeSignature {
        numerator: 3,
        denominator: 4,
    };
    edit::set_tempo_change(&mut p, 3840, 140.0);
    edit::set_tempo_change(&mut p, 7680, 90.0);
    edit::set_tempo_ramp(&mut p, 7680, true);
    edit::set_meter_change(
        &mut p,
        5,
        TimeSignature {
            numerator: 7,
            denominator: 8,
        },
    );
    edit::add_return(&mut p, "Reverb", Some(BuiltinEffect::all()[3]));
    edit::add_return(&mut p, "Delay", None);
    p.returns[1].mute = true;
    p.master.volume_db = -3.0;
    let midi = edit::add_track(&mut p, TrackKind::Instrument);
    let audio = edit::add_track(&mut p, TrackKind::Audio);
    let group = edit::group_tracks(&mut p, &[midi, audio]).unwrap();
    let effect = p.alloc_id();
    let vst = p.alloc_id();
    let clap = p.alloc_id();
    {
        let t = p.track_mut(midi).unwrap();
        t.name = "Keys".into();
        t.color = 2;
        t.solo = true;
        t.strip.volume_db = -6.0;
        t.strip.pan = -0.5;
        t.instrument = Some(Instrument::Vst3(PluginSlot {
            bypass: false,
            ..plugin(vst, CID)
        }));
        t.midi_effects.push(fnoob_core::midi_fx::MidiDevice {
            effect: fnoob_core::midi_fx::MidiEffect::all()[0],
            bypass: true,
        });
        *t.strip.send_mut(1) = Send {
            level_db: -12.0,
            pre_fader: true,
        };
        t.automation.pan = vec![point(0, -1.0), point(960, 1.0)];
        t.automation.volume = vec![point(0, -10.0), point(960, -10.0), point(961, 0.0)];
        t.automation.devices.push(DeviceLane {
            slot: vst,
            param: 4_000_000_000,
            points: vec![point(0, 0.25), point(1920, 0.75)],
        });
    }
    {
        let t = p.track_mut(audio).unwrap();
        t.strip
            .inserts
            .push(PluginSlot::builtin(effect, BuiltinEffect::all()[1]));
        t.strip.inserts.push(plugin(clap, "clap:org.test.verb"));
        t.mute = true;
        t.automation.devices.push(DeviceLane {
            slot: effect,
            param: 1,
            points: vec![point(0, 0.0), point(1920, 1.0)],
        });
    }
    let region = edit::add_midi_region(&mut p, midi, 1920, 7680).unwrap();
    edit::set_region_loop(&mut p, region, Some(1920));
    for (pitch, start_tick) in [(60, 0), (64, 480), (67, 960)] {
        edit::add_note(
            &mut p,
            region,
            Note {
                pitch,
                velocity: pitch + 30,
                start_tick,
                length_tick: 240,
                chance: 100,
            },
        );
    }
    let file = edit::add_audio_file(&mut p, "audio/Loop.wav".into(), 2, 480_000);
    let plain = edit::add_audio_region(&mut p, audio, 0, file, 0).unwrap();
    {
        let r = edit::region_mut(&mut p, plain).unwrap();
        r.length_tick = 3000;
        r.fade_in_tick = 100;
        r.fade_out_tick = 200;
        r.muted = true;
        r.content = RegionContent::Audio {
            file_id: file,
            offset_frames: 1234,
            gain_db: -4.0,
        };
    }
    let warped = edit::add_audio_region(&mut p, audio, 9600, file, 0).unwrap();
    {
        let r = edit::region_mut(&mut p, warped).unwrap();
        r.length_tick = 7680;
        r.loop_ticks = Some(1920);
        r.warp = Some(Warp {
            bpm: 120.0,
            mode: WarpMode::Beats,
        });
        r.warp_markers = vec![
            WarpMarker {
                frame: 24_000,
                tick: 1000.0,
            },
            WarpMarker {
                frame: 96_000,
                tick: 3900.0,
            },
        ];
        r.content = RegionContent::Audio {
            file_id: file,
            offset_frames: 12_000,
            gain_db: 0.0,
        };
    }
    edit::add_marker(&mut p, 1920);
    fnoob_core::session::add_midi_clip(&mut p, midi, 1, 3840).unwrap();
    fnoob_core::session::add_audio_clip(&mut p, audio, 2, file).unwrap();
    p.track_mut(audio).unwrap().no_stop.push(3);
    let _ = group;
    fnoob_core::io::validate(&p).unwrap();
    p
}

fn pack(p: &Project) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let notes = export(p, None, &PALETTE, &mut out).unwrap();
    assert!(
        notes.iter().all(|n| n.starts_with("Missing audio")),
        "{notes:?}"
    );
    out.into_inner()
}

fn unpack(data: Vec<u8>) -> Imported {
    let result = import(Cursor::new(data), None, &PALETTE, 48_000, &|id| {
        Some(format!("C:/{id}"))
    })
    .unwrap();
    fnoob_core::io::validate(&result.project).unwrap();
    result
}

fn foreign(structure: &str, arrangement: &str, rest: &str) -> Imported {
    let xml = format!(
        "<Project version=\"1.0\"><Application name=\"X\" version=\"1\"/>\
         <Transport><Tempo unit=\"bpm\" value=\"120\"/>\
         <TimeSignature numerator=\"4\" denominator=\"4\"/></Transport>\
         <Structure>{structure}</Structure><Arrangement>{arrangement}</Arrangement>{rest}</Project>"
    );
    unpack(archive(&xml))
}

fn archive(xml: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(PROJECT_XML, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

const NOTES: &str = "<Track id=\"t\" contentType=\"notes\" name=\"N\"><Channel id=\"c\"/></Track>";
const AUDIO: &str = "<Track id=\"t\" contentType=\"audio\" name=\"A\"><Channel id=\"c\"/></Track>";

#[test]
fn a_project_survives_a_round_trip() {
    let p = song();
    let data = pack(&p);
    if let Some(path) = std::env::var_os("FNOOB_DAWPROJECT_SAMPLE") {
        std::fs::write(path, &data).unwrap();
    }
    let back = unpack(data);
    assert_eq!(back.notes, Vec::<String>::new());
    let q = &back.project;
    assert_eq!(q.name, "Song");
    assert_eq!(q.tempo_bpm, p.tempo_bpm);
    assert_eq!(q.tempo_changes, p.tempo_changes);
    assert_eq!(q.time_signature, p.time_signature);
    assert_eq!(q.meter_changes, p.meter_changes);
    assert_eq!(q.markers[0].tick, 1920);
    assert_eq!(q.scenes, p.scenes);
    assert!((q.master.volume_db + 3.0).abs() < 1e-3);
    assert_eq!(q.returns.len(), 2);
    assert_eq!(q.returns[0].name, p.returns[0].name);
    assert_eq!(
        q.returns[0].inserts[0].builtin,
        p.returns[0].inserts[0].builtin
    );
    assert!(q.returns[1].mute);

    let names: Vec<_> = q.tracks.iter().map(|t| (&t.name, t.kind)).collect();
    let expected: Vec<_> = p.tracks.iter().map(|t| (&t.name, t.kind)).collect();
    assert_eq!(names, expected);
    let (group, keys, audio) = (&q.tracks[0], &q.tracks[1], &q.tracks[2]);
    assert_eq!(keys.group, Some(group.id));
    assert_eq!(audio.group, Some(group.id));
    assert_eq!((keys.color, keys.solo, audio.mute), (2, true, true));
    assert_eq!(keys.output, Output::Main);
    assert!((keys.strip.volume_db + 6.0).abs() < 1e-3);
    assert!((keys.strip.pan + 0.5).abs() < 1e-6);
    assert!(keys.strip.send_at(1).pre_fader);
    assert!((keys.strip.send_at(1).level_db + 12.0).abs() < 1e-3);
    assert_eq!(keys.strip.send_at(0).level_db, SILENT_DB);
    assert_eq!(keys.midi_effects, p.tracks[1].midi_effects);

    let Some(Instrument::Vst3(slot)) = &keys.instrument else {
        panic!("no plugin");
    };
    assert_eq!(slot.class_id, CID);
    assert_eq!(slot.component_state, "AAECAw==");
    assert_eq!(slot.controller_state.as_deref(), Some("BAUG"));
    assert_eq!(slot.name, "Verb <1> & \"2\"");
    let lane = &keys.automation.devices[0];
    assert_eq!((lane.slot, lane.param), (slot.id, 4_000_000_000));
    assert_eq!(lane.points, vec![point(0, 0.25), point(1920, 0.75)]);
    assert_eq!(keys.automation.pan, p.tracks[1].automation.pan);
    assert!((keys.automation.volume[0].value + 10.0).abs() < 1e-3);
    assert_eq!(keys.automation.volume.len(), 3);

    let [effect, clap] = audio.strip.inserts.as_slice() else {
        panic!("wrong inserts");
    };
    assert_eq!(effect.builtin, p.tracks[2].strip.inserts[0].builtin);
    assert_eq!(clap.class_id, "clap:org.test.verb");
    assert_eq!(clap.component_state, "AAECAw==");
    assert!(clap.bypass);
    let ratio = &audio.automation.devices[0];
    assert_eq!(ratio.slot, effect.id);
    for tick in [0, 700, 1920] {
        let value = value_at(&ratio.points, tick, 9.0);
        assert!((value - tick as f32 / 1920.0).abs() < 0.01, "{value}");
    }

    let (a, b) = (&keys.regions[0], &p.tracks[1].regions[0]);
    assert_eq!((a.start_tick, a.length_tick), (b.start_tick, b.length_tick));
    assert_eq!(a.loop_ticks, Some(1920));
    assert_eq!(a.notes(), b.notes());
    for (a, b) in audio.regions.iter().zip(&p.tracks[2].regions) {
        assert_eq!((a.start_tick, a.length_tick), (b.start_tick, b.length_tick));
        assert_eq!(
            (a.fade_in_tick, a.fade_out_tick),
            (b.fade_in_tick, b.fade_out_tick)
        );
        assert_eq!((a.muted, a.loop_ticks), (b.muted, b.loop_ticks));
        assert_eq!(a.audio_offset(), b.audio_offset());
        assert_eq!(a.warp.map(|w| w.mode), b.warp.map(|w| w.mode));
        assert_eq!(a.warp_markers.len(), b.warp_markers.len());
        for (m, n) in a.warp_markers.iter().zip(&b.warp_markers) {
            assert_eq!(m.frame, n.frame);
            assert!((m.tick - n.tick).abs() < 1e-3);
        }
        if let (Some(m), Some(n)) = (a.warp, b.warp) {
            assert!((m.bpm - n.bpm).abs() < 1e-6);
        }
    }
    let RegionContent::Audio { gain_db, .. } = audio.regions[0].content else {
        panic!("not audio");
    };
    assert!((gain_db + 4.0).abs() < 1e-3);
    assert!(keys.session[1].as_ref().is_some_and(|c| c.looping));
    assert!(audio.session[2].is_some());
    assert_eq!(audio.no_stop, vec![3]);
    assert_eq!(back.media.len(), 1);
    assert_eq!(
        back.media[0].source,
        Source::Inside("audio/Loop.wav".into())
    );
}

#[test]
fn samplers_keep_their_files() {
    let mut p = Project::new("S", 48_000);
    let file = edit::add_audio_file(&mut p, "audio/Kick.wav".into(), 1, 1000);
    let track = edit::add_track(&mut p, TrackKind::Instrument);
    p.track_mut(track).unwrap().instrument = Some(Instrument::Sampler(SamplerParams {
        file: Some(file),
        ..Default::default()
    }));
    let back = unpack(pack(&p));
    let files = back.project.tracks[0]
        .instrument
        .as_ref()
        .unwrap()
        .sample_files();
    assert_eq!(files, vec![back.media[0].file]);
}

#[test]
fn nested_clips_are_flattened() {
    let back = foreign(
        AUDIO,
        "<Lanes timeUnit=\"beats\"><Lanes track=\"t\"><Clips>\
         <Clip time=\"4\" duration=\"4\" playStart=\"1\" name=\"Outer\"><Clips>\
         <Clip time=\"0\" duration=\"3\" contentTimeUnit=\"beats\" playStart=\"0\">\
         <Warps timeUnit=\"beats\" contentTimeUnit=\"seconds\">\
         <Audio channels=\"2\" duration=\"4\" sampleRate=\"48000\"><File path=\"audio/a.wav\"/></Audio>\
         <Warp time=\"0\" contentTime=\"0\"/><Warp time=\"4\" contentTime=\"4\"/></Warps></Clip>\
         <Clip time=\"3\" duration=\"9\" contentTimeUnit=\"seconds\" playStart=\"0.5\">\
         <Audio channels=\"2\" duration=\"4\" sampleRate=\"48000\"><File path=\"audio/a.wav\"/></Audio></Clip>\
         </Clips></Clip></Clips></Lanes></Lanes>",
        "",
    );
    let regions = &back.project.tracks[0].regions;
    assert_eq!(regions.len(), 2);
    assert_eq!(
        (regions[0].start_tick, regions[0].length_tick),
        (3840, 1920)
    );
    assert_eq!(regions[0].audio_offset(), 48_000);
    assert!((regions[0].warp.unwrap().bpm - 60.0).abs() < 1e-9);
    assert_eq!(
        (regions[1].start_tick, regions[1].length_tick),
        (5760, 1920)
    );
    assert_eq!(regions[1].audio_offset(), 24_000);
    assert_eq!(regions[1].warp, None);
    assert_eq!(regions[1].name, "Outer");
    assert_eq!(back.media.len(), 1);
}

#[test]
fn a_loop_that_starts_elsewhere_gets_an_intro() {
    let back = foreign(
        NOTES,
        "<Lanes timeUnit=\"beats\"><Lanes track=\"t\"><Clips>\
         <Clip time=\"0\" duration=\"9\" playStart=\"1\" loopStart=\"0\" loopEnd=\"4\"><Notes>\
         <Note time=\"0\" duration=\"1\" channel=\"0\" key=\"60\" vel=\"1\"/>\
         <Note time=\"2\" duration=\"1\" channel=\"0\" key=\"62\" vel=\"0\"/></Notes></Clip>\
         </Clips></Lanes></Lanes>",
        "",
    );
    let regions = &back.project.tracks[0].regions;
    assert_eq!(regions.len(), 2);
    assert_eq!(
        (regions[0].length_tick, regions[0].loop_ticks),
        (2880, None)
    );
    assert_eq!(regions[0].notes().len(), 1);
    assert_eq!(regions[0].notes()[0].start_tick, 960);
    assert_eq!(regions[0].notes()[0].velocity, 1);
    assert_eq!(
        (regions[1].start_tick, regions[1].length_tick),
        (2880, 5760)
    );
    assert_eq!(regions[1].loop_ticks, Some(3840));
    assert_eq!(regions[1].notes().len(), 2);
}

#[test]
fn audio_at_the_song_tempo_is_not_stretched() {
    let back = foreign(
        AUDIO,
        "<Lanes timeUnit=\"beats\"><Lanes track=\"t\"><Clips><Clip time=\"0\" duration=\"8\">\
         <Warps timeUnit=\"beats\" contentTimeUnit=\"seconds\">\
         <Audio channels=\"1\" duration=\"4\" sampleRate=\"44100\"><File path=\"a.wav\"/></Audio>\
         <Warp time=\"0\" contentTime=\"0\"/><Warp time=\"8\" contentTime=\"4\"/></Warps></Clip>\
         </Clips></Lanes></Lanes>",
        "",
    );
    assert_eq!(back.project.audio_files[0].frames, 4 * 48_000);
    assert_eq!(back.project.tracks[0].regions[0].warp, None);
}

#[test]
fn mixed_tracks_are_split_and_unknown_parts_are_listed() {
    let back = foreign(
        "<Track id=\"t\" contentType=\"audio notes\" name=\"Mix\"><Channel id=\"c\" role=\"regular\">\
         <Devices><Vst2Plugin deviceName=\"Old\" deviceRole=\"audioFX\"/>\
         <Compressor deviceName=\"Comp\" deviceRole=\"audioFX\"><Ratio unit=\"percent\" value=\"50\"/>\
         <Threshold id=\"th\" unit=\"decibel\" value=\"-20\"/></Compressor></Devices>\
         <Volume id=\"v\" unit=\"linear\" value=\"0\"/></Channel></Track>",
        "<Lanes timeUnit=\"beats\"><Lanes track=\"t\"><Clips>\
         <Clip time=\"0\" duration=\"4\"><Notes><Note time=\"0\" duration=\"1\" channel=\"0\" key=\"60\"/></Notes></Clip>\
         <Clip time=\"4\" duration=\"4\" contentTimeUnit=\"seconds\">\
         <Audio channels=\"1\" duration=\"4\" sampleRate=\"48000\"><File path=\"a.wav\"/></Audio></Clip></Clips>\
         <Points unit=\"decibel\"><Target parameter=\"th\"/>\
         <RealPoint time=\"0\" value=\"-60\" interpolation=\"hold\"/><RealPoint time=\"4\" value=\"0\"/></Points>\
         </Lanes></Lanes>",
        "",
    );
    let tracks = &back.project.tracks;
    assert_eq!(tracks.len(), 2);
    assert_eq!(
        (tracks[0].kind, tracks[1].kind),
        (TrackKind::Instrument, TrackKind::Audio)
    );
    assert_eq!(tracks[1].name, "Mix Audio");
    assert_eq!(tracks[1].strip.volume_db, SILENT_DB);
    let (one, two) = (&tracks[0].strip.inserts[0], &tracks[1].strip.inserts[0]);
    assert_eq!(one.builtin, two.builtin);
    assert_eq!(tracks[1].automation.devices[0].slot, two.id);
    let Some(BuiltinEffect::Compressor(c)) = tracks[0].strip.inserts[0].builtin else {
        panic!("no compressor");
    };
    assert!((c.ratio - 2.0).abs() < 1e-5);
    assert_eq!(c.threshold_db, -20.0);
    assert_eq!(
        tracks[0].automation.devices[0].points,
        vec![point(0, 0.0), point(3839, 0.0), point(3840, 1.0)]
    );
    assert_eq!(
        back.notes,
        vec![
            "device \"Old\"",
            "mixed audio and MIDI track (split in two)"
        ]
    );
}

#[test]
fn damaged_and_hostile_files_do_not_break_the_import() {
    let known = |_: &str| None;
    let run = |data: Vec<u8>| import(Cursor::new(data), None, &PALETTE, 48_000, &known);
    assert!(run(b"not a zip".to_vec()).is_err());
    assert!(run(archive("<Project><Structure>")).is_err());
    assert!(run(archive("<Other/>")).is_err());
    assert!(
        run(archive(
            "<!DOCTYPE a [<!ENTITY b \"c\">]><Project>&b;</Project>"
        ))
        .is_err()
    );
    let empty = run(archive("<Project/>")).unwrap();
    fnoob_core::io::validate(&empty.project).unwrap();

    let back = foreign(
        AUDIO,
        "<Lanes timeUnit=\"beats\"><Lanes track=\"t\"><Clips>\
         <Clip time=\"NaN\" duration=\"4\"/><Clip time=\"-3\" duration=\"-4\" reference=\"loop\"/>\
         <Clip time=\"0\" duration=\"1e300\" loopStart=\"0\" loopEnd=\"1e-300\" reference=\"loop\"/>\
         <Clip time=\"0\" duration=\"4\" contentTimeUnit=\"seconds\">\
         <Audio channels=\"-1\" duration=\"-9\" sampleRate=\"0\"><File path=\"//host/a.wav\" external=\"true\"/></Audio></Clip>\
         </Clips><Clips id=\"loop\"><Clip time=\"0\" duration=\"4\" reference=\"loop\"/>\
         <Clip time=\"0\" duration=\"4\" reference=\"loop\"/></Clips></Lanes></Lanes>",
        "<Scenes/>",
    );
    assert!(back.media.is_empty());
    let ends = |r: &Region| r.end_tick() <= 4_000_000_000;
    assert!(
        back.project
            .tracks
            .iter()
            .flat_map(|t| &t.regions)
            .all(ends)
    );
    assert!(back.notes.iter().any(|n| n == "audio on a network path"));
}

#[test]
fn vst3_presets_round_trip_and_reject_damage() {
    let data = preset::write_vst3(CID, &[1, 2, 3], Some(&[4]));
    let read = preset::read_vst3(&data).unwrap();
    assert_eq!(read.class_id, "33221100554477668899AABBCCDDEEFF");
    assert_eq!(preset::swap_guid(&read.class_id).as_deref(), Some(CID));
    assert_eq!(
        (read.component, read.controller),
        (vec![1, 2, 3], Some(vec![4]))
    );
    for cut in 0..data.len() {
        assert!(preset::read_vst3(&data[..cut]).is_none());
    }
    assert_eq!(
        preset::device_id(CID),
        "33221100-5544-7766-8899-AABBCCDDEEFF"
    );
    assert_eq!(preset::read_clap(b"clap\x03\0\0\0a.bXY", "a.b"), b"XY");
    assert_eq!(preset::read_clap(b"XY", "a.b"), b"XY");
}

#[test]
fn a_track_that_allows_notes_but_has_none_stays_one_audio_track() {
    let back = foreign(
        "<Track id=\"t\" contentType=\"audio notes\" name=\"A\"><Channel id=\"c\"/></Track>",
        "<Lanes timeUnit=\"seconds\"><Lanes track=\"t\"><Clips><Clip time=\"1\" duration=\"2\">\
         <Audio channels=\"1\" duration=\"4\" sampleRate=\"48000\"><File path=\"a.wav\"/></Audio></Clip>\
         </Clips></Lanes></Lanes>",
        "",
    );
    assert_eq!(back.notes, Vec::<String>::new());
    assert_eq!(back.project.tracks.len(), 1);
    let region = &back.project.tracks[0].regions[0];
    assert_eq!((region.start_tick, region.length_tick), (1920, 3840));
}
