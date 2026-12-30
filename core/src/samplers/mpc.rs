//! Akai's MPCs with a screen, such as the One, Live, X and Key, and the program MPC for computers. A kit is a drum
//! program: a folder with its sounds and an `.xpm` file.
//!
//! The file is XML. What is in it is known from files that the MPCs themselves have written, from version 2.2 to 2.14 of
//! their software. Every value here is the one that an untouched pad has there. (The MPC Sample is another thing: see
//! `mpc_sample`.)

use std::fmt::Write;
use std::path::Path;

use super::{AnyError, KitFile, SamplerModel, WavFormat, ascii_name};
use crate::export::WrittenSound;
use crate::fsx;

pub struct Mpc;

/// How many pads a program has: 8 banks of 16. All of them are in the file.
const PAD_COUNT: i64 = 128;
const LAYERS_PER_PAD: i64 = 4;
/// The MIDI note of the first pad. The others follow it, and after note 127 comes 0.
const FIRST_NOTE: i64 = 36;

const AUDIO_ROUTE: &str = "<AudioRoute><AudioRoute>{route}</AudioRoute><AudioRouteSubIndex>0</AudioRouteSubIndex>\
    <AudioRouteChannelBitmap>3</AudioRouteChannelBitmap><InsertsEnabled>True</InsertsEnabled></AudioRoute>";

/// The settings of the program, and of each pad, that come before its own.
const MIXER: &str = "<Send1>0.000000</Send1><Send2>0.000000</Send2><Send3>0.000000</Send3><Send4>0.000000</Send4>\
    <Volume>0.707946</Volume><Mute>False</Mute><Solo>False</Solo><Pan>0.500000</Pan>\
    <AutomationFilter>1</AutomationFilter>";

/// The settings of a pad, each with its value.
const PAD_SETTINGS: &[(&str, &str)] = &[
    ("TuneCoarse", "0"),
    ("TuneFine", "0"),
    ("Mono", "True"),
    ("Polyphony", "1"),
    ("FilterKeytrack", "0.000000"),
    ("LowNote", "0"),
    ("HighNote", "127"),
    ("IgnoreBaseNote", "False"),
    ("ZonePlay", "1"),
    ("MuteGroup", "0"),
    ("MuteTarget1", "0"),
    ("MuteTarget2", "0"),
    ("MuteTarget3", "0"),
    ("MuteTarget4", "0"),
    ("SimultTarget1", "0"),
    ("SimultTarget2", "0"),
    ("SimultTarget3", "0"),
    ("SimultTarget4", "0"),
    ("LfoPitch", "0.000000"),
    ("LfoCutoff", "0.000000"),
    ("LfoVolume", "0.000000"),
    ("LfoPan", "0.000000"),
    ("OneShot", "True"),
    ("FilterType", "2"),
    ("Cutoff", "1.000000"),
    ("Resonance", "0.000000"),
    ("FilterEnvAmt", "0.000000"),
    ("AfterTouchToFilter", "0.000000"),
    ("VelocityToStart", "0.000000"),
    ("VelocityToFilterAttack", "0.000000"),
    ("VelocityToFilter", "0.000000"),
    ("VelocityToFilterEnvelope", "0.000000"),
    ("FilterAttack", "0.000000"),
    ("FilterDecay", "0.047244"),
    ("FilterSustain", "1.000000"),
    ("FilterRelease", "0.000000"),
    ("FilterHold", "0.000000"),
    ("FilterDecayType", "True"),
    ("FilterADEnvelope", "True"),
    ("VolumeHold", "0.000000"),
    ("VolumeDecayType", "True"),
    ("VolumeADEnvelope", "True"),
    ("VolumeAttack", "0.000000"),
    ("VolumeDecay", "0.047244"),
    ("VolumeSustain", "1.000000"),
    ("VolumeRelease", "0.000000"),
    ("VelocityToPitch", "0.000000"),
    ("VelocityToVolumeAttack", "0.000000"),
    ("VelocitySensitivity", "1.000000"),
    ("VelocityToPan", "0.000000"),
];

const LFO_AND_WARP: &str = "<LFO><Type>Sine</Type><Rate>0.500000</Rate><Sync>0</Sync><Reset>False</Reset></LFO>\
    <WarpTempo>20.000000</WarpTempo><BpmLock>True</BpmLock><WarpEnable>False</WarpEnable>\
    <StretchPercentage>100</StretchPercentage>";

impl SamplerModel for Mpc {
    fn saved_name(&self) -> &'static str {
        "mpc"
    }

    fn name(&self) -> String {
        t!("mpc.name")
    }

    /// The MPCs work at 44.1 kHz themselves.
    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 44100, bits: 24 }
    }

    fn safe_name(&self, name: &str) -> String {
        ascii_name(name)
    }

    fn kit_file(
        &self,
        name: &str,
        _folder: &Path,
        sounds: &[WrittenSound],
    ) -> Result<Option<KitFile>, AnyError> {
        Ok(Some(KitFile { file_name: format!("{name}.xpm"), bytes: drum_program(name, sounds).into_bytes() }))
    }
}

/// The text of a drum program. The sound with number 1 goes on pad 1 of the first bank, and so on.
fn drum_program(name: &str, sounds: &[WrittenSound]) -> String {
    let name = glib::markup_escape_text(name);
    let route = |number: i64| AUDIO_ROUTE.replace("{route}", &number.to_string());
    let pads: String = (1..=PAD_COUNT)
        .map(|pad_number| {
            let sound = sounds.iter().find(|sound| sound.number == pad_number);
            let settings: String =
                PAD_SETTINGS.iter().map(|(name, value)| format!("<{name}>{value}</{name}>")).collect();
            let layers: String =
                (1..=LAYERS_PER_PAD).map(|number| layer(number, sound.filter(|_| number == 1))).collect();
            format!(
                "<Instrument number=\"{pad_number}\">{}{MIXER}{settings}{LFO_AND_WARP}<Layers>{layers}</Layers>\
                 </Instrument>\n",
                route(0)
            )
        })
        .collect();
    let (mut notes, mut groups) = (String::new(), String::new());
    for pad in 0..PAD_COUNT {
        let (number, note) = (pad + 1, (FIRST_NOTE + pad) % 128);
        // (Writing to a text can't fail.)
        let _ = write!(notes, "<PadNote number=\"{number}\"><Note>{note}</Note></PadNote>");
        let _ = write!(groups, "<PadGroup number=\"{number}\"><Group>0</Group></PadGroup>");
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<MPCVObject>\n<Version><File_Version>2.1</File_Version>\
         <Application>MPC-V</Application><Application_Version>2.3.0.28</Application_Version>\
         <Platform>Linux</Platform></Version>\n\
         <Program type=\"Drum\"><ProgramName>{name}</ProgramName>\n<ProgramPads>{}</ProgramPads>\n{}{MIXER}\
         <Pitch>0.000000</Pitch><TuneCoarse>0</TuneCoarse><TuneFine>0</TuneFine><Mono>False</Mono>\
         <Program_Polyphony>0</Program_Polyphony>\n<Instruments>\n{pads}</Instruments>\n\
         <PadNoteMap>{notes}</PadNoteMap>\n<PadGroupMap>{groups}</PadGroupMap>\n</Program>\n</MPCVObject>\n",
        glib::markup_escape_text(&pad_colours()),
        route(2),
    )
}

/// The colours of the pads, as JSON: none is set.
fn pad_colours() -> String {
    let pads: serde_json::Map<String, serde_json::Value> =
        (0..PAD_COUNT).map(|pad| (format!("value{pad}"), 0.into())).collect();
    serde_json::json!({ "ProgramPads": {
        "Universal": { "value0": true },
        "Type": { "value0": 1 },
        "universalPad": 32512,
        "pads": pads,
        "UnusedPads": { "value0": 1 },
    } })
    .to_string()
}

/// One of a pad's layers. It is silent without a sound. The MPC finds the sound's file by its name, in the folder of the
/// program.
fn layer(number: i64, sound: Option<&WrittenSound>) -> String {
    let name = sound.map(|sound| fsx::stem_of(Path::new(&sound.file_name))).unwrap_or_default();
    let frame_count = sound.map_or(0, |sound| sound.frame_count);
    format!(
        "<Layer number=\"{number}\"><Active>True</Active><Volume>1.000000</Volume><Pan>0.500000</Pan>\
         <Pitch>0.000000</Pitch><TuneCoarse>0</TuneCoarse><TuneFine>0</TuneFine><VelStart>0</VelStart>\
         <VelEnd>127</VelEnd><SampleStart>0</SampleStart><SampleEnd>0</SampleEnd><Loop>False</Loop>\
         <LoopStart>0</LoopStart><LoopEnd>0</LoopEnd><LoopCrossfadeLength>0</LoopCrossfadeLength>\
         <LoopTune>0</LoopTune><Mute>False</Mute><RootNote>0</RootNote><KeyTrack>False</KeyTrack>\
         <SampleName>{}</SampleName><SampleFile></SampleFile><SliceIndex>129</SliceIndex><Direction>0</Direction>\
         <Offset>0</Offset><SliceStart>0</SliceStart><SliceEnd>{frame_count}</SliceEnd>\
         <SliceLoopStart>0</SliceLoopStart><SliceLoop>0</SliceLoop>\
         <SliceLoopCrossFadeLength>0</SliceLoopCrossFadeLength></Layer>",
        glib::markup_escape_text(&name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_has_its_sounds_on_the_pads() {
        let sound =
            |number: i64, name: &str| WrittenSound { number, file_name: name.into(), frame_count: 480 };
        let kit_file = Mpc
            .kit_file("Kick & Co", Path::new(""), &[sound(2, "02 A & B.wav"), sound(16, "16 Hat.wav")])
            .unwrap()
            .unwrap();
        assert_eq!(kit_file.file_name, "Kick & Co.xpm");
        let text = String::from_utf8(kit_file.bytes).unwrap();
        let document = roxmltree::Document::parse(&text).unwrap();
        let find_all =
            |name: &'static str| document.descendants().filter(move |node| node.has_tag_name(name));
        let text_of = |name| find_all(name).next().unwrap().text().unwrap().to_owned();
        assert_eq!(text_of("ProgramName"), "Kick & Co");
        assert!(serde_json::from_str::<serde_json::Value>(&text_of("ProgramPads")).unwrap().is_object());
        assert_eq!([find_all("Instrument").count(), find_all("PadNote").count()], [128, 128]);
        assert_eq!(find_all("Note").last().unwrap().text(), Some("35"));
        let pads_with_sounds: Vec<(&str, &str, &str)> = find_all("Layer")
            .filter_map(|layer| {
                let text_in = |name| layer.children().find(|child| child.has_tag_name(name))?.text();
                let pad = layer.ancestors().find(|node| node.has_tag_name("Instrument"))?;
                Some((pad.attribute("number")?, text_in("SampleName")?, text_in("SliceEnd")?))
            })
            .collect();
        assert_eq!(pads_with_sounds, [("2", "02 A & B", "480"), ("16", "16 Hat", "480")]);
    }
}
