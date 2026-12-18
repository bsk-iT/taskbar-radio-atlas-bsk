//! In-process radio player: one session thread per playing station (network → demux → Media
//! Foundation decoder → WASAPI), driven by a controller thread that owns the queue and status.
//! Behaviour follows the original's mpv + radio-status.lua rules (docs/spec/backend.md §2):
//! failures stop on the failed station, never reconnect or advance by themselves, and Next/Previous
//! wrap around the queue. F7 adds opt-in reconnect with backoff, a sleep timer with fade-out and
//! stream recording; with all three off the behaviour above is unchanged.

mod decode;
pub mod eq;
mod output;
pub(crate) mod record;
pub mod stream;

pub use output::Output;

use std::io::Read;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_INVALIDATED;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};

use crate::model::{self, Station};
use crate::net;
use crate::state::StateStore;
use decode::{hr, Decoder};
use output::{AudioOutput, Format};
use stream::{ChannelReader, Demuxer, TitleSink, Unit};

/// Failure messages (radio-status.lua:143), shown by the UI.
pub const DISCONNECTED: &str = "Stream desconectado";
pub const UNPLAYABLE: &str = "Não foi possível tocar esta estação";

/// One decoded video frame for the stage (F13 video mode), tightly packed BGRA, top-down.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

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
    /// Seconds left on the sleep timer, when one is running.
    pub sleep_left_secs: Option<u64>,
    /// A reconnect retry is pending (backoff running after a drop).
    pub reconnecting: bool,
    /// The playing stream is being recorded to a file.
    pub recording: bool,
    /// VOD playback position in seconds (0 for live radio).
    pub position_secs: u64,
    /// VOD track length when the queue slot knows it.
    pub duration_secs: Option<u64>,
    /// Media source label for the badge ("FLAC 24/96 via Demo", "YouTube Music"), empty = none.
    pub source_label: String,
    /// Latest decoded video frame (F13 video stage), when the session produces video.
    pub video_frame: Option<Arc<VideoFrame>>,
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
    SetEq(u8),
    PlayPodcasts(Vec<crate::podcasts::Episode>, usize),
    SetResumeHint(u64),
    SetAddons(Vec<crate::state::AddonEntry>),
    SetSubsonic(Option<(crate::subsonic::Config, Vec<u8>)>),
    PlaySubsonic(Vec<crate::subsonic::Song>, usize),
    PlayTracks(Vec<crate::yt::Track>, usize),
    AppendTracks(u64, Vec<crate::yt::Track>),
    SeekSecs(u64),
    TrackEnded(u64),
    SetReconnect(bool),
    SetRecording(bool),
    SleepSet(Option<Duration>),
    SleepTick(u64),
    SleepReached(u64),
    Retry(u64, Option<Station>),
    Fallback(u64, Option<Station>),
    Title(u64, String),
    Loaded(u64),
    Frame(u64, Arc<VideoFrame>),
    SetPreferVideo(bool),
    Ended(u64, String),
    Quit,
}

/// Live settings shared with the session threads.
struct Sleep {
    started: Instant,
    ends: Instant,
}

/// Fade length for a timer of `total`: a third of it, capped at three minutes (min 5 s, never
/// longer than the timer itself). Behaviour ported from NepTune's SleepTimer.
fn sleep_fade(total: Duration) -> Duration {
    let third = total / 3;
    let capped = third.min(Duration::from_secs(3 * 60)).max(Duration::from_secs(5));
    capped.min(total)
}

/// Raised-cosine falloff: 1 at the fade start, 0 at the end, halfway (0.5) in the middle.
fn sleep_gain_at(fraction: f32) -> f32 {
    let c = (fraction.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).cos();
    c * c
}

const MAX_ATTEMPTS: u32 = 3;

fn retry_delay(attempt: u32) -> Duration {
    match attempt {
        1 => Duration::from_secs(2),
        2 => Duration::from_secs(5),
        _ => Duration::from_secs(10),
    }
}

struct Settings {
    volume: AtomicU8,
    muted: AtomicBool,
    output: Mutex<String>,
    output_epoch: AtomicU64,
    recording: AtomicBool,
    sleep: Mutex<Option<Sleep>>,
    position_secs: AtomicU64,
    seek_request: Mutex<Option<u64>>,
    addons: Mutex<Vec<crate::state::AddonEntry>>,
    subsonic: Mutex<Option<(crate::subsonic::Config, Vec<u8>)>>,
    source_label: Mutex<String>,
    duration_hint: AtomicU64,
    eq_preset: AtomicU8,
    resume_hint: AtomicU64,
    /// F13: the UI is in Vídeos mode, so VOD sessions prefer the muxed video stream.
    prefer_video: AtomicBool,
}
impl Settings {
    /// mpv's volume curve: cubic, so the slider feels even. The sleep fade multiplies on top,
    /// so stopping the timer restores the volume instantly.
    fn gain(&self) -> f32 {
        if self.muted.load(Relaxed) {
            return 0.0;
        }
        let base = (self.volume.load(Relaxed) as f32 / 100.0).powi(3);
        let sleep = self.sleep.lock().unwrap();
        let Some(sleep) = sleep.as_ref() else { return base };
        let now = Instant::now();
        if now >= sleep.ends {
            return 0.0;
        }
        let total = sleep.ends - sleep.started;
        let fade = sleep_fade(total);
        let remaining = sleep.ends - now;
        if remaining >= fade {
            base
        } else {
            let fraction = 1.0 - remaining.as_secs_f32() / fade.as_secs_f32();
            base * sleep_gain_at(fraction)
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
            recording: AtomicBool::new(false),
            sleep: Mutex::new(None),
            position_secs: AtomicU64::new(0),
            seek_request: Mutex::new(None),
            addons: Mutex::new(Vec::new()),
            subsonic: Mutex::new(None),
            source_label: Mutex::new(String::new()),
            duration_hint: AtomicU64::new(0),
            eq_preset: AtomicU8::new(0),
            resume_hint: AtomicU64::new(0),
            prefer_video: AtomicBool::new(false),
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
            video_frame: None,
            reconnect: false,
            attempts: 0,
            generation: 0,
            fallback_used: false,
            durations: Vec::new(),
            sleep_gen: 0,
            sleep_ends: None,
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
    /// Opt-in: retry a dropped stream with backoff, then fall back to a similar station.
    /// F13: prefer muxed video for VOD tracks (set from the UI mode at activation time).
    pub fn set_prefer_video(&self, on: bool) {
        self.send(Command::SetPreferVideo(on));
    }

    pub fn set_reconnect(&self, on: bool) {
        self.send(Command::SetReconnect(on));
    }
    /// Opt-in: record the playing stream while it plays.
    pub fn set_recording(&self, on: bool) {
        self.send(Command::SetRecording(on));
    }
    /// Stop playback after `duration` (fading out over the last stretch); `None` cancels.
    pub fn set_sleep_timer(&self, duration: Option<Duration>) {
        self.send(Command::SleepSet(duration.filter(|d| !d.is_zero())));
    }
    /// Play YouTube Music tracks (VOD queue slots) starting at `index`.
    pub fn play_tracks(&self, tracks: Vec<crate::yt::Track>, index: usize) {
        self.send(Command::PlayTracks(tracks, index));
    }
    /// Seek the playing VOD track (no-op for live radio).
    pub fn seek_to(&self, secs: u64) {
        self.send(Command::SeekSecs(secs));
    }
    /// Lossless add-on services consulted before YouTube for VOD tracks (lookup order).
    pub fn set_addons(&self, addons: Vec<crate::state::AddonEntry>) {
        self.send(Command::SetAddons(addons));
    }
    /// Configured Subsonic server + DPAPI-protected secret blob for VOD resolution.
    pub fn set_subsonic(&self, config: Option<(crate::subsonic::Config, Vec<u8>)>) {
        self.send(Command::SetSubsonic(config));
    }
    /// Play Subsonic songs (second queue kind besides tracks/episodes).
    pub fn play_subsonic(&self, songs: Vec<crate::subsonic::Song>, index: usize) {
        self.send(Command::PlaySubsonic(songs, index));
    }
    /// EQ preset by id (0 flat, 1 bass, 2 vocal); applied live to the running stream.
    pub fn set_eq_preset(&self, preset: u8) {
        self.send(Command::SetEq(preset.min(2)));
    }
    /// Play podcast episodes (VOD slots) starting at `index`.
    pub fn play_podcasts(&self, episodes: Vec<crate::podcasts::Episode>, index: usize) {
        self.send(Command::PlayPodcasts(episodes, index));
    }
    /// Resume position for the next podcast play, in seconds (consumed by the session).
    pub fn set_resume_hint(&self, secs: u64) {
        self.send(Command::SetResumeHint(secs));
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
    video_frame: Option<Arc<VideoFrame>>,
    reconnect: bool,
    attempts: u32,
    generation: u64,
    fallback_used: bool,
    durations: Vec<Option<u64>>,
    sleep_gen: u64,
    sleep_ends: Option<Instant>,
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
                self.durations = vec![None; self.queue.len()];
                self.reset_retry();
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
                self.reset_retry();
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
            Command::PlayTracks(tracks, index) => {
                if !tracks.is_empty() {
                    self.durations = tracks.iter().map(|t| t.duration_secs).collect();
                    let seed = tracks[index.min(tracks.len() - 1)].video_id.clone();
                    self.queue = tracks.iter().map(crate::yt::Track::to_station).collect();
                    self.position = index.min(self.queue.len() - 1);
                    self.reset_retry();
                    self.start();
                    self.spawn_next_fetch(seed);
                }
            }
            Command::AppendTracks(gen, tracks) if gen == self.generation => {
                for track in tracks {
                    let station = track.to_station();
                    if self.queue.len() >= 50 || self.queue.iter().any(|s| s.uuid == station.uuid) {
                        continue;
                    }
                    self.queue.push(station);
                    self.durations.push(track.duration_secs);
                }
            }
            Command::SeekSecs(secs) => *self.settings.seek_request.lock().unwrap() = Some(secs),
            Command::TrackEnded(id) if current(id, &self.session) => {
                self.session = None;
                self.loaded = false;
                self.title.clear();
                self.paused = false;
                if self.position + 1 < self.queue.len() {
                    self.position += 1;
                    self.attempts = 0;
                    self.generation += 1;
                    self.failure = None;
                    let last = self.position + 1 == self.queue.len();
                    let seed = self.queue[self.position].url.clone();
                    self.start();
                    if last {
                        self.spawn_next_fetch(seed);
                    }
                }
            }
            Command::SetAddons(addons) => *self.settings.addons.lock().unwrap() = addons,
            Command::SetSubsonic(config) => *self.settings.subsonic.lock().unwrap() = config,
            Command::PlaySubsonic(songs, index) => {
                if !songs.is_empty() {
                    self.durations = songs.iter().map(|s| s.duration_secs).collect();
                    self.queue = songs.iter().map(crate::subsonic::Song::to_station).collect();
                    self.position = index.min(self.queue.len() - 1);
                    self.reset_retry();
                    self.start();
                }
            }
            Command::SetEq(preset) => self.settings.eq_preset.store(preset.min(2), Relaxed),
            Command::SetResumeHint(secs) => self.settings.resume_hint.store(secs, Relaxed),
            Command::PlayPodcasts(episodes, index) => {
                if !episodes.is_empty() {
                    self.durations = episodes.iter().map(|e| e.duration_secs).collect();
                    self.queue = episodes.iter().map(crate::podcasts::Episode::to_station).collect();
                    self.position = index.min(self.queue.len() - 1);
                    self.reset_retry();
                    self.start();
                }
            }
            Command::SetReconnect(on) => self.reconnect = on,
            Command::SetRecording(on) => self.settings.recording.store(on, Relaxed),
            Command::SleepSet(duration) => self.apply_sleep(duration),
            Command::SleepTick(gen) if gen == self.sleep_gen => {}
            Command::SleepReached(gen) if gen == self.sleep_gen => {
                self.clear_sleep();
                self.halt();
                self.failure = None;
                self.paused = false;
                self.loaded = false;
                self.title.clear();
            }
            Command::Retry(gen, station) if gen == self.generation && self.session.is_none() => {
                if let Some(station) = station {
                    if let Some(slot) = self.queue.get_mut(self.position) {
                        *slot = station;
                    }
                }
                self.failure = None;
                self.start();
            }
            Command::Fallback(gen, station) if gen == self.generation && self.session.is_none() => match station {
                Some(station) => {
                    if let Some(slot) = self.queue.get_mut(self.position) {
                        *slot = station;
                    }
                    self.attempts = 0;
                    self.fallback_used = true;
                    self.failure = None;
                    self.start();
                }
                None => {
                    let message = if self.loaded { DISCONNECTED } else { UNPLAYABLE };
                    self.failure = Some((message.into(), String::new()));
                    self.loaded = false;
                }
            },
            Command::SleepTick(..)
            | Command::SleepReached(..)
            | Command::Retry(..)
            | Command::Fallback(..)
            | Command::TrackEnded(..)
            | Command::AppendTracks(..) => {}
            Command::SetPreferVideo(on) => self.settings.prefer_video.store(on, Relaxed),
            Command::Frame(id, frame) if current(id, &self.session) => self.video_frame = Some(frame),
            Command::Frame(..) => {}
            Command::Title(id, title) if current(id, &self.session) => self.title = title,
            Command::Loaded(id) if current(id, &self.session) => {
                self.loaded = true;
                // Audio came back: the retry ladder starts over for the next drop.
                self.attempts = 0;
            }
            Command::Ended(id, detail) if current(id, &self.session) => self.on_ended(detail),
            Command::Title(..) | Command::Loaded(_) | Command::Ended(..) => {}
            Command::Quit => self.halt(),
        }
    }

    /// Manual navigation abandons any pending retry/fallback of the old station.
    fn reset_retry(&mut self) {
        self.generation += 1;
        self.attempts = 0;
        self.fallback_used = false;
    }

    fn on_ended(&mut self, detail: String) {
        self.session = None;
        let message = if self.loaded { DISCONNECTED } else { UNPLAYABLE }.to_owned();
        if self.reconnect && self.attempts < MAX_ATTEMPTS {
            self.attempts += 1;
            self.failure = Some((
                format!("Reconectando… tentativa {} de {MAX_ATTEMPTS}", self.attempts),
                stream::clip(&detail, 200),
            ));
            self.schedule_retry();
            return;
        }
        if self.reconnect && !self.fallback_used {
            self.failure = Some(("Buscando estação similar…".into(), stream::clip(&detail, 200)));
            self.schedule_fallback();
            return;
        }
        self.failure = Some((message, stream::clip(&detail, 200)));
        self.loaded = false;
    }

    /// After the backoff, re-resolve the station URL (fresh `url_resolved`) and retry in place.
    fn schedule_retry(&self) {
        let Some(station) = self.queue.get(self.position).cloned() else { return };
        let gen = self.generation;
        let delay = retry_delay(self.attempts);
        let tx = self.tx.clone();
        thread::spawn(move || {
            thread::sleep(delay);
            let fresh = crate::paths::cache_dir()
                .and_then(|dir| crate::api::Client::new(dir).resolve(&station.uuid).ok())
                .and_then(|rows| rows.into_iter().find(|s| s.uuid == station.uuid));
            let _ = tx.send(Command::Retry(gen, fresh));
        });
    }

    /// Retries exhausted: look for another station sharing the first tag and switch there once.
    fn schedule_fallback(&self) {
        let Some(station) = self.queue.get(self.position).cloned() else { return };
        let gen = self.generation;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let tag = station.tags.split(',').map(str::trim).find(|t| !t.is_empty()).unwrap_or("");
            let alt = if tag.is_empty() {
                None
            } else {
                crate::paths::cache_dir()
                    .and_then(|dir| crate::api::Client::new(dir).search(tag).ok())
                    .and_then(|rows| rows.into_iter().find(|s| s.uuid != station.uuid && model::is_http_url(&s.url)))
            };
            let _ = tx.send(Command::Fallback(gen, alt));
        });
    }

    fn apply_sleep(&mut self, duration: Option<Duration>) {
        self.sleep_gen += 1;
        let gen = self.sleep_gen;
        match duration {
            Some(duration) if !duration.is_zero() => {
                let started = Instant::now();
                let ends = started + duration;
                *self.settings.sleep.lock().unwrap() = Some(Sleep { started, ends });
                self.sleep_ends = Some(ends);
                let tx = self.tx.clone();
                thread::spawn(move || loop {
                    let remaining = ends.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        let _ = tx.send(Command::SleepReached(gen));
                        break;
                    }
                    thread::sleep(remaining.min(Duration::from_secs(30)));
                    let _ = tx.send(Command::SleepTick(gen));
                });
            }
            _ => self.clear_sleep(),
        }
    }

    fn clear_sleep(&mut self) {
        *self.settings.sleep.lock().unwrap() = None;
        self.sleep_ends = None;
    }

    /// Autoplay source: fetch the radio queue after `video_id` and append unseen tracks.
    fn spawn_next_fetch(&self, video_id: String) {
        if !is_video_id(&video_id) {
            return;
        }
        let gen = self.generation;
        let tx = self.tx.clone();
        thread::spawn(move || {
            if let Ok(tracks) = crate::yt::Client::new().next(&video_id) {
                let _ = tx.send(Command::AppendTracks(gen, tracks));
            }
        });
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
        self.settings.position_secs.store(0, Relaxed);
        *self.settings.seek_request.lock().unwrap() = None;
        self.settings.duration_hint.store(self.durations.get(self.position).copied().flatten().unwrap_or(0), Relaxed);
        self.settings.source_label.lock().unwrap().clear();
        self.failure = None;
        self.paused = false;
        self.loaded = false;
        self.title.clear();
        self.video_frame = None;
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
            sleep_left_secs: self.sleep_ends.and_then(|ends| {
                let remaining = ends.saturating_duration_since(Instant::now());
                (!remaining.is_zero()).then(|| remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0))
            }),
            reconnecting: self.reconnect && self.attempts > 0 && self.session.is_none(),
            recording: self.settings.recording.load(Relaxed),
            position_secs: self.settings.position_secs.load(Relaxed),
            duration_secs: if running {
                self.durations.get(self.position).copied().flatten().or_else(|| {
                    let d = self.settings.duration_hint.load(Relaxed);
                    (d > 0).then_some(d)
                })
            } else {
                None
            },
            source_label: self.settings.source_label.lock().unwrap().clone(),
            video_frame: self.video_frame.clone(),
        }
    }
}

fn run_session(id: u64, station: Station, control: Arc<Control>, events: Sender<Command>) {
    let result = unsafe { play_station(id, &station, &control, &events) };
    // Releases the socket now, so the network thread ends even if it is blocked in a read.
    control.cancel.cancel();
    if !control.stopped() {
        if result.is_ok()
            && (is_video_id(&station.url)
                || station.url.starts_with("pod:")
                || station.url.starts_with("file:")
                || station.url.starts_with("subsonic:"))
        {
            let _ = events.send(Command::TrackEnded(id));
        } else {
            let detail = result.err().unwrap_or_else(|| "stream ended".into());
            let _ = events.send(Command::Ended(id, detail));
        }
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
    if is_video_id(&station.url) {
        return play_vod(id, station, control, events);
    }
    if station.url.starts_with("pod:") {
        return play_podcast(id, station, control, events);
    }
    if let Some(path) = station.url.strip_prefix("file:") {
        apply_resume_hint(control);
        return play_vod_file(id, station, control, events, std::path::Path::new(path));
    }
    if station.url.starts_with("subsonic:") {
        return play_subsonic(id, station, control, events);
    }
    // Read per play, like the original reads state.json on each action.
    let allow_fake_ip = StateStore::new().and_then(|s| s.allow_fake_ip()).unwrap_or(false);
    let titles = events.clone();
    let title: TitleSink = Arc::new(move |text| {
        let _ = titles.send(Command::Title(id, text));
    });
    let mut reader = stream::connect(&station.url, allow_fake_ip, title.clone(), control.cancel.clone())?;
    // About 1 MiB of compressed audio (~25 s at 320 kbps) rides out network stalls, like mpv's cache.
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, String>>(64);
    // Post-ICY bytes are teed to the recorder here, before demuxing frames.
    let recorder = record::Recorder::new().map(|r| Arc::new(Mutex::new(r)));
    let rec_settings = control.settings.clone();
    let rec_name = station.name.clone();
    let rec_thread = recorder.clone();
    thread::Builder::new()
        .name("radio-network".into())
        .spawn(move || {
            loop {
                let mut chunk = vec![0; 16384];
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        chunk.truncate(n);
                        if rec_settings.recording.load(Relaxed) {
                            if let Some(rec) = &rec_thread {
                                let _ = rec.lock().unwrap().offer(&rec_name, &chunk);
                            }
                        }
                        if tx.send(Ok(chunk)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
            if let Some(rec) = &rec_thread {
                rec.lock().unwrap().close();
            }
        })
        .map_err(|e| e.to_string())?;
    let mut demux = Demuxer::new(ChannelReader::new(rx), title).map_err(|e| e.to_string())?;
    let mut decoder: Option<Decoder> = None;
    let mut speaker =
        Speaker { control, output: None, epoch: 0, checked: Instant::now(), eq: eq::EqChain::flat(), eq_id: 0 };
    let mut loaded = false;
    while !control.stopped() {
        match demux.unit().map_err(|e| e.to_string())? {
            Unit::Config(config) => {
                if let Some(rec) = &recorder {
                    let ext = match config.codec {
                        stream::Codec::Mp3 => "mp3",
                        stream::Codec::Mp2 => "mp2",
                        stream::Codec::Aac => "aac",
                        stream::Codec::Opus | stream::Codec::Vorbis => "ogg",
                    };
                    rec.lock().unwrap().set_codec(ext);
                }
                decoder = Some(Decoder::new(&config).map_err(hr)?);
            }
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

/// A queue slot url holding a bare YouTube video id (11 chars) instead of an http(s) stream.
pub fn is_video_id(url: &str) -> bool {
    url.len() == 11 && url.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// VOD session (F8 spike path): resolve the track, download it with the minting client's
/// headers (MF's own HTTP opener is refused by googlevideo without them), then decode the
/// finite temp file with IMFSourceReader. Shortcut: full download before first sample trades
/// startup latency for simplicity; upgrade path is a custom IMFByteStream over `net`.
/// Recording tee does not apply (bytes reach us post-decode as PCM).
/// Try the configured lossless add-ons (in order) for this track; the first strict match whose
/// stream downloads wins. Lossy addon copies are ignored — the YouTube path below is the
/// known-good fallback. Returns the temp file path and sets the source badge.
fn try_addon_download(station: &Station, control: &Control) -> Option<std::path::PathBuf> {
    let addons = control.settings.addons.lock().unwrap().clone();
    let duration = {
        let d = control.settings.duration_hint.load(Relaxed);
        (d > 0).then_some(d)
    };
    for entry in &addons {
        let Some(client) = crate::addons::Client::new(&entry.url) else { continue };
        let Ok(manifest) = client.manifest() else { continue };
        if !manifest.allow_downloads {
            continue;
        }
        for query in crate::addons::queries(&station.name, &station.tags) {
            let Ok(rows) = client.search(&query, &manifest) else { continue };
            let Some(best) = crate::addons::best_match(&station.name, &station.tags, duration, &rows) else { continue };
            let Ok(stream) = client.stream(&best.id, &manifest) else { continue };
            if !stream.is_lossless() {
                continue;
            }
            let base = entry.url.clone();
            let manifest2 = manifest.clone();
            let track_id = best.id.clone();
            let stem = format!("addon-{}", station.uuid);
            let outcome = download_url_temp(&stream.url, &[], &stem, stream.extension(), true, false, move || {
                let fresh = crate::addons::Client::new(&base).ok_or_else(|| "addon inválido".to_string())?;
                Ok(fresh.stream(&track_id, &manifest2)?.url)
            });
            if let Ok(path) = outcome {
                *control.settings.source_label.lock().unwrap() =
                    format!("{} via {}", stream.quality_label(), manifest.name);
                return Some(path);
            }
        }
    }
    None
}

/// VOD session: in Vídeos mode the muxed MP4 first (any failure falls through to audio:
/// add-on lossless, then the YouTube client walk); decode via SourceReader.
unsafe fn play_vod(id: u64, station: &Station, control: &Control, events: &Sender<Command>) -> Result<(), String> {
    let mut errors = Vec::new();
    if control.settings.prefer_video.load(Relaxed) {
        let client = crate::yt::Client::new();
        for identity in &crate::yt::PLAYER_CLIENTS {
            match download_video_temp(&client, identity, &station.url, &station.uuid) {
                Ok(path) => {
                    *control.settings.source_label.lock().unwrap() = "YouTube".to_owned();
                    let result = play_vod_file(id, station, control, events, &path);
                    let _ = std::fs::remove_file(path);
                    if result.is_ok() {
                        return result;
                    }
                    errors.push(format!("{}: {}", identity.name, result.unwrap_err()));
                }
                Err(e) => errors.push(format!("{}: {e}", identity.name)),
            }
        }
    }
    if let Some(path) = try_addon_download(station, control) {
        let result = play_vod_file(id, station, control, events, &path);
        let _ = std::fs::remove_file(path);
        if result.is_ok() {
            return result;
        }
        errors.push(format!("add-on: {}", result.unwrap_err()));
    }
    // A client can mint a URL the CDN then refuses (403 by client/IP): walk mint+download pairs.
    let client = crate::yt::Client::new();
    for identity in &crate::yt::PLAYER_CLIENTS {
        match download_stream_temp(&client, identity, &station.url, &station.uuid) {
            Ok(path) => {
                *control.settings.source_label.lock().unwrap() = "YouTube Music".to_owned();
                let result = play_vod_file(id, station, control, events, &path);
                let _ = std::fs::remove_file(path);
                if result.is_ok() {
                    return result;
                }
                errors.push(format!("{}: {}", identity.name, result.unwrap_err()));
            }
            Err(e) => errors.push(format!("{}: {e}", identity.name)),
        }
    }
    Err(errors.join(" · "))
}

fn download_stream_temp(
    client: &crate::yt::Client,
    identity: &crate::yt::PlayerClient,
    video_id: &str,
    stem: &str,
) -> Result<std::path::PathBuf, String> {
    let mut choice = client.resolve_stream_with(video_id, identity)?;
    let path = temp_path(stem, yt_temp_ext(&choice.mime));
    download_ranges(&mut choice.url, &choice.media_headers, &path, true, false, &mut || {
        Ok(client.resolve_stream_with(video_id, identity)?.url)
    })?;
    Ok(path)
}

fn download_video_temp(
    client: &crate::yt::Client,
    identity: &crate::yt::PlayerClient,
    video_id: &str,
    stem: &str,
) -> Result<std::path::PathBuf, String> {
    let mut choice = client.resolve_video_with(video_id, identity)?;
    let path = temp_path(stem, "mp4");
    download_ranges(&mut choice.url, &choice.media_headers, &path, true, false, &mut || {
        Ok(client.resolve_video_with(video_id, identity)?.url)
    })?;
    Ok(path)
}

fn temp_path(stem: &str, ext: &str) -> std::path::PathBuf {
    // Stems carry slot uuids (`vid:`/`pod:` prefixes are illegal in Windows file names).
    let safe: String = stem.chars().filter(|c| c.is_ascii_alphanumeric()).take(48).collect();
    std::env::temp_dir().join(format!("radio-vod-{}-{safe}.{ext}", std::process::id()))
}

fn yt_temp_ext(mime: &str) -> &'static str {
    if mime.contains("webm") {
        "webm"
    } else if mime.contains("mp4") {
        "m4a"
    } else {
        "bin"
    }
}

fn download_url_temp(
    url: &str,
    headers: &[(String, String)],
    stem: &str,
    ext: &str,
    https_only: bool,
    allow_private: bool,
    reresolve: impl FnMut() -> Result<String, String>,
) -> Result<std::path::PathBuf, String> {
    let path = temp_path(stem, ext);
    let mut owned = url.to_owned();
    let mut reresolve = reresolve;
    download_ranges(&mut owned, headers, &path, https_only, allow_private, &mut reresolve)?;
    Ok(path)
}

/// Bounded-range download shared by YouTube and add-on streams; `reresolve` mints a fresh URL
/// on a persistent 403 and the download resumes at the same offset.
fn download_ranges(
    url: &mut String,
    base_headers: &[(String, String)],
    path: &std::path::Path,
    https_only: bool,
    allow_private: bool,
    reresolve: &mut dyn FnMut() -> Result<String, String>,
) -> Result<(), String> {
    // googlevideo 403s long ranges (CI sweeps: 512 KiB at offset 0 passes, at offset >0 only
    // small ranges do); 64 KiB is the proven-safe size. Bodies are streamed to disk in pieces,
    // so a server that ignores Range (200 full body) works too — no per-response size ceiling.
    use std::io::{Read, Seek, SeekFrom, Write};
    const CHUNK: u64 = 64 * 1024;
    const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    // Full GET first (yt-dlp's proven residential path): googlevideo 403s the many-request
    // 64 KiB range pattern even from home IPs, but serves a single plain GET fine there.
    // Any failure (403 on datacenter IPs included) falls through to the chunked path below.
    {
        let opts = net::Options {
            connect_timeout: Duration::from_secs(10),
            timeout: Duration::from_secs(600),
            max_body: usize::MAX,
            https_only,
            allow_private,
            headers: base_headers.to_vec(),
            ..Default::default()
        };
        if let Ok(mut stream) = net::open(url.as_str(), &opts) {
            if stream.status == 200 {
                // None = no header (chunked ok); Some(None) = header present but garbage -> reject.
                let expected: Option<Option<u64>> = stream
                    .headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                    .map(|(_, v)| v.trim().parse::<u64>().ok());
                let full = (|| -> Result<u64, String> {
                    let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
                    let mut written = 0u64;
                    let mut buf = [0u8; 64 * 1024];
                    loop {
                        let n = stream.reader.read(&mut buf).map_err(|e| e.to_string())?;
                        if n == 0 {
                            break;
                        }
                        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                        written += n as u64;
                        if written > MAX_BYTES {
                            return Err("arquivo maior que 4 GiB".into());
                        }
                    }
                    Ok(written)
                })();
                let length_ok = match expected {
                    None => true,
                    Some(Some(e)) => full.as_ref().is_ok_and(|w| *w == e),
                    Some(None) => false,
                };
                match full {
                    Ok(_) if length_ok => return Ok(()),
                    _ => {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }
    let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut offset = 0u64;
    let mut total: Option<u64> = None;
    let mut reresolves = 0u32;
    let mut short_before = false;
    'chunks: loop {
        // First range stays small: an end past EOF earns a 403 from googlevideo. Its
        // Content-Range teaches the total size, and later ranges are clamped to it.
        let end = (offset + CHUNK).min(total.unwrap_or(u64::MAX));
        let mut headers = base_headers.to_vec();
        headers.push(("Range".to_owned(), format!("bytes={offset}-{}", end - 1)));
        let opts = net::Options {
            connect_timeout: Duration::from_secs(10),
            timeout: Duration::from_secs(60),
            max_body: CHUNK as usize,
            https_only,
            allow_private,
            headers,
            ..Default::default()
        };
        // The CDN 403s after ~1 MiB of sequential ranges on one signed URL (session/burst
        // limit): back off and retry the same chunk; the caller re-resolves on lasting failure.
        let mut retries = 0u32;
        let mut stream = 'retry: loop {
            match net::open(url.as_str(), &opts) {
                Ok(stream) if matches!(stream.status, 200 | 206) => break stream,
                Ok(stream) if stream.status == 416 && offset > 0 => break 'chunks,
                Ok(stream) if matches!(stream.status, 403 | 429) => {
                    retries += 1;
                    if retries > 4 {
                        // Signed URLs hit a byte/session ceiling mid-file: mint a fresh one and resume.
                        if reresolves >= 6 {
                            let _ = std::fs::remove_file(path);
                            return Err(format!("HTTP {}", stream.status));
                        }
                        reresolves += 1;
                        *url = reresolve()?;
                        retries = 0;
                        continue 'retry;
                    }
                    thread::sleep(Duration::from_millis(200 << (retries - 1)));
                }
                Ok(stream) => {
                    let _ = std::fs::remove_file(path);
                    return Err(format!("HTTP {}", stream.status));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(path);
                    return Err(e.to_string());
                }
            }
        };
        if total.is_none() {
            total = stream
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
                .and_then(|(_, value)| value.rsplit('/').next())
                .and_then(|n| n.trim().parse::<u64>().ok());
        }
        if stream.status == 200 {
            // Server ignored Range: rewind and stream the whole body as-is.
            file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            file.set_len(0).map_err(|e| e.to_string())?;
            offset = 0;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = stream.reader.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                offset += n as u64;
                if offset > MAX_BYTES {
                    let _ = std::fs::remove_file(path);
                    return Err("arquivo maior que 4 GiB".into());
                }
            }
            break 'chunks;
        }
        let mut remaining = end - offset;
        let before = offset;
        let mut buf = [0u8; 16 * 1024];
        while remaining > 0 {
            let take = remaining.min(buf.len() as u64) as usize;
            let n = stream.reader.read(&mut buf[..take]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            remaining -= n as u64;
            offset += n as u64;
        }
        if offset > MAX_BYTES {
            let _ = std::fs::remove_file(path);
            return Err("arquivo maior que 4 GiB".into());
        }
        if offset == before {
            // Zero progress: EOF only when the previous chunk already short-read (server at
            // end of file without Content-Range); a first zero-progress 206 is a truncated body.
            if short_before && total.is_none() {
                break 'chunks;
            }
            let _ = std::fs::remove_file(path);
            return Err("resposta curta do servidor".into());
        }
        short_before = remaining > 0;
        if total.is_some_and(|t| offset >= t) {
            break 'chunks;
        }
    }
    Ok(())
}

fn podcast_ext(url: &str) -> &'static str {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    for ext in ["mp3", "m4a", "ogg", "wav"] {
        if path.ends_with(ext) {
            return match ext {
                "mp3" => "mp3",
                "m4a" => "m4a",
                "ogg" => "ogg",
                _ => "wav",
            };
        }
    }
    "bin"
}

/// Move a stored resume hint into the seek queue (consumed by the session loop's seek handling).
fn apply_resume_hint(control: &Control) {
    let hint = control.settings.resume_hint.swap(0, Relaxed);
    if hint > 0 {
        *control.settings.seek_request.lock().unwrap() = Some(hint);
    }
}

/// Subsonic song session: mint the stream URL with the configured server, download it in
/// bounded ranges (LAN servers may be plain http), then decode the finite temp file.
unsafe fn play_subsonic(id: u64, station: &Station, control: &Control, events: &Sender<Command>) -> Result<(), String> {
    let Some((config, secret)) = control.settings.subsonic.lock().unwrap().clone() else {
        return Err("Subsonic não configurado".into());
    };
    let client = crate::subsonic::Client::new(config, &secret)?;
    apply_resume_hint(control);
    let url = client.stream_url(&station.uuid);
    let stem = format!(
        "subsonic-{}",
        station.uuid.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(48).collect::<String>()
    );
    let ext = if station.codec.is_empty() { "bin" } else { station.codec.as_str() };
    let song_id = station.uuid.clone();
    let path = download_url_temp(&url, &[], &stem, ext, false, true, move || Ok(client.stream_url(&song_id)))?;
    *control.settings.source_label.lock().unwrap() = "Subsonic".to_owned();
    let result = play_vod_file(id, station, control, events, &path);
    let _ = std::fs::remove_file(path);
    result
}

/// Podcast episode session: IMFSourceReader over the file URL directly, falling back to a
/// full download when the host refuses MF's opener. A stored resume hint seeds the first seek.
unsafe fn play_podcast(id: u64, station: &Station, control: &Control, events: &Sender<Command>) -> Result<(), String> {
    let url = &station.url[4..];
    apply_resume_hint(control);
    let wide = HSTRING::from(url);
    let direct = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None);
    match direct {
        Ok(reader) => play_reader(id, station, control, events, reader),
        Err(_) => {
            let stem = format!(
                "pod-{}",
                station
                    .uuid
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .take(48)
                    .collect::<String>()
            );
            let path =
                download_url_temp(url, &[], &stem, podcast_ext(url), false, false, || Err("sem re-resolve".into()))?;
            let result = play_vod_file(id, station, control, events, &path);
            let _ = std::fs::remove_file(path);
            result
        }
    }
}

unsafe fn play_vod_file(
    id: u64,
    station: &Station,
    control: &Control,
    events: &Sender<Command>,
    path: &std::path::Path,
) -> Result<(), String> {
    let path_text = path.to_string_lossy();
    let wide = HSTRING::from(path_text.as_ref());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None).map_err(hr)?;
    play_reader(id, station, control, events, reader)
}

// ---- F13 video stage: decoder MFT beside the audio reader (spike-proven path) ----

#[derive(Clone, Copy, PartialEq)]
enum Planar {
    Nv12,
    Iyuv,
}

struct VideoPipe {
    mft: IMFTransform,
    sample: IMFSample,
    buffer: IMFMediaBuffer,
    own: bool,
    planar: Planar,
    width: u32,
    height: u32,
    stride_y: usize,
    stride_c: usize,
    next_ts: i64,
    last_sent: i64,
    eof: bool,
}

fn fourcc4(s: &[u8; 4]) -> GUID {
    GUID::from_values(u32::from_le_bytes(*s), 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71])
}

unsafe fn find_video_decoder(subtype: GUID) -> Result<IMFTransform, String> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        None,
        &mut list,
        &mut count,
    )
    .map_err(hr)?;
    if count == 0 {
        return Err("sem decodificador de vídeo neste Windows".into());
    }
    let items = std::slice::from_raw_parts_mut(list, count as usize);
    let result =
        items[0].as_ref().map_or(Err("codec de vídeo não encontrado".to_owned()), |a| a.ActivateObject().map_err(hr));
    for item in items {
        drop(item.take());
    }
    CoTaskMemFree(Some(list.cast()));
    result
}

/// Picks an NV12 (preferred) or IYUV decoder output and negotiates it.
unsafe fn negotiate_video(mft: &IMFTransform) -> Result<(Planar, u32, u32, usize, usize), String> {
    let mut index = 0;
    while let Ok(t) = mft.GetOutputAvailableType(0, index) {
        let st = t.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
        let planar = if st == fourcc4(b"NV12") {
            Planar::Nv12
        } else if st == fourcc4(b"IYUV") {
            Planar::Iyuv
        } else {
            index += 1;
            continue;
        };
        let frame64 = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
        let (w, h) = ((frame64 >> 32) as u32, (frame64 & 0xFFFF_FFFF) as u32);
        if w == 0 || h == 0 {
            index += 1;
            continue;
        }
        let stride_y =
            t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| (v as i32).unsigned_abs() as usize).unwrap_or(w as usize);
        mft.SetOutputType(0, &t, 0).map_err(hr)?;
        let stride_c = match planar {
            Planar::Nv12 => stride_y,
            Planar::Iyuv => stride_y / 2,
        };
        return Ok((planar, w, h, stride_y, stride_c));
    }
    Err("sem saída NV12/IYUV no decodificador de vídeo".into())
}

unsafe fn setup_video(reader: &IMFSourceReader) -> Option<VideoPipe> {
    let fail = |e: String| {
        eprintln!("video setup: {e}");
        None
    };
    let index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let native = match reader.GetNativeMediaType(index, 0) {
        Ok(n) => n,
        Err(e) => return fail(hr(e)),
    };
    if native.GetGUID(&MF_MT_MAJOR_TYPE).unwrap_or_default() != MFMediaType_Video {
        return None;
    }
    let subtype = native.GetGUID(&MF_MT_SUBTYPE).ok()?;
    let mft = match find_video_decoder(subtype) {
        Ok(m) => m,
        Err(e) => return fail(e),
    };
    if let Err(e) = mft.SetInputType(0, &native, 0) {
        return fail(hr(e));
    }
    let (planar, width, height, stride_y, stride_c) = match negotiate_video(&mft) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    let info = match mft.GetOutputStreamInfo(0) {
        Ok(i) => i,
        Err(e) => return fail(hr(e)),
    };
    let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0;
    let buffer = match MFCreateMemoryBuffer(info.cbSize.max(65536)) {
        Ok(b) => b,
        Err(e) => return fail(hr(e)),
    };
    let sample = match MFCreateSample() {
        Ok(s) => s,
        Err(e) => return fail(hr(e)),
    };
    if own {
        let _ = sample.AddBuffer(&buffer);
    }
    Some(VideoPipe {
        mft,
        sample,
        buffer,
        own,
        planar,
        width,
        height,
        stride_y,
        stride_c,
        next_ts: i64::MIN,
        last_sent: i64::MIN / 2,
        eof: false,
    })
}

unsafe fn read_video_sample(reader: &IMFSourceReader) -> Result<Option<(i64, IMFSample)>, String> {
    let index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    loop {
        let mut flags = 0u32;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(index, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).map_err(hr)?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        if let Some(s) = sample {
            return Ok(Some((ts, s)));
        }
    }
}

impl VideoPipe {
    unsafe fn flush(&mut self) {
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        self.next_ts = i64::MIN;
        self.last_sent = i64::MIN / 2;
        self.eof = false;
    }

    unsafe fn renegotiate(&mut self) -> Result<(), String> {
        let (planar, w, h, sy, sc) = negotiate_video(&self.mft)?;
        self.planar = planar;
        self.width = w;
        self.height = h;
        self.stride_y = sy;
        self.stride_c = sc;
        let info = self.mft.GetOutputStreamInfo(0).map_err(hr)?;
        let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0;
        if own != self.own || info.cbSize > self.buffer.GetMaxLength().unwrap_or(0) {
            let buffer = MFCreateMemoryBuffer(info.cbSize.max(65536)).map_err(hr)?;
            let sample = MFCreateSample().map_err(hr)?;
            sample.AddBuffer(&buffer).map_err(hr)?;
            self.sample = sample;
            self.buffer = buffer;
            self.own = own;
        }
        Ok(())
    }

    unsafe fn drain(&mut self, audio_ts: i64, latest: &mut Option<(i64, Arc<VideoFrame>)>) -> Result<(), String> {
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if self.own {
                self.buffer.SetCurrentLength(0).map_err(hr)?;
                out.pSample = ManuallyDrop::new(Some(self.sample.clone()));
            }
            let mut status = 0u32;
            let result = self.mft.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
            let produced = ManuallyDrop::take(&mut out.pSample);
            drop(ManuallyDrop::take(&mut out.pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.renegotiate()?;
                    continue;
                }
                Err(e) => return Err(hr(e)),
            }
            let Some(produced) = produced else { break };
            let ts = produced.GetSampleTime().unwrap_or(0);
            // Drop frames far ahead of the audio clock or older than the send throttle (~30 fps).
            if ts > audio_ts + 400_000 || ts < self.last_sent + 330_000 {
                continue;
            }
            let buffer = produced.ConvertToContiguousBuffer().map_err(hr)?;
            let mut data = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
            let bytes = if data.is_null() || len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(data, len as usize).to_vec()
            };
            let _ = buffer.Unlock();
            if let Some(bgra) =
                planar_to_bgra(&bytes, self.width, self.height, self.planar, self.stride_y, self.stride_c)
            {
                *latest = Some((ts, Arc::new(VideoFrame { width: self.width, height: self.height, bgra })));
            }
        }
        Ok(())
    }

    unsafe fn feed(
        &mut self,
        reader: &IMFSourceReader,
        id: u64,
        audio_ts: i64,
        events: &Sender<Command>,
    ) -> Result<(), String> {
        if self.eof {
            return Ok(());
        }
        let mut latest: Option<(i64, Arc<VideoFrame>)> = None;
        for _ in 0..8 {
            if self.next_ts > audio_ts + 2_000_000 {
                break;
            }
            let Some((ts, sample)) = read_video_sample(reader)? else {
                self.eof = true;
                break;
            };
            self.next_ts = ts;
            match self.mft.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain(audio_ts, &mut latest)?;
                    self.mft.ProcessInput(0, &sample, 0).map_err(hr)?;
                }
                Err(e) => return Err(hr(e)),
            }
            self.drain(audio_ts, &mut latest)?;
        }
        if let Some((ts, frame)) = latest {
            self.last_sent = ts;
            let _ = events.send(Command::Frame(id, frame));
        }
        Ok(())
    }
}

/// Planar YUV (NV12/IYUV) to packed BGRA, BT.601 limited-range. `None` when the sample
/// does not cover the expected planes (odd sizes included).
fn planar_to_bgra(data: &[u8], w: u32, h: u32, planar: Planar, stride_y: usize, stride_c: usize) -> Option<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || w % 2 == 1 || h % 2 == 1 {
        return None;
    }
    let y_size = stride_y.checked_mul(h)?;
    let need = match planar {
        Planar::Nv12 => y_size.checked_add(stride_c.checked_mul(h / 2)?)?,
        Planar::Iyuv => y_size.checked_add(2 * stride_c.checked_mul(h / 2)?)?,
    };
    if data.len() < need {
        return None;
    }
    fn conv(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
        let c = y as f32 - 16.0;
        let d = u as f32 - 128.0;
        let e = v as f32 - 128.0;
        let r = (1.164 * c + 1.596 * e).round().clamp(0.0, 255.0) as u8;
        let g = (1.164 * c - 0.813 * e - 0.391 * d).round().clamp(0.0, 255.0) as u8;
        let b = (1.164 * c + 2.018 * d).round().clamp(0.0, 255.0) as u8;
        (b, g, r)
    }
    let mut out = vec![0u8; w * h * 4];
    for yy in 0..h {
        for xx in (0..w).step_by(2) {
            let (u, v) = match planar {
                Planar::Nv12 => {
                    let i = y_size + (yy / 2) * stride_c + xx;
                    (data[i], data[i + 1])
                }
                Planar::Iyuv => {
                    let u = data[y_size + (yy / 2) * stride_c + xx / 2];
                    let v = data[y_size + stride_c * (h / 2) + (yy / 2) * stride_c + xx / 2];
                    (u, v)
                }
            };
            for dx in 0..2 {
                let (b, g, r) = conv(data[yy * stride_y + xx + dx], u, v);
                let o = (yy * w + xx + dx) * 4;
                out[o] = b;
                out[o + 1] = g;
                out[o + 2] = r;
                out[o + 3] = 255;
            }
        }
    }
    Some(out)
}

unsafe fn play_reader(
    id: u64,
    station: &Station,
    control: &Control,
    events: &Sender<Command>,
    reader: IMFSourceReader,
) -> Result<(), String> {
    // Probed duration feeds the seekbar when the queue slot does not know one (local files).
    // Presentation attributes live on MF_SOURCE_READER_MEDIASOURCE; MF_PD_DURATION is
    // VT_UI8 (21) hns units — read the COM union by layout (VT_I8 = 20 also accepted).
    if let Ok(probe) = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) {
        let hns = unsafe {
            let base = &probe as *const windows::core::PROPVARIANT as *const u8;
            match std::ptr::read_unaligned(base.cast::<u16>()) {
                20 => std::ptr::read_unaligned(base.add(8).cast::<i64>()).max(0) as u64,
                21 => std::ptr::read_unaligned(base.add(8).cast::<u64>()),
                _ => 0,
            }
        };
        if hns > 0 {
            control.settings.duration_hint.store(hns / 10_000_000, Relaxed);
        }
    }
    let native = reader.GetNativeMediaType(0, 0).map_err(hr)?;
    let rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).map_err(hr)?;
    let channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(hr)?;
    let out = MFCreateMediaType().map_err(hr)?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(hr)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).map_err(hr)?;
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).map_err(hr)?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels).map_err(hr)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32).map_err(hr)?;
    reader.SetCurrentMediaType(0, None, &out).map_err(hr)?;
    // F13 video stage: in Vídeos mode, decode the video stream alongside the audio.
    let mut video_pipe = if control.settings.prefer_video.load(Relaxed) { setup_video(&reader) } else { None };
    let format = Format { rate, channels, bits: 16, float: false };
    let mut speaker =
        Speaker { control, output: None, epoch: 0, checked: Instant::now(), eq: eq::EqChain::flat(), eq_id: 0 };
    let mut loaded = false;
    while !control.stopped() {
        if let Some(secs) = control.settings.seek_request.lock().unwrap().take() {
            let position = windows::core::PROPVARIANT::from((secs * 10_000_000) as i64);
            let format = windows::core::GUID::default();
            reader.SetCurrentPosition(&format, &position).map_err(hr)?;
            // Drain the sample still stamped before the seek point (F8 spike finding).
            let _ = read_vod_sample(&reader)?;
            if let Some(pipe) = video_pipe.as_mut() {
                pipe.flush();
            }
            continue;
        }
        let Some((ts, float_pcm)) = read_vod_sample(&reader)? else { break };
        let mut pcm16 = Vec::with_capacity(float_pcm.len() / 2);
        for chunk in float_pcm.as_chunks::<4>().0 {
            let f = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).clamp(-1.0, 1.0);
            pcm16.extend_from_slice(&((f * 32767.0) as i16).to_le_bytes());
        }
        speaker.write(&pcm16, format)?;
        control.settings.position_secs.store((ts / 10_000_000).max(0) as u64, Relaxed);
        if let Some(pipe) = video_pipe.as_mut() {
            if let Err(e) = pipe.feed(&reader, id, ts, events) {
                eprintln!("video: {e}");
                video_pipe = None;
            }
        }
        if !loaded {
            loaded = true;
            let _ = events.send(Command::Title(id, station.name.clone()));
            let _ = events.send(Command::Loaded(id));
        }
    }
    Ok(())
}

/// One decoded float-PCM sample from the SourceReader; `None` at end of stream.
unsafe fn read_vod_sample(reader: &IMFSourceReader) -> Result<Option<(i64, Vec<u8>)>, String> {
    loop {
        let mut flags = 0u32;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(0, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).map_err(hr)?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        let Some(sample) = sample else { continue };
        let buffer = sample.ConvertToContiguousBuffer().map_err(hr)?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
        let bytes = if data.is_null() || len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data, len as usize).to_vec()
        };
        let _ = buffer.Unlock();
        return Ok(Some((ts, bytes)));
    }
}

/// Feeds decoded PCM to WASAPI and applies pause, volume and output changes as they happen.
struct Speaker<'a> {
    control: &'a Control,
    output: Option<AudioOutput>,
    epoch: u64,
    checked: Instant,
    eq: eq::EqChain,
    eq_id: u8,
}

impl Speaker<'_> {
    unsafe fn write(&mut self, pcm: &[u8], format: Format) -> Result<(), String> {
        let preset = eq::EqPreset::from_u8(self.control.settings.eq_preset.load(Relaxed));
        if preset == eq::EqPreset::Flat {
            if self.eq_id != 0 {
                self.eq.reset();
                self.eq_id = 0;
            }
            return self.write_inner(pcm, format);
        }
        if self.eq_id != preset.id() || self.eq.channels() != format.channels as usize {
            self.eq = eq::EqChain::new(preset, format.rate, format.channels as usize);
            self.eq_id = preset.id();
        }
        let processed = self.eq.process_pcm(pcm, format);
        self.write_inner(&processed, format)
    }

    unsafe fn write_inner(&mut self, pcm: &[u8], format: Format) -> Result<(), String> {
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
            video_frame: None,
            reconnect: false,
            attempts: 0,
            generation: 0,
            fallback_used: false,
            durations: Vec::new(),
            sleep_gen: 0,
            sleep_ends: None,
            settings: Arc::new(Settings {
                volume: AtomicU8::new(70),
                muted: AtomicBool::new(false),
                output: Mutex::new(String::new()),
                output_epoch: AtomicU64::new(0),
                recording: AtomicBool::new(false),
                sleep: Mutex::new(None),
                position_secs: AtomicU64::new(0),
                seek_request: Mutex::new(None),
                addons: Mutex::new(Vec::new()),
                subsonic: Mutex::new(None),
                source_label: Mutex::new(String::new()),
                duration_hint: AtomicU64::new(0),
                eq_preset: AtomicU8::new(0),
                resume_hint: AtomicU64::new(0),
                prefer_video: AtomicBool::new(false),
            }),
            tx,
        }
    }

    #[test]
    fn temp_path_stem_is_windows_safe() {
        let path = temp_path("vid:dQw_4w9WgXcQ", "mp4");
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(!name.contains(':'), "{name}");
        assert_eq!(name.matches('.').count(), 1, "{name}");
        assert!(name.ends_with(".mp4"), "{name}");
    }

    #[test]
    fn nv12_gray_and_red() {
        // 2x2 NV12: Y all 128, UV neutral -> mid gray on every pixel.
        let gray = planar_to_bgra(&[128, 128, 128, 128, 128, 128], 2, 2, Planar::Nv12, 2, 2).unwrap();
        assert_eq!(gray.len(), 16);
        for i in (0..gray.len()).step_by(4) {
            let px = &gray[i..i + 4];
            assert!((px[0] as i32 - 130).abs() <= 2 && px[0] == px[2], "{px:?}");
            assert_eq!(px[3], 255);
        }
        // Strong red chroma (V=255) pushes R up and B down.
        let red = planar_to_bgra(&[76, 76, 76, 76, 85, 255], 2, 2, Planar::Nv12, 2, 2).unwrap();
        assert!(red[2] > 180, "{red:?}");
        assert!(red[0] < 90, "{red:?}");
        // Short sample is refused, not panicked.
        assert!(planar_to_bgra(&[128], 2, 2, Planar::Nv12, 2, 2).is_none());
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

    #[test]
    fn sleep_fade_and_gain_math() {
        assert_eq!(sleep_fade(Duration::from_secs(90 * 60)), Duration::from_secs(3 * 60));
        assert_eq!(sleep_fade(Duration::from_secs(30)), Duration::from_secs(10));
        assert_eq!(sleep_fade(Duration::from_secs(9)), Duration::from_secs(5));
        assert_eq!(sleep_fade(Duration::from_secs(2)), Duration::from_secs(2));
        assert!((sleep_gain_at(0.0) - 1.0).abs() < 1e-6);
        assert!((sleep_gain_at(0.5) - 0.5).abs() < 1e-6);
        assert!(sleep_gain_at(1.0).abs() < 1e-6);
        assert_eq!(retry_delay(1), Duration::from_secs(2));
        assert_eq!(retry_delay(2), Duration::from_secs(5));
        assert_eq!(retry_delay(3), Duration::from_secs(10));
    }

    #[test]
    fn sleep_timer_expiry_stops_and_stale_ticks_are_ignored() {
        let mut e = engine();
        e.handle(Command::Play(vec![station("a")], 0));
        assert!(e.session.is_some());
        e.handle(Command::SleepSet(Some(Duration::from_secs(120))));
        let s = e.status();
        assert!(matches!(s.sleep_left_secs, Some(119..=120)), "{:?}", s.sleep_left_secs);
        // Not in the fade yet: full cubic gain.
        assert!((e.settings.gain() - 0.343).abs() < 1e-6);
        e.handle(Command::SleepReached(999));
        assert!(e.session.is_some());
        e.handle(Command::SleepReached(e.sleep_gen));
        let s = e.status();
        assert!(e.session.is_none() && s.stopped && s.sleep_left_secs.is_none());
        assert!((e.settings.gain() - 0.343).abs() < 1e-6);
        e.handle(Command::Quit);
    }

    #[test]
    fn reconnect_ladder_then_one_fallback() {
        let mut e = engine();
        e.handle(Command::SetReconnect(true));
        e.handle(Command::Play(vec![station("a"), station("b")], 0));
        let gen = e.generation;
        for try_no in 1..=MAX_ATTEMPTS {
            let id = e.session.as_ref().unwrap().0;
            e.handle(Command::Ended(id, "drop".into()));
            let s = e.status();
            assert!(s.error.contains("Reconectando"), "{s:?}");
            assert!(s.error.matches(&try_no.to_string()).count() >= 1, "{s:?}");
            assert!(s.reconnecting);
            e.handle(Command::Retry(gen, None));
            assert!(e.session.is_some() && e.status().error.is_empty());
        }
        // Third retry down: fallback search instead of a fourth retry.
        let id = e.session.as_ref().unwrap().0;
        e.handle(Command::Ended(id, "drop".into()));
        assert_eq!(e.status().error, "Buscando estação similar…");
        e.handle(Command::Fallback(gen, Some(station("z"))));
        let s = e.status();
        assert_eq!(s.station.unwrap().uuid, "z");
        assert!(e.session.is_some());
        // The fallback station gets its own ladder, then the ladder ends for good.
        for _ in 0..MAX_ATTEMPTS {
            let id = e.session.as_ref().unwrap().0;
            e.handle(Command::Ended(id, "drop".into()));
            e.handle(Command::Retry(gen, None));
        }
        let id = e.session.as_ref().unwrap().0;
        e.handle(Command::Ended(id, "drop".into()));
        assert_eq!(e.status().error, UNPLAYABLE);
        e.handle(Command::Quit);
    }

    fn track(id: &str, title: &str, secs: u64) -> crate::yt::Track {
        crate::yt::Track {
            video_id: id.to_owned(),
            title: title.to_owned(),
            artist: "Artist".into(),
            duration_secs: Some(secs),
            thumb: String::new(),
            kind: model::KIND_TRACK,
        }
    }

    #[test]
    fn vod_slot_detection_and_queue() {
        assert!(is_video_id("dQw4w9WgXcQ"));
        assert!(!is_video_id("https://example.com/stream"));
        assert!(!is_video_id("short"));
        assert!(!is_video_id(""));
        let mut e = engine();
        e.handle(Command::PlayTracks(vec![track("AAAAAAAAAAA", "One", 61), track("BBBBBBBBBBB", "Two", 62)], 0));
        let s = e.status();
        assert_eq!(s.count, 2);
        assert_eq!(s.station.unwrap().url, "AAAAAAAAAAA");
        assert_eq!(s.duration_secs, Some(61));
        assert!(e.session.is_some());
        // Natural end advances to the next track; append dedupes by video id.
        let id = e.session.as_ref().unwrap().0;
        e.handle(Command::TrackEnded(id));
        assert_eq!(e.status().station.unwrap().url, "BBBBBBBBBBB");
        assert_eq!(e.status().duration_secs, Some(62));
        e.handle(Command::AppendTracks(
            e.generation,
            vec![track("BBBBBBBBBBB", "Two", 62), track("CCCCCCCCCCC", "Three", 63)],
        ));
        // A fetch started for an older queue position must not append into the current one.
        e.handle(Command::AppendTracks(999, vec![track("DDDDDDDDDDD", "Stale", 10)]));
        assert_eq!(e.status().count, 3);
        assert_eq!(e.status().count, 3);
        // Stale TrackEnded (old session) is ignored.
        e.handle(Command::TrackEnded(id));
        assert_eq!(e.status().station.unwrap().url, "BBBBBBBBBBB");
        e.handle(Command::Quit);
    }

    #[test]
    fn reconnect_off_keeps_original_failure() {
        let mut e = engine();
        e.handle(Command::Play(vec![station("a")], 0));
        let id = e.session.as_ref().unwrap().0;
        e.handle(Command::Ended(id, "drop".into()));
        assert_eq!(e.status().error, UNPLAYABLE);
        assert!(!e.status().reconnecting);
        e.handle(Command::SetRecording(true));
        assert!(e.status().recording);
        e.handle(Command::Quit);
    }
}
