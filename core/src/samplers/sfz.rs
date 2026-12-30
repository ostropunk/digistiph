//! SFZ, an open format of plain text that many programs and plugins can play, such as sfizz. A kit is a folder with its
//! sounds and an `.sfz` file, which says which key plays which sound.

use super::{KitFile, SamplerModel, WavFormat};
use crate::export::{self, WrittenSound};

pub struct Sfz;

/// The key of slot 1: C1, where most drum kits begin.
const FIRST_KEY: i64 = 36;

impl SamplerModel for Sfz {
    fn saved_name(&self) -> &'static str {
        "sfz"
    }

    fn name(&self) -> String {
        "SFZ".into()
    }

    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 44100, bits: 24 }
    }

    /// Without the characters that mean something in an SFZ file.
    fn safe_name(&self, name: &str) -> String {
        export::safe_file_name(&name.replace(['=', '$', '#'], "-"))
    }

    fn kit_file(&self) -> Option<KitFile> {
        Some(KitFile { ending: "sfz", build: |_, _, sounds| Ok(sfz_text(sounds).into_bytes()) })
    }
}

fn sfz_text(sounds: &[WrittenSound]) -> String {
    let region = |sound: &WrittenSound| {
        format!("<region> key={} sample={}\n", FIRST_KEY + sound.number - 1, sound.file_name)
    };
    let regions: String = sounds.iter().map(region).collect();
    // (`one_shot`: a sound plays to its end, also if the key is let go.)
    format!("// Made with Digistiph\n<global> loop_mode=one_shot\n{regions}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_for_each_sound() {
        let sound = |number: i64, name: &str| WrittenSound {
            number,
            file_name: format!("{}.wav", Sfz.safe_name(name)),
            frame_count: 1,
            channel_count: 1,
        };
        let sounds = [sound(1, "01 Kick key=3 $x"), sound(16, "16 Hat")];
        let text = sfz_text(&sounds);
        let regions: Vec<&str> = text.lines().filter(|line| line.starts_with("<region>")).collect();
        assert_eq!(
            regions,
            ["<region> key=36 sample=01 Kick key-3 -x.wav", "<region> key=51 sample=16 Hat.wav"]
        );
    }
}
