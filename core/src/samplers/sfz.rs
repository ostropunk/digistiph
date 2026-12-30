//! SFZ, an open format of plain text that many programs and plugins can play, such as sfizz. A kit is a folder with its
//! sounds and an `.sfz` file, which says which key plays which sound.

use std::path::Path;

use super::{AnyError, KitFile, SamplerModel, WavFormat};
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

    fn kit_file(
        &self,
        name: &str,
        _folder: &Path,
        sounds: &[WrittenSound],
    ) -> Result<Option<KitFile>, AnyError> {
        let region = |sound: &WrittenSound| {
            format!("<region> key={} sample={}\n", FIRST_KEY + sound.number - 1, sound.file_name)
        };
        // (`one_shot`: a sound plays to its end, also if the key is let go.)
        let text = format!(
            "// Made with Digistiph\n<global> loop_mode=one_shot\n{}",
            sounds.iter().map(region).collect::<String>()
        );
        Ok(Some(KitFile { file_name: format!("{name}.sfz"), bytes: text.into_bytes() }))
    }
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
        };
        let sounds = [sound(1, "01 Kick key=3 $x"), sound(16, "16 Hat")];
        let kit_file = Sfz.kit_file("My Kit", Path::new(""), &sounds).unwrap().unwrap();
        assert_eq!(kit_file.file_name, "My Kit.sfz");
        let text = String::from_utf8(kit_file.bytes).unwrap();
        let regions: Vec<&str> = text.lines().filter(|line| line.starts_with("<region>")).collect();
        assert_eq!(
            regions,
            ["<region> key=36 sample=01 Kick key-3 -x.wav", "<region> key=51 sample=16 Hat.wav"]
        );
    }
}
