//! The Akai MPC Sample. A kit is a project on it: a file `Name.xpj`, and beside it a folder `Name_[ProjectData]` with
//! its sounds.
//!
//! The file is packed with gzip. It has five lines of text, and then JSON with everything in the project. It isn't
//! known what all of it means, and it may change with a new version of the MPC Sample's software. So Digistiph
//! doesn't make this file from nothing: it takes an empty project that the user has saved on their own MPC Sample,
//! and puts sounds on its pads.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{AnyError, MAX_PROJECT_BYTES, ProjectBuilder, ProjectTemplate, SamplerModel, WavFormat};
use crate::export::{self, WrittenSound};
use crate::fsx;
use crate::library::CollectionKind;

pub struct MpcSample;

/// The folder on the memory card where the MPC Sample keeps all its files.
const CARD_FOLDER: &str = "MPC-Sample";

impl SamplerModel for MpcSample {
    fn saved_name(&self) -> &'static str {
        "mpc-sample"
    }

    fn name(&self) -> String {
        t!("mpc_sample.name")
    }

    /// It uses 44.1 kHz itself, and takes files with 24 bits, according to its user guide, version 1.0.
    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 44100, bits: 24 }
    }

    /// Keeps only characters that are sure to show on it: "å" becomes "a", and other unusual characters become "-".
    fn safe_name(&self, name: &str) -> String {
        let is_accent_mark = |character: &char| ('\u{300}'..='\u{36f}').contains(character);
        let decomposed = glib::normalize(name, glib::NormalizeMode::Default);
        let without_accents = decomposed.chars().filter(|character| !is_accent_mark(character));
        export::safe_file_name(
            &without_accents
                .map(
                    |character| {
                        if character == ' ' || character.is_ascii_graphic() { character } else { '-' }
                    },
                )
                .collect::<String>(),
        )
    }

    fn is_card(&self, folder: &Path) -> bool {
        folder.join(CARD_FOLDER).is_dir()
    }

    /// On the memory card, the folder where the MPC Sample looks for projects or sounds. Elsewhere, the chosen
    /// folder.
    fn export_folder(&self, chosen_folder: &Path, is_project: bool) -> PathBuf {
        let subfolder = if is_project { "Projects" } else { "Samples" };
        if self.is_card(chosen_folder) {
            chosen_folder.join(CARD_FOLDER).join(subfolder)
        } else if chosen_folder.file_name().is_some_and(|name| name == CARD_FOLDER) {
            chosen_folder.join(subfolder)
        } else {
            chosen_folder.to_path_buf()
        }
    }

    fn project_template(&self, kind: CollectionKind) -> Option<ProjectTemplate> {
        (kind == CollectionKind::Kit).then(|| ProjectTemplate {
            copy_name: "empty-mpc-sample.xpj",
            file_ending: "xpj",
            title: t!("mpc_sample.template"),
            missing_text: t!("mpc_sample.template_missing"),
            chosen_text: t!("mpc_sample.template_there"),
            choose_text: t!("mpc_sample.choose_template"),
            parse_project: |bytes| -> Result<Box<dyn ProjectBuilder>, AnyError> {
                Ok(Box::new(EmptyProject::from_bytes(bytes)?))
            },
        })
    }
}

/// How many lines of text come before the JSON.
const HEADER_LINES: usize = 5;
/// How many pads there are in a bank: as many as a kit has slots.
const PADS_PER_BANK: usize = 16;
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{}", t!("mpc_sample.no_project"))]
    NotAProject,
    #[error("{}", t!("mpc_sample.not_empty"))]
    NotEmpty,
}

/// The user's empty project, unpacked: the lines of text, and the JSON.
struct EmptyProject {
    header: String,
    json: Value,
    /// The index, in the project's list of tracks, of the track that has the pads.
    track_index: usize,
}

fn drum_pads(track: &Value) -> Option<&Vec<Value>> {
    track.pointer("/program/drum/instruments")?.as_array().filter(|pads| pads.len() >= PADS_PER_BANK)
}

/// Whether a pad has a sound on any of its layers.
fn has_sound(pad: &Value) -> bool {
    let layers = pad["layersv"].as_array();
    layers.is_some_and(|layers| {
        layers.iter().any(|layer| layer["sampleFile"].as_str().is_some_and(|file| !file.is_empty()))
    })
}

impl EmptyProject {
    fn from_bytes(packed: &[u8]) -> Result<EmptyProject, Error> {
        let mut text = String::new();
        let read_result =
            flate2::read::GzDecoder::new(packed).take(MAX_PROJECT_BYTES).read_to_string(&mut text);
        read_result.map_err(|_| Error::NotAProject)?;
        let json_start = text.match_indices('\n').nth(HEADER_LINES - 1).ok_or(Error::NotAProject)?.0 + 1;
        let (header, json_text) = text.split_at(json_start);
        let project_json: Value = serde_json::from_str(json_text).map_err(|_| Error::NotAProject)?;
        let tracks =
            project_json.pointer("/data/tracks").and_then(Value::as_array).ok_or(Error::NotAProject)?;
        let track_index =
            tracks.iter().position(|track| drum_pads(track).is_some()).ok_or(Error::NotAProject)?;
        let have_layers = |pads: &Vec<Value>| {
            pads[..PADS_PER_BANK].iter().all(|pad| pad.pointer("/layersv/0").is_some_and(Value::is_object))
        };
        if !drum_pads(&tracks[track_index]).is_some_and(have_layers) {
            return Err(Error::NotAProject);
        }
        let has_samples =
            |json: &Value| json["samples"].as_array().is_some_and(|samples| !samples.is_empty());
        let is_used = |track: &Value| {
            has_samples(track) || drum_pads(track).is_some_and(|pads| pads.iter().any(has_sound))
        };
        if has_samples(&project_json["data"]) || tracks.iter().any(is_used) {
            return Err(Error::NotEmpty);
        }
        Ok(EmptyProject { header: header.to_owned(), track_index, json: project_json })
    }
}

impl ProjectBuilder for EmptyProject {
    fn file_name(&self, name: &str) -> String {
        format!("{name}.xpj")
    }

    fn folder_name(&self, name: &str) -> String {
        format!("{name}_[ProjectData]")
    }

    /// The sound with number 1 goes on pad 1 of the first bank, and so on.
    fn build(self: Box<Self>, sounds: &[WrittenSound]) -> std::io::Result<Vec<u8>> {
        let EmptyProject { header, json: mut project_json, track_index } = *self;
        let data = &mut project_json["data"];
        // (The empty project's own tempo and key. The MPC Sample tells 120.0 from 120, so the decimal point has to
        // stay.)
        let (tempo, key) = (data["masterTempo"].clone(), data["key"].clone());
        let tempo = if tempo.is_number() { tempo } else { json!(120.0) };
        let key = if key.is_string() { key } else { json!("C Major") };
        let sample_entry = |sound: &WrittenSound| {
            json!({
                "version": 1,
                "name": fsx::stem_of(Path::new(&sound.file_name)),
                "path": sound.file_name,
                "loadImpl": 1,
                "metadata": { "tempo": tempo, "rootNote": 60, "tune": 0.0, "key": key },
            })
        };
        let samples: Value = sounds.iter().map(sample_entry).collect();
        data["samples"] = samples.clone();
        let track = &mut data["tracks"][track_index];
        track["samples"] = samples;
        let pads = &mut track["program"]["drum"]["instruments"];
        for sound in sounds {
            let pad_index = usize::try_from(sound.number - 1).ok().filter(|index| *index < PADS_PER_BANK);
            let Some(layer) = pad_index.and_then(|index| pads[index]["layersv"][0].as_object_mut()) else {
                continue;
            };
            put_on_layer(layer, sound);
        }
        let mut encoder = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
        encoder.write_all(header.as_bytes())?;
        serde_json::to_writer(&mut encoder, &project_json)?;
        encoder.finish()
    }
}

/// Puts a sound on a layer of a pad, from its first frame to its last. The end has to be set: the empty project has 0
/// there, and then nothing would be heard.
fn put_on_layer(layer: &mut Map<String, Value>, sound: &WrittenSound) {
    layer.insert("sampleName".into(), json!(fsx::stem_of(Path::new(&sound.file_name))));
    layer.insert("sampleFile".into(), json!(sound.file_name));
    layer.insert("sampleStart".into(), json!(0));
    layer.insert("sampleEnd".into(), json!(sound.frame_count));
    if let Some(slice) = layer.get_mut("sliceInfo").and_then(Value::as_object_mut) {
        slice.insert("Start".into(), json!(0));
        slice.insert("End".into(), json!(sound.frame_count));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// The bytes of a small project file for the tests. It has what Digistiph needs, and some things that Digistiph
    /// doesn't know ("zebra", "apple"), which have to stay. `change_json` can change the JSON first.
    pub fn project_bytes(change_json: impl FnOnce(&mut Value)) -> Vec<u8> {
        let layer = json!({
            "volume": 1.0, "sampleStart": 0, "sampleEnd": 0, "sampleName": "", "sampleFile": "",
            "sliceInfo": { "Start": 0, "End": 0, "Tail": 0.5 },
        });
        let pad = json!({ "layersv": [layer, layer] });
        let mut project_json = json!({ "data": {
            "zebra": 1.0, "key": "D Minor", "masterTempo": 128.0, "samples": [],
            "tracks": [
                { "name": "Out", "samples": [], "program": {} },
                { "name": "Drum", "samples": [], "program": { "drum": { "instruments": vec![pad; 128] } } },
            ],
            "apple": 9223372036854775807i64,
        } });
        change_json(&mut project_json);
        gzip(&format!("ACVS\n1\nx\njson\nLinux\n{project_json}"))
    }

    fn gzip(text: &str) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    pub fn unpack_project(packed: &[u8]) -> (String, Value) {
        let mut text = String::new();
        flate2::read::GzDecoder::new(packed).read_to_string(&mut text).unwrap();
        let json_start = text.find('{').unwrap();
        (text[..json_start].to_owned(), serde_json::from_str(&text[json_start..]).unwrap())
    }

    fn sound_for_pad(number: i64, file: &str, frames: usize) -> WrittenSound {
        WrittenSound { number, file_name: file.into(), frame_count: frames }
    }

    #[test]
    fn sounds_on_pads() {
        let empty_bytes = project_bytes(|_| ());
        let empty_project = Box::new(EmptyProject::from_bytes(&empty_bytes).unwrap());
        let packed = empty_project
            .build(&[sound_for_pad(1, "01 Kick.wav", 4410), sound_for_pad(16, "16 Hat.wav", 99)])
            .unwrap();
        let ((header, after), (_, before)) = (unpack_project(&packed), unpack_project(&empty_bytes));
        assert_eq!(header, "ACVS\n1\nx\njson\nLinux\n");
        let pads = &after["data"]["tracks"][1]["program"]["drum"]["instruments"];
        let first_layer = &pads[0]["layersv"][0];
        assert_eq!(
            (&first_layer["sampleName"], &first_layer["sampleFile"]),
            (&json!("01 Kick"), &json!("01 Kick.wav"))
        );
        assert_eq!(
            (&first_layer["sampleEnd"], &first_layer["sliceInfo"]["End"]),
            (&json!(4410), &json!(4410))
        );
        assert_eq!(pads[15]["layersv"][0]["sampleFile"], "16 Hat.wav");
        // Everything else is as it was.
        let pads_before = &before["data"]["tracks"][1]["program"]["drum"]["instruments"];
        assert_eq!(pads[0]["layersv"][1], pads_before[0]["layersv"][1]);
        assert!((1..15).chain(16..128).all(|i| pads[i] == pads_before[i]));
        let samples = after["data"]["samples"].as_array().unwrap();
        assert_eq!((samples.len(), &samples[1]["path"]), (2, &json!("16 Hat.wav")));
        assert_eq!(after["data"]["tracks"][1]["samples"], after["data"]["samples"]);
        assert_eq!(after["data"]["tracks"][0], before["data"]["tracks"][0]);
        // The sounds get the project's own tempo and key. 1.0 doesn't become 1, large numbers aren't rounded, and all
        // is in the same order.
        assert_eq!(
            samples[0]["metadata"].to_string(),
            r#"{"tempo":128.0,"rootNote":60,"tune":0.0,"key":"D Minor"}"#
        );
        let json_text = after.to_string();
        assert!(
            json_text.starts_with(r#"{"data":{"zebra":1.0,"key""#)
                && json_text.ends_with(r#""apple":9223372036854775807}}"#)
        );
    }

    #[test]
    fn only_an_empty_project_is_accepted() {
        let parse_project = |bytes: &[u8]| EmptyProject::from_bytes(bytes);
        let is_used = |change_json: &dyn Fn(&mut Value)| {
            matches!(parse_project(&project_bytes(change_json)), Err(Error::NotEmpty))
        };
        assert!(is_used(&|project| project["data"]["samples"] = json!([{}])));
        assert!(is_used(&|project| {
            project["data"]["tracks"][1]["program"]["drum"]["instruments"][99]["layersv"][1]["sampleFile"] =
                json!("a");
        }));
        let is_refused = |bytes: &[u8]| matches!(parse_project(bytes), Err(Error::NotAProject));
        assert!(
            is_refused(b"")
                && is_refused(b"hello")
                && is_refused(&gzip("a\nb\n"))
                && is_refused(&gzip("1\n2\n3\n4\n5\n{"))
        );
        assert!(is_refused(&gzip("1\n2\n3\n4\n5\n{}")));
        assert!(is_refused(&project_bytes(|project| project["data"]["tracks"] = json!([]))));
        assert!(is_refused(&project_bytes(|project| {
            project["data"]["tracks"][1]["program"]["drum"]["instruments"] = json!([]);
        })));
        assert!(is_refused(&project_bytes(|project| {
            project["data"]["tracks"][1]["program"]["drum"]["instruments"][3] = json!({});
        })));
    }

    #[test]
    fn places_on_a_card() {
        let temp_dir = TempDir::new("mpc-card");
        assert_eq!(MpcSample.export_folder(temp_dir.path(), true), temp_dir.path());
        let card_folder = temp_dir.path().join("MPC-Sample");
        std::fs::create_dir(&card_folder).unwrap();
        assert_eq!(MpcSample.export_folder(temp_dir.path(), true), card_folder.join("Projects"));
        assert_eq!(MpcSample.export_folder(temp_dir.path(), false), card_folder.join("Samples"));
        assert_eq!(MpcSample.export_folder(&card_folder, true), card_folder.join("Projects"));
        // "å" becomes "a" also when its ring is a character of its own, as in file names from macOS.
        assert_eq!(MpcSample.safe_name("Trumma p\u{e5} 1 \u{3a9}"), "Trumma pa 1 -");
        assert_eq!(MpcSample.safe_name("Trumma pa\u{30a}"), "Trumma pa");
    }

    /// Checks that a real empty project from an MPC Sample can be used, and that nothing in it is lost. Run it with
    /// `DIGISTIPH_XPJ=file.xpj cargo test a_real_project -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a project from an MPC Sample"]
    fn a_real_project() {
        let bytes = std::fs::read(std::env::var_os("DIGISTIPH_XPJ").expect("DIGISTIPH_XPJ")).unwrap();
        let empty_project = EmptyProject::from_bytes(&bytes).unwrap();
        let mut text = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut text).unwrap();
        let without_whitespace =
            |text: &str| text.chars().filter(|character| !character.is_whitespace()).collect::<String>();
        assert!(
            without_whitespace(&text)
                == without_whitespace(&format!("{}{}", empty_project.header, empty_project.json)),
            "something was lost"
        );
        let track_index = empty_project.track_index;
        let packed = Box::new(empty_project).build(&[sound_for_pad(1, "01 Kick.wav", 4410)]).unwrap();
        println!("track {}, {} bytes, with a sound {}", track_index, bytes.len(), packed.len());
    }
}
