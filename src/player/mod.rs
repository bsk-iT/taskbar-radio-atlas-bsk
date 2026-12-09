//! In-process radio player: one session thread per playing station (network → demux → Media
//! Foundation decoder → WASAPI), driven by a controller thread that owns the queue and status.
//! Behaviour follows the original's mpv + radio-status.lua rules (docs/spec/backend.md §2):
//! failures stop on the failed station, never reconnect or advance by themselves, and Next/Previous
//! wrap around the queue.

mod decode;
mod output;
pub mod stream;

pub use output::Output;

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_INVALIDATED;
use windows::Win32::Media::MediaFoundation::{MFShutdown, MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::model::Station;
use crate::net;
use crate::state::StateStore;
use decode::{hr, Decoder};
use output::{AudioOutput, Format};
use stream::{ChannelReader, Demuxer, TitleSink, Unit};

/// Failure messages (radio-status.lua:143), shown by the UI.
pub const DISCONNECTED: &str = "Stream desconectado";
pub const UNPLAYABLE: &str = "Não foi possível tocar esta estação";

/// Player state for the UI and media controls (the original's status JSON, backend.md §2.5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// A queue is loaded (the original: mpv is alive).
    pub running: bool,
    /// Queue loaded, nothing playing and no failure.
    pub stopped: bool,
    /// Paused by the user, or stopped on a failure.
    pub paused: bool,
    pub muted: bool,
    /// Stream title (ICY `StreamTitle` or Ogg comments), cleaned, ≤512 chars.
    pub title: String,
    pub position: Option<usize>,
    pub count: usize,
    pub volume: u8,
    /// Endpoint ID; empty = system default.
    pub output: String,
    /// The current station has produced audio; drives one history entry per play.
    pub loaded: bool,
    pub error: String,
    pub error_detail: String,
    pub station: Option<Station>,
}

enum Command {
    Play(Vec<Station>, usize),
    Toggle,
    Pause,
    Resume,
    Stop,
    Next,
    Previous,
    Volume(u8),
    VolumeBy(i8),
    ToggleMute,
    Output(String),
    Title(u64, String),
    Loaded(u64),
    Ended(u64, String),
    Quit,
}

/// Live settings shared with the session threads.
struct Settings {
    volume: AtomicU8,
    muted: AtomicBool,
    output: Mutex<String>,
    output_epoch: AtomicU64,
}
impl Settings {
    /// mpv's volume curve: cubic, so the slider feels even.
    fn gain(&self) -> f32 {
        if self.muted.load(Relaxed) {
            0.0
        } else {
            (self.volume.load(Relaxed) as f32 / 100.0).powi(3)
        }
    }
}

/// What the controller publishes.
struct Published {
    status: Mutex<Status>,
    notify: Box<dyn Fn() + Send + Sync>,
}

struct Shared {
    tx: Sender<Command>,
    published: Arc<Published>,
    controller: Mutex<Option<JoinHandle<()>>>,
}

impl Shared {
    fn quit(&self) {
        let _ = self.tx.send(Command::Quit);
        let handle = self.controller.lock().unwrap().take();
        // From the controller thread itself (inside `notify`) Quit still ends it; joining would not.
        if let Some(handle) = handle.filter(|h| h.thread().id() != thread::current().id()) {
            let _ = handle.join();
        }
    }
}

impl Drop for Shared {
    /// The last handle gone stops playback and the controller, like `quit`.
    fn drop(&mut self) {
        self.quit();
    }
}

/// Cheap handle; clones drive the same player. Dropping the last clone quits it.
#[derive(Clone)]
pub struct Player {
    shared: Arc<Shared>,
}

impl Player {
    /// `notify` runs on the controller thread after every status change.
    pub fn new(volume: u8, output: &str, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let settings = Arc::new(Settings {
            volume: AtomicU8::new(volume.min(100)),
            muted: AtomicBool::new(false),
            output: Mutex::new(output.to_owned()),
            output_epoch: AtomicU64::new(0),
        });
        let (tx, rx) = mpsc::channel();
        let published = Arc::new(Published { status: Mutex::new(Status::default()), notify: Box::new(notify) });
        let mut engine = Engine {
            queue: Vec::new(),
            position: 0,
            session: None,
            next_id: 0,
            paused: false,
            failure: None,
            loaded: false,
            title: String::new(),
            settings,
            tx: tx.clone(),
        };
        *published.status.lock().unwrap() = engine.status();
        let state = published.clone();
        let handle = thread::Builder::new()
            .name("radio-player".into())
            .spawn(move || engine.run(rx, &state))
            .expect("spawn player thread");
        Self { shared: Arc::new(Shared { tx, published, controller: Mutex::new(Some(handle)) }) }
    }

    pub fn status(&self) -> Status {
        self.shared.published.status.lock().unwrap().clone()
    }

    /// Replaces the queue and plays `stations[index]`.
    pub fn play(&self, stations: Vec<Station>, index: usize) {
        if index < stations.len() {
            self.send(Command::Play(stations, index));
        }
    }
    /// Play/pause; replays the station after a failure or Stop.
    pub fn toggle(&self) {
        self.send(Command::Toggle);
    }
    pub fn pause(&self) {
        self.send(Command::Pause);
    }
    pub fn resume(&self) {
        self.send(Command::Resume);
    }
    pub fn stop(&self) {
        self.send(Command::Stop);
    }
    pub fn next(&self) {
        self.send(Command::Next);
    }
    pub fn previous(&self) {
        self.send(Command::Previous);
    }
    pub fn set_volume(&self, volume: u8) {
        self.send(Command::Volume(volume.min(100)));
    }
    /// Relative step applied in order by the controller, so quick repeats are never lost.
    pub fn change_volume(&self, step: i8) {
        self.send(Command::VolumeBy(step));
    }
    pub fn toggle_mute(&self) {
        self.send(Command::ToggleMute);
    }
    /// `id` must be a current endpoint, or empty for the system default.
    pub fn set_output(&self, id: &str) -> Result<(), String> {
        if !id.is_empty() && !outputs()?.iter().any(|o| o.id == id) {
            return Err("Saída de áudio indisponível".into());
        }
        self.send(Command::Output(id.to_owned()));
        Ok(())
    }
    /// Stops playback and ends the controller thread.
    pub fn quit(&self) {
        self.shared.quit();
    }
    fn send(&self, command: Command) {
        let _ = self.shared.tx.send(command);
    }
}

/// Active render endpoints.
pub fn outputs() -> Result<Vec<Output>, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = output::list().map_err(|_| "Saídas de áudio indisponíveis".to_string());
        if init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

/// Per-session flags shared between the controller and the session threads.
struct Control {
    settings: Arc<Settings>,
    stopped: AtomicBool,
    paused: Mutex<bool>,
    wake: Condvar,
    cancel: Arc<net::Cancel>,
}
impl Control {
    fn stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }
    fn stop(&self) {
        self.stopped.store(true, Relaxed);
        // Aborts TLS, headers, playlist and audio reads at once.
        self.cancel.cancel();
        let _guard = self.paused.lock().unwrap();
        self.wake.notify_all();
    }
    fn set_paused(&self, paused: bool) {
        *self.paused.lock().unwrap() = paused;
        self.wake.notify_all();
    }
    fn paused(&self) -> bool {
        *self.paused.lock().unwrap()
    }
    fn wait_unpaused(&self) {
        let mut paused = self.paused.lock().unwrap();
        while *paused && !self.stopped() {
            paused = self.wake.wait(paused).unwrap();
        }
    }
}

struct Engine {
    queue: Vec<Station>,
    position: usize,
    session: Option<(u64, Arc<Control>)>,
    next_id: u64,
    paused: bool,
    failure: Option<(String, String)>,
    loaded: bool,
    title: String,
    settings: Arc<Settings>,
    tx: Sender<Command>,
}

impl Engine {
    fn run(&mut self, rx: Receiver<Command>, shared: &Published) {
        while let Ok(command) = rx.recv() {
            let quit = matches!(command, Command::Quit);
            self.handle(command);
            let status = self.status();
            let changed = {
                let mut current = shared.status.lock().unwrap();
                let changed = *current != status;
                *current = status;
                changed
            };
            if changed {
                (shared.notify)();
            }
            if quit {
                break;
            }
        }
    }

    fn handle(&mut self, command: Command) {
        let current = |id: u64, session: &Option<(u64, Arc<Control>)>| session.as_ref().is_some_and(|(s, _)| *s == id);
        match command {
            Command::Play(stations, index) => {
                self.queue = stations;
                self.position = index;
                self.start();
            }
            Command::Toggle if self.session.is_some() => self.set_paused(!self.paused),
            Command::Toggle | Command::Resume if self.session.is_none() => self.start(),
            Command::Resume => self.set_paused(false),
            Command::Pause if self.session.is_some() => self.set_paused(true),
            Command::Toggle | Command::Pause => {}
            Command::Stop => {
                self.halt();
                self.failure = None;
                self.paused = false;
                self.loaded = false;
                self.title.clear();
            }
            Command::Next | Command::Previous if !self.queue.is_empty() => {
                let len = self.queue.len();
                let step = if matches!(command, Command::Next) { 1 } else { len - 1 };
                self.position = (self.position + step) % len;
                self.start();
            }
            Command::Next | Command::Previous => {}
            Command::Volume(volume) => self.settings.volume.store(volume, Relaxed),
            Command::VolumeBy(step) => {
                let volume = self.settings.volume.load(Relaxed) as i16 + step as i16;
                self.settings.volume.store(volume.clamp(0, 100) as u8, Relaxed);
            }
            Command::ToggleMute => {
                self.settings.muted.fetch_xor(true, Relaxed);
            }
            Command::Output(id) => {
                *self.settings.output.lock().unwrap() = id;
                self.settings.output_epoch.fetch_add(1, Relaxed);
            }
            Command::Title(id, title) if current(id, &self.session) => self.title = title,
            Command::Loaded(id) if current(id, &self.session) => self.loaded = true,
            Command::Ended(id, detail) if current(id, &self.session) => {
                self.session = None;
                let message = if self.loaded { DISCONNECTED } else { UNPLAYABLE };
                self.failure = Some((message.into(), stream::clip(&detail, 200)));
                self.loaded = false;
            }
            Command::Title(..) | Command::Loaded(_) | Command::Ended(..) => {}
            Command::Quit => self.halt(),
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some((_, control)) = &self.session {
            control.set_paused(paused);
        }
    }

    fn halt(&mut self) {
        if let Some((_, control)) = self.session.take() {
            control.stop();
        }
    }

    fn start(&mut self) {
        self.halt();
        self.failure = None;
        self.paused = false;
        self.loaded = false;
        self.title.clear();
        let Some(station) = self.queue.get(self.position).cloned() else { return };
        self.next_id += 1;
        let id = self.next_id;
        let control = Arc::new(Control {
            settings: self.settings.clone(),
            stopped: AtomicBool::new(false),
            paused: Mutex::new(false),
            wake: Condvar::new(),
            cancel: Arc::default(),
        });
        let events = self.tx.clone();
        let session = control.clone();
        let spawned = thread::Builder::new()
            .name("radio-session".into())
            .spawn(move || run_session(id, station, session, events));
        match spawned {
            Ok(_) => self.session = Some((id, control)),
            Err(e) => self.failure = Some((UNPLAYABLE.into(), e.to_string())),
        }
    }

    fn status(&self) -> Status {
        let running = !self.queue.is_empty();
        let (error, error_detail) = self.failure.clone().unwrap_or_default();
        Status {
            running,
            stopped: running && self.session.is_none() && self.failure.is_none(),
            paused: self.failure.is_some() || self.paused,
            muted: self.settings.muted.load(Relaxed),
            title: self.title.clone(),
            position: running.then_some(self.position),
            count: self.queue.len(),
            volume: self.settings.volume.load(Relaxed),
            output: self.settings.output.lock().unwrap().clone(),
            loaded: self.loaded,
            error,
            error_detail,
            station: self.queue.get(self.position).cloned(),
        }
    }
}

fn run_session(id: u64, station: Station, control: Arc<Control>, events: Sender<Command>) {
    let result = unsafe { play_station(id, &station, &control, &events) };
    // Releases the socket now, so the network thread ends even if it is blocked in a read.
    control.cancel.cancel();
    if !control.stopped() {
        let detail = result.err().unwrap_or_else(|| "stream ended".into());
        let _ = events.send(Command::Ended(id, detail));
    }
}

/// COM (MTA) and Media Foundation for one session thread.
struct Com;
impl Com {
    unsafe fn init() -> Result<Self, String> {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(hr)?;
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
            CoUninitialize();
            return Err(hr(e));
        }
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

unsafe fn play_station(id: u64, station: &Station, control: &Control, events: &Sender<Command>) -> Result<(), String> {
    let _com = Com::init()?;
    // Read per play, like the original reads state.json on each action.
    let allow_fake_ip = StateStore::new().and_then(|s| s.allow_fake_ip()).unwrap_or(false);
    let titles = events.clone();
    let title: TitleSink = Arc::new(move |text| {
        let _ = titles.send(Command::Title(id, text));
    });
    let mut reader = stream::connect(&station.url, allow_fake_ip, title.clone(), control.cancel.clone())?;
    // About 1 MiB of compressed audio (~25 s at 320 kbps) rides out network stalls, like mpv's cache.
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, String>>(64);
    thread::Builder::new()
        .name("radio-network".into())
        .spawn(move || loop {
            let mut chunk = vec![0; 16384];
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    chunk.truncate(n);
                    if tx.send(Ok(chunk)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let mut demux = Demuxer::new(ChannelReader::new(rx), title).map_err(|e| e.to_string())?;
    let mut decoder: Option<Decoder> = None;
    let mut speaker = Speaker { control, output: None, epoch: 0, checked: Instant::now() };
    let mut loaded = false;
    while !control.stopped() {
        match demux.unit().map_err(|e| e.to_string())? {
            Unit::Config(config) => decoder = Some(Decoder::new(&config).map_err(hr)?),
            Unit::Data(packet) => {
                let decoder = decoder.as_mut().ok_or(stream::UNSUPPORTED)?;
                decoder.decode(&packet, |pcm, format| {
                    speaker.write(pcm, format)?;
                    if !loaded {
                        loaded = true;
                        let _ = events.send(Command::Loaded(id));
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(())
}

/// Feeds decoded PCM to WASAPI and applies pause, volume and output changes as they happen.
struct Speaker<'a> {
    control: &'a Control,
    output: Option<AudioOutput>,
    epoch: u64,
    checked: Instant,
}

impl Speaker<'_> {
    unsafe fn write(&mut self, pcm: &[u8], format: Format) -> Result<(), String> {
        let mut at = 0;
        loop {
            if self.control.stopped() {
                return Ok(());
            }
            if self.control.paused() {
                if let Some(output) = &mut self.output {
                    output.pause().map_err(hr)?;
                }
                self.control.wait_unpaused();
                continue;
            }
            self.refresh(format)?;
            let output = self.output.as_mut().expect("refresh opens the output");
            if at + output.frame_bytes() > pcm.len() {
                return Ok(());
            }
            match output.push(&pcm[at..]) {
                Ok(0) => thread::sleep(Duration::from_millis(20)),
                Ok(n) => at += n,
                // Endpoint unplugged or reconfigured: reopen (falls back to the default endpoint).
                Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => self.output = None,
                Err(e) => return Err(hr(e)),
            }
        }
    }

    unsafe fn refresh(&mut self, format: Format) -> Result<(), String> {
        let settings = &self.control.settings;
        let epoch = settings.output_epoch.load(Relaxed);
        if self.epoch != epoch || self.output.as_ref().is_some_and(|o| o.format != format) {
            self.epoch = epoch;
            self.output = None;
        }
        // Windows does not move a stream when the default endpoint changes; check once a second
        // instead of registering an IMMNotificationClient.
        if self.checked.elapsed() >= Duration::from_secs(1) {
            self.checked = Instant::now();
            if settings.output.lock().unwrap().is_empty() {
                let moved =
                    self.output.as_ref().is_some_and(|o| output::default_id().is_ok_and(|id| id != o.device_id));
                if moved {
                    self.output = None;
                }
            }
        }
        if self.output.is_none() {
            let selected = settings.output.lock().unwrap().clone();
            self.output = Some(AudioOutput::open(&selected, format).map_err(hr)?);
        }
        let output = self.output.as_mut().expect("opened above");
        output.set_gain(settings.gain()).map_err(hr)?;
        output.resume().map_err(hr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let (tx, _rx) = mpsc::channel();
        Engine {
            queue: Vec::new(),
            position: 0,
            session: None,
            next_id: 0,
            paused: false,
            failure: None,
            loaded: false,
            title: String::new(),
            settings: Arc::new(Settings {
                volume: AtomicU8::new(70),
                muted: AtomicBool::new(false),
                output: Mutex::new(String::new()),
                output_epoch: AtomicU64::new(0),
            }),
            tx,
        }
    }

    fn station(uuid: &str) -> Station {
        // Unroutable: sessions fail fast without touching the network.
        Station { uuid: uuid.into(), name: uuid.into(), url: "http://127.0.0.1:9/".into(), ..Default::default() }
    }

    #[test]
    fn failure_rules_and_queue_navigation() {
        let mut e = engine();
        assert!(!e.status().running);
        e.handle(Command::Play(vec![station("a"), station("b"), station("c")], 0));
        let id = e.session.as_ref().unwrap().0;
        e.handle(Command::Title(id, "Artist - Song".into()));
        e.handle(Command::Loaded(id));
        e.handle(Command::Title(id + 99, "stale".into()));
        let s = e.status();
        assert!(s.running && !s.stopped && !s.paused && s.loaded);
        assert_eq!((s.title.as_str(), s.position, s.count), ("Artist - Song", Some(0), 3));

        // A dropped stream after audio: "disconnected", stays on the station, paused.
        e.handle(Command::Ended(id, "x".repeat(300)));
        let s = e.status();
        assert_eq!((s.error.as_str(), s.error_detail.chars().count(), s.paused), (DISCONNECTED, 200, true));
        assert_eq!((s.position, s.stopped), (Some(0), false));

        // Toggle after a failure replays the same station.
        e.handle(Command::Toggle);
        let id = e.session.as_ref().unwrap().0;
        assert_eq!((e.status().error.as_str(), e.position), ("", 0));
        e.handle(Command::Ended(id, "refused".into()));
        assert_eq!(e.status().error, UNPLAYABLE);

        // Previous wraps; Stop keeps the queue and position.
        e.handle(Command::Previous);
        assert_eq!(e.status().position, Some(2));
        e.handle(Command::Pause);
        assert!(e.status().paused);
        e.handle(Command::Stop);
        let s = e.status();
        assert!(s.stopped && !s.paused && s.error.is_empty() && s.title.is_empty());
        assert_eq!(s.station.unwrap().uuid, "c");
        e.handle(Command::Next);
        assert_eq!(e.status().position, Some(0));
        e.handle(Command::Quit);
    }

    #[test]
    fn volume_curve_and_mute() {
        let mut e = engine();
        e.handle(Command::Volume(50));
        assert_eq!(e.settings.gain(), 0.125);
        e.handle(Command::ToggleMute);
        assert_eq!((e.settings.gain(), e.status().muted), (0.0, true));
        e.handle(Command::ToggleMute);
        assert_eq!(e.status().volume, 50);
        // Relative steps queue in order and clamp, unlike absolute values read from a snapshot.
        for _ in 0..16 {
            e.handle(Command::VolumeBy(5));
        }
        assert_eq!(e.status().volume, 100);
        e.handle(Command::Volume(3));
        e.handle(Command::VolumeBy(-5));
        assert_eq!(e.status().volume, 0);
    }
}
