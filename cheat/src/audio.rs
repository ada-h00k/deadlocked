use std::{
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};

use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};

use crate::{
    config::hud::{HitmarkerConfig, HitmarkerSound},
    error::{self, AppError},
};

/// maximum number of quake sounds waiting in the playback queue
const MAX_QUEUED_SOUNDS: usize = 4;

pub struct Audio {
    sink: MixerDeviceSink,
    quake_player: Player,
}

impl Audio {
    pub fn new() -> Result<Self, String> {
        let mut sink = DeviceSinkBuilder::open_default_sink().map_err(|error| error.to_string())?;
        sink.log_on_drop(false);
        let quake_player = Player::connect_new(sink.mixer());
        Ok(Self { sink, quake_player })
    }

    pub fn play(&self, bytes: impl AsRef<[u8]> + Send + Sync + 'static, volume: f32) {
        let Ok(source) = Decoder::try_from(Cursor::new(bytes)) else {
            utils::warn!("failed to decode hitmarker sound");
            return;
        };
        self.sink
            .mixer()
            .add(source.amplify(volume.clamp(0.0, 10.0)));
    }

    /// append a quake sound to the sequential playback queue
    pub fn queue(&self, bytes: &[u8], volume: f32) {
        if self.quake_player.len() >= MAX_QUEUED_SOUNDS {
            return;
        }
        let Ok(source) = Decoder::try_from(Cursor::new(bytes.to_vec())) else {
            utils::warn!("failed to decode quake sound");
            return;
        };
        // clear() pauses the player, revive it so appended sounds stay audible
        self.quake_player.play();
        self.quake_player
            .append(source.amplify(volume.clamp(0.0, 10.0)));
    }

    pub fn clear_queue(&self) {
        if self.quake_player.len() > 0 {
            self.quake_player.clear();
            // clear() pauses the player, undo that right away so the next
            // queued sound does not end up on a paused player
            self.quake_player.play();
        }
    }

    pub fn validate(bytes: Arc<[u8]>) -> Result<(), String> {
        Decoder::try_from(Cursor::new(bytes))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

pub fn builtin_sound(sound: HitmarkerSound) -> &'static [u8] {
    match sound {
        HitmarkerSound::Beep => include_bytes!("../assets/audio/beep.wav"),
        HitmarkerSound::Bell => include_bytes!("../assets/audio/bell.wav"),
        HitmarkerSound::BulletCasing => include_bytes!("../assets/audio/bullet_casing.wav"),
        HitmarkerSound::Click => include_bytes!("../assets/audio/click.wav"),
        HitmarkerSound::Clink => include_bytes!("../assets/audio/clink.mp3"),
        HitmarkerSound::KnifeImpact => include_bytes!("../assets/audio/knife_impact.wav"),
        HitmarkerSound::RubberTire => include_bytes!("../assets/audio/rubber_tire.wav"),
        HitmarkerSound::WaterDrip => include_bytes!("../assets/audio/water_drip.wav"),
        HitmarkerSound::Wood => include_bytes!("../assets/audio/wood.mp3"),
        HitmarkerSound::Custom => include_bytes!("../assets/audio/water_drip.wav"),
    }
}

#[derive(Default)]
struct CustomSound {
    bytes: Option<Arc<[u8]>>,
    warning: Option<String>,
}

impl CustomSound {
    fn load(selected: HitmarkerSound, path: &str) -> Self {
        if selected != HitmarkerSound::Custom {
            return Self::default();
        }
        let bytes: Arc<[u8]> = match std::fs::read(path) {
            Ok(bytes) => bytes.into(),
            Err(error) => {
                return Self {
                    bytes: None,
                    warning: Some(format!("Custom sound could not be loaded: {error}")),
                };
            }
        };
        match Audio::validate(bytes.clone()) {
            Ok(()) => Self {
                bytes: Some(bytes),
                warning: None,
            },
            Err(error) => Self {
                bytes: None,
                warning: Some(format!("Custom sound could not be decoded: {error}")),
            },
        }
    }
}

pub struct HitmarkerAudio {
    audio: Option<Audio>,
    last_attempt: Instant,
    hit: CustomSound,
    kill: CustomSound,
}

impl HitmarkerAudio {
    pub fn new(config: &HitmarkerConfig) -> Self {
        let mut audio = Self {
            audio: open_audio(),
            last_attempt: Instant::now(),
            hit: CustomSound::default(),
            kill: CustomSound::default(),
        };
        audio.reload(config);
        audio
    }

    pub fn try_recover(&mut self) {
        if self.audio.is_some() || self.last_attempt.elapsed() < AUDIO_RETRY_INTERVAL {
            return;
        }
        self.last_attempt = Instant::now();
        self.audio = open_audio();
    }

    pub fn reload(&mut self, config: &HitmarkerConfig) {
        self.hit = CustomSound::load(config.hit_sound, &config.hit_custom_sound_path);
        self.kill = CustomSound::load(config.kill_sound, &config.kill_custom_sound_path);
    }

    pub fn hit_warning(&self) -> Option<&str> {
        self.hit.warning.as_deref()
    }

    pub fn kill_warning(&self) -> Option<&str> {
        self.kill.warning.as_deref()
    }

    pub fn play(&self, kill: bool, count: u64, config: &HitmarkerConfig) {
        let Some(audio) = &self.audio else {
            return;
        };
        let (custom, sound, volume) = if kill {
            (&self.kill, config.kill_sound, config.kill_volume)
        } else {
            (&self.hit, config.hit_sound, config.hit_volume)
        };
        for _ in 0..count {
            match &custom.bytes {
                Some(bytes) => audio.play(bytes.clone(), volume),
                None => audio.play(builtin_sound(sound), volume),
            }
        }
    }

    /// append a quake sound to the sequential playback queue
    pub fn queue(&self, bytes: &[u8], volume: f32) {
        if let Some(audio) = &self.audio {
            audio.queue(bytes, volume);
        }
    }

    pub fn clear_queue(&self) {
        if let Some(audio) = &self.audio {
            audio.clear_queue();
        }
    }
}

// avoid repeatedly opening the system audio device while it is unavailable
const AUDIO_RETRY_INTERVAL: Duration = Duration::from_secs(5);

fn open_audio() -> Option<Audio> {
    match Audio::new() {
        Ok(audio) => {
            error::resolve("audio");
            Some(audio)
        }
        Err(reason) => {
            error::report(
                AppError::new(
                    "audio",
                    "No audio output",
                    "Hitmarker sounds are disabled. deadlocked will retry.",
                )
                .details(reason),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use rodio::Player;

    /// rodio's `clear()` pauses the player and `append()` does not resume it,
    /// the quake queue relies on `play()` being called around both operations
    #[test]
    fn clear_pauses_player() {
        let player = Player::new().0;
        assert!(!player.is_paused());

        player.clear();
        assert!(player.is_paused());

        player.play();
        assert!(!player.is_paused());
    }
}
