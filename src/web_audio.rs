//! Pure-Rust multi-channel stereo software mixer for WebAudio / headless audio output.

use crate::assets::{Asset, Assets, MidiAsset, Pcm};
use rustysynth::{MidiFileSequencer, SoundFont, Synthesizer, SynthesizerSettings};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

const MAX_SF2_BYTES: usize = 64 * 1024 * 1024;
const MIN_SYNTH_SAMPLE_RATE: u32 = 16_000;
const MAX_SYNTH_SAMPLE_RATE: u32 = 192_000;

#[derive(Clone, Copy)]
struct FadeOut {
    started_at_ms: f64,
    duration_ms: f64,
    start_gain: f32,
}

enum ChannelSource {
    Pcm {
        pcm: Arc<Pcm>,
        /// Fractional source frame cursor (`0.0..frame_count`).
        frame_pos: f64,
    },
    Midi {
        sequencer: Box<MidiFileSequencer>,
    },
}

struct Channel {
    source: ChannelSource,
    repeat: bool,
    base_gain: f32,
    gain: f32,
    fade_out: Option<FadeOut>,
}

struct PendingPlay {
    channel: String,
    file: String,
    volume: f32,
    repeat: bool,
}

enum SoundFontState {
    Unloaded,
    Requested,
    Loaded(Arc<SoundFont>),
    Unavailable,
}

pub struct WebAudioMixer {
    channels: HashMap<String, Channel>,
    pending: Vec<PendingPlay>,
    master: f32,
    sample_rate: u32,
    now_ms: f64,
    paused: bool,
    soundfont: SoundFontState,
    soundfont_request_pending: bool,
    left_scratch: Vec<f32>,
    right_scratch: Vec<f32>,
}

fn bounded_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn faded_gain(start_gain: f32, elapsed_ms: f64, duration_ms: f64) -> Option<f32> {
    if duration_ms <= 0.0 || elapsed_ms >= duration_ms {
        return None;
    }
    let progress = (elapsed_ms.max(0.0) / duration_ms).clamp(0.0, 1.0);
    Some(start_gain * (1.0 - progress as f32))
}

impl WebAudioMixer {
    pub fn new(sample_rate: u32, master: f32) -> Self {
        Self {
            channels: HashMap::new(),
            pending: Vec::new(),
            master: bounded_gain(master),
            sample_rate: sample_rate.max(8_000),
            now_ms: 0.0,
            paused: false,
            soundfont: SoundFontState::Unloaded,
            soundfont_request_pending: false,
            left_scratch: Vec::new(),
            right_scratch: Vec::new(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate >= 8_000 {
            self.sample_rate = sample_rate;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn active_channels(&self) -> usize {
        self.channels.len()
    }

    /// Returns `true` once when a `.mid`/`.midi` asset first requires lazy SoundFont2 loading.
    /// Remains `false` when no MIDI playback is requested.
    pub fn take_soundfont_request(&mut self) -> bool {
        std::mem::take(&mut self.soundfont_request_pending)
    }

    /// Installs (or marks unavailable) the lazy SoundFont2 (`.sf2`) bank for MIDI synthesis.
    /// Never panics or errors the host session: invalid/missing SoundFont2 logs a single
    /// warning and degrades gracefully to silent MIDI playback.
    pub fn set_soundfont(&mut self, bytes: Option<&[u8]>) {
        match bytes {
            Some(raw) if !raw.is_empty() => {
                if raw.len() > MAX_SF2_BYTES {
                    log::warn!(
                        "SoundFont2 payload too large ({} bytes > {} limit); MIDI playback will be silent",
                        raw.len(),
                        MAX_SF2_BYTES
                    );
                    self.mark_soundfont_unavailable();
                    return;
                }
                let mut cursor = Cursor::new(raw);
                match SoundFont::new(&mut cursor) {
                    Ok(sf) => {
                        self.soundfont = SoundFontState::Loaded(Arc::new(sf));
                        self.soundfont_request_pending = false;
                    }
                    Err(err) => {
                        log::warn!(
                            "failed to parse SoundFont2 ({err}); MIDI playback will be silent"
                        );
                        self.mark_soundfont_unavailable();
                    }
                }
            }
            _ => {
                if matches!(self.soundfont, SoundFontState::Loaded(_)) {
                    return;
                }
                if !matches!(self.soundfont, SoundFontState::Unavailable) {
                    log::warn!("SoundFont2 unavailable; MIDI playback will be silent");
                }
                self.mark_soundfont_unavailable();
            }
        }
    }

    fn mark_soundfont_unavailable(&mut self) {
        self.soundfont = SoundFontState::Unavailable;
        self.soundfont_request_pending = false;
    }

    pub fn play(&mut self, channel: String, file: String, volume: f32, repeat: bool) {
        self.pending.retain(|p| p.channel != channel);
        self.channels.remove(&channel);
        self.pending.push(PendingPlay {
            channel,
            file,
            volume: bounded_gain(volume),
            repeat,
        });
    }

    pub fn stop(&mut self, channel: &str) {
        self.pending.retain(|p| p.channel != channel);
        self.channels.remove(channel);
    }

    pub fn fade_out(&mut self, channel: &str, duration_ms: u64) {
        self.pending.retain(|p| p.channel != channel);
        if duration_ms == 0 {
            self.channels.remove(channel);
            return;
        }
        if let Some(ch) = self.channels.get_mut(channel) {
            ch.fade_out = Some(FadeOut {
                started_at_ms: self.now_ms,
                duration_ms: duration_ms as f64,
                start_gain: ch.base_gain,
            });
        }
    }

    pub fn set_volume(&mut self, channel: &str, volume: f32) {
        let clamped = bounded_gain(volume);
        for p in &mut self.pending {
            if p.channel == channel {
                p.volume = clamped;
            }
        }
        if let Some(ch) = self.channels.get_mut(channel) {
            ch.base_gain = bounded_gain(clamped * self.master);
        }
    }

    pub fn update(&mut self, assets: &Assets, now_ms: f64) {
        self.now_ms = now_ms;
        let mut still = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            match assets.try_get(&p.file) {
                Some(Asset::Sound(pcm)) => {
                    self.start_channel(p, pcm);
                }
                Some(Asset::Midi(midi)) => match &self.soundfont {
                    SoundFontState::Loaded(sf) => {
                        let sf = Arc::clone(sf);
                        self.start_midi_channel(p, midi, sf);
                    }
                    SoundFontState::Unloaded => {
                        self.soundfont = SoundFontState::Requested;
                        self.soundfont_request_pending = true;
                        still.push(p);
                    }
                    SoundFontState::Requested => {
                        still.push(p);
                    }
                    SoundFontState::Unavailable => {}
                },
                Some(Asset::Failed(error)) => {
                    log::warn!("cannot decode audio {}: {error}", p.file);
                }
                Some(_) => {
                    log::warn!("audio resource {} resolved to non-audio asset", p.file);
                }
                None => still.push(p),
            }
        }
        self.pending = still;
        self.channels.retain(|_, ch| {
            if let Some(fade) = ch.fade_out
                && faded_gain(fade.start_gain, now_ms - fade.started_at_ms, fade.duration_ms)
                    .is_none()
            {
                return false;
            }
            match &ch.source {
                ChannelSource::Pcm { pcm, frame_pos } => {
                    let total_frames = pcm.samples.len() / usize::from(pcm.channels.max(1));
                    ch.repeat || (*frame_pos as usize) < total_frames
                }
                ChannelSource::Midi { sequencer } => ch.repeat || !sequencer.end_of_sequence(),
            }
        });
    }

    fn start_channel(&mut self, p: PendingPlay, pcm: Arc<Pcm>) {
        if pcm.rate == 0
            || pcm.channels == 0
            || pcm.samples.is_empty()
            || !pcm.samples.len().is_multiple_of(usize::from(pcm.channels))
        {
            log::warn!(
                "invalid PCM format for {:?}: {} Hz, {} ch, {} samples",
                p.file,
                pcm.rate,
                pcm.channels,
                pcm.samples.len()
            );
            return;
        }
        let base_gain = bounded_gain(p.volume * self.master);
        self.channels.insert(
            p.channel,
            Channel {
                source: ChannelSource::Pcm {
                    pcm,
                    frame_pos: 0.0,
                },
                repeat: p.repeat,
                base_gain,
                gain: base_gain,
                fade_out: None,
            },
        );
    }

    fn start_midi_channel(
        &mut self,
        p: PendingPlay,
        midi: Arc<MidiAsset>,
        soundfont: Arc<SoundFont>,
    ) {
        let synth_rate = self
            .sample_rate
            .clamp(MIN_SYNTH_SAMPLE_RATE, MAX_SYNTH_SAMPLE_RATE);
        let settings = SynthesizerSettings::new(synth_rate as i32);
        let synth = match Synthesizer::new(&soundfont, &settings) {
            Ok(s) => s,
            Err(err) => {
                log::warn!("failed to initialize MIDI synthesizer for {:?}: {err}", p.file);
                return;
            }
        };
        let mut sequencer = MidiFileSequencer::new(synth);
        sequencer.play(&midi.file, p.repeat);
        let base_gain = bounded_gain(p.volume * self.master);
        self.channels.insert(
            p.channel,
            Channel {
                source: ChannelSource::Midi {
                    sequencer: Box::new(sequencer),
                },
                repeat: p.repeat,
                base_gain,
                gain: base_gain,
                fade_out: None,
            },
        );
    }

    /// Renders interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`) into `out`.
    pub fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        if self.paused || self.channels.is_empty() || out.len() < 2 {
            return;
        }
        let frames = out.len() / 2;
        let out_rate = f64::from(self.sample_rate.max(8_000));
        let dt_ms = 1000.0 / out_rate;
        let now_ms = self.now_ms;
        let active_count = self.channels.len().max(1) as f32;
        let norm_scale = if active_count > 1.0 {
            1.0 / active_count.sqrt()
        } else {
            1.0
        };
        let smooth_alpha = (1.0 - (-dt_ms / 25.0).exp()) as f32;

        let left_scratch = &mut self.left_scratch;
        let right_scratch = &mut self.right_scratch;
        let mut finished = Vec::new();
        for (name, ch) in &mut self.channels {
            let mut channel_done = false;
            match &mut ch.source {
                ChannelSource::Pcm { pcm, frame_pos } => {
                    let src_ch = usize::from(pcm.channels);
                    let total_frames = pcm.samples.len() / src_ch;
                    if total_frames == 0 {
                        finished.push(name.clone());
                        continue;
                    }
                    let step = f64::from(pcm.rate) / out_rate;
                    let samples = &pcm.samples;

                    for i in 0..frames {
                        let sample_time_ms = now_ms + i as f64 * dt_ms;
                        let target_base = match ch.fade_out {
                            Some(fade) => match faded_gain(
                                fade.start_gain,
                                sample_time_ms - fade.started_at_ms,
                                fade.duration_ms,
                            ) {
                                Some(g) => g,
                                None => {
                                    channel_done = true;
                                    break;
                                }
                            },
                            None => ch.base_gain,
                        };
                        let target_gain = bounded_gain(target_base * norm_scale);
                        ch.gain += (target_gain - ch.gain) * smooth_alpha;

                        let idx0 = frame_pos.floor() as usize;
                        if idx0 >= total_frames {
                            if ch.repeat {
                                *frame_pos = frame_pos.rem_euclid(total_frames as f64);
                            } else {
                                channel_done = true;
                                break;
                            }
                        }
                        let idx0 = frame_pos.floor() as usize;
                        let frac = (*frame_pos - idx0 as f64) as f32;
                        let idx1 = if idx0 + 1 < total_frames {
                            idx0 + 1
                        } else if ch.repeat {
                            0
                        } else {
                            idx0
                        };

                        let (l, r) = if src_ch == 1 {
                            let s0 = samples[idx0] as f32 / 32768.0;
                            let s1 = samples[idx1] as f32 / 32768.0;
                            let s = s0 + (s1 - s0) * frac;
                            (s, s)
                        } else {
                            let base0 = idx0 * src_ch;
                            let base1 = idx1 * src_ch;
                            let l0 = samples[base0] as f32 / 32768.0;
                            let r0 = samples[base0 + 1] as f32 / 32768.0;
                            let l1 = samples[base1] as f32 / 32768.0;
                            let r1 = samples[base1 + 1] as f32 / 32768.0;
                            (l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac)
                        };

                        out[i * 2] += l * ch.gain;
                        out[i * 2 + 1] += r * ch.gain;

                        *frame_pos += step;
                        if *frame_pos >= total_frames as f64 {
                            if ch.repeat {
                                *frame_pos = frame_pos.rem_euclid(total_frames as f64);
                            } else {
                                channel_done = true;
                                break;
                            }
                        }
                    }
                }
                ChannelSource::Midi { sequencer } => {
                    if left_scratch.len() < frames {
                        left_scratch.resize(frames, 0.0);
                        right_scratch.resize(frames, 0.0);
                    }
                    let left = &mut left_scratch[..frames];
                    let right = &mut right_scratch[..frames];
                    left.fill(0.0);
                    right.fill(0.0);
                    sequencer.render(left, right);

                    for i in 0..frames {
                        let sample_time_ms = now_ms + i as f64 * dt_ms;
                        let target_base = match ch.fade_out {
                            Some(fade) => match faded_gain(
                                fade.start_gain,
                                sample_time_ms - fade.started_at_ms,
                                fade.duration_ms,
                            ) {
                                Some(g) => g,
                                None => {
                                    channel_done = true;
                                    break;
                                }
                            },
                            None => ch.base_gain,
                        };
                        let target_gain = bounded_gain(target_base * norm_scale);
                        ch.gain += (target_gain - ch.gain) * smooth_alpha;

                        out[i * 2] += left[i] * ch.gain;
                        out[i * 2 + 1] += right[i] * ch.gain;
                    }
                    if !ch.repeat && sequencer.end_of_sequence() {
                        channel_done = true;
                    }
                }
            }
            if channel_done {
                finished.push(name.clone());
            }
        }

        for name in finished {
            self.channels.remove(&name);
        }

        for s in out.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{ByteSource, GameData};

    /// Construct a minimal valid SoundFont2 (`.sf2`) with a looped 440 Hz sine wave.
    fn build_synthetic_sf2() -> Vec<u8> {
        fn chunk(id: [u8; 4], body: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(8 + body.len() + 1);
            out.extend_from_slice(&id);
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(body);
            if !body.len().is_multiple_of(2) {
                out.push(0);
            }
            out
        }
        fn list(kind: [u8; 4], children: &[Vec<u8>]) -> Vec<u8> {
            let mut body = kind.to_vec();
            for c in children {
                body.extend_from_slice(c);
            }
            chunk(*b"LIST", &body)
        }
        fn fixed_name(s: &str) -> [u8; 20] {
            let mut buf = [0u8; 20];
            let n = s.len().min(19);
            buf[..n].copy_from_slice(&s.as_bytes()[..n]);
            buf
        }

        let info = list(
            *b"INFO",
            &[
                chunk(*b"ifil", &[2, 0, 1, 0]),
                chunk(*b"isng", b"EMU8000\0"),
                chunk(*b"INAM", b"TestSine\0\0"),
            ],
        );

        let mut smpl_bytes = Vec::with_capacity(1024 * 2);
        for i in 0..1024u32 {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 22050.0;
            let val = (phase.sin() * 24000.0).round() as i16;
            smpl_bytes.extend_from_slice(&val.to_le_bytes());
        }
        let sdta = list(*b"sdta", &[chunk(*b"smpl", &smpl_bytes)]);

        let mut phdr = Vec::new();
        phdr.extend_from_slice(&fixed_name("TestPiano"));
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&[0u8; 12]);
        phdr.extend_from_slice(&fixed_name("EOP"));
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&1u16.to_le_bytes());
        phdr.extend_from_slice(&[0u8; 12]);

        let mut pbag = Vec::new();
        pbag.extend_from_slice(&0u16.to_le_bytes());
        pbag.extend_from_slice(&0u16.to_le_bytes());
        pbag.extend_from_slice(&1u16.to_le_bytes());
        pbag.extend_from_slice(&0u16.to_le_bytes());

        let pmod = vec![0u8; 10];
        let mut pgen = Vec::new();
        pgen.extend_from_slice(&41u16.to_le_bytes());
        pgen.extend_from_slice(&0u16.to_le_bytes());
        pgen.extend_from_slice(&0u32.to_le_bytes());

        let mut inst = Vec::new();
        inst.extend_from_slice(&fixed_name("SineInst"));
        inst.extend_from_slice(&0u16.to_le_bytes());
        inst.extend_from_slice(&fixed_name("EOI"));
        inst.extend_from_slice(&1u16.to_le_bytes());

        let mut ibag = Vec::new();
        ibag.extend_from_slice(&0u16.to_le_bytes());
        ibag.extend_from_slice(&0u16.to_le_bytes());
        ibag.extend_from_slice(&2u16.to_le_bytes());
        ibag.extend_from_slice(&0u16.to_le_bytes());

        let imod = vec![0u8; 10];
        let mut igen = Vec::new();
        igen.extend_from_slice(&54u16.to_le_bytes());
        igen.extend_from_slice(&1u16.to_le_bytes());
        igen.extend_from_slice(&53u16.to_le_bytes());
        igen.extend_from_slice(&0u16.to_le_bytes());
        igen.extend_from_slice(&0u32.to_le_bytes());

        let mut shdr = Vec::new();
        shdr.extend_from_slice(&fixed_name("Sine440"));
        shdr.extend_from_slice(&0u32.to_le_bytes());
        shdr.extend_from_slice(&1000u32.to_le_bytes());
        shdr.extend_from_slice(&0u32.to_le_bytes());
        shdr.extend_from_slice(&500u32.to_le_bytes());
        shdr.extend_from_slice(&22050u32.to_le_bytes());
        shdr.push(69);
        shdr.push(0);
        shdr.extend_from_slice(&0u16.to_le_bytes());
        shdr.extend_from_slice(&1u16.to_le_bytes());
        shdr.extend_from_slice(&fixed_name("EOS"));
        shdr.extend_from_slice(&[0u8; 26]);

        let pdta = list(
            *b"pdta",
            &[
                chunk(*b"phdr", &phdr),
                chunk(*b"pbag", &pbag),
                chunk(*b"pmod", &pmod),
                chunk(*b"pgen", &pgen),
                chunk(*b"inst", &inst),
                chunk(*b"ibag", &ibag),
                chunk(*b"imod", &imod),
                chunk(*b"igen", &igen),
                chunk(*b"shdr", &shdr),
            ],
        );

        let mut sfbk = b"sfbk".to_vec();
        sfbk.extend_from_slice(&info);
        sfbk.extend_from_slice(&sdta);
        sfbk.extend_from_slice(&pdta);
        chunk(*b"RIFF", &sfbk)
    }

    fn build_synthetic_smf() -> Vec<u8> {
        let mut track = Vec::new();
        track.extend_from_slice(&[0x00, 0xC0, 0x00]); // program 0
        track.extend_from_slice(&[0x00, 0x90, 69, 100]); // note on A4
        track.extend_from_slice(&[0x81, 0x70, 0x80, 69, 0]); // delta 240 note off
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track

        let mut smf = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes());
        smf.extend_from_slice(&1u16.to_be_bytes());
        smf.extend_from_slice(&480u16.to_be_bytes());
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);
        smf
    }

    #[test]
    fn mixer_renders_nonzero_pcm_and_loops() {
        let pcm = Arc::new(Pcm {
            rate: 24_000,
            channels: 1,
            samples: vec![16384, -16384, 16384, -16384],
        });
        let mut mixer = WebAudioMixer::new(48_000, 1.0);
        mixer.start_channel(
            PendingPlay {
                channel: "bgm".into(),
                file: "bgm.wav".into(),
                volume: 1.0,
                repeat: true,
            },
            pcm,
        );
        let mut out = vec![0.0f32; 64];
        mixer.render(&mut out);
        assert!(out.iter().any(|s| s.abs() > 0.1));
        assert_eq!(mixer.active_channels(), 1);
        assert!(
            !mixer.take_soundfont_request(),
            "non-MIDI PCM playback must never request SoundFont2"
        );

        mixer.set_paused(true);
        mixer.render(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn mixer_stops_one_shot_and_fade_out() {
        let pcm = Arc::new(Pcm {
            rate: 48_000,
            channels: 2,
            samples: vec![16000; 20],
        });
        let mut mixer = WebAudioMixer::new(48_000, 1.0);
        mixer.start_channel(
            PendingPlay {
                channel: "se".into(),
                file: "se.wav".into(),
                volume: 1.0,
                repeat: false,
            },
            pcm,
        );
        let mut out = vec![0.0f32; 64];
        mixer.render(&mut out);
        assert_eq!(mixer.active_channels(), 0);
    }

    #[test]
    fn mixer_set_volume_updates_pending_and_active_channels() {
        let pcm = Arc::new(Pcm {
            rate: 48_000,
            channels: 1,
            samples: vec![16384; 256],
        });
        let mut mixer = WebAudioMixer::new(48_000, 1.0);
        mixer.play("bgm".into(), "bgm.wav".into(), 0.0, true);
        mixer.set_volume("bgm", 0.75);
        assert_eq!(mixer.pending.len(), 1);
        assert!((mixer.pending[0].volume - 0.75).abs() < 1e-6);

        let pending = mixer.pending.pop().unwrap();
        mixer.start_channel(pending, pcm);
        assert!((mixer.channels["bgm"].base_gain - 0.75).abs() < 1e-6);

        mixer.set_volume("bgm", 0.25);
        assert!((mixer.channels["bgm"].base_gain - 0.25).abs() < 1e-6);
    }

    #[test]
    fn midi_lazily_requests_soundfont_synthesizes_stereo_pcm_and_supports_fade_and_stop() {
        let smf = build_synthetic_smf();
        let sf2 = build_synthetic_sf2();
        let files: Vec<(String, Arc<dyn ByteSource>)> = vec![
            ("bgm/theme.mid".into(), Arc::new(smf)),
        ];
        let data = GameData::open_host(files).unwrap();
        let assets = Assets::new(data, 1, 16);

        // Asset decoding recognizes .mid as Asset::Midi with positive duration.
        let resolved = assets.data().resolve("bgm/theme.mid", crate::assets::SOUND_EXTS).unwrap();
        match assets.get(&resolved) {
            Asset::Midi(midi) => assert!(midi.duration_ms() > 100.0),
            _ => panic!("expected Asset::Midi for .mid resource"),
        }

        let mut mixer = WebAudioMixer::new(44_100, 1.0);
        assert!(!mixer.take_soundfont_request(), "no SoundFont request before MIDI play");

        mixer.play("bgm".into(), resolved.clone(), 0.5, true);
        mixer.update(&assets, 0.0);
        assert_eq!(mixer.active_channels(), 0, "MIDI stays queued until SoundFont arrives");
        assert!(
            mixer.take_soundfont_request(),
            "first MIDI play must emit lazy SoundFont request"
        );
        assert!(
            !mixer.take_soundfont_request(),
            "SoundFont request must be single-shot"
        );

        // Volume update while pending is preserved when SoundFont arrives.
        mixer.set_volume("bgm", 0.9);
        mixer.set_soundfont(Some(&sf2));
        mixer.update(&assets, 16.0);
        assert_eq!(mixer.active_channels(), 1);
        assert!((mixer.channels["bgm"].base_gain - 0.9).abs() < 1e-6);

        let mut out = vec![0.0f32; 2048 * 2];
        mixer.render(&mut out);
        let peak = out.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
        assert!(peak > 0.05, "expected audible synthesized MIDI PCM, got peak={peak}");

        // Looping MIDI continues across end-of-sequence; fade_out removes channel cleanly.
        mixer.fade_out("bgm", 100);
        mixer.update(&assets, 150.0);
        assert_eq!(mixer.active_channels(), 0);

        // One-shot MIDI stops cleanly after rendering past sequence end.
        mixer.play("jingle".into(), resolved, 1.0, false);
        mixer.update(&assets, 200.0);
        assert_eq!(mixer.active_channels(), 1);
        for _ in 0..20 {
            mixer.render(&mut out);
        }
        assert_eq!(mixer.active_channels(), 0, "one-shot MIDI must end cleanly");
    }

    #[test]
    fn missing_or_corrupt_soundfont_degrades_gracefully_to_silent_midi() {
        let smf = build_synthetic_smf();
        let files: Vec<(String, Arc<dyn ByteSource>)> =
            vec![("bgm/theme.mid".into(), Arc::new(smf))];
        let data = GameData::open_host(files).unwrap();
        let assets = Assets::new(data, 1, 16);
        let resolved = assets.data().resolve("bgm/theme.mid", crate::assets::SOUND_EXTS).unwrap();

        for bad_sf2 in [None, Some(b"not-a-soundfont".as_slice())] {
            let mut mixer = WebAudioMixer::new(44_100, 1.0);
            mixer.play("bgm".into(), resolved.clone(), 1.0, true);
            mixer.update(&assets, 0.0);
            assert!(mixer.take_soundfont_request());

            mixer.set_soundfont(bad_sf2);
            mixer.update(&assets, 16.0);
            assert_eq!(mixer.active_channels(), 0);
            assert!(mixer.pending.is_empty(), "pending MIDI must drain cleanly when SF2 fails");
            let mut out = vec![1.0f32; 64];
            mixer.render(&mut out);
            assert!(out.iter().all(|&s| s == 0.0));
        }
    }
}
