//! The Akai MPC Sample. A kit is a project on it: a file `Name.xpj`, and beside it a folder `Name_[ProjectData]` with
//! its sounds.
//!
//! The file is packed with gzip: five lines of text, then JSON with everything there is in a project. What all of it
//! means isn't known, and it may change with the MPC Sample's own software. So Digistiph makes none from nothing: it
//! takes an empty project that the user has saved on theirs, and puts sounds on the pads.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use gtk::glib;
use serde_json::{Map, Value, json};

use super::{Device, Fault, Format, LARGEST, Pattern, Project};
use crate::export::{self, Written};
use crate::fsx;
use crate::library::Kind;

pub struct MpcSample;

/// The folder on its card that has everything of its own.
const ON_CARD: &str = "MPC-Sample";

impl Device for MpcSample {
    fn key(&self) -> &'static str {
        "mpc-sample"
    }

    fn name(&self) -> String {
        t!("mpc_sample.name")
    }

    /// It works with 44.1 kHz inside, and takes 24 bits (its guide, 1.0).
    fn format(&self) -> Format {
        Format { rate: 44100, bits: 24 }
    }

    /// Only what is sure to show there: "å" becomes "a", and other characters "-".
    fn safe_name(&self, name: &str) -> String {
        let is_accent = |c: &char| ('\u{300}'..='\u{36f}').contains(c);
        let parted = glib::normalize(name, glib::NormalizeMode::Default);
        let plain = parted.chars().filter(|c| !is_accent(c));
        export::safe(
            &plain.map(|c| if c == ' ' || c.is_ascii_graphic() { c } else { '-' }).collect::<String>(),
        )
    }

    fn is_card(&self, folder: &Path) -> bool {
        folder.join(ON_CARD).is_dir()
    }

    /// On a card where the MPC Sample looks for it.
    fn place_in(&self, folder: &Path, is_project: bool) -> PathBuf {
        let place = if is_project { "Projects" } else { "Samples" };
        if self.is_card(folder) {
            folder.join(ON_CARD).join(place)
        } else if folder.file_name().is_some_and(|n| n == ON_CARD) {
            folder.join(place)
        } else {
            folder.to_path_buf()
        }
    }

    fn pattern(&self, kind: Kind) -> Option<Pattern> {
        (kind == Kind::Kit).then(|| Pattern {
            file: "empty-mpc-sample.xpj",
            ending: "xpj",
            title: t!("mpc_sample.pattern"),
            missing: t!("mpc_sample.pattern_missing"),
            there: t!("mpc_sample.pattern_there"),
            choose: t!("mpc_sample.choose_pattern"),
            read: |bytes| -> Result<Box<dyn Project>, Fault> { Ok(Box::new(Empty::from_bytes(bytes)?)) },
        })
    }
}

/// The lines before the JSON.
const HEAD_LINES: usize = 5;
/// The pads of a bank: a kit's slots.
const PADS: usize = 16;
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{}", t!("mpc_sample.no_project"))]
    NoProject,
    #[error("{}", t!("mpc_sample.not_empty"))]
    NotEmpty,
}

/// An empty project.
struct Empty {
    head: String,
    all: Value,
    /// Which of its tracks has the pads.
    track: usize,
}

fn pads_of(track: &Value) -> Option<&Vec<Value>> {
    track.pointer("/program/drum/instruments")?.as_array().filter(|pads| pads.len() >= PADS)
}

/// Whether a pad has a sound on any of its layers.
fn has_sound(pad: &Value) -> bool {
    let layers = pad["layersv"].as_array();
    layers.is_some_and(|all| all.iter().any(|l| l["sampleFile"].as_str().is_some_and(|f| !f.is_empty())))
}

impl Empty {
    fn from_bytes(packed: &[u8]) -> Result<Empty, Error> {
        let mut text = String::new();
        let read = flate2::read::GzDecoder::new(packed).take(LARGEST).read_to_string(&mut text);
        read.map_err(|_| Error::NoProject)?;
        let ends = text.match_indices('\n').nth(HEAD_LINES - 1).ok_or(Error::NoProject)?.0 + 1;
        let (head, json) = text.split_at(ends);
        let all: Value = serde_json::from_str(json).map_err(|_| Error::NoProject)?;
        let tracks = all.pointer("/data/tracks").and_then(Value::as_array).ok_or(Error::NoProject)?;
        let track = tracks.iter().position(|t| pads_of(t).is_some()).ok_or(Error::NoProject)?;
        let has_pads = |pads: &Vec<Value>| {
            pads[..PADS].iter().all(|p| p.pointer("/layersv/0").is_some_and(Value::is_object))
        };
        if !pads_of(&tracks[track]).is_some_and(has_pads) {
            return Err(Error::NoProject);
        }
        let has_samples = |v: &Value| v["samples"].as_array().is_some_and(|s| !s.is_empty());
        let is_used = |t: &Value| has_samples(t) || pads_of(t).is_some_and(|p| p.iter().any(has_sound));
        if has_samples(&all["data"]) || tracks.iter().any(is_used) {
            return Err(Error::NotEmpty);
        }
        Ok(Empty { head: head.to_owned(), track, all })
    }
}

impl Project for Empty {
    fn file(&self, name: &str) -> String {
        format!("{name}.xpj")
    }

    fn folder(&self, name: &str) -> String {
        format!("{name}_[ProjectData]")
    }

    /// Slot 1 goes on pad 1 of the first bank.
    fn with(self: Box<Self>, pads: &[Written]) -> std::io::Result<Vec<u8>> {
        let Empty { head, mut all, track } = *self;
        let data = &mut all["data"];
        // (The project's own; the numbers with a point have to keep it.)
        let (tempo, key) = (data["masterTempo"].clone(), data["key"].clone());
        let tempo = if tempo.is_number() { tempo } else { json!(120.0) };
        let key = if key.is_string() { key } else { json!("C Major") };
        let sample = |p: &Written| {
            json!({
                "version": 1,
                "name": fsx::stem_of(Path::new(&p.file)),
                "path": p.file,
                "loadImpl": 1,
                "metadata": { "tempo": tempo, "rootNote": 60, "tune": 0.0, "key": key },
            })
        };
        let samples: Value = pads.iter().map(sample).collect();
        data["samples"] = samples.clone();
        let track = &mut data["tracks"][track];
        track["samples"] = samples;
        let instruments = &mut track["program"]["drum"]["instruments"];
        for p in pads {
            let place = usize::try_from(p.nr - 1).ok().filter(|nr| *nr < PADS);
            let Some(layer) = place.and_then(|nr| instruments[nr]["layersv"][0].as_object_mut()) else {
                continue;
            };
            put_on(layer, p);
        }
        let mut out = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
        out.write_all(head.as_bytes())?;
        serde_json::to_writer(&mut out, &all)?;
        out.finish()
    }
}

/// Puts a sound on a pad's first layer, all of it: one that ends at 0 is silent.
fn put_on(layer: &mut Map<String, Value>, pad: &Written) {
    layer.insert("sampleName".into(), json!(fsx::stem_of(Path::new(&pad.file))));
    layer.insert("sampleFile".into(), json!(pad.file));
    layer.insert("sampleStart".into(), json!(0));
    layer.insert("sampleEnd".into(), json!(pad.frames));
    if let Some(slice) = layer.get_mut("sliceInfo").and_then(Value::as_object_mut) {
        slice.insert("Start".into(), json!(0));
        slice.insert("End".into(), json!(pad.frames));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// The bytes of a small project of our own making, with what Digistiph needs, and something it doesn't know.
    pub fn project(change: impl FnOnce(&mut Value)) -> Vec<u8> {
        let layer = json!({
            "volume": 1.0, "sampleStart": 0, "sampleEnd": 0, "sampleName": "", "sampleFile": "",
            "sliceInfo": { "Start": 0, "End": 0, "Tail": 0.5 },
        });
        let pad = json!({ "layersv": [layer, layer] });
        let mut all = json!({ "data": {
            "zebra": 1.0, "key": "D Minor", "masterTempo": 128.0, "samples": [],
            "tracks": [
                { "name": "Out", "samples": [], "program": {} },
                { "name": "Drum", "samples": [], "program": { "drum": { "instruments": vec![pad; 128] } } },
            ],
            "apple": 9223372036854775807i64,
        } });
        change(&mut all);
        pack(&format!("ACVS\n1\nx\njson\nLinux\n{all}"))
    }

    fn pack(text: &str) -> Vec<u8> {
        let mut out = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        out.write_all(text.as_bytes()).unwrap();
        out.finish().unwrap()
    }

    pub fn unpack(packed: &[u8]) -> (String, Value) {
        let mut text = String::new();
        flate2::read::GzDecoder::new(packed).read_to_string(&mut text).unwrap();
        let at = text.find('{').unwrap();
        (text[..at].to_owned(), serde_json::from_str(&text[at..]).unwrap())
    }

    fn pad(nr: i64, file: &str, frames: usize) -> Written {
        Written { nr, file: file.into(), frames }
    }

    #[test]
    fn sounds_on_pads() {
        let empty = project(|_| ());
        let made = Box::new(Empty::from_bytes(&empty).unwrap());
        let made = made.with(&[pad(1, "01 Kick.wav", 4410), pad(16, "16 Hat.wav", 99)]).unwrap();
        let ((head, all), (_, before)) = (unpack(&made), unpack(&empty));
        assert_eq!(head, "ACVS\n1\nx\njson\nLinux\n");
        let pads = &all["data"]["tracks"][1]["program"]["drum"]["instruments"];
        let first = &pads[0]["layersv"][0];
        assert_eq!((&first["sampleName"], &first["sampleFile"]), (&json!("01 Kick"), &json!("01 Kick.wav")));
        assert_eq!((&first["sampleEnd"], &first["sliceInfo"]["End"]), (&json!(4410), &json!(4410)));
        assert_eq!(pads[15]["layersv"][0]["sampleFile"], "16 Hat.wav");
        // All else is as it was.
        let were = &before["data"]["tracks"][1]["program"]["drum"]["instruments"];
        assert_eq!(pads[0]["layersv"][1], were[0]["layersv"][1]);
        assert!((1..15).chain(16..128).all(|i| pads[i] == were[i]));
        let samples = all["data"]["samples"].as_array().unwrap();
        assert_eq!((samples.len(), &samples[1]["path"]), (2, &json!("16 Hat.wav")));
        assert_eq!(all["data"]["tracks"][1]["samples"], all["data"]["samples"]);
        assert_eq!(all["data"]["tracks"][0], before["data"]["tracks"][0]);
        // Its own tempo and key. A number with a point keeps it, large ones stay, and so does the order.
        assert_eq!(
            samples[0]["metadata"].to_string(),
            r#"{"tempo":128.0,"rootNote":60,"tune":0.0,"key":"D Minor"}"#
        );
        let text = all.to_string();
        assert!(
            text.starts_with(r#"{"data":{"zebra":1.0,"key""#)
                && text.ends_with(r#""apple":9223372036854775807}}"#)
        );
    }

    #[test]
    fn only_an_empty_project_will_do() {
        let of = |bytes: &[u8]| Empty::from_bytes(bytes);
        let is_used = |change: &dyn Fn(&mut Value)| matches!(of(&project(change)), Err(Error::NotEmpty));
        assert!(is_used(&|p| p["data"]["samples"] = json!([{}])));
        assert!(is_used(&|p| {
            p["data"]["tracks"][1]["program"]["drum"]["instruments"][99]["layersv"][1]["sampleFile"] =
                json!("a");
        }));
        let is_none = |bytes: &[u8]| matches!(of(bytes), Err(Error::NoProject));
        assert!(
            is_none(b"")
                && is_none(b"hello")
                && is_none(&pack("a\nb\n"))
                && is_none(&pack("1\n2\n3\n4\n5\n{"))
        );
        assert!(is_none(&pack("1\n2\n3\n4\n5\n{}")));
        assert!(is_none(&project(|p| p["data"]["tracks"] = json!([]))));
        assert!(is_none(&project(|p| {
            p["data"]["tracks"][1]["program"]["drum"]["instruments"] = json!([]);
        })));
        assert!(is_none(&project(|p| {
            p["data"]["tracks"][1]["program"]["drum"]["instruments"][3] = json!({});
        })));
    }

    #[test]
    fn places_on_a_card() {
        let d = TempDir::new("mpc-card");
        assert_eq!(MpcSample.place_in(d.path(), true), d.path());
        let own = d.path().join("MPC-Sample");
        std::fs::create_dir(&own).unwrap();
        assert_eq!(MpcSample.place_in(d.path(), true), own.join("Projects"));
        assert_eq!(MpcSample.place_in(d.path(), false), own.join("Samples"));
        assert_eq!(MpcSample.place_in(&own, true), own.join("Projects"));
        // Also when the ring is stored by itself, as macOS does.
        assert_eq!(MpcSample.safe_name("Trumma p\u{e5} 1 \u{3a9}"), "Trumma pa 1 -");
        assert_eq!(MpcSample.safe_name("Trumma pa\u{30a}"), "Trumma pa");
    }

    /// `DIGISTIPH_XPJ=… cargo test a_real_project -- --ignored --nocapture`: whether an empty project from an MPC
    /// Sample will do, and nothing in it is lost.
    #[test]
    #[ignore = "needs a project from an MPC Sample"]
    fn a_real_project() {
        let bytes = std::fs::read(std::env::var_os("DIGISTIPH_XPJ").expect("DIGISTIPH_XPJ")).unwrap();
        let empty = Empty::from_bytes(&bytes).unwrap();
        let mut text = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut text).unwrap();
        let bare = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert!(bare(&text) == bare(&format!("{}{}", empty.head, empty.all)), "something was lost");
        let track = empty.track;
        let made = Box::new(empty).with(&[pad(1, "01 Kick.wav", 4410)]).unwrap();
        println!("track {}, {} bytes, with a sound {}", track, bytes.len(), made.len());
    }
}
