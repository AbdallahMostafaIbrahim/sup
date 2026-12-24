//! Voice notes in the composer and the now-playing bar.
//!
//! - Press and hold the microphone to record, release to send. A short
//!   press, or the keyboard, keeps recording with the controls showing.
//!   Sliding left while holding cancels.
//! - Pause stops the microphone and shows a preview to play, seek or
//!   delete. The microphone button resumes recording.
//! - Sending encodes on a worker thread and goes through the media send
//!   path as a voice note (ptt) with its length and waveform.
//! - A take belongs to its chat. Switching chats pauses it; it waits there.
//!
//! The bar under the chat header follows voice playback in any chat.

use super::{Inbox, list};
use crate::{App, NowPlaying, Recording, audio, voice};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{rc::Rc, time::Duration, time::Instant};
use sup_core::{Media, MediaInfo, MediaKind, Message};
use sup_engine::Request;

/// Bars in the composer's meter and preview.
pub const BARS: usize = 48;
/// A press shorter than this is a click: recording goes on, unlocked.
const CLICK: Duration = Duration::from_millis(350);
/// Sliding this far left while holding cancels.
const SLIDE_CANCEL: f32 = 110.0;
/// How often the meter and timer update.
const TICK: Duration = Duration::from_millis(60);
/// The state key for the chosen microphone.
pub const MIC_KEY: &str = "voice.mic";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Recording,
    /// The microphone is paused. The take so far can be played.
    Preview,
}

/// Where audio comes from. Tests and screenshots use synthetic speech.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Source {
    #[default]
    Device,
    Synthetic,
}

#[derive(Default)]
pub struct Composer {
    rec: Option<voice::Recorder>,
    pub phase: Phase,
    /// The microphone is held down: releasing sends.
    hold: bool,
    pressed: Option<Instant>,
    /// The chat the take belongs to.
    chat: usize,
    timer: Rc<Timer>,
    preview: Option<Rc<audio::Pcm>>,
    /// The preview's waveform as bars, made once per pause.
    preview_bars: Vec<f32>,
    player: audio::Speaker,
    playing: bool,
    at: Duration,
    /// The saved microphone ID. None uses Windows' default.
    pub mic: Option<String>,
    pub source: Source,
    /// Synthetic seconds pushed so far, for [`Source::Synthetic`].
    fed: f32,
    /// The settings list's microphone IDs, in its order.
    mic_ids: Vec<Option<String>>,
}

impl Composer {
    fn preview_position(&self) -> Duration {
        if self.playing {
            self.player.position()
        } else {
            self.at
        }
    }
}

fn clock(d: Duration) -> String {
    sup_core::duration(d.as_secs() as u32)
}

impl Inbox {
    /// A press, release or button in the composer's voice controls.
    pub fn voice_action(&mut self, app: &App, action: &str) {
        // A take waits in another chat: its controls are not here.
        if self.voice.phase != Phase::Idle && self.voice.chat != self.current {
            if matches!(action, "down" | "click") {
                let name = self.chats[self.voice.chat].borrow().name.clone();
                self.notify(app, &format!("A voice message is waiting in {name}"));
            }
            return;
        }
        let phase = self.voice.phase;
        match action {
            "down" if phase == Phase::Idle => {
                self.voice.pressed = Some(Instant::now());
                self.voice_start(app, true);
            }
            // The keyboard, or a screen reader's default action.
            "click" if phase == Phase::Idle => self.voice_start(app, false),
            "up" if phase == Phase::Recording && self.voice.hold => {
                let quick = self
                    .voice
                    .pressed
                    .take()
                    .is_some_and(|t| t.elapsed() < CLICK);
                if quick {
                    self.voice.hold = false;
                    self.render_voice(app);
                } else {
                    self.voice_send(app);
                }
            }
            "cancel" | "delete" if phase != Phase::Idle => {
                let held = self.voice.hold;
                self.voice_reset(app);
                if held {
                    self.notify(app, "Voice message cancelled");
                }
            }
            "pause" if phase == Phase::Recording => self.voice_pause(app),
            "resume" if phase == Phase::Preview => {
                self.voice.player.stop();
                self.voice.playing = false;
                self.voice.preview = None;
                if let Some(rec) = &self.voice.rec {
                    rec.set_paused(false);
                }
                self.voice.phase = Phase::Recording;
                self.voice.hold = false;
                self.voice_timer(app);
                self.render_voice(app);
            }
            "send" if phase != Phase::Idle => self.voice_send(app),
            "play" if phase == Phase::Preview => self.voice_play(app),
            "toggle" => match phase {
                Phase::Recording => self.voice_pause(app),
                Phase::Preview => self.voice_play(app),
                Phase::Idle => {}
            },
            _ => {
                if let Some(dx) = action.strip_prefix("slide:") {
                    let dx: f32 = dx.parse().unwrap_or_default();
                    if phase == Phase::Recording && self.voice.hold && dx < -SLIDE_CANCEL {
                        self.voice_reset(app);
                        self.notify(app, "Voice message cancelled");
                    }
                } else if let Some(f) = action.strip_prefix("seek:") {
                    let f: f32 = f.parse().unwrap_or_default();
                    self.voice_seek(app, f.clamp(0.0, 1.0));
                }
            }
        }
    }

    fn voice_start(&mut self, app: &App, hold: bool) {
        if !app.get_modal().is_empty() || self.chat().counts().total > 0 {
            return;
        }
        let rec = match self.voice.source {
            Source::Synthetic => Ok(voice::Recorder::fake(48_000)),
            Source::Device => voice::Recorder::open(self.voice.mic.as_deref()),
        };
        let rec = match rec {
            Ok(rec) => rec,
            Err(e) => {
                self.voice.pressed = None;
                self.notify(app, &e);
                return;
            }
        };
        // Whatever plays pauses, so it does not end up in the note.
        self.media.pause_playback();
        self.voice.rec = Some(rec);
        self.voice.fed = 0.0;
        self.voice.chat = self.current;
        self.voice.phase = Phase::Recording;
        self.voice.hold = hold;
        self.voice_timer(app);
        self.render_voice(app);
    }

    fn voice_timer(&self, app: &App) {
        let weak = app.as_weak();
        let me = self.me.clone();
        self.voice.timer.start(TimerMode::Repeated, TICK, move || {
            if let (Some(app), Some(state)) = (weak.upgrade(), me.upgrade())
                && let Ok(mut s) = state.try_borrow_mut()
            {
                s.voice_tick(&app);
            }
        });
    }

    /// Feed synthetic speech, as a microphone would, up to `seconds`.
    pub fn voice_feed(&mut self, seconds: f32) {
        let Some(rec) = &self.voice.rec else { return };
        if self.voice.source != Source::Synthetic || seconds <= self.voice.fed {
            return;
        }
        let all = voice::synthetic_speech(seconds, 48_000, 7);
        let from = (self.voice.fed * 48_000.0) as usize;
        rec.push(&all[from.min(all.len())..]);
        self.voice.fed = seconds;
    }

    pub fn voice_tick(&mut self, app: &App) {
        match self.voice.phase {
            Phase::Idle => self.voice.timer.stop(),
            Phase::Recording => {
                if self.voice.source == Source::Synthetic {
                    let elapsed = self.voice.fed + TICK.as_secs_f32();
                    self.voice_feed(elapsed);
                }
                let (error, full) = match &self.voice.rec {
                    Some(rec) => (rec.error(), rec.full()),
                    None => (None, false),
                };
                if let Some(e) = error {
                    self.voice_pause(app);
                    self.notify(app, &format!("{e}. The recording so far is kept"));
                } else if full {
                    self.voice_pause(app);
                    self.notify(app, "Voice messages stop at 15 minutes");
                } else {
                    self.render_voice(app);
                }
            }
            Phase::Preview => {
                if self.voice.playing && self.voice.player.finished() {
                    self.voice.playing = false;
                    self.voice.at = Duration::ZERO;
                }
                self.render_voice(app);
                if !self.voice.playing {
                    self.voice.timer.stop();
                }
            }
        }
    }

    fn voice_pause(&mut self, app: &App) {
        let Some(rec) = &self.voice.rec else { return };
        rec.set_paused(true);
        let samples = rec.snapshot();
        let levels: Vec<f32> = voice::waveform(&samples)
            .iter()
            .map(|&w| w as f32 / 100.0)
            .collect();
        self.voice.preview_bars = voice::bars(&levels, BARS);
        self.voice.preview = Some(Rc::new(audio::Pcm {
            samples,
            channels: 1,
            rate: voice::RATE,
        }));
        self.voice.at = Duration::ZERO;
        self.voice.playing = false;
        self.voice.hold = false;
        self.voice.phase = Phase::Preview;
        self.voice.timer.stop();
        self.render_voice(app);
    }

    fn voice_play(&mut self, app: &App) {
        if self.voice.playing {
            self.voice.at = self.voice.player.position();
            self.voice.player.pause();
            self.voice.playing = false;
            self.voice.timer.stop();
        } else if let Some(pcm) = self.voice.preview.clone() {
            if self.voice.at >= pcm.duration() {
                self.voice.at = Duration::ZERO;
            }
            self.media.pause_playback();
            if let Err(e) = self.voice.player.play(&pcm, self.voice.at, 1.0) {
                self.notify(app, &e);
                return;
            }
            self.voice.playing = true;
            self.voice_timer(app);
        }
        self.render_voice(app);
    }

    fn voice_seek(&mut self, app: &App, fraction: f32) {
        let Some(pcm) = &self.voice.preview else {
            return;
        };
        self.voice.at = pcm.duration().mul_f32(fraction);
        if self.voice.playing {
            self.voice.player.seek(self.voice.at);
        }
        self.render_voice(app);
    }

    /// Drop the take and close the controls.
    fn voice_reset(&mut self, app: &App) {
        self.voice.timer.stop();
        self.voice.player.stop();
        self.voice.rec = None;
        self.voice.preview = None;
        self.voice.playing = false;
        self.voice.at = Duration::ZERO;
        self.voice.hold = false;
        self.voice.pressed = None;
        self.voice.phase = Phase::Idle;
        self.render_voice(app);
    }

    /// Encode the take and send it to its chat.
    fn voice_send(&mut self, app: &App) {
        let held = self.voice.hold;
        let chat = self.voice.chat;
        let Some(rec) = self.voice.rec.take() else {
            return;
        };
        let pcm = rec.finish();
        self.voice_reset(app);
        if (pcm.len() as f32) < voice::MIN_SECONDS * voice::RATE as f32 {
            self.notify(
                app,
                if held {
                    "Hold to record, release to send"
                } else {
                    "Too short to send"
                },
            );
            return;
        }
        if pcm.iter().all(|&s| s == 0.0) {
            self.notify(
                app,
                "The microphone sent only silence. Check that Windows lets Sup use it",
            );
        }
        let quote = {
            let mut c = self.chats[chat].borrow_mut();
            let quote = c
                .reply
                .and_then(|id| c.get(id))
                .and_then(|m| m.remote_id.clone());
            if c.reply.take().is_some() && chat == self.current {
                app.set_context(Default::default());
            }
            quote
        };
        if !self.synced(chat) {
            return self.voice_local(app, chat, &pcm);
        }
        let jid = self.chats[chat].borrow().jid.clone();
        let run = move || {
            voice::finish(&pcm).map(|note| Request::SendMedia {
                chat: jid,
                media: MediaInfo {
                    kind: MediaKind::Voice,
                    mime: "audio/ogg; codecs=opus".into(),
                    size: note.bytes.len() as u64,
                    duration: note.seconds,
                    waveform: note.waveform,
                    ..Default::default()
                },
                bytes: note.bytes,
                caption: String::new(),
                quote,
            })
        };
        if self.media.inline.get() {
            let result = run();
            return self.prepared(app, result);
        }
        std::thread::spawn(move || {
            let result = run();
            let _ = slint::invoke_from_event_loop(move || {
                super::PREPARED.with(|f| {
                    if let Some(f) = &*f.borrow() {
                        f(result);
                    }
                });
            });
        });
    }

    /// A demo chat has no engine: the note shows as a local message.
    fn voice_local(&mut self, app: &App, chat: usize, pcm: &[f32]) {
        let seconds = (pcm.len() as f32 / voice::RATE as f32).round() as u32;
        let time = chrono::Local::now().format("%H:%M").to_string();
        self.chats[chat].borrow_mut().push(|id| {
            let mut m = Message::new(id, sup_core::YOU, "", true, &time);
            m.media = Some(Media::Voice { seconds });
            m
        });
        if chat == self.current {
            self.history.appended();
            super::scroll_bottom(app);
        }
        self.render(app);
    }

    /// Another chat opened. A recording pauses and waits in its chat.
    pub(super) fn voice_switched(&mut self, app: &App) {
        if self.voice.phase == Phase::Recording {
            if self.voice.hold {
                self.voice_reset(app);
                return;
            }
            self.voice_pause(app);
        }
        if self.voice.playing {
            self.voice_play(app);
        }
        self.render_voice(app);
    }

    /// Show the controls for the open chat's take.
    pub fn render_voice(&self, app: &App) {
        let v = &self.voice;
        let here = v.phase != Phase::Idle && v.chat == self.current;
        let mut r = Recording::default();
        if here {
            match v.phase {
                Phase::Recording => {
                    let rec = v.rec.as_ref();
                    r.phase = "recording".into();
                    r.time = clock(rec.map(|r| r.elapsed()).unwrap_or_default()).into();
                    r.levels = list(rec.map(|r| r.levels(BARS)).unwrap_or_default());
                }
                Phase::Preview => {
                    let pcm = v.preview.as_deref();
                    let total = pcm.map(audio::Pcm::duration).unwrap_or_default();
                    let at = v.preview_position().min(total);
                    r.phase = "preview".into();
                    r.levels = list(v.preview_bars.clone());
                    r.playing = v.playing;
                    r.progress = if total.is_zero() {
                        0.0
                    } else {
                        at.as_secs_f32() / total.as_secs_f32()
                    };
                    r.time = if v.playing || !at.is_zero() {
                        clock(at)
                    } else {
                        clock(total)
                    }
                    .into();
                }
                Phase::Idle => {}
            }
            r.hold = v.hold;
        }
        app.set_recording(r);
    }

    /// The archive ID of the next voice note after `store_id` in its chat,
    /// if it comes right after, as WhatsApp's auto-play expects.
    pub fn next_voice(&self, store_id: i64) -> Option<i64> {
        self.chats.iter().find_map(|c| {
            let c = c.try_borrow().ok()?;
            let id = c.by_store_id(store_id)?;
            let at = c.messages().iter().position(|m| m.id == id)?;
            let next = c.messages().get(at + 1)?;
            let sid = next.store_id?;
            let voice = self
                .media
                .info(sid)
                .is_some_and(|i| i.kind == MediaKind::Voice);
            voice.then_some(sid)
        })
    }

    /// Where the playing note lives: chat index and message.
    fn playing_message(&self, store_id: i64) -> Option<(usize, sup_core::MessageId)> {
        self.chats.iter().enumerate().find_map(|(i, c)| {
            let c = c.try_borrow().ok()?;
            Some((i, c.by_store_id(store_id)?))
        })
    }

    /// The bar under the chat header while a voice note plays or waits
    /// partway.
    pub fn render_now_playing(&self, app: &App) {
        let shown = self
            .media
            .now_playing()
            .and_then(|sid| Some((sid, self.media.row_view(sid)?)));
        let Some((sid, view)) = shown else {
            if app.get_now_playing().show {
                app.set_now_playing(NowPlaying::default());
            }
            return;
        };
        let (sender, chat) = match self.playing_message(sid) {
            Some((i, id)) => {
                let c = self.chats[i].borrow();
                let sender = c
                    .get(id)
                    .map(|m| {
                        if m.mine {
                            "You".to_string()
                        } else {
                            super::chats::first_name(&m.sender).to_string()
                        }
                    })
                    .unwrap_or_default();
                // A direct chat is the sender; only groups name the chat.
                let chat = if c.is_group() {
                    c.name.clone()
                } else {
                    String::new()
                };
                (sender, chat)
            }
            None => (String::new(), String::new()),
        };
        let audio = self
            .media
            .info(sid)
            .is_some_and(|i| i.kind == MediaKind::Audio);
        app.set_now_playing(NowPlaying {
            show: true,
            sender: sender.into(),
            chat: chat.into(),
            title: if audio { "Audio" } else { "Voice message" }.into(),
            playing: view.playing,
            speed: view.speed.into(),
            progress: view.progress,
            time: view.time.into(),
        });
    }

    /// A control on the now-playing bar.
    pub fn now_playing_action(&mut self, app: &App, action: &str) {
        let Some(sid) = self.media.now_playing() else {
            return;
        };
        match action {
            "np-toggle" => self.media.toggle_play(sid),
            "np-speed" => {
                self.media.next_speed();
            }
            "np-close" => self.media.stop(),
            "np-jump" => {
                let Some((chat, id)) = self.playing_message(sid) else {
                    self.notify(app, "This message is no longer here");
                    return;
                };
                if self.open_chat() != Some(chat) {
                    self.open(app, chat);
                }
                self.jump(app, id);
            }
            _ => {}
        }
        self.render_now_playing(app);
    }

    /// Microphones for the settings panel, with the saved one marked.
    pub fn render_mics(&mut self, app: &App) {
        let mics = match self.voice.source {
            Source::Synthetic => vec![voice::Mic {
                id: "synthetic".into(),
                name: "Synthetic microphone".into(),
            }],
            Source::Device => voice::microphones(),
        };
        let saved = self.voice.mic.clone();
        let mut names = vec![slint::SharedString::from(crate::os::text(
            "Windows default",
        ))];
        let mut ids = vec![None];
        for m in mics {
            names.push(m.name.as_str().into());
            ids.push(Some(m.id));
        }
        // A saved microphone that is unplugged still shows, so the choice
        // is not lost.
        if let Some(id) = &saved
            && !ids.contains(&Some(id.clone()))
        {
            names.push("Saved microphone, not connected".into());
            ids.push(Some(id.clone()));
        }
        let index = ids.iter().position(|i| *i == saved).unwrap_or(0) as i32;
        self.voice.mic_ids = ids;
        let prefs = app.global::<crate::VoicePrefs>();
        prefs.set_mics(list(names));
        prefs.set_mic(index);
    }

    /// The user picked a microphone in settings.
    pub fn pick_mic(&mut self, app: &App, index: i32) {
        let id = self
            .voice
            .mic_ids
            .get(index.max(0) as usize)
            .cloned()
            .flatten();
        self.voice.mic = id.clone();
        self.save_state(MIC_KEY, id);
        app.global::<crate::VoicePrefs>().set_mic(index);
    }
}
