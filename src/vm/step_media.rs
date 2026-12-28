use super::{
    Clock, Event, SoundPlayback, State, VIDEO_EXTS, VideoPlayback, Vm, resolve_system_sound,
    volume_gain,
};
use crate::assets::Asset;
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::lsb::{CmdType, Command};
use crate::scene::Kind;
use std::collections::VecDeque;

pub(crate) fn pcm_duration_ms(pcm: &crate::assets::Pcm) -> f64 {
    if pcm.rate == 0 || pcm.channels == 0 {
        return 0.0;
    }
    let frames = pcm.samples.len() / usize::from(pcm.channels);
    (frames as f64) * 1000.0 / f64::from(pcm.rate)
}

impl Vm {
    pub(crate) fn start_sound_clock(
        &mut self,
        channel: &str,
        file: Option<String>,
        volume: f32,
        repeat: bool,
        paused: bool,
    ) {
        let now = self.now;
        let initial_index_ms = self
            .scene
            .get(channel)
            .map(|o| o.int(Prop::INDEX, 0).max(0) as f64)
            .unwrap_or(0.0);
        let (started_at_ms, duration_ms) = match file.as_deref() {
            Some(path) => match self.assets.try_get(path) {
                Some(Asset::Sound(pcm)) => {
                    let dur = pcm_duration_ms(&pcm);
                    (Some(now - initial_index_ms.min(dur)), Some(dur))
                }
                Some(Asset::Midi(midi)) => {
                    let dur = midi.duration_ms();
                    (Some(now - initial_index_ms.min(dur)), Some(dur))
                }
                Some(Asset::Failed(_)) | Some(_) => (Some(now), Some(0.0)),
                None => (None, None),
            },
            None => (Some(now), Some(0.0)),
        };
        if let (Some(dur), Some(o)) = (duration_ms, self.scene.get_mut(channel)) {
            o.props.insert(Prop::COUNT, Value::Int(dur.round() as i64));
            o.props
                .insert(Prop::INDEX, Value::Int(initial_index_ms.min(dur).round() as i64));
        }
        let paused_at_ms = paused.then_some(now);
        self.clocks.insert(
            channel.to_string(),
            Clock::Sound(SoundPlayback {
                file,
                started_at_ms,
                duration_ms,
                stop_at_ms: None,
                volume,
                repeat,
                paused,
                paused_at_ms,
                playing: !paused,
                audio_started: !paused,
            }),
        );
    }

    /// Sound: reproduce o detiene un canal y crea el objeto de sonido en escena.
    pub(crate) fn step_sound(&mut self, c: &Command) -> String {
        let mut props = self.props_of(c);
        let ch = props
            .get(&Prop::NAME)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let src = props
            .get(&Prop::SOURCE)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let vol = props
            .get(&Prop::VOLUME)
            .map(|v| v.as_f64())
            .unwrap_or(1000.0);
        let gain = volume_gain(vol);
        let repeat = props
            .get(&Prop::REPEAT)
            .map(|v| v.truthy())
            .unwrap_or(false);
        let paused = props
            .get(&Prop::PAUSED)
            .map(|v| v.truthy())
            .unwrap_or(false);
        let detail = format!("ch={ch:?} src={src:?} vol={vol} repeat={repeat}");
        let resolved = if src.is_empty() {
            self.events.push(Event::StopSound {
                channel: ch.clone(),
            });
            props.insert(Prop::PLAYING, Value::Bool(false));
            None
        } else {
            match resolve_system_sound(self.assets.data(), &src) {
                Some(file) => {
                    self.assets.request(&file);
                    if !paused {
                        let effective = if self.sound_on { gain } else { 0.0 };
                        self.events.push(Event::PlaySound {
                            channel: ch.clone(),
                            file: file.clone(),
                            volume: effective,
                            repeat,
                        });
                    }
                    props.insert(Prop::PLAYING, Value::Bool(!paused));
                    Some(file)
                }
                None => {
                    self.warn(&format!("snd:{src}"), &format!("sound not found: {src}"));
                    props.insert(Prop::PLAYING, Value::Bool(false));
                    None
                }
            }
        };
        self.clear_clock(&ch);
        self.scene.create(&ch, Kind::Other(c.kind), props);
        self.start_sound_clock(&ch, resolved, gain, repeat, paused);
        detail
    }

    /// MediaPlay: arranca el audio del objeto indicado por Target.
    pub(crate) fn step_media_play(&mut self, c: &Command) -> String {
        let t = self.eval(c.expr("Target")).as_str();
        let detail = format!("target={t:?}");
        if let Some(o) = self.scene.get(&t) {
            let src = o.str(Prop::SOURCE);
            let vol = volume_gain(o.int(Prop::VOLUME, 1000) as f64);
            let repeat = o.get(Prop::REPEAT).is_some_and(|v| v.truthy());
            if !src.is_empty()
                && let Some(file) = resolve_system_sound(self.assets.data(), &src)
            {
                self.assets.request(&file);
                let effective = if self.sound_on { vol } else { 0.0 };
                self.events.push(Event::PlaySound {
                    channel: t.clone(),
                    file: file.clone(),
                    volume: effective,
                    repeat,
                });
                if let Some(obj) = self.scene.get_mut(&t) {
                    obj.props.insert(Prop::PLAYING, Value::Bool(true));
                    obj.props.insert(Prop::PAUSED, Value::Bool(false));
                }
                self.start_sound_clock(&t, Some(file), vol, repeat, false);
            }
        }
        detail
    }

    /// Movie: crea el objeto de vídeo y arranca el decoder si el asset existe.
    /// Tamaño = fuente × zoom (`docs/livenovel/media.html`; no hay PR_WIDTH/HEIGHT).
    pub(crate) fn step_movie(&mut self, c: &Command) -> String {
        let mut props = self.props_of(c);
        let name = props
            .get(&Prop::NAME)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let src = props
            .get(&Prop::SOURCE)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let detail = format!("name={name:?} src={src:?}");
        // Manual: Movie no documenta WIDTH/HEIGHT. Decode a tamaño nativo
        // (**interpretación livenyan** I1: menos latencia que scale en ffmpeg;
        // el present/SDL escala). Ver COMPATIBILITY.md.
        props.remove(&Prop::WIDTH);
        props.remove(&Prop::HEIGHT);
        props.insert(Prop::PLAYING, Value::Bool(false));

        self.clear_clock(&name);
        if let Some(object) = self.scene.get_mut(&name) {
            object.anim = None;
        }
        if let Some(entry) = self.resolve_derived_video(&src) {
            let repeat = props.get(&Prop::REPEAT).is_some_and(Value::truthy);
            let paused = props.get(&Prop::PAUSED).is_some_and(Value::truthy);
            let volume = props
                .get(&Prop::VOLUME)
                .map(|v| volume_gain(v.as_f64()))
                .unwrap_or(1.0);
            let id = self.alloc_external_video_id();
            props.insert(Prop::ORIGWIDTH, Value::Int(entry.width as i64));
            props.insert(Prop::ORIGHEIGHT, Value::Int(entry.height as i64));
            props.insert(Prop::WIDTH, Value::Int(entry.width as i64));
            props.insert(Prop::HEIGHT, Value::Int(entry.height as i64));
            props.insert(Prop::PLAYING, Value::Bool(true));
            self.scene.create(&name, Kind::Movie, props);
            self.clocks.insert(
                name.clone(),
                Clock::ExternalVideo(super::ExternalVideoPlayback {
                    id,
                    width: entry.width,
                    height: entry.height,
                    playing: true,
                    paused,
                    volume,
                    repeat,
                }),
            );
            self.video_commands.push(crate::video::VideoCommand::Play {
                id,
                output: entry.output,
                repeat,
                volume,
                paused,
            });
            self.object_defined(&name);
            return detail;
        }
        self.video_generation = self.video_generation.wrapping_add(1);
        let generation = self.video_generation;
        let decoder = self
            .assets
            .data()
            .resolve(&src, VIDEO_EXTS)
            .ok_or_else(|| format!("video asset not found: {src:?}"))
            .and_then(|file| {
                let started = crate::clock::Instant::now();
                let data = self
                    .assets
                    .data()
                    .read(&file)
                    .map_err(|e| format!("{file}: {e}"))?;
                let repeat = props.get(&Prop::REPEAT).is_some_and(Value::truthy);
                // Un solo temp: probe nativo + decode sin scale.
                let (decoder, native_w, native_h) =
                    crate::video::Decoder::start(&data, crate::video::OutputSize::Source, repeat)?;
                log::info!(
                    "load video {file}: {native_w}x{native_h} in {:.1} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
                // Igual que Image: WIDTH/ORIG = fuente; zoom en `placed_rect`.
                if native_w > 0 && native_h > 0 {
                    props.insert(Prop::ORIGWIDTH, Value::Int(native_w as i64));
                    props.insert(Prop::ORIGHEIGHT, Value::Int(native_h as i64));
                    props.insert(Prop::WIDTH, Value::Int(native_w as i64));
                    props.insert(Prop::HEIGHT, Value::Int(native_h as i64));
                }
                Ok((decoder, native_w, native_h))
            });
        let playback = match decoder {
            Ok((decoder, width, height)) => {
                props.insert(Prop::PLAYING, Value::Bool(true));
                Some(VideoPlayback {
                    decoder: Some(decoder),
                    frames: VecDeque::with_capacity(2),
                    frame_seq: 0,
                    generation,
                    width,
                    height,
                    started_at_ms: self.now,
                    first_pts_seconds: None,
                    paused_at_ms: None,
                })
            }
            Err(e) => {
                log::error!("Movie {name:?}: cannot play {src:?}: {e}");
                None
            }
        };
        self.scene.create(&name, Kind::Movie, props);
        if let Some(playback) = playback {
            self.clocks.insert(name.clone(), Clock::Video(playback));
        }
        self.object_defined(&name);
        detail
    }

    /// MovieStop: para los vídeos, cinemas y sonidos cuyo nombre coincide con Target.
    pub(crate) fn step_movie_stop(&mut self, c: &Command) {
        let target = self.eval(c.expr("Target")).as_str();
        let time_ms = self.eval(c.expr("Time")).as_f64().max(0.0);
        let wait = self.eval_bool(c.expr("Wait"), false);
        let stop_event = self.eval_bool(c.expr("StopEvent"), false);
        let matches_target = |name: &str| target.is_empty() || name == target;
        let videos: Vec<String> = self
            .video_names()
            .into_iter()
            .filter(|name| matches_target(name))
            .collect();
        for name in videos {
            self.stop_video(&name);
        }
        let names = self.cinema_names();
        for name in names {
            if !matches_target(&name) {
                continue;
            }
            let now = self.now;
            if let Some(movie) = self.cinema_mut(&name) {
                movie.repeat = false;
                movie.started_at = now - movie.duration_ms;
            }
            self.set_cinema_deadline(&name, self.now);
        }
        for name in self.one_shot_cinemas() {
            if matches_target(&name) {
                self.set_cinema_deadline(&name, self.now);
            }
        }

        let sounds: Vec<String> = self
            .scene
            .live()
            .filter(|o| o.kind == Kind::Other(CmdType::Sound as u8) && matches_target(&o.name))
            .map(|o| o.name.clone())
            .collect();
        let matched_sound = !sounds.is_empty();
        for name in sounds {
            if time_ms <= 0.0 {
                self.events.push(Event::StopSound {
                    channel: name.clone(),
                });
                self.clear_clock(&name);
                self.scrap_component(&name);
            } else {
                let dur_u64 = time_ms.round() as u64;
                self.events.push(Event::FadeSound {
                    channel: name.clone(),
                    duration_ms: dur_u64,
                });
                let deadline = self.now + time_ms;
                match self.clocks.get_mut(&name) {
                    Some(Clock::Sound(sound)) => {
                        sound.stop_at_ms = Some(deadline);
                    }
                    _ => {
                        let (vol, repeat, paused) = self.scene.get(&name).map_or(
                            (1.0, false, false),
                            |o| {
                                (
                                    o.get(Prop::VOLUME)
                                        .map(|v| volume_gain(v.as_f64()))
                                        .unwrap_or(1.0),
                                    o.get(Prop::REPEAT).is_some_and(Value::truthy),
                                    o.get(Prop::PAUSED).is_some_and(Value::truthy),
                                )
                            },
                        );
                        self.clocks.insert(
                            name,
                            Clock::Sound(SoundPlayback {
                                file: None,
                                started_at_ms: Some(self.now),
                                duration_ms: None,
                                stop_at_ms: Some(deadline),
                                volume: vol,
                                repeat,
                                paused,
                                paused_at_ms: None,
                                playing: true,
                                audio_started: true,
                            }),
                        );
                    }
                }
            }
        }
        if wait && time_ms > 0.0 && matched_sound {
            self.state = State::WaitUntil {
                until: self.now + time_ms,
                skippable: stop_event,
            };
        }
    }
}
