//! The interiors to load: a JSON file for each in the mod's `interiors` folder, made by loader_data.py.
//!
//! The files come from other people, so a bad one is reported and left out. What they say about the game's memory is
//! only ever acted on where the game's own bytes are exactly what the file says they should be.

use std::ffi::CString;
use std::path::Path;

use serde::{Deserialize, Deserializer, de::Error};

const FOLDER: &str = "interiors";
const MOST_BYTES: u64 = 4 << 20;
const MOST_INTERIORS: usize = 4096;

/// A 64-bit name of the game's, written as the hex of its bytes.
#[derive(Debug, Clone, Copy)]
pub struct Name(pub u64);

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        if text.len() != 16 {
            return Err(D::Error::custom("a name has 16 hex digits"));
        }
        u64::from_str_radix(&text, 16).map(|value| Self(value.swap_bytes())).map_err(D::Error::custom)
    }
}

/// The pieces of the old doorway in one collision file: their corners as stored, 16-bit steps on each axis.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub file: Name,
    /// Which child to take at each composite bound on the way to the pieces' own.
    pub part: Vec<u16>,
    pub shift: [i16; 3],
    /// Number, x, y and z.
    pub corners: Vec<(u16, i16, i16, i16)>,
}

/// A shape in a map file that hides what is behind it: its points, x, y and z each, then its triangles.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Occluder {
    pub file: Name,
    /// Which of the file's data blocks it is in, and where in that.
    pub block: u16,
    pub at: u32,
    pub points: u16,
    /// The bits of the first point's x, y and z.
    pub first_point: [u32; 3],
    pub triangles: Vec<u8>,
}

/// The other kind of such a shape: a box, by its low and high corner and its three axes, four floats each.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OccluderBox {
    pub file: Name,
    pub block: u16,
    pub at: u32,
    /// The bits of its floats.
    pub stored: [u32; 20],
}

/// A prop of the stock map that stands where the rooms are, such as a fake lobby behind a window.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HiddenProp {
    pub position: [f32; 3],
    pub model: Name,
}

/// The stock building an interior is in.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Building {
    pub position: [f32; 3],
    pub model: Name,
    /// The pack's copy of it, with the doorway.
    pub cutout: Name,
    pub panels: Vec<Panel>,
    pub occluders: Vec<Occluder>,
    /// Files made before 0.4.0 have none.
    #[serde(default)]
    pub occluder_boxes: Vec<OccluderBox>,
    /// Files made before 0.7.0 have none.
    #[serde(default)]
    pub hidden: Vec<HiddenProp>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interior {
    /// The pack's folder in the game's `pack` folder.
    pub pack: String,
    /// The table name of its map file.
    pub map_file: Name,
    /// A point inside it.
    pub inside: [f32; 3],
    pub building: Option<Building>,
}

impl Interior {
    /// The pack's path as the game knows it.
    pub fn path(&self) -> CString {
        crate::pack_path(&self.pack)
    }
}

/// The name goes in a path, so it must not lead out of the folder.
pub fn check_pack_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if name.is_empty() || name.len() > 64 || !name.chars().all(plain) {
        return Err("the pack's name can have a to z, 0 to 9 and _".into());
    }
    Ok(())
}

/// An interior from the text of its file, or what is wrong with it.
fn parse(text: &str) -> Result<Interior, String> {
    let interior: Interior = serde_json::from_str(text).map_err(|error| error.to_string())?;
    check_pack_name(&interior.pack)?;
    let building = interior.building.as_ref();
    let props = building.into_iter().flat_map(|building| &building.hidden).flat_map(|prop| &prop.position);
    let places = interior.inside.iter().chain(building.into_iter().flat_map(|building| &building.position)).chain(props);
    if !places.copied().all(f32::is_finite) {
        return Err("a position is not a number".into());
    }
    Ok(interior)
}

/// The text of a file that is not too large.
pub fn read_text(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|error| error.to_string())?.len();
    if size > MOST_BYTES {
        return Err(format!("{size} bytes is too large"));
    }
    std::fs::read_to_string(path).map_err(|error| error.to_string())
}

/// Every interior in the mod's folder, by file name, and what is wrong with the files left out.
pub fn read_all(mod_dir: &str) -> (Vec<Interior>, Vec<String>) {
    let folder = Path::new(mod_dir).join(FOLDER);
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) => return (Vec::new(), vec![format!("{}: {error}", folder.display())]),
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.retain(|path| path.extension().is_some_and(|extension| extension == "json"));
    paths.sort();
    let (mut interiors, mut wrong): (Vec<Interior>, Vec<String>) = (Vec::new(), Vec::new());
    for path in paths.into_iter().take(MOST_INTERIORS) {
        match read_text(&path).and_then(|text| parse(&text)) {
            Ok(interior) if interiors.iter().any(|other| other.pack == interior.pack) => {
                wrong.push(format!("{}: {} is there already", path.display(), interior.pack));
            }
            Ok(interior) => interiors.push(interior),
            Err(error) => wrong.push(format!("{}: {error}", path.display())),
        }
    }
    (interiors, wrong)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDING_ALONE: &str = r#"{"pack": "int_asylum", "map_file": "658034550adcb04e", "inside": [1.0, 2.0, 3.0], "building": null}"#;

    #[test]
    fn a_name_is_the_number_its_bytes_make() {
        let interior = parse(STANDING_ALONE).unwrap();
        assert_eq!(interior.map_file.0, u64::from_le_bytes([0x65, 0x80, 0x34, 0x55, 0x0A, 0xDC, 0xB0, 0x4E]));
    }

    #[test]
    fn the_path_is_in_the_games_pack_folder() {
        assert_eq!(parse(STANDING_ALONE).unwrap().path().to_str(), Ok("G:/pack/int_asylum"));
    }

    #[test]
    fn a_pack_name_cannot_lead_out_of_the_folder() {
        for name in ["../other", "a/b", "", "A", "a\\u0000b"] {
            assert!(parse(&STANDING_ALONE.replace("int_asylum", name)).is_err(), "{name}");
        }
    }

    /// release.sh names the folder it made; without one there is nothing to check.
    #[test]
    fn the_files_of_a_release_are_read() {
        let Ok(folder) = std::env::var("VI_RELEASED_MOD") else { return };
        let (interiors, wrong) = read_all(&folder);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(!interiors.is_empty());
        for building in interiors.iter().filter_map(|interior| interior.building.as_ref()) {
            assert!(!building.panels.is_empty());
        }
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        for text in ["", "{", "[]", r#"{"pack": 1}"#, &STANDING_ALONE.replace("658034550adcb04e", "65"), &STANDING_ALONE.replace("1.0", "1e99")] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
