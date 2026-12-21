//! Pure-Rust multi-channel stereo software mixer for WebAudio / headless audio output.

use crate::assets::{Asset, Assets, Pcm};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct FadeOut {
    started_at_ms: f64,
    duration_ms: f64,
    start_gain: f32,
}

struct Channel {
    pcm: Arc<Pcm>,
    /// Fractional source frame cursor (`0.0..frame_count`).
    frame_pos: f64,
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

pub struct WebAudioMixer {
    channels: HashMap<String, Channel>,
    pending: Vec<PendingPlay>,
    master: f32,
    sample_rate: u32,
    now_ms: f64,
    paused: bool,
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
            let total_frames = ch.pcm.samples.len() / usize::from(ch.pcm.channels.max(1));
            ch.repeat || (ch.frame_pos as usize) < total_frames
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
                pcm,
                frame_pos: 0.0,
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

        let mut finished = Vec::new();
        for (name, ch) in &mut self.channels {
            let src_ch = usize::from(ch.pcm.channels);
            let total_frames = ch.pcm.samples.len() / src_ch;
            if total_frames == 0 {
                finished.push(name.clone());
                continue;
            }
            let step = f64::from(ch.pcm.rate) / out_rate;
            let samples = &ch.pcm.samples;
            let mut channel_done = false;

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

                let idx0 = ch.frame_pos.floor() as usize;
                if idx0 >= total_frames {
                    if ch.repeat {
                        ch.frame_pos = ch.frame_pos.rem_euclid(total_frames as f64);
                    } else {
                        channel_done = true;
                        break;
                    }
                }
                let idx0 = ch.frame_pos.floor() as usize;
                let frac = (ch.frame_pos - idx0 as f64) as f32;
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

                ch.frame_pos += step;
                if ch.frame_pos >= total_frames as f64 {
                    if ch.repeat {
                        ch.frame_pos = ch.frame_pos.rem_euclid(total_frames as f64);
                    } else {
                        channel_done = true;
                        break;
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
}
