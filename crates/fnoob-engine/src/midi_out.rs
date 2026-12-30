use crate::midi_in::MidiError;
use midir::{MidiOutput, MidiOutputPort};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const CLIENT_NAME: &str = "feeling-noob";
const PORT_NAME: &str = "feeling-noob output";
const EVENT_CAPACITY: usize = 4096;
const POLL: Duration = Duration::from_millis(1);
const MAX_CLOCK_ERROR_SECONDS: f64 = 0.05;
const CLOCK_SMOOTHING: f64 = 0.05;
const NOTE_ON: u8 = 0x90;
const NOTE_OFF: u8 = 0x80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiOutputInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiRoute {
    pub port: Option<u8>,
    pub channel: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiOutEvent {
    pub due: Instant,
    pub live: bool,
    pub port: u8,
    pub message: [u8; 3],
}

pub fn midi_out_channel() -> (Producer<MidiOutEvent>, Consumer<MidiOutEvent>) {
    RingBuffer::new(EVENT_CAPACITY)
}

pub struct MidiOutQueue {
    events: Option<Producer<MidiOutEvent>>,
    epoch: Instant,
    origin: Option<f64>,
    rate: f64,
    pub clock: u64,
}

impl MidiOutQueue {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            events: None,
            epoch: Instant::now(),
            origin: None,
            rate: f64::from(sample_rate.max(1)),
            clock: 0,
        }
    }

    pub fn replace(
        &mut self,
        events: Option<Producer<MidiOutEvent>>,
    ) -> Option<Producer<MidiOutEvent>> {
        std::mem::replace(&mut self.events, events)
    }

    pub fn begin_block(&mut self, now: Instant, clock: u64) {
        self.clock = clock;
        let measured = now.duration_since(self.epoch).as_secs_f64() - clock as f64 / self.rate;
        self.origin = Some(match self.origin {
            Some(origin) if (measured - origin).abs() < MAX_CLOCK_ERROR_SECONDS => {
                origin + (measured - origin) * CLOCK_SMOOTHING
            }
            _ => measured,
        });
    }

    pub fn note(&mut self, route: MidiRoute, frame: usize, pitch: u8, velocity: u8, live: bool) {
        let (Some(port), Some(events)) = (route.port, &mut self.events) else {
            return;
        };
        let seconds = self.origin.unwrap_or(0.0) + (self.clock + frame as u64) as f64 / self.rate;
        let kind = if velocity > 0 { NOTE_ON } else { NOTE_OFF };
        let _ = events.push(MidiOutEvent {
            due: self.epoch + Duration::from_secs_f64(seconds.max(0.0)),
            live,
            port,
            message: [kind | (route.channel & 0x0F), pitch & 0x7F, velocity & 0x7F],
        });
    }
}

type Send3 = Box<dyn FnMut(&[u8; 3]) -> bool + Send>;

struct Router {
    ports: Vec<Send3>,
    held: Vec<[u128; 16]>,
    waiting: Vec<(Instant, u8, [u8; 3])>,
    last_due: Option<Instant>,
    failed: Arc<AtomicBool>,
}

impl Router {
    fn new(ports: Vec<Send3>, failed: Arc<AtomicBool>) -> Self {
        Self {
            held: vec![[0; 16]; ports.len()],
            ports,
            waiting: Vec::new(),
            last_due: None,
            failed,
        }
    }

    fn accept(&mut self, event: MidiOutEvent, delay: Duration) {
        let due = if event.live {
            event.due
        } else {
            let due = event.due + delay;
            let due = self.last_due.map_or(due, |last| last.max(due));
            self.last_due = Some(due);
            due
        };
        self.waiting.push((due, event.port, event.message));
    }

    fn send(&mut self, port: u8, message: [u8; 3]) {
        let index = usize::from(port);
        let (Some(send), Some(held)) = (self.ports.get_mut(index), self.held.get_mut(index)) else {
            return;
        };
        let notes = &mut held[usize::from(message[0] & 0x0F)];
        let bit = 1u128 << (message[1] & 0x7F);
        if message[0] & 0xF0 == NOTE_ON {
            *notes |= bit;
        } else {
            *notes &= !bit;
        }
        if !send(&message) {
            self.failed.store(true, Ordering::Relaxed);
        }
    }

    fn send_due(&mut self, now: Instant) {
        while let Some(index) = (0..self.waiting.len())
            .filter(|&i| self.waiting[i].0 <= now)
            .min_by_key(|&i| self.waiting[i].0)
        {
            let (_, port, message) = self.waiting.remove(index);
            self.send(port, message);
        }
    }

    fn release_all(&mut self) {
        self.waiting.clear();
        for port in 0..self.ports.len() {
            for channel in 0..16u8 {
                for pitch in 0..128u8 {
                    if self.held[port][usize::from(channel)] & (1 << pitch) != 0 {
                        self.send(port as u8, [NOTE_OFF | channel, pitch, 0]);
                    }
                }
            }
        }
    }
}

pub struct MidiOutputs {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    delay_micros: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl MidiOutputs {
    fn start(
        ports: Vec<Send3>,
        mut events: Consumer<MidiOutEvent>,
    ) -> Result<Self, std::io::Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let delay_micros = Arc::new(AtomicU64::new(0));
        let mut router = Router::new(ports, Arc::clone(&failed));
        let (stopped, delay) = (Arc::clone(&stop), Arc::clone(&delay_micros));
        let thread = std::thread::Builder::new()
            .name("midi output".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    let wait = Duration::from_micros(delay.load(Ordering::Relaxed));
                    while let Ok(event) = events.pop() {
                        router.accept(event, wait);
                    }
                    router.send_due(Instant::now());
                    std::thread::sleep(POLL);
                }
                router.release_all();
            })?;
        Ok(Self {
            stop,
            failed,
            delay_micros,
            thread: Some(thread),
        })
    }

    pub fn set_delay(&self, delay: Duration) {
        self.delay_micros
            .store(delay.as_micros() as u64, Ordering::Relaxed);
    }

    pub fn take_failed(&self) -> bool {
        self.failed.swap(false, Ordering::Relaxed)
    }
}

impl Drop for MidiOutputs {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn new_output() -> Result<MidiOutput, MidiError> {
    MidiOutput::new(CLIENT_NAME).map_err(|e| MidiError::Init(e.to_string()))
}

fn info(output: &MidiOutput, port: &MidiOutputPort) -> MidiOutputInfo {
    let id = port.id();
    let name = output.port_name(port).unwrap_or_else(|_| id.clone());
    MidiOutputInfo {
        id: if id.is_empty() { name.clone() } else { id },
        name,
    }
}

pub fn list_midi_outputs() -> Result<Vec<MidiOutputInfo>, MidiError> {
    let output = new_output()?;
    Ok(output.ports().iter().map(|p| info(&output, p)).collect())
}

fn open_port(wanted: &MidiOutputInfo) -> Result<Send3, String> {
    let output = new_output().map_err(|e| e.to_string())?;
    let port = output
        .find_port_by_id(&wanted.id)
        .or_else(|| {
            output
                .ports()
                .into_iter()
                .find(|p| info(&output, p).name == wanted.name)
        })
        .ok_or_else(|| format!("MIDI output \"{}\" is not connected.", wanted.name))?;
    let mut connection = output
        .connect(&port, PORT_NAME)
        .map_err(|e| format!("MIDI output \"{}\" cannot be opened: {e}", wanted.name))?;
    Ok(Box::new(move |message| connection.send(message).is_ok()))
}

pub type OpenedOutputs = (MidiOutputs, Producer<MidiOutEvent>, Vec<String>);

pub fn open_midi_outputs(wanted: &[MidiOutputInfo]) -> Result<OpenedOutputs, String> {
    let mut problems = Vec::new();
    let ports = wanted
        .iter()
        .map(|port| {
            open_port(port).unwrap_or_else(|problem| {
                problems.push(problem);
                Box::new(|_| true)
            })
        })
        .collect();
    let (tx, rx) = midi_out_channel();
    let outputs = MidiOutputs::start(ports, rx).map_err(|e| e.to_string())?;
    Ok((outputs, tx, problems))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type Sent = Arc<Mutex<Vec<[u8; 3]>>>;

    fn recorder() -> (Vec<Send3>, Sent) {
        let sent: Sent = Arc::default();
        let log = Arc::clone(&sent);
        let port: Send3 = Box::new(move |message| {
            log.lock().unwrap().push(*message);
            true
        });
        (vec![port], sent)
    }

    fn event(due: Instant, live: bool, message: [u8; 3]) -> MidiOutEvent {
        MidiOutEvent {
            due,
            live,
            port: 0,
            message,
        }
    }

    #[test]
    fn notes_wait_for_the_audio_and_live_notes_do_not() {
        let (ports, sent) = recorder();
        let mut router = Router::new(ports, Arc::default());
        let now = Instant::now();
        let delay = Duration::from_millis(20);
        router.accept(event(now, false, [0x90, 60, 100]), delay);
        router.accept(event(now, true, [0x91, 61, 90]), delay);
        router.send_due(now);
        assert_eq!(*sent.lock().unwrap(), [[0x91, 61, 90]]);
        router.send_due(now + delay);
        assert_eq!(sent.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_note_off_never_overtakes_its_note_on() {
        let (ports, sent) = recorder();
        let mut router = Router::new(ports, Arc::default());
        let now = Instant::now();
        let early = now.checked_sub(Duration::from_millis(3)).unwrap_or(now);
        router.accept(event(now, false, [0x90, 60, 100]), Duration::ZERO);
        router.accept(event(early, false, [0x80, 60, 0]), Duration::ZERO);
        router.send_due(now);
        assert_eq!(*sent.lock().unwrap(), [[0x90, 60, 100], [0x80, 60, 0]]);
    }

    #[test]
    fn closing_the_outputs_ends_held_notes() {
        let (ports, sent) = recorder();
        let (mut tx, rx) = midi_out_channel();
        let outputs = MidiOutputs::start(ports, rx).unwrap();
        tx.push(event(Instant::now(), true, [0x93, 64, 80]))
            .unwrap();
        for _ in 0..500 {
            if !sent.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(outputs);
        assert_eq!(*sent.lock().unwrap(), [[0x93, 64, 80], [0x83, 64, 0]]);
    }

    #[test]
    fn event_times_follow_the_sample_clock() {
        let mut queue = MidiOutQueue::new(48_000);
        let (tx, mut rx) = midi_out_channel();
        queue.replace(Some(tx));
        let start = Instant::now();
        let route = MidiRoute {
            port: Some(0),
            channel: 2,
        };
        queue.begin_block(start, 0);
        queue.note(route, 0, 60, 100, false);
        queue.begin_block(start + Duration::from_millis(12), 480);
        queue.note(route, 240, 60, 0, false);
        let (on, off) = (rx.pop().unwrap(), rx.pop().unwrap());
        assert_eq!((on.message, off.message), ([0x92, 60, 100], [0x82, 60, 0]));
        let gap = off.due.duration_since(on.due).as_secs_f64();
        assert!((gap - 0.0151).abs() < 0.0001, "{gap}");
        let unrouted = MidiRoute {
            port: None,
            channel: 0,
        };
        queue.note(unrouted, 0, 60, 100, false);
        assert!(rx.pop().is_err());
    }
}
