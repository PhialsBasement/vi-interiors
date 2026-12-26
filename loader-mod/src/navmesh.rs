//! Gives a pack's navmesh its place in the game's grid, so that people can walk there. The file `navmesh.json` in the mod's folder, made by
//! vi-vicecity's convert_navmesh.py, says which tile goes where.
//!
//! The grid has 512 by 512 tiles of 128 m. The game takes the place of each tile from its ten files `navmeshes_manifest0` and on, which it puts in
//! one table by the tiles' names (sub_14572A430). Then it goes through all tiles that it found in archives, ours too, and looks each one up there
//! (sub_141026440). A tile without a place counts as the deck of a boat. Ours are added to the table in between, by the function that it uses itself.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use pengvin_mod::LogLevel;
use pengvin_mod::hooks::Regs;
use serde::{Deserialize, Deserializer, de};

use crate::{HOST, interior};

/// The call that fills the table for the first of the game's stores of navmeshes.
pub const FILL_CALL: usize = 0x572_A3DB;
pub const FILL: usize = 0x572_A430;
/// `(store, tiles)`: adds them to the store's table; it copies them.
const ADD: usize = 0x54E_68D0;
type Add = unsafe extern "win64" fn(usize, *const Tiles);

/// The first of the game's stores of navmeshes.
const STORE: usize = 0xA9E_8898;
/// Its tiles by name: how much room there is, and entries of {name, slot}; name 0 is an empty one.
const FOUND_ROOM: usize = 184;
const FOUND: usize = 192;
const FOUND_STRIDE: usize = 16;

const FILE: &str = "navmesh.json";
const GRID_PLACES: u32 = 512 * 512;
/// The game's own tiles end at 13184 m north, the end of row 358.
const LAST_STOCK_PLACE: u32 = 358 * 512 + 511;
const MOST_TILES: usize = 10_000;

/// A tile as the game's table has it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tile {
    #[serde(deserialize_with = "from_hex")]
    name: u64,
    place: u32,
}

#[repr(C)]
struct Tiles {
    count: u32,
    first: *const Tile,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    /// The pack with the navmesh.
    pack: String,
    tiles: Vec<Tile>,
}

static OURS: OnceLock<File> = OnceLock::new();

fn from_hex<'a, D: Deserializer<'a>>(value: D) -> Result<u64, D::Error> {
    let text = String::deserialize(value)?;
    u64::from_str_radix(&text, 16).map_err(de::Error::custom)
}

fn parse(text: &str) -> Result<File, String> {
    let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
    interior::check_pack_name(&file.pack)?;
    if file.tiles.len() > MOST_TILES {
        return Err("too many tiles".into());
    }
    let is_good = |tile: &&Tile| tile.name != 0 && tile.place > LAST_STOCK_PLACE && tile.place < GRID_PLACES;
    if file.tiles.iter().filter(is_good).count() != file.tiles.len() {
        return Err("a tile has no name, or a place that is the game's own or outside of the grid".into());
    }
    let places: HashSet<u32> = file.tiles.iter().map(|tile| tile.place).collect();
    if places.len() != file.tiles.len() {
        return Err("two tiles have one place".into());
    }
    Ok(file)
}

/// Keeps the mod's file of tiles, if there is one, for when the game fills its table.
pub fn read(mod_dir: &str) -> Result<(), String> {
    let path = Path::new(mod_dir).join(FILE);
    if !path.exists() {
        return Ok(());
    }
    let file = interior::read_text(&path).and_then(|text| parse(&text)).map_err(|error| format!("{}: {error}", path.display()))?;
    let _ = OURS.set(file);
    Ok(())
}

/// How many of our tiles the game found in the pack's archives.
unsafe fn found(store: usize, ours: &[Tile]) -> usize {
    // SAFETY: fields of the game's own store, as sub_141026440 reads them.
    let names: HashSet<u64> = unsafe {
        let (room, first) = (*((store + FOUND_ROOM) as *const u32) as usize, *((store + FOUND) as *const usize));
        (0..room).map(|k| *((first + FOUND_STRIDE * k) as *const u64)).collect()
    };
    ours.iter().filter(|tile| names.contains(&tile.name)).count()
}

/// Runs after the game filled its table and before it looks its tiles up in it, on the game's own thread.
pub unsafe extern "C" fn add(_user: usize, _regs: *mut Regs) {
    let (Some(host), Some(file)) = (HOST.get(), OURS.get()) else { return };
    if !crate::is_added(&file.pack) {
        return;
    }
    let base = host.title_base();
    // SAFETY: the store exists, the game has just filled its table; the signature of the title function at this address in 1.0.2.1.
    unsafe {
        let store = *((base + STORE) as *const usize);
        let add: Add = std::mem::transmute(base + ADD);
        add(store, &Tiles { count: file.tiles.len() as u32, first: file.tiles.as_ptr() });
        let level = if found(store, &file.tiles) == file.tiles.len() { LogLevel::Info } else { LogLevel::Warn };
        host.log(level, &format!("navmesh: the game found {} of the {} tiles of {}", found(store, &file.tiles), file.tiles.len(), file.pack));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE_PLACE: u32 = LAST_STOCK_PLACE + 1;

    fn file_with(tiles: &str) -> Result<File, String> {
        parse(&format!(r#"{{"pack": "land", "tiles": [{tiles}]}}"#))
    }

    #[test]
    fn a_tile_is_laid_out_as_in_the_games_table() {
        assert_eq!([size_of::<Tile>(), std::mem::offset_of!(Tile, place)], [16, 8]);
        assert_eq!([size_of::<Tiles>(), std::mem::offset_of!(Tiles, first)], [16, 8]);
    }

    #[test]
    fn a_tile_has_its_name_in_hex_and_its_place() {
        let file = file_with(&format!(r#"{{"name": "0020ea76a3b9229d", "place": {FREE_PLACE}}}"#)).unwrap();
        assert_eq!(file.tiles, [Tile { name: 0x0020_EA76_A3B9_229D, place: FREE_PLACE }]);
    }

    #[test]
    fn a_place_of_the_games_own_or_outside_of_the_grid_is_refused() {
        for place in [0, LAST_STOCK_PLACE, GRID_PLACES] {
            assert!(file_with(&format!(r#"{{"name": "1", "place": {place}}}"#)).is_err());
        }
    }

    #[test]
    fn two_tiles_at_one_place_are_refused() {
        assert!(file_with(&format!(r#"{{"name": "1", "place": {FREE_PLACE}}}, {{"name": "2", "place": {FREE_PLACE}}}"#)).is_err());
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        assert!(parse("{").is_err());
        assert!(file_with(r#"{"name": "not hex", "place": 200000}"#).is_err());
    }
}
