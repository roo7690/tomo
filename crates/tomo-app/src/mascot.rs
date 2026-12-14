//! Animated yokai mascots (AGENTS.md §5.4).
//!
//! Data-driven: theme → timer state → clip. Frames are decoded once per clip
//! on a background thread (the `image` crate's WebP animation decoder), then
//! swapped with a `slint::Timer` every 83 ms (12 fps). Only the clip on
//! screen and the idle clip stay in memory.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use image::AnimationDecoder;
use image::codecs::webp::WebPDecoder;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tomo_core::MascotState;

pub const FRAME: Duration = Duration::from_millis(83);

pub struct Clip {
    pub state: MascotState,
    pub webp: &'static [u8],
    pub alt: &'static str,
}

pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    /// Short description shown in the Companion picker.
    pub note: &'static str,
    /// Accent colour `0xRRGGBB` used across the UI.
    pub accent: u32,
    pub clips: &'static [Clip],
}

impl Theme {
    /// The clip for a state. A missing clip (Done has none yet) falls back
    /// to the idle clip.
    pub fn clip(&self, state: MascotState) -> &Clip {
        self.clips
            .iter()
            .find(|c| c.state == state)
            .or_else(|| self.clips.iter().find(|c| c.state == MascotState::Idle))
            .expect("every theme has an idle clip")
    }
}

macro_rules! clips {
    ($y:literal, $idle:literal, $focus:literal, $short:literal, $long:literal) => {
        &[
            Clip {
                state: MascotState::Idle,
                webp: include_bytes!(concat!("../../../assets/mascots/", $y, "_idle.webp")),
                alt: $idle,
            },
            Clip {
                state: MascotState::Focus,
                webp: include_bytes!(concat!("../../../assets/mascots/", $y, "_focus.webp")),
                alt: $focus,
            },
            Clip {
                state: MascotState::ShortBreak,
                webp: include_bytes!(concat!("../../../assets/mascots/", $y, "_shortbreak.webp")),
                alt: $short,
            },
            Clip {
                state: MascotState::LongBreak,
                webp: include_bytes!(concat!("../../../assets/mascots/", $y, "_longbreak.webp")),
                alt: $long,
            },
        ]
    };
}

/// One theme per yokai. Tanuki is the default (AGENTS.md §5.4).
pub static THEMES: &[Theme] = &[
    Theme {
        id: "tanuki",
        name: "Tanuki",
        note: "Workday · warm yellow",
        accent: 0xFFC83D,
        clips: clips!(
            "tanuki",
            "Tanuki waving, ready to start",
            "Tanuki reading on a cushion",
            "Tanuki drumming its belly under bunting",
            "Tanuki asleep under a kotatsu"
        ),
    },
    Theme {
        id: "kitsune",
        name: "Kitsune",
        note: "Amber fox",
        accent: 0xF4B740,
        clips: clips!(
            "kitsune",
            "A nine-tailed fox sits under a torii gate, a foxfire glowing above",
            "The fox, wearing a mask, paints an ink circle at a low desk",
            "The fox stretches on a temple roof beside a floating foxfire",
            "The fox sleeps curled in its tails by a stone lantern in a bamboo grove"
        ),
    },
    Theme {
        id: "kappa",
        name: "Kappa",
        note: "River imp · light blue",
        accent: 0x8FD0F0,
        clips: clips!(
            "kappa",
            "A kappa sits on a rock in a pond, smiling under a wind chime",
            "The kappa balances on a log over a stream, watching a dragonfly",
            "The kappa refills the water in its head from a bamboo spout",
            "The kappa lounges by the pond in the shade of a lotus leaf"
        ),
    },
    Theme {
        id: "baku",
        name: "Baku",
        note: "Dream eater · lavender",
        accent: 0xB8A6E8,
        clips: clips!(
            "baku",
            "A baku stands on tatami by a moon window, a dream bubble floating near",
            "The baku packs dreams into boxes, a little purple dream on its trunk",
            "The baku naps in a lavender hammock under a pine branch",
            "The baku sleeps curled on a soft lavender cloud"
        ),
    },
    Theme {
        id: "rabbit",
        name: "Moon rabbit",
        note: "Tsuki no usagi · sakura",
        accent: 0xF4A7B9,
        clips: clips!(
            "rabbit",
            "A moon rabbit stands in pampas grass under the moon, a mallet and mochi beside it",
            "The rabbit pounds mochi in a mortar under cherry blossoms",
            "The rabbit rolls on a pink cushion on the veranda, tea beside it",
            "The rabbit sleeps in a straw nest under a small moon"
        ),
    },
];

/// First frame of a theme's idle clip, for the picker.
pub fn thumbnail(theme: &Theme) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let dec = WebPDecoder::new(std::io::Cursor::new(theme.clip(MascotState::Idle).webp)).ok()?;
    let buf = dec.into_frames().next()?.ok()?.into_buffer();
    let small = image::imageops::thumbnail(&buf, 216, 144);
    Some(SharedPixelBuffer::clone_from_slice(
        small.as_raw(),
        small.width(),
        small.height(),
    ))
}

pub fn theme(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

pub type Frames = Vec<SharedPixelBuffer<Rgba8Pixel>>;

/// Decodes every frame of an animated WebP.
pub fn decode(webp: &[u8]) -> Result<Frames, image::ImageError> {
    let dec = WebPDecoder::new(std::io::Cursor::new(webp))?;
    dec.into_frames()
        .map(|f| {
            let buf = f?.into_buffer();
            let (w, h) = buf.dimensions();
            Ok(SharedPixelBuffer::clone_from_slice(buf.as_raw(), w, h))
        })
        .collect()
}

/// Playback state, owned by the UI thread.
pub struct Player {
    theme: &'static Theme,
    clips: HashMap<usize, Rc<Vec<Image>>>,
    loading: Vec<usize>,
    state: MascotState,
    frame: usize,
}

impl Player {
    pub fn new(theme: &'static Theme) -> Self {
        Self {
            theme,
            clips: HashMap::new(),
            loading: Vec::new(),
            state: MascotState::Idle,
            frame: 0,
        }
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    /// Clips are identified by the address of their embedded bytes.
    fn key(&self, state: MascotState) -> usize {
        self.theme.clip(state).webp.as_ptr() as usize
    }

    /// Switches state. Returns the clip bytes to decode when not loaded yet.
    pub fn set_state(&mut self, state: MascotState) -> Option<(usize, &'static [u8])> {
        if state != self.state {
            self.state = state;
            self.frame = 0;
        }
        let key = self.key(state);
        if self.clips.contains_key(&key) || self.loading.contains(&key) {
            return None;
        }
        self.loading.push(key);
        Some((key, self.theme.clip(state).webp))
    }

    pub fn loaded(&mut self, key: usize, frames: Frames) {
        self.loading.retain(|k| *k != key);
        let images: Vec<Image> = frames.into_iter().map(Image::from_rgba8).collect();
        self.clips.insert(key, Rc::new(images));
        // Keep memory bounded: the current clip and the idle clip.
        let keep = [self.key(self.state), self.key(MascotState::Idle)];
        self.clips.retain(|k, _| keep.contains(k));
    }

    /// Decodes a clip on the calling thread (screenshot mode).
    pub fn load_now(&mut self, state: MascotState) {
        let _ = self.set_state(state);
        let key = self.key(state);
        if let Ok(frames) = decode(self.theme.clip(state).webp) {
            self.loaded(key, frames);
        }
    }

    pub fn alt(&self) -> &'static str {
        self.theme.clip(self.state).alt
    }

    /// Advances one frame and returns the image to show. While the clip is
    /// loading the idle clip is shown.
    pub fn next_frame(&mut self) -> Option<Image> {
        let clip = self
            .clips
            .get(&self.key(self.state))
            .or_else(|| self.clips.get(&self.key(MascotState::Idle)))?
            .clone();
        if clip.is_empty() {
            return None;
        }
        self.frame = (self.frame + 1) % clip.len();
        Some(clip[self.frame].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_falls_back_to_idle() {
        let t = theme("tanuki");
        assert_eq!(t.clip(MascotState::Done).state, MascotState::Idle);
        assert_eq!(theme("unknown").id, "tanuki");
    }

    #[test]
    fn every_theme_has_all_clips() {
        for t in THEMES {
            assert_eq!(t.clips.len(), 4, "{}", t.id);
            assert!(thumbnail(t).is_some(), "{}", t.id);
        }
        let ids: Vec<_> = THEMES.iter().map(|t| t.id).collect();
        assert_eq!(ids[0], "tanuki");
    }

    #[test]
    fn decodes_tanuki_frames() {
        let frames = decode(theme("tanuki").clip(MascotState::Idle).webp).unwrap();
        assert!(frames.len() > 10);
        assert_eq!((frames[0].width(), frames[0].height()), (600, 400));
    }
}
