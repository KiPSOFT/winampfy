// Adapted from the existing Winampfy Rust playback engine; no Tauri or WebView.
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use librespot::{
    connect::{ConnectConfig, LoadRequest, LoadRequestOptions, Spirc},
    core::{
        SpotifyUri, authentication::Credentials, cache::Cache, config::SessionConfig,
        session::Session,
    },
    metadata::audio::UniqueFields,
    metadata::{Metadata, Playlist, Track},
    playback::{
        audio_backend::{self, Sink, SinkResult},
        config::{
            AudioFormat, Bitrate, NormalisationMethod, NormalisationType, PlayerConfig, VolumeCtrl,
        },
        convert::Converter,
        decoder::AudioPacket,
        mixer::{Mixer, MixerConfig, VolumeGetter, mappings::MappedCtrl},
        player::{Player, PlayerEvent},
    },
};
use protobuf::Message;
use protobuf_json_mapping as json_mapping;
use serde::Serialize;
use tokio::sync::RwLock;

use librespot::protocol::context_page::ContextPage;

const DEVICE_NAME: &str = "Winampfy";
const OAUTH_REDIRECT: &str = "http://127.0.0.1:8898/login";
const AUDIO_CACHE_LIMIT: u64 = 256 * 1024 * 1024;
const VISUALIZER_SAMPLE_LIMIT: usize = 2048;
const DEFAULT_VOLUME: u8 = 72;

fn protocol_volume(percent: u8) -> u16 {
    (u16::MAX as u32 * percent.min(100) as u32 / 100) as u16
}

// Connect reads the raw volume back when starting playback. Keep it exact
// instead of reverse-converting the rounded logarithmic gain each time. The
// audio thread still reads a cached gain with no locks or logarithms.
#[derive(Clone)]
struct LocalMixer {
    state: Arc<AtomicU64>,
    curve: VolumeCtrl,
}

impl Mixer for LocalMixer {
    fn open(config: MixerConfig) -> Result<Self, librespot::core::Error> {
        let mixer = Self {
            state: Arc::new(AtomicU64::new(0)),
            curve: config.volume_ctrl,
        };
        mixer.set_volume(protocol_volume(DEFAULT_VOLUME));
        Ok(mixer)
    }

    fn volume(&self) -> u16 {
        self.state.load(Ordering::Acquire) as u16
    }

    fn set_volume(&self, volume: u16) {
        let gain = self.curve.to_mapped(volume) as f32;
        self.state.store(
            (u64::from(gain.to_bits()) << 16) | u64::from(volume),
            Ordering::Release,
        );
    }

    fn get_soft_volume(&self) -> Box<dyn VolumeGetter + Send> {
        Box::new(self.clone())
    }
}

impl VolumeGetter for LocalMixer {
    fn attenuation_factor(&self) -> f64 {
        f32::from_bits((self.state.load(Ordering::Acquire) >> 16) as u32).into()
    }
}

struct VolumeState {
    desired: u16,
    active: Option<Arc<dyn Mixer>>,
}

impl Default for VolumeState {
    fn default() -> Self {
        Self {
            desired: protocol_volume(DEFAULT_VOLUME),
            active: None,
        }
    }
}

impl VolumeState {
    fn set_desired(&mut self, volume: u16) {
        self.desired = volume;
        if let Some(mixer) = &self.active {
            mixer.set_volume(volume);
        }
    }

    fn connect(&mut self, mixer: Arc<dyn Mixer>) {
        mixer.set_volume(self.desired);
        self.active = Some(mixer);
    }
}

fn player_config() -> PlayerConfig {
    PlayerConfig {
        bitrate: Bitrate::Bitrate320,
        position_update_interval: Some(Duration::from_millis(250)),
        // The app queues individual tracks; use each track's loudness
        // metadata even for adjacent tracks from different albums.
        normalisation: true,
        normalisation_type: NormalisationType::Track,
        // Select one gain per track, without the default dynamic limiter
        // changing the gain around peaks during the song.
        normalisation_method: NormalisationMethod::Basic,
        ..PlayerConfig::default()
    }
}

#[derive(Clone, Default, Serialize)]
pub struct VisualizerFrame {
    pub(crate) sequence: u64,
    pub(crate) samples: Vec<f32>,
}

/// Mirrors a small, mono slice of each decoded PCM packet while forwarding the
/// original packet to librespot's real audio sink. Consumers use only the
/// mirrored signal and do not send a second stream to the speakers.
struct VisualizerSink {
    inner: Box<dyn Sink>,
    frame: Arc<Mutex<VisualizerFrame>>,
    enabled: Arc<AtomicUsize>,
    output_held: Arc<AtomicBool>,
}

impl Sink for VisualizerSink {
    fn start(&mut self) -> SinkResult<()> {
        self.inner.start()
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.inner.stop()
    }

    fn write(&mut self, mut packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        // Keep the sink clock paced while silencing packets already in flight
        // after Pause/Stop. Spotify Connect can still race a late load.
        if self.output_held.load(Ordering::Acquire) {
            if let AudioPacket::Samples(samples) = &mut packet {
                samples.fill(0.);
                return self.inner.write(packet, converter);
            }
            // This app uses decoded PCM, not compressed passthrough.
            return Ok(());
        }
        if self.enabled.load(Ordering::Relaxed) > 0
            && let AudioPacket::Samples(samples) = &packet
        {
            let start = (samples.len() / 2).saturating_sub(VISUALIZER_SAMPLE_LIMIT) * 2;
            // Never block the audio sink on a visualizer. Preserve contiguous
            // samples so FFT bins and projectM use the real sample rate.
            if let Ok(mut frame) = self.frame.try_lock() {
                frame.samples.clear();
                frame.samples.extend(
                    samples[start..]
                        .chunks_exact(2)
                        .map(|channels| ((channels[0] + channels[1]) * 0.5) as f32),
                );
                frame.sequence = frame.sequence.wrapping_add(1);
            }
        }
        self.inner.write(packet, converter)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct PlayerStatus {
    pub(crate) state: String,
    pub(crate) device_name: String,
    pub(crate) message: String,
    pub(crate) track_title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) track_uri: Option<String>,
    pub(crate) duration_ms: Option<u32>,
    pub(crate) position_ms: Option<u32>,
    pub(crate) track_sequence: u64,
    pub(crate) advance_sequence: u64,
    #[serde(skip)]
    advance_revision: u64,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct SpotifySearchTrack {
    pub(crate) uri: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
    pub(crate) duration_ms: u32,
}

#[derive(Clone, Serialize)]
pub struct SpotifyPlaylistSummary {
    pub(crate) uri: String,
    pub(crate) name: String,
    pub(crate) owner: String,
    pub(crate) track_count: u32,
    pub(crate) is_public: bool,
    pub(crate) is_collaborative: bool,
}

#[derive(Clone, Serialize)]
pub struct PlaylistLoadProgress {
    pub(crate) added: u32,
    pub(crate) total: u32,
    pub(crate) remaining: u32,
    pub(crate) skipped: u32,
}

impl Default for PlayerStatus {
    fn default() -> Self {
        Self {
            state: "disconnected".into(),
            device_name: DEVICE_NAME.into(),
            message: "Spotify Premium hesabınızla bağlanın".into(),
            track_title: None,
            artist: None,
            track_uri: None,
            duration_ms: None,
            position_ms: None,
            track_sequence: 0,
            advance_sequence: 0,
            advance_revision: 0,
        }
    }
}

pub struct VisualizerCapture(Arc<AtomicUsize>);
impl Drop for VisualizerCapture {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PlaybackIntent {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PlaybackControl {
    intent: PlaybackIntent,
    revision: u64,
}

impl PlaybackControl {
    fn command(&mut self, intent: PlaybackIntent) {
        self.intent = intent;
        self.revision = self.revision.wrapping_add(1);
    }

    fn can_advance(self, status: &PlayerStatus) -> bool {
        self.intent == PlaybackIntent::Playing
            && status.state == "ended"
            && status.advance_revision == self.revision
    }
}

/// A guardian operation and a user command must not enqueue competing
/// librespot requests. Validate the captured intent under the same lock used
/// by the command right before enqueueing the automatic operation.
fn if_current_transport(
    control: &Mutex<PlaybackControl>,
    expected: PlaybackControl,
    action: impl FnOnce(),
) {
    if let Ok(current) = control.lock()
        && *current == expected
    {
        action();
    }
}

pub struct PlayerState {
    status: Arc<RwLock<PlayerStatus>>,
    spirc: Arc<Mutex<Option<Spirc>>>,
    session: Arc<Mutex<Option<Session>>>,
    volume: Arc<Mutex<VolumeState>>,
    queue: Arc<Mutex<Vec<String>>>,
    current_index: Arc<Mutex<Option<usize>>>,
    last_uri: Arc<Mutex<Option<String>>>,
    playback: Arc<Mutex<PlaybackControl>>,
    player_generation: Arc<AtomicU64>,
    decoder: Arc<Mutex<Weak<Player>>>,
    output_held: Arc<AtomicBool>,
    visualizer_frame: Arc<Mutex<VisualizerFrame>>,
    queue_mode: Arc<Mutex<(bool, bool)>>,
    visualizer_enabled: Arc<AtomicUsize>,
}

impl PlayerState {
    pub fn new() -> Self {
        Self {
            status: Arc::new(RwLock::new(PlayerStatus::default())),
            spirc: Arc::new(Mutex::new(None)),
            session: Arc::new(Mutex::new(None)),
            volume: Arc::new(Mutex::new(VolumeState::default())),
            queue: Arc::new(Mutex::new(Vec::new())),
            current_index: Arc::new(Mutex::new(None)),
            last_uri: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackControl::default())),
            player_generation: Arc::new(AtomicU64::new(0)),
            decoder: Arc::new(Mutex::new(Weak::new())),
            output_held: Arc::new(AtomicBool::new(false)),
            visualizer_frame: Arc::new(Mutex::new(VisualizerFrame::default())),
            queue_mode: Arc::new(Mutex::new((false, false))),
            visualizer_enabled: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn capture_visualizer(&self) -> VisualizerCapture {
        self.visualizer_enabled.fetch_add(1, Ordering::Relaxed);
        VisualizerCapture(self.visualizer_enabled.clone())
    }
    pub fn snapshot(&self) -> Option<PlayerStatus> {
        let mut snapshot = self.status.try_read().ok()?.clone();
        if self.output_held.load(Ordering::Acquire)
            && matches!(
                snapshot.state.as_str(),
                "playing" | "paused" | "loading" | "ended" | "ready" | "stopped"
            )
            && let Ok(control) = self.playback.lock()
        {
            match control.intent {
                PlaybackIntent::Paused if snapshot.track_uri.is_some() => {
                    snapshot.state = "paused".into();
                }
                PlaybackIntent::Stopped => {
                    snapshot.state = "stopped".into();
                    snapshot.position_ms = Some(0);
                }
                _ => {}
            }
        }
        Some(snapshot)
    }

    pub fn is_connected(&self) -> bool {
        !self.has_dead_session() && self.spirc.lock().is_ok_and(|state| state.is_some())
    }
    pub fn set_queue_mode(&self, shuffle: bool, repeat: bool) {
        if let Ok(mut mode) = self.queue_mode.lock() {
            *mode = (shuffle, repeat);
        }
    }
    pub fn queue_index(&self) -> Option<usize> {
        self.current_index.lock().ok().and_then(|slot| *slot)
    }

    pub fn set_current_index(&self, index: usize) {
        if let Ok(mut current) = self.current_index.lock() {
            *current = Some(index);
        }
    }

    /// Detects whether the librespot session behind the player has died.
    ///
    /// librespot marks the session invalid on connection loss, so a survivor
    /// handle in the slot no longer delivers any audio. Keeping that stale
    /// handle around makes every subsequent play/next/load a silent no-op and
    /// wedges the frontend at an old track and position forever.
    fn has_dead_session(&self) -> bool {
        self.session
            .lock()
            .map(|guard| guard.as_ref().is_some_and(|session| session.is_invalid()))
            .unwrap_or(false)
    }

    /// Drops the stale player pipeline so the next connection starts from scratch.
    fn clear_player(&self) {
        if let Ok(mut slot) = self.spirc.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = self.session.lock() {
            *slot = None;
        }
        if let Ok(mut volume) = self.volume.lock() {
            volume.active = None;
        }
    }

    /// Spawns a background task that keeps playback alive without any JS timer.
    ///
    /// WKWebView throttles the window's JavaScript timers while it is occluded
    /// in the background. That used to freeze every recovery path (stall
    /// restart, session reconnect and next-track advance). This Rust task runs
    /// on its own and takes over those duties whenever playback appears stuck:
    /// it reconnects a dead session with the cached credentials, resumes a
    /// stalled track from its frozen position and advances to the next queued
    /// track once the frontend has not done so within a short grace period.
    pub fn spawn_guardian(&self) {
        let status = self.status.clone();
        let spirc_slot = self.spirc.clone();
        let session_slot = self.session.clone();
        let volume = self.volume.clone();
        let queue = self.queue.clone();
        let current_index = self.current_index.clone();
        let last_uri = self.last_uri.clone();
        let playback = self.playback.clone();
        let player_generation = self.player_generation.clone();
        let decoder = self.decoder.clone();
        let output_held = self.output_held.clone();
        let visualizer_frame = self.visualizer_frame.clone();
        let queue_mode = self.queue_mode.clone();
        let visualizer_enabled = self.visualizer_enabled.clone();
        tokio::task::spawn(async move {
            let mut position_tracker = PositionTracker::new();
            let mut last_reconnect_at = std::time::Instant::now() - Duration::from_secs(30);
            let mut last_advance_sequence = 0u64;
            let mut pending_advance: Option<std::time::Instant> = None;
            let mut observed_intent = PlaybackControl::default();
            let mut stall_restarts: Vec<std::time::Instant> = Vec::new();
            let mut last_position_ms: Option<u32> = None;
            let mut last_track_sequence = 0u64;
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let snapshot = status.read().await.clone();
                let desired = playback.lock().map(|c| *c).unwrap_or_default();
                if desired != observed_intent {
                    observed_intent = desired;
                    position_tracker = PositionTracker::new();
                    stall_restarts.clear();
                }

                // A different track means the previous stall (if any) was
                // recovered successfully; restart the escalation counter.
                if snapshot.track_sequence != last_track_sequence {
                    last_track_sequence = snapshot.track_sequence;
                    stall_restarts.clear();
                }
                let position_progressing = snapshot.position_ms != last_position_ms;
                if position_progressing {
                    last_position_ms = snapshot.position_ms;
                    stall_restarts.clear();
                }

                // 1) A dead session should be rebuilt automatically when we
                // were mid-playback. Use cached credentials; no browser needed.
                let session_invalid = session_slot
                    .lock()
                    .map(|guard| guard.as_ref().is_some_and(|session| session.is_invalid()))
                    .unwrap_or(false);
                let reconnect_due = last_reconnect_at.elapsed() > Duration::from_secs(10);
                if session_invalid
                    && reconnect_due
                    && desired.intent != PlaybackIntent::Stopped
                    && matches!(
                        snapshot.state.as_str(),
                        "playing" | "paused" | "loading" | "ended" | "error"
                    )
                {
                    last_reconnect_at = std::time::Instant::now();
                    // Only seek back into the position we remembered when it
                    // belongs to the very track we are resuming.
                    let restarting_uri = last_uri
                        .lock()
                        .ok()
                        .and_then(|slot| slot.clone())
                        .filter(|uri| uri != "spotify:current");
                    let resume_from = match (&restarting_uri, snapshot.track_uri.as_deref()) {
                        (Some(restarting), Some(current)) if restarting == current => {
                            snapshot.position_ms
                        }
                        _ => None,
                    };
                    tokio::task::spawn(recover_session(
                        status.clone(),
                        spirc_slot.clone(),
                        session_slot.clone(),
                        volume.clone(),
                        visualizer_frame.clone(),
                        visualizer_enabled.clone(),
                        last_uri.clone(),
                        resume_from,
                        playback.clone(),
                        player_generation.clone(),
                        (decoder.clone(), output_held.clone()),
                        desired,
                    ));
                    continue;
                }

                // 2. One queue owner in the native app: advance only a terminal
                // event from the current playback intent, never after Pause/Stop.
                if snapshot.advance_sequence != last_advance_sequence {
                    last_advance_sequence = snapshot.advance_sequence;
                    pending_advance = Some(std::time::Instant::now());
                }
                if !desired.can_advance(&snapshot) {
                    pending_advance = None;
                }
                if pending_advance.is_some_and(|at| at.elapsed() >= Duration::from_millis(500)) {
                    pending_advance = None;
                    if_current_transport(&playback, desired, || {
                        advance_queued_track(
                            spirc_slot.clone(),
                            queue.clone(),
                            current_index.clone(),
                            last_uri.clone(),
                            queue_mode.lock().map(|mode| *mode).unwrap_or_default(),
                        );
                    });
                    continue;
                }

                if desired.intent != PlaybackIntent::Playing {
                    position_tracker = PositionTracker::new();
                    continue;
                }
                // 3. Stall recovery: the stream froze at a fixed position
                // while reported as playing. Resume the current track from
                // the frozen position instead of restarting it from zero.
                position_tracker = position_tracker.observe(&snapshot);
                if position_tracker.stalled {
                    position_tracker = PositionTracker::new();
                    let stalled_uri = last_uri.lock().ok().and_then(|slot| slot.clone());
                    let Some(uri) = stalled_uri else {
                        continue;
                    };
                    if uri == "spotify:current" {
                        continue;
                    }
                    stall_restarts.retain(|at| at.elapsed() < Duration::from_secs(90));
                    if stall_restarts.len() >= 2 && reconnect_due {
                        // Repeated stalls without any real progress mean the
                        // session itself is wedged (every command silently
                        // no-ops). Rebuild it instead of restarting again.
                        last_reconnect_at = std::time::Instant::now();
                        stall_restarts.clear();
                        tokio::task::spawn(recover_session(
                            status.clone(),
                            spirc_slot.clone(),
                            session_slot.clone(),
                            volume.clone(),
                            visualizer_frame.clone(),
                            visualizer_enabled.clone(),
                            last_uri.clone(),
                            snapshot.position_ms,
                            playback.clone(),
                            player_generation.clone(),
                            (decoder.clone(), output_held.clone()),
                            desired,
                        ));
                        continue;
                    }
                    stall_restarts.push(std::time::Instant::now());
                    if_current_transport(&playback, desired, || {
                        let _ = restart_track(
                            spirc_slot.clone(),
                            uri,
                            snapshot.position_ms.unwrap_or(0),
                            true,
                        );
                    });
                }
            }
        });
    }
}

struct PositionTracker {
    last_position_ms: Option<u32>,
    last_position_at: Option<std::time::Instant>,
    stalled: bool,
}

impl PositionTracker {
    fn new() -> Self {
        Self {
            last_position_ms: None,
            last_position_at: None,
            stalled: false,
        }
    }

    fn observe(mut self, status: &PlayerStatus) -> Self {
        if status.state != "playing" {
            return Self::new();
        }
        let position = status.position_ms;
        if position == self.last_position_ms {
            if let Some(at) = self.last_position_at {
                if at.elapsed() > Duration::from_secs(12) {
                    self.stalled = true;
                }
            } else {
                self.last_position_at = Some(std::time::Instant::now());
            }
        } else {
            self.last_position_ms = position;
            self.last_position_at = Some(std::time::Instant::now());
        }
        self
    }
}

/// Resumes the track `uri` at `position_ms`. Used when the stream froze
/// mid-track while nominally "playing"; restarting from zero would replay
/// already-heard audio on every recovery.
fn restart_track(
    spirc_slot: Arc<Mutex<Option<Spirc>>>,
    uri: String,
    position_ms: u32,
    start_playing: bool,
) -> Result<(), String> {
    let options = LoadRequestOptions {
        start_playing,
        seek_to: position_ms,
        ..LoadRequestOptions::default()
    };
    with_loaded_spirc(spirc_slot, |spirc| {
        spirc.load(LoadRequest::from_tracks(vec![uri], options))
    })
}

/// Advances to the next kind in the stored queue. Runs only when the frontend
/// was too slow to load the next track itself (its JS timers are throttled in
/// the background).
pub fn next_queue_index(len: usize, index: usize, shuffle: bool, repeat: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    if shuffle && len > 1 {
        // A fresh non-current index for each step; do not reuse the just-ended item.
        use std::hash::{BuildHasher, RandomState};
        let draw = RandomState::new().hash_one(std::time::Instant::now()) as usize;
        return Some((index.min(len - 1) + 1 + draw % (len - 1)) % len);
    }
    if index + 1 < len {
        Some(index + 1)
    } else {
        repeat.then_some(0)
    }
}

fn advance_queued_track(
    spirc_slot: Arc<Mutex<Option<Spirc>>>,
    queue: Arc<Mutex<Vec<String>>>,
    current_index: Arc<Mutex<Option<usize>>>,
    last_uri: Arc<Mutex<Option<String>>>,
    (shuffle, repeat): (bool, bool),
) {
    let index = current_index
        .lock()
        .ok()
        .and_then(|guard| *guard)
        .unwrap_or(0);
    let next = queue.lock().ok().and_then(|queue| {
        let next = next_queue_index(queue.len(), index, shuffle, repeat)?;
        Some((next, queue[next].clone()))
    });
    let Some((next_index, uri)) = next else {
        return;
    };
    let options = LoadRequestOptions {
        start_playing: true,
        ..LoadRequestOptions::default()
    };
    if with_loaded_spirc(spirc_slot, |spirc| {
        spirc.load(LoadRequest::from_tracks(vec![uri.clone()], options))
    })
    .is_ok()
    {
        if let Ok(mut index_guard) = current_index.lock() {
            *index_guard = Some(next_index);
        }
        if let Ok(mut last) = last_uri.lock() {
            *last = Some(uri);
        }
    }
}

fn with_loaded_spirc(
    spirc_slot: Arc<Mutex<Option<Spirc>>>,
    action: impl FnOnce(&Spirc) -> Result<(), librespot::core::Error>,
) -> Result<(), String> {
    let guard = spirc_slot
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    let spirc = guard
        .as_ref()
        .ok_or_else(|| "Önce Spotify hesabınızı bağlayın".to_string())?;
    action(spirc).map_err(|error| error.to_string())
}

/// Rebuilds the player pipeline after a session loss. Uses the cached Spotify
/// credentials so no browser interaction is required; the frontend keeps
/// working while this runs in the background.
async fn recover_session(
    status: Arc<RwLock<PlayerStatus>>,
    spirc_slot: Arc<Mutex<Option<Spirc>>>,
    session_slot: Arc<Mutex<Option<Session>>>,
    volume: Arc<Mutex<VolumeState>>,
    visualizer_frame: Arc<Mutex<VisualizerFrame>>,
    visualizer_enabled: Arc<AtomicUsize>,
    last_uri: Arc<Mutex<Option<String>>>,
    resume_from: Option<u32>,
    playback: Arc<Mutex<PlaybackControl>>,
    player_generation: Arc<AtomicU64>,
    local: LocalOutput,
    expected: PlaybackControl,
) {
    let generation = player_generation
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    set_connection_status(&status, "connecting", "Spotify oturumu yeniden kuruluyor").await;
    let result = initialise_player(
        status.clone(),
        spirc_slot.clone(),
        session_slot.clone(),
        volume.clone(),
        visualizer_frame,
        visualizer_enabled,
        playback.clone(),
        (player_generation, generation),
        local,
    )
    .await;
    if let Err(error) = result {
        set_connection_status(&status, "error", &error).await;
        return;
    }
    set_connection_status(&status, "ready", "Yeniden bağlandı").await;

    // Restore the old track/position without starting audio when it was
    // paused. If the user changed their mind during reconnect, do nothing.
    if_current_transport(&playback, expected, || {
        if let Some(uri) = last_uri
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .filter(|uri| uri != "spotify:current")
        {
            let _ = restart_track(
                spirc_slot,
                uri,
                resume_from.unwrap_or(0),
                expected.intent == PlaybackIntent::Playing,
            );
        }
    });
}

pub fn player_visualizer_frame(state: &PlayerState) -> Result<VisualizerFrame, String> {
    state
        .visualizer_frame
        .lock()
        .map(|frame| frame.clone())
        .map_err(|_| "Visualizer state lock failed".to_string())
}

pub async fn spotify_login(state: &PlayerState) -> Result<PlayerStatus, String> {
    if !state.has_dead_session()
        && state
            .spirc
            .lock()
            .map_err(|_| "Playback state lock failed".to_string())?
            .is_some()
    {
        return Ok(state.status.read().await.clone());
    }
    // The stored player belongs to a session that died, or there is no player
    // yet. Either way the old pipeline cannot be reused and must be rebuilt.
    let generation = state
        .player_generation
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    state.clear_player();

    set_connection_status(
        &state.status,
        "connecting",
        "Tarayıcıda Spotify girişini tamamlayın",
    )
    .await;

    let result = initialise_player(
        state.status.clone(),
        state.spirc.clone(),
        state.session.clone(),
        state.volume.clone(),
        state.visualizer_frame.clone(),
        state.visualizer_enabled.clone(),
        state.playback.clone(),
        (state.player_generation.clone(), generation),
        (state.decoder.clone(), state.output_held.clone()),
    )
    .await;
    if let Err(error) = result {
        set_connection_status(&state.status, "error", &error).await;
        return Err(error);
    }

    set_connection_status(
        &state.status,
        "ready",
        "Bağlandı — ADD URL ile şarkı arayın",
    )
    .await;
    Ok(state.status.read().await.clone())
}

type LocalOutput = (Arc<Mutex<Weak<Player>>>, Arc<AtomicBool>);

async fn initialise_player(
    status: Arc<RwLock<PlayerStatus>>,
    spirc_slot: Arc<Mutex<Option<Spirc>>>,
    session_slot: Arc<Mutex<Option<Session>>>,
    volume: Arc<Mutex<VolumeState>>,
    visualizer_frame: Arc<Mutex<VisualizerFrame>>,
    visualizer_enabled: Arc<AtomicUsize>,
    playback: Arc<Mutex<PlaybackControl>>,
    stream: (Arc<AtomicU64>, u64),
    (decoder, output_held): LocalOutput,
) -> Result<(), String> {
    let session_config = SessionConfig::default();
    let cache_root = dirs::cache_dir()
        .ok_or_else(|| "Spotify önbellek dizini bulunamadı".to_string())?
        .join("Winampfy GPUI Lab")
        .join("librespot");
    let audio_cache = cache_root.join("audio");
    let cache = Cache::new(
        Some(cache_root.clone()),
        Some(cache_root),
        Some(audio_cache),
        Some(AUDIO_CACHE_LIMIT),
    )
    .map_err(|error| format!("Librespot önbelleği açılamadı: {error}"))?;

    let credentials = match cache.credentials() {
        Some(credentials) => credentials,
        None => {
            let client_id = session_config.client_id.clone();
            tokio::task::spawn_blocking(move || {
                librespot_oauth::OAuthClientBuilder::new(
                    &client_id,
                    OAUTH_REDIRECT,
                    vec!["streaming"],
                )
                .open_in_browser()
                .build()
                .and_then(|client| client.get_access_token())
                .map(|token| Credentials::with_access_token(token.access_token))
                .map_err(|error| format!("Spotify OAuth tamamlanamadı: {error}"))
            })
            .await
            .map_err(|error| format!("Spotify giriş görevi başarısız: {error}"))??
        }
    };
    cache.save_credentials(&credentials);

    let session = Session::new(session_config, Some(cache));
    let sink_builder = audio_backend::find(None)
        .ok_or_else(|| "Bu sistem için uygun ses çıkışı bulunamadı".to_string())?;
    let mixer = Arc::new(
        LocalMixer::open(MixerConfig::default())
            .map_err(|error| format!("Ses mikseri başlatılamadı: {error}"))?,
    );
    let player = Player::new(
        player_config(),
        session.clone(),
        mixer.get_soft_volume(),
        move || {
            Box::new(VisualizerSink {
                inner: sink_builder(None, AudioFormat::default()),
                frame: visualizer_frame,
                enabled: visualizer_enabled,
                output_held,
            })
        },
    );
    let player_events = player.get_player_event_channel();
    let local_decoder = Arc::downgrade(&player);

    let initial_volume = volume
        .lock()
        .map_err(|_| "Audio mixer lock failed".to_string())?
        .desired;
    let connect_config = ConnectConfig {
        name: DEVICE_NAME.into(),
        initial_volume,
        ..ConnectConfig::default()
    };
    mixer.set_volume(initial_volume);
    let (spirc, spirc_task) = Spirc::new(
        connect_config,
        session.clone(),
        credentials,
        player,
        mixer.clone(),
    )
    .await
    .map_err(|error| format!("Spotify oturumu açılamadı: {error}"))?;

    spirc
        .activate()
        .map_err(|error| format!("Winampfy cihazı etkinleştirilemedi: {error}"))?;
    {
        let mut current = volume
            .lock()
            .map_err(|_| "Audio mixer lock failed".to_string())?;
        // Spirc::new awaited the account connection. Apply the newest slider
        // position, not the value captured before that wait.
        current.connect(mixer);
        spirc
            .set_volume(current.desired)
            .map_err(|error| error.to_string())?;
        *spirc_slot
            .lock()
            .map_err(|_| "Playback state lock failed".to_string())? = Some(spirc);
    }
    *session_slot
        .lock()
        .map_err(|_| "Spotify session lock failed".to_string())? = Some(session);
    *decoder
        .lock()
        .map_err(|_| "Local audio player lock failed".to_string())? = local_decoder;
    tokio::task::spawn(spirc_task);
    tokio::task::spawn(watch_player_events(player_events, status, playback, stream));
    Ok(())
}

async fn watch_player_events(
    mut events: librespot::playback::player::PlayerEventChannel,
    status: Arc<RwLock<PlayerStatus>>,
    playback: Arc<Mutex<PlaybackControl>>,
    (player_generation, generation): (Arc<AtomicU64>, u64),
) {
    let mut last_advance_request_id = None;
    let mut active_request = None;
    while let Some(event) = events.recv().await {
        if let PlayerEvent::PlayRequestIdChanged { play_request_id } = event {
            active_request = Some(play_request_id);
            continue;
        }
        let event_request = match event {
            PlayerEvent::PositionChanged {
                play_request_id, ..
            } => Some(play_request_id),
            _ => event.get_play_request_id(),
        };
        if active_request.is_some() && event_request.is_some() && event_request != active_request {
            continue;
        }
        let mut current = status.write().await;
        if generation != player_generation.load(Ordering::Acquire) {
            return;
        }
        let desired = playback.lock().map(|c| *c).unwrap_or_default();
        match event {
            PlayerEvent::Loading {
                track_id,
                position_ms,
                ..
            } => {
                current.state = "loading".into();
                current.position_ms = Some(position_ms);
                current.message = "Parça yükleniyor".into();
                if let Ok(uri) = track_id.to_uri()
                    && current.track_uri.as_deref() != Some(uri.as_str())
                {
                    current.track_uri = Some(uri);
                    current.track_title = None;
                    current.artist = None;
                    current.duration_ms = None;
                }
            }
            PlayerEvent::TrackChanged { audio_item } => {
                current.track_title = Some(audio_item.name.clone());
                current.artist = artist_name(&audio_item.unique_fields);
                current.track_uri = Some(audio_item.uri.clone());
                current.duration_ms = Some(audio_item.duration_ms);
                current.position_ms = Some(0);
                current.track_sequence = current.track_sequence.wrapping_add(1);
                current.message = "Parça yüklendi".into();
            }
            PlayerEvent::Playing { position_ms, .. } => {
                // A Spotify Connect controller may intentionally resume the
                // device. Reflect actual playback, without authorizing any
                // guardian action or undoing the local transport's intent.
                current.state = "playing".into();
                current.position_ms = Some(position_ms);
                current.message = "Çalıyor".into();
            }
            PlayerEvent::PositionChanged { position_ms, .. }
            | PlayerEvent::PositionCorrection { position_ms, .. }
            | PlayerEvent::Seeked { position_ms, .. } => {
                // Position notifications describe the playhead, not whether
                // audio is playing. Treating a seek/correction after Pause as
                // Playing made the guardian restart deliberately stopped
                // tracks. The explicit Playing/Paused events own that state.
                current.position_ms = Some(position_ms);
            }
            PlayerEvent::Paused { position_ms, .. } => {
                current.position_ms = Some(position_ms);
                if desired.intent == PlaybackIntent::Stopped {
                    current.state = "stopped".into();
                    current.message = "Oynatma durdu".into();
                } else {
                    current.state = "paused".into();
                    current.message = "Duraklatıldı".into();
                }
            }
            PlayerEvent::Stopped { .. } if !desired.can_advance(&current) => {
                current.state = "stopped".into();
                current.message = "Oynatma durdu".into();
            }
            PlayerEvent::EndOfTrack {
                play_request_id, ..
            }
            | PlayerEvent::Unavailable {
                play_request_id, ..
            } if desired.intent == PlaybackIntent::Playing => {
                current.state = "ended".into();
                current.message = if matches!(event, PlayerEvent::Unavailable { .. }) {
                    "Bu parça oynatılamıyor — atlanıyor".into()
                } else {
                    "Parça tamamlandı".into()
                };
                current.advance_revision = desired.revision;
                record_advance(&mut current, &mut last_advance_request_id, play_request_id);
            }
            PlayerEvent::SessionDisconnected { .. } => {
                current.state = "error".into();
                current.message = "Spotify oturumu kesildi".into();
            }
            _ => {}
        }
    }
    // The player event channel only closes when the SpircTask's Player was
    // destroyed, which happens once the Spotify session becomes invalid. Leave
    // a durable marker so player_status can treat the stale pipeline as dead
    // and let the next login rebuild it.
    let mut current = status.write().await;
    if generation == player_generation.load(Ordering::Acquire) && current.state != "disconnected" {
        current.state = "error".into();
        current.message = "Spotify oturumu kapandı".into();
    }
}

fn record_advance(status: &mut PlayerStatus, last_request_id: &mut Option<u64>, request_id: u64) {
    if *last_request_id == Some(request_id) {
        return;
    }
    *last_request_id = Some(request_id);
    status.advance_sequence = status.advance_sequence.wrapping_add(1);
}

fn artist_name(fields: &UniqueFields) -> Option<String> {
    match fields {
        UniqueFields::Track { artists, .. } => Some(
            artists
                .0
                .iter()
                .map(|artist| artist.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        UniqueFields::Local { artists, .. } => artists.clone(),
        UniqueFields::Episode { show_name, .. } => Some(show_name.clone()),
    }
}

async fn set_connection_status(
    status: &Arc<RwLock<PlayerStatus>>,
    connection_state: &str,
    message: &str,
) {
    let mut current = status.write().await;
    current.state = connection_state.into();
    current.message = message.into();
}

fn with_spirc(
    state: &PlayerState,
    action: impl FnOnce(&Spirc) -> Result<(), librespot::core::Error>,
) -> Result<(), String> {
    let guard = state
        .spirc
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    let spirc = guard
        .as_ref()
        .ok_or_else(|| "Önce Spotify hesabınızı bağlayın".to_string())?;
    action(spirc).map_err(|error| error.to_string())
}

fn manual_transport(
    state: &PlayerState,
    intent: PlaybackIntent,
    action: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut control = state
        .playback
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    if intent != PlaybackIntent::Playing {
        // Cancel a scheduled resume even if the session died and can no
        // longer receive the Pause/Stop command.
        control.command(intent);
        state.output_held.store(true, Ordering::Release);
        let result = action();
        if let Some(decoder) = state.decoder.lock().ok().and_then(|slot| slot.upgrade()) {
            // Do not depend on Connect's state machine to forward Pause.
            decoder.pause();
            if intent == PlaybackIntent::Stopped {
                decoder.seek(0);
            }
        }
        result
    } else {
        action()?;
        control.command(intent);
        state.output_held.store(false, Ordering::Release);
        Ok(())
    }
}

pub fn player_play(state: &PlayerState) -> Result<(), String> {
    manual_transport(state, PlaybackIntent::Playing, || {
        with_spirc(state, Spirc::play)
    })
}

pub fn player_pause(state: &PlayerState) -> Result<(), String> {
    manual_transport(state, PlaybackIntent::Paused, || {
        with_spirc(state, Spirc::pause)
    })
}

pub fn player_stop(state: &PlayerState) -> Result<(), String> {
    manual_transport(state, PlaybackIntent::Stopped, || {
        with_spirc(state, |spirc| {
            spirc.pause()?;
            spirc.set_position_ms(0)
        })
    })
}

fn move_spirc_track(
    state: &PlayerState,
    action: impl FnOnce(&Spirc) -> Result<(), librespot::core::Error>,
) -> Result<(), String> {
    let mut control = state
        .playback
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    with_spirc(state, action)?;
    let intent = control.intent;
    control.command(intent);
    Ok(())
}

pub fn player_previous(state: &PlayerState) -> Result<(), String> {
    move_spirc_track(state, Spirc::prev)
}

pub fn player_next(state: &PlayerState) -> Result<(), String> {
    move_spirc_track(state, Spirc::next)
}

pub fn player_seek(position_ms: u32, state: &PlayerState) -> Result<(), String> {
    with_spirc(state, |spirc| spirc.set_position_ms(position_ms))
}

pub fn player_set_volume(volume: u8, state: &PlayerState) -> Result<(), String> {
    let volume = protocol_volume(volume);
    let mut current = state
        .volume
        .lock()
        .map_err(|_| "Audio mixer lock failed".to_string())?;
    current.set_desired(volume);
    // Keep Spotify Connect's state in sync as well as the actual sink gain.
    // Even if the prior connection is dead, the current setting is retained.
    let spirc = state
        .spirc
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    if let Some(spirc) = spirc.as_ref() {
        let _ = spirc.set_volume(volume);
    }
    Ok(())
}

pub fn player_load_uri(
    uri: String,
    auto_play: Option<bool>,
    state: &PlayerState,
) -> Result<(), String> {
    let uri = normalise_spotify_uri(&uri)?;
    let start_playing = auto_play.unwrap_or(true);
    let intent = if start_playing {
        PlaybackIntent::Playing
    } else {
        PlaybackIntent::Paused
    };
    manual_transport(state, intent, || {
        let options = LoadRequestOptions {
            start_playing,
            ..LoadRequestOptions::default()
        };
        let request = if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
            LoadRequest::from_tracks(vec![uri.clone()], options)
        } else {
            LoadRequest::from_context_uri(uri.clone(), options)
        };
        let mut last = state
            .last_uri
            .lock()
            .map_err(|_| "Playback state lock failed".to_string())?;
        with_spirc(state, |spirc| spirc.load(request))?;
        *last = Some(uri);
        Ok(())
    })
}

pub fn player_set_queue(uris: Vec<String>, state: &PlayerState) -> Result<(), String> {
    let queue = uris
        .into_iter()
        .filter_map(|uri| normalise_spotify_uri(&uri).ok())
        .collect::<Vec<_>>();
    let mut slot = state
        .queue
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    *slot = queue;
    Ok(())
}

pub fn player_set_current(uri: String, state: &PlayerState) -> Result<(), String> {
    let uri = normalise_spotify_uri(&uri)?;
    let queue = state
        .queue
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    let mut index = state
        .current_index
        .lock()
        .map_err(|_| "Playback state lock failed".to_string())?;
    if index.and_then(|i| queue.get(i)) != Some(&uri) {
        *index = queue.iter().position(|track| *track == uri);
    }
    Ok(())
}

pub async fn spotify_track(uri: &str, state: &PlayerState) -> Result<SpotifySearchTrack, String> {
    let session = connected_session(state)?;
    let uri = SpotifyUri::from_uri(uri).map_err(|e| e.to_string())?;
    let track = Track::get(&session, &uri)
        .await
        .map_err(|e| e.to_string())?;
    search_track_from_metadata(track)
}

pub async fn spotify_search(
    query: String,
    limit: Option<u8>,
    state: &PlayerState,
) -> Result<Vec<SpotifySearchTrack>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Arama metni boş olamaz".into());
    }

    let session = state
        .session
        .lock()
        .map_err(|_| "Spotify session lock failed".to_string())?
        .clone()
        .ok_or_else(|| "Önce Spotify hesabınızı bağlayın".to_string())?;

    let search_uri = format!(
        "spotify:search:{}",
        query.split_whitespace().collect::<Vec<_>>().join("+")
    );
    let context = session
        .spclient()
        .get_context(&search_uri)
        .await
        .map_err(|error| format!("Spotify araması başarısız: {error}"))?;

    let uris = context
        .pages
        .into_iter()
        .flat_map(|page| page.tracks)
        .filter_map(|track| track.uri)
        .take(limit.unwrap_or(10).clamp(1, 10) as usize)
        .collect::<Vec<_>>();

    let mut results = Vec::with_capacity(uris.len());
    for uri in uris {
        let parsed_uri = SpotifyUri::from_uri(&uri)
            .map_err(|error| format!("Arama sonucu URI'si okunamadı: {error}"))?;
        let track = Track::get(&session, &parsed_uri)
            .await
            .map_err(|error| format!("Şarkı bilgisi alınamadı: {error}"))?;
        results.push(SpotifySearchTrack {
            uri: track
                .id
                .to_uri()
                .map_err(|error| format!("Şarkı URI'si oluşturulamadı: {error}"))?,
            title: track.name,
            artist: track
                .artists
                .iter()
                .map(|artist| artist.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            album: track.album.name,
            duration_ms: track.duration.max(0) as u32,
        });
    }

    Ok(results)
}

pub async fn spotify_playlists(
    query: Option<String>,
    limit: Option<u16>,
    state: &PlayerState,
) -> Result<Vec<SpotifyPlaylistSummary>, String> {
    let session = connected_session(state)?;
    let response = session
        .spclient()
        .get_rootlist(0, Some(500))
        .await
        .map_err(|error| format!("Playlist listesi alınamadı: {error}"))?;
    let message = librespot::protocol::playlist4_external::SelectedListContent::parse_from_bytes(
        response.as_ref(),
    )
    .map_err(|error| format!("Playlist listesi okunamadı: {error}"))?;
    // Rootlists also contain folders and separators. Those entries can have
    // no playlist revision, which makes the general metadata converter reject
    // the whole response. Read the protobuf defensively and keep playlist rows.
    let contents = message.contents.get_or_default();

    let query = query.unwrap_or_default().trim().to_lowercase();
    let limit = limit.unwrap_or(50).clamp(1, 100) as usize;
    let mut playlists = contents
        .items
        .iter()
        .zip(contents.meta_items.iter())
        .filter_map(|(item, meta)| {
            let uri = item.uri();
            if !uri.starts_with("spotify:playlist:") {
                return None;
            }

            let name = meta.attributes.get_or_default().name().trim();
            let owner = meta.owner_username().trim();
            if name.is_empty()
                || (!query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !owner.to_lowercase().contains(&query))
            {
                return None;
            }

            Some(SpotifyPlaylistSummary {
                uri: uri.to_string(),
                name: name.to_string(),
                owner: owner.to_string(),
                track_count: meta.length().max(0) as u32,
                is_public: item.attributes.get_or_default().public(),
                is_collaborative: meta.attributes.get_or_default().collaborative(),
            })
        })
        .collect::<Vec<_>>();

    playlists.sort_by_key(|playlist| playlist.name.to_lowercase());
    playlists.truncate(limit);

    // Offer the account's Liked Songs on top of every playlist search. The
    // collection is not part of the rootlist; it lives behind the special
    // `spotify:user:<name>:collection` context URI.
    let liked = liked_songs_summary(&session);
    if query.is_empty() || liked.name.to_lowercase().contains(&query) {
        playlists.insert(0, liked);
        if playlists.len() > limit {
            playlists.pop();
        }
    }
    Ok(playlists)
}

fn is_collection_uri(uri: &str) -> bool {
    uri.starts_with("spotify:user:") && uri.ends_with(":collection")
}

fn liked_songs_summary(session: &Session) -> SpotifyPlaylistSummary {
    let username = session.username();
    SpotifyPlaylistSummary {
        uri: format!("spotify:user:{username}:collection"),
        name: "Liked Songs".into(),
        owner: username,
        track_count: 0,
        is_public: false,
        is_collaborative: false,
    }
}

/// Enumerates every track in the Liked Songs collection. The context only
/// ships the first pages; the rest arrive by following `next_page_url`.
async fn collection_track_uris(session: &Session, uri: &str) -> Result<Vec<SpotifyUri>, String> {
    let spclient = session.spclient();
    let context = spclient
        .get_context(uri)
        .await
        .map_err(|error| format!("Liked Songs alınamadı: {error}"))?;

    let mut uris = Vec::new();
    let mut next_page_url = None;
    for page in &context.pages {
        push_page_tracks(page, &mut uris);
        if let Some(next) = page.next_page_url.as_deref().filter(|url| !url.is_empty()) {
            next_page_url = Some(next.to_string());
        }
    }

    // Defensive cap: a realistic collection paginates far below this.
    for _ in 0..500 {
        let Some(url) = next_page_url.take() else {
            break;
        };
        let page_bytes = spclient
            .get_next_page(&url)
            .await
            .map_err(|error| format!("Liked Songs sayfası alınamadı: {error}"))?;
        let page_json = String::from_utf8(page_bytes.to_vec())
            .map_err(|error| format!("Liked Songs sayfası okunamadı: {error}"))?;
        let page: ContextPage = json_mapping::parse_from_str(&page_json)
            .map_err(|error| format!("Liked Songs sayfası çözümlenemedi: {error}"))?;
        if let Some(next) = page.next_page_url.as_deref().filter(|url| !url.is_empty()) {
            next_page_url = Some(next.to_string());
        }
        push_page_tracks(&page, &mut uris);
    }

    Ok(uris)
}

fn push_page_tracks(page: &ContextPage, uris: &mut Vec<SpotifyUri>) {
    for track in &page.tracks {
        if let Some(uri) = track
            .uri
            .as_deref()
            .filter(|uri| uri.starts_with("spotify:track:"))
            && let Ok(parsed) = SpotifyUri::from_uri(uri)
        {
            uris.push(parsed);
        }
    }
}

pub async fn spotify_playlist_tracks(
    uri: String,
    on_progress: impl Fn(PlaylistLoadProgress),
    state: &PlayerState,
) -> Result<Vec<SpotifySearchTrack>, String> {
    let session = connected_session(state)?;
    let uri = normalise_spotify_uri(&uri)?;
    let track_uris = if is_collection_uri(&uri) {
        collection_track_uris(&session, &uri).await?
    } else {
        let playlist_uri = SpotifyUri::from_uri(&uri)
            .map_err(|error| format!("Playlist URI'si okunamadı: {error}"))?;
        if !matches!(playlist_uri, SpotifyUri::Playlist { .. }) {
            return Err("Bir Spotify playlist bağlantısı seçin".into());
        }
        let playlist = Playlist::get(&session, &playlist_uri)
            .await
            .map_err(|error| format!("Playlist alınamadı: {error}"))?;
        playlist
            .tracks()
            .filter(|track_uri| matches!(track_uri, SpotifyUri::Track { .. }))
            .cloned()
            .collect::<Vec<_>>()
    };
    let total = track_uris.len() as u32;
    let mut tracks = Vec::with_capacity(track_uris.len());
    let mut skipped = 0u32;
    on_progress(PlaylistLoadProgress {
        added: 0,
        total,
        remaining: total,
        skipped,
    });

    for (index, track_uri) in track_uris.iter().enumerate() {
        let processed = index as u32 + 1;

        // Removed or region-blocked entries should not prevent the rest of a
        // playlist from loading.
        let Ok(track) = Track::get(&session, track_uri).await else {
            skipped += 1;
            on_progress(PlaylistLoadProgress {
                added: tracks.len() as u32,
                total,
                remaining: total.saturating_sub(processed),
                skipped,
            });
            continue;
        };
        match search_track_from_metadata(track) {
            Ok(track) => tracks.push(track),
            Err(_) => skipped += 1,
        }
        on_progress(PlaylistLoadProgress {
            added: tracks.len() as u32,
            total,
            remaining: total.saturating_sub(processed),
            skipped,
        });
    }

    if tracks.is_empty() {
        return Err("Bu playlistte oynatılabilir şarkı bulunamadı".into());
    }
    Ok(tracks)
}

fn connected_session(state: &PlayerState) -> Result<Session, String> {
    state
        .session
        .lock()
        .map_err(|_| "Spotify session lock failed".to_string())?
        .clone()
        .ok_or_else(|| "Önce Spotify hesabınızı bağlayın".to_string())
}

fn search_track_from_metadata(track: Track) -> Result<SpotifySearchTrack, String> {
    Ok(SpotifySearchTrack {
        uri: track
            .id
            .to_uri()
            .map_err(|error| format!("Şarkı URI'si oluşturulamadı: {error}"))?,
        title: track.name,
        artist: track
            .artists
            .iter()
            .map(|artist| artist.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        album: track.album.name,
        duration_ms: track.duration.max(0) as u32,
    })
}

pub(crate) fn normalise_spotify_uri(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.starts_with("spotify:") {
        return Ok(input.to_string());
    }

    if let Some(path) = input
        .strip_prefix("https://open.spotify.com/")
        .or_else(|| input.strip_prefix("http://open.spotify.com/"))
    {
        let mut parts = path.split('/');
        let kind = parts.next().unwrap_or_default();
        let id = parts
            .next()
            .unwrap_or_default()
            .split('?')
            .next()
            .unwrap_or_default();
        if !kind.is_empty() && !id.is_empty() {
            return Ok(format!("spotify:{kind}:{id}"));
        }
    }

    Err("Spotify URI veya open.spotify.com bağlantısı girin".into())
}

#[cfg(test)]
mod tests {
    use super::{
        PlaybackControl, PlaybackIntent, PlayerState, PlayerStatus, if_current_transport,
        normalise_spotify_uri, player_pause, player_stop, record_advance,
    };

    #[test]
    fn pause_and_stop_cancel_recovery_even_when_the_old_session_is_gone() {
        let engine = PlayerState::new();
        let started = {
            let mut control = engine.playback.lock().unwrap();
            control.command(PlaybackIntent::Playing);
            *control
        };
        assert!(player_pause(&engine).is_err());

        let mut loads = 0;
        if_current_transport(&engine.playback, started, || loads += 1);
        assert_eq!(loads, 0);
        let paused = *engine.playback.lock().unwrap();
        assert_eq!(paused.intent, PlaybackIntent::Paused);
        // An asynchronous reconnect captures the Pause, but Stop wins before
        // the account connection and its paused re-load become available.
        assert!(player_stop(&engine).is_err());
        if_current_transport(&engine.playback, paused, || loads += 1);
        assert_eq!(loads, 0);
        assert_eq!(
            engine.playback.lock().unwrap().intent,
            PlaybackIntent::Stopped
        );
    }

    #[test]
    fn a_pending_end_event_cannot_advance_after_pause_and_play() {
        let mut control = PlaybackControl::default();
        control.command(PlaybackIntent::Playing);
        let status = PlayerStatus {
            state: "ended".into(),
            advance_revision: control.revision,
            ..PlayerStatus::default()
        };
        assert!(control.can_advance(&status));
        control.command(PlaybackIntent::Paused);
        assert!(!control.can_advance(&status));
        control.command(PlaybackIntent::Playing);
        assert!(!control.can_advance(&status));
    }

    #[test]
    fn pcm_tap_remains_enabled_until_the_last_visualizer_closes() {
        use std::sync::atomic::Ordering;
        let engine = super::PlayerState::new();
        let mini = engine.capture_visualizer();
        let milkdrop = engine.capture_visualizer();
        assert_eq!(engine.visualizer_enabled.load(Ordering::Relaxed), 2);
        drop(milkdrop);
        assert_eq!(engine.visualizer_enabled.load(Ordering::Relaxed), 1);
        drop(mini);
        assert_eq!(engine.visualizer_enabled.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn queue_navigation_stops_wraps_and_shuffles_without_repeating_current() {
        use super::next_queue_index as next;
        assert_eq!(next(0, 0, false, true), None);
        assert_eq!(next(4, 0, false, false), Some(1));
        assert_eq!(next(4, 3, false, false), None);
        assert_eq!(next(4, 3, false, true), Some(0));
        assert_eq!(next(2, 1, true, false), Some(0));
        assert_eq!(next(2, 0, true, false), Some(1));
    }

    #[test]
    fn reconnect_uses_the_latest_slider_volume_and_preserves_mute() {
        use super::{LocalMixer, Mixer, MixerConfig, player_set_volume, protocol_volume};
        use std::sync::Arc;

        let engine = PlayerState::new();
        player_set_volume(23, &engine).unwrap();
        let first = Arc::new(LocalMixer::open(MixerConfig::default()).unwrap());
        engine.volume.lock().unwrap().connect(first.clone());
        assert_eq!(first.volume(), protocol_volume(23));

        player_set_volume(34, &engine).unwrap();
        assert_eq!(first.volume(), protocol_volume(34));
        let gain = first.get_soft_volume().attenuation_factor();
        engine.clear_player();

        let fresh = Arc::new(LocalMixer::open(MixerConfig::default()).unwrap());
        engine.volume.lock().unwrap().connect(fresh.clone());
        assert_eq!(fresh.volume(), protocol_volume(34));
        assert_eq!(fresh.get_soft_volume().attenuation_factor(), gain);

        engine.clear_player();
        player_set_volume(0, &engine).unwrap();
        engine.volume.lock().unwrap().connect(fresh.clone());
        assert_eq!(fresh.volume(), 0);
        assert_eq!(fresh.get_soft_volume().attenuation_factor(), 0.0);
    }

    #[test]
    fn track_changes_can_round_trip_volume_without_any_gain_drift() {
        use super::{
            LocalMixer, Mixer, MixerConfig, NormalisationMethod, NormalisationType, player_config,
        };

        let mixer = LocalMixer::open(MixerConfig::default()).unwrap();
        for level in [0, 1, 7143, 18_901, 43_217, u16::MAX] {
            mixer.set_volume(level);
            let gain = mixer.get_soft_volume().attenuation_factor();
            for _ in 0..256 {
                // Spotify Connect synchronizes volume this way on Play.
                mixer.set_volume(mixer.volume());
            }
            assert_eq!(mixer.volume(), level);
            assert_eq!(mixer.get_soft_volume().attenuation_factor(), gain);
        }
        let config = player_config();
        assert!(config.normalisation);
        assert_eq!(config.normalisation_type, NormalisationType::Track);
        assert_eq!(config.normalisation_method, NormalisationMethod::Basic);
    }

    #[test]
    fn advances_once_per_play_request() {
        let mut status = PlayerStatus::default();
        let mut last_request_id = None;

        record_advance(&mut status, &mut last_request_id, 42);
        record_advance(&mut status, &mut last_request_id, 42);
        assert_eq!(status.advance_sequence, 1);

        record_advance(&mut status, &mut last_request_id, 43);
        assert_eq!(status.advance_sequence, 2);
    }

    #[test]
    fn stopped_output_silences_late_pcm_until_explicit_play() {
        use super::{AudioPacket, Converter, Sink, SinkResult, VisualizerSink};
        use std::sync::{Arc, Mutex, atomic::AtomicUsize};

        struct Capture(Arc<Mutex<Vec<f64>>>);
        impl Sink for Capture {
            fn start(&mut self) -> SinkResult<()> {
                Ok(())
            }
            fn stop(&mut self) -> SinkResult<()> {
                Ok(())
            }
            fn write(&mut self, packet: AudioPacket, _: &mut Converter) -> SinkResult<()> {
                self.0
                    .lock()
                    .unwrap()
                    .extend_from_slice(packet.samples().unwrap());
                Ok(())
            }
        }

        let engine = super::PlayerState::new();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mut sink = VisualizerSink {
            inner: Box::new(Capture(captured.clone())),
            frame: engine.visualizer_frame.clone(),
            enabled: Arc::new(AtomicUsize::new(1)),
            output_held: engine.output_held.clone(),
        };
        let mut send_packet = || {
            sink.write(
                AudioPacket::Samples(vec![0.5, -0.5]),
                &mut Converter::new(None),
            )
            .unwrap()
        };

        send_packet();
        // No Connect session to acknowledge the command; silence must still
        // reach the sink, at the same packet size, not just update the UI.
        assert!(player_pause(&engine).is_err());
        send_packet();
        assert!(player_stop(&engine).is_err());
        send_packet();
        assert!(super::player_play(&engine).is_err());
        send_packet();
        super::manual_transport(&engine, super::PlaybackIntent::Playing, || Ok(())).unwrap();
        send_packet();

        assert_eq!(
            *captured.lock().unwrap(),
            [0.5, -0.5, 0., 0., 0., 0., 0., 0., 0.5, -0.5]
        );
        assert_eq!(engine.visualizer_frame.lock().unwrap().sequence, 2);
    }

    #[test]
    fn queue_sync_keeps_the_current_duplicate_intact() {
        let engine = PlayerState::new();
        let uri = "spotify:track:abc".to_owned();
        super::player_set_queue(vec![uri.clone(), uri.clone()], &engine).unwrap();
        engine.set_current_index(1);
        super::player_set_current(uri.clone(), &engine).unwrap();
        assert_eq!(engine.queue_index(), Some(1));
        super::player_set_queue(vec![uri.clone()], &engine).unwrap();
        super::player_set_current(uri, &engine).unwrap();
        assert_eq!(engine.queue_index(), Some(0));
    }

    #[test]
    fn watcher_ignores_old_track_events_and_keeps_natural_completion() {
        use super::{PlayerEvent, SpotifyUri};
        use std::time::Duration;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let engine = PlayerState::new();
            engine
                .playback
                .lock()
                .unwrap()
                .command(PlaybackIntent::Playing);
            let track_id = SpotifyUri::from_uri("spotify:track:0VjIjW4GlUZAMYd2vXMi3b").unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let watcher = tokio::spawn(super::watch_player_events(
                rx,
                engine.status.clone(),
                engine.playback.clone(),
                (engine.player_generation.clone(), 0),
            ));
            tx.send(PlayerEvent::PlayRequestIdChanged {
                play_request_id: 42,
            })
            .unwrap();
            tx.send(PlayerEvent::EndOfTrack {
                play_request_id: 41,
                track_id: track_id.clone(),
            })
            .unwrap();
            tx.send(PlayerEvent::PositionChanged {
                play_request_id: 42,
                track_id: track_id.clone(),
                position_ms: 1000,
            })
            .unwrap();
            tokio::time::timeout(Duration::from_secs(1), async {
                while engine.status.read().await.position_ms != Some(1000) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(engine.status.read().await.advance_sequence, 0);
            tx.send(PlayerEvent::EndOfTrack {
                play_request_id: 42,
                track_id: track_id.clone(),
            })
            .unwrap();
            // With a single-track Spirc load its internal stop may follow EOF.
            // That acknowledgement must not hide the pending native queue advance.
            tx.send(PlayerEvent::Stopped {
                play_request_id: 42,
                track_id: track_id.clone(),
            })
            .unwrap();
            tx.send(PlayerEvent::PositionChanged {
                play_request_id: 42,
                track_id,
                position_ms: 2000,
            })
            .unwrap();
            tokio::time::timeout(Duration::from_secs(1), async {
                while engine.status.read().await.position_ms != Some(2000) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let status = engine.status.read().await.clone();
            assert_eq!(status.advance_sequence, 1);
            assert!(engine.playback.lock().unwrap().can_advance(&status));
            drop(tx);
            watcher.await.unwrap();
        });
    }

    #[test]
    fn keeps_spotify_uri() {
        assert_eq!(
            normalise_spotify_uri("spotify:track:abc").unwrap(),
            "spotify:track:abc"
        );
    }

    #[test]
    fn converts_open_spotify_url() {
        assert_eq!(
            normalise_spotify_uri("https://open.spotify.com/album/xyz?si=123").unwrap(),
            "spotify:album:xyz"
        );
    }

    #[test]
    fn detects_collection_uri() {
        assert!(super::is_collection_uri("spotify:user:someone:collection"));
        assert!(!super::is_collection_uri("spotify:playlist:abc"));
        assert!(!super::is_collection_uri(
            "spotify:user:someone:collection:artist:xyz"
        ));
    }
}
