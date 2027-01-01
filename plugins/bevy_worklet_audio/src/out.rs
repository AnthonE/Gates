//! Where the sound goes: the page's audio worklet, or the sound card.

#[cfg(target_arch = "wasm32")]
pub(crate) use web::Out;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::{decode, Out};

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::prelude::*;

    use crate::mixer::{encode, Cmd};
    use crate::Clip;

    #[wasm_bindgen(module = "/web/glue.js")]
    extern "C" {
        fn start(processor: &str, wasm: &[u8]);
        fn install(id: u16, name: &str, file: &[u8]);
        fn send(bytes: &[u8]);
        fn running() -> bool;
    }

    #[derive(Default)]
    pub(crate) struct Out {
        bytes: Vec<u8>,
    }

    impl Out {
        pub fn open() -> Self {
            start(
                include_str!("../web/processor.js"),
                include_bytes!("../web/mixer.wasm"),
            );
            Self::default()
        }

        pub fn install(&mut self, id: u16, clip: &Clip) {
            install(id, &clip.name, &clip.file);
        }

        pub fn send(&mut self, cmds: &mut Vec<Cmd>) {
            self.bytes.clear();
            encode(cmds, &mut self.bytes);
            send(&self.bytes);
        }

        pub fn running(&self) -> bool {
            running()
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::{Cursor, Error, ErrorKind};
    use std::num::NonZero;
    use std::sync::Arc;
    use std::time::Duration;

    use bevy::log::warn;
    use rodio::stream::{DeviceSinkBuilder, MixerDeviceSink};
    use rodio::{ChannelCount, Decoder, SampleRate, Source};

    use crate::mixer::{self, Cmd, Shared, Stream, RATE};
    use crate::Clip;

    pub(crate) struct Out {
        shared: Arc<Shared>,
        /// Dropped, the sound stops. `None` on a machine with no sound card.
        device: Option<MixerDeviceSink>,
    }

    /// The mixer's stream, as rodio takes one.
    struct Playing(Stream);

    impl Iterator for Playing {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            self.0.next()
        }
    }

    impl Source for Playing {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> ChannelCount {
            const TWO: ChannelCount = NonZero::new(2).unwrap();
            TWO
        }
        fn sample_rate(&self) -> SampleRate {
            const HZ: SampleRate = NonZero::new(RATE).unwrap();
            HZ
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    impl Out {
        pub fn open() -> Self {
            let shared = Arc::new(Shared::default());
            let device = match DeviceSinkBuilder::open_default_sink() {
                Ok(mut d) => {
                    d.log_on_drop(false);
                    d.mixer().add(Playing(Stream::new(shared.clone())));
                    Some(d)
                }
                Err(e) => {
                    warn!("bevy_worklet_audio: no sound: {e}");
                    None
                }
            };
            Self { shared, device }
        }

        pub fn install(&mut self, id: u16, clip: &Clip) {
            let clip = clip.pcm.clone();
            self.send(&mut vec![Cmd::Install { id, clip }]);
        }

        pub fn send(&mut self, cmds: &mut Vec<Cmd>) {
            if self.device.is_some() {
                self.shared.send(cmds);
            }
        }

        pub fn running(&self) -> bool {
            self.device.is_some()
        }
    }

    /// A whole file to mono.
    pub(crate) fn decode(file: Vec<u8>) -> Result<mixer::Clip, Error> {
        let d = Decoder::try_from(Cursor::new(file))
            .map_err(|e| Error::new(ErrorKind::InvalidData, e.to_string()))?;
        let (ch, rate) = (d.channels().get() as usize, d.sample_rate().get());
        let all: Vec<f32> = d.collect();
        let mono: Vec<f32> = all
            .chunks_exact(ch)
            .map(|f| f.iter().sum::<f32>() / ch as f32)
            .collect();
        Ok(mixer::Clip::from_f32(&mono, rate))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Half a second of stereo at 8 kHz, one ear at full and one silent.
        #[test]
        fn a_stereo_file_comes_out_mono_at_its_own_rate() {
            let (hz, n) = (8_000u32, 4_000u32);
            let mut f = Vec::new();
            f.extend(b"RIFF");
            f.extend((36 + n * 4).to_le_bytes());
            f.extend(b"WAVEfmt ");
            f.extend(16u32.to_le_bytes());
            for v in [1u16, 2] {
                f.extend(v.to_le_bytes());
            }
            f.extend(hz.to_le_bytes());
            f.extend((hz * 4).to_le_bytes());
            for v in [4u16, 16] {
                f.extend(v.to_le_bytes());
            }
            f.extend(b"data");
            f.extend((n * 4).to_le_bytes());
            for _ in 0..n {
                f.extend(i16::MAX.to_le_bytes());
                f.extend(0i16.to_le_bytes());
            }
            let clip = decode(f).unwrap();
            assert_eq!((clip.rate, clip.pcm.len()), (hz, n as usize));
            assert!(clip.pcm.iter().all(|s| (*s - 16_383).abs() < 4));
            assert!(decode(b"not a sound".to_vec()).is_err());
        }
    }
}
