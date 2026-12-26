//! Makes the map and the minimap reach a land that a pack adds north of Leonida. The game's map is a grid of tiles from a corner in the north-west,
//! and the view of the pause map is held to a box. The file `minimap.json` in the mod's folder, made by vi-vicecity's convert_minimap.py, says
//! how many rows the grid is to have north of 0. The pack brings the tiles there, which are found by their names. Leonida stays as it is.
//!
//! Each of the game's numbers for it is changed between being read and being used (sub_142A71B00, sub_14168BD30, sub_1422C94E0).

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use pengvin_mod::LogLevel;
use pengvin_mod::hooks::Regs;
use serde::Deserialize;

use crate::{HOST, interior, is_added};

/// The call between reading the settings and making the tiles; its argument is the settings.
pub const PREPARE_CALL: usize = 0x2A7_1BA1;
pub const PREPARE: usize = 0x5B3_71F0;
/// The call that reads which buildings a tile has; its second argument is where the list goes.
pub const READ_BUILDINGS_CALL: usize = 0x168_C087;
pub const READ_BUILDINGS: usize = 0x579_72F0;
/// The first call of what opens the pause map. After it, the box that the view is held to is copied from EDGES.
pub const OPEN_CALL: usize = 0x22C_94E8;
pub const OPEN: usize = 0x5A2_8880;
/// The lowest and the highest corner of the navmesh `water_gps`, the routes at sea: the game takes them for the world's (sub_140F91DE0), and uses them
/// for nothing else. They end at 13182 north.
const EDGES: usize = 0x91C_1BA0;

/// Where GPS looks for the roads next to the player and to the waypoint (sub_1429493C0), it first moves both to 10742 north at most, and to 4712 east:
/// `vminps xmm0, xmm3, xmm0`. In place of it, `vmovaps xmm0, xmm0` leaves them where they are. The lowest edges stay.
pub const GPS_EDGE: usize = 0x294_9528;
pub const GPS_EDGE_BYTES: [u8; 4] = [0xC5, 0xE0, 0x5D, 0xC0];
pub const NO_EDGE: [u8; 4] = [0xC5, 0xF8, 0x28, 0xC0];

const FILE: &str = "minimap.json";
const TILE: f32 = 1024.0;
/// The game's grid: rows, those of them north of 0, and columns.
const STOCK_ROWS: u16 = 24;
const STOCK_NORTH: u16 = 13;
const COLUMNS: u16 = 21;
const MOST_NORTH: u16 = 32;

/// Fields of the settings: two lists.
const LAYERS: usize = 0x40;
const MAPS: usize = 0x50;
const MOST_ENTRIES: u16 = 64;
/// Of a map: its size in numbers, and the places of its width, height and north-west corner.
const MAP_NUMBERS: usize = 208 / 4;
const WIDTH: usize = 1;
const HEIGHT: usize = 2;
const CORNER: usize = 16;
const STOCK_CORNER: [f32; 2] = [-14336.0, 13312.0];

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Minimap {
    /// The pack with the tiles.
    pack: String,
    /// How many rows the grid is to have north of 0.
    north: u16,
}

impl Minimap {
    fn more_rows(&self) -> u16 {
        self.north - STOCK_NORTH
    }
}

/// A layer of the map as the game has it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layer {
    name: u32,
    pad: u32,
    file_name: u64,
    rows: u16,
    columns: u16,
    tiles: u32,
    more: [u32; 4],
    /// Rows north of 0.
    north: u16,
    west: u16,
    rest: [u32; 5],
}

/// The buildings of one tile, which is counted along the rows.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct TileBuildings {
    tile: u32,
    rest: [u32; 7],
}

/// A list as the game has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct List<T> {
    first: *mut T,
    count: u16,
    room: u16,
}

impl<T> List<T> {
    /// SAFETY: a list that the game filled and that nothing else uses meanwhile.
    unsafe fn items<'a>(self, most: u16) -> Option<&'a mut [T]> {
        if self.first.is_null() || self.count == 0 || self.count > most {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts_mut(self.first, self.count.into()) })
    }
}

static MINIMAP: OnceLock<Minimap> = OnceLock::new();
/// Where the game reads the buildings to, on one thread.
static BUILDINGS: AtomicUsize = AtomicUsize::new(0);

fn parse(text: &str) -> Result<Minimap, String> {
    let minimap: Minimap = serde_json::from_str(text).map_err(|error| error.to_string())?;
    interior::check_pack_name(&minimap.pack)?;
    if !(STOCK_NORTH + 1..=MOST_NORTH).contains(&minimap.north) {
        return Err(format!("{} rows north of 0: it can have {} to {MOST_NORTH}", minimap.north, STOCK_NORTH + 1));
    }
    Ok(minimap)
}

/// Reads and keeps the mod's file, if it has one.
pub fn read(mod_dir: &str) -> Result<(), String> {
    let path = Path::new(mod_dir).join(FILE);
    if !path.exists() {
        return Ok(());
    }
    let minimap = interior::read_text(&path).and_then(|text| parse(&text)).map_err(|error| format!("{}: {error}", path.display()))?;
    let _ = MINIMAP.set(minimap);
    Ok(())
}

/// Whether the mod has the file.
pub fn is_wanted() -> bool {
    MINIMAP.get().is_some()
}

/// Adds the rows to the layers and the maps. Nothing is changed unless all are as the stock game has them.
fn grow(layers: &mut [Layer], maps: &mut [[f32; MAP_NUMBERS]], minimap: &Minimap) -> bool {
    let grid = |layer: &Layer| (layer.rows, layer.columns, layer.tiles, layer.north) == (STOCK_ROWS, COLUMNS, u32::from(STOCK_ROWS * COLUMNS), STOCK_NORTH);
    let place = |map: &[f32; MAP_NUMBERS]| {
        [map[WIDTH], map[HEIGHT]] == [f32::from(COLUMNS) * TILE, f32::from(STOCK_ROWS) * TILE] && map[CORNER..CORNER + 2] == STOCK_CORNER
    };
    if !layers.iter().all(grid) || !maps.iter().all(place) {
        return false;
    }
    let rows = STOCK_ROWS + minimap.more_rows();
    for layer in layers {
        (layer.rows, layer.tiles, layer.north) = (rows, u32::from(rows * COLUMNS), minimap.north);
    }
    for map in maps {
        (map[HEIGHT], map[CORNER + 1]) = (f32::from(rows) * TILE, f32::from(minimap.north) * TILE);
    }
    true
}

/// Counts the tiles from the new first row.
fn renumber(buildings: &mut [TileBuildings], minimap: &Minimap) -> bool {
    if buildings.iter().any(|b| b.tile >= u32::from(STOCK_ROWS * COLUMNS)) {
        return false;
    }
    for b in buildings {
        b.tile += u32::from(minimap.more_rows() * COLUMNS);
    }
    true
}

/// Moves the north edge to that of the grid. Returns whether the game has found its edges.
fn widen(low: &[f32; 4], high: &mut [f32; 4], minimap: &Minimap) -> bool {
    if low[1] > high[1] {
        return false;
    }
    high[1] = high[1].max(f32::from(minimap.north) * TILE);
    true
}

fn report(is_done: bool, done: &str) {
    let Some(host) = HOST.get() else { return };
    if is_done {
        host.log(LogLevel::Info, &format!("minimap: {done}"));
    } else {
        host.log(LogLevel::Warn, &format!("minimap: left as it is, for the game's own are not as expected, or the pack is missing: {done}"));
    }
}

/// Runs before the game makes the map's tiles, on its own thread.
pub unsafe extern "C" fn change(_user: usize, regs: *mut Regs) {
    let Some(minimap) = MINIMAP.get() else { return };
    // SAFETY: rcx is the map's settings, which the hooked function was called with. Nothing else uses its lists until that has returned.
    let lists = unsafe {
        let settings = (*regs).rcx as usize;
        ((*((settings + LAYERS) as *const List<Layer>)).items(MOST_ENTRIES), (*((settings + MAPS) as *const List<[f32; MAP_NUMBERS]>)).items(MOST_ENTRIES))
    };
    let (Some(layers), Some(maps)) = lists else { return report(false, "the grid") };
    report(is_added(&minimap.pack) && grow(layers, maps, minimap), "the grid has more rows in the north");
}

/// Runs before the game reads the tiles' buildings.
pub unsafe extern "C" fn before_buildings(_user: usize, regs: *mut Regs) {
    // SAFETY: the hook passes the registers of the call.
    BUILDINGS.store(unsafe { (*regs).rdx } as usize, Ordering::Relaxed);
}

/// Runs after it, before they are given to the tiles.
pub unsafe extern "C" fn after_buildings(_user: usize, _regs: *mut Regs) {
    let list = BUILDINGS.swap(0, Ordering::Relaxed);
    let Some(minimap) = MINIMAP.get() else { return };
    if list == 0 || !is_added(&minimap.pack) {
        return;
    }
    // SAFETY: where the game has just read its list to.
    let buildings = unsafe { (*(list as *const List<TileBuildings>)).items(STOCK_ROWS * COLUMNS) };
    report(buildings.is_some_and(|b| renumber(b, minimap)), "the tiles' buildings are counted from the new first row");
}

/// Runs as the pause map opens, before the game copies the edges.
pub unsafe extern "C" fn before_open(_user: usize, _regs: *mut Regs) {
    let (Some(host), Some(minimap)) = (HOST.get(), MINIMAP.get()) else { return };
    // SAFETY: two vectors of four in the title's data. The game writes them once, long before, and reads them on this thread.
    let [low, high] = unsafe { &mut *((host.title_base() + EDGES) as *mut [[f32; 4]; 2]) };
    report(widen(low, high, minimap), "the view of the pause map reaches the new north");
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK: Layer = Layer { name: 1, pad: 0, file_name: 0, rows: 24, columns: 21, tiles: 504, more: [0; 4], north: 13, west: 14, rest: [0; 5] };

    fn ours() -> Minimap {
        parse(r#"{"pack": "land", "north": 18}"#).unwrap()
    }

    fn stock_map() -> [f32; MAP_NUMBERS] {
        let mut map = [0.0; MAP_NUMBERS];
        (map[WIDTH], map[HEIGHT], map[CORNER], map[CORNER + 1]) = (21504.0, 24576.0, -14336.0, 13312.0);
        map
    }

    #[test]
    fn structures_are_as_the_game_has_them() {
        assert_eq!((size_of::<Layer>(), std::mem::offset_of!(Layer, north)), (64, 40), "as sub_14168BD30 reads them");
        assert_eq!(size_of::<TileBuildings>(), 32, "as sub_14168BD30 steps");
    }

    #[test]
    fn the_grid_grows_north_and_its_south_edge_stays() {
        let (mut layers, mut maps) = ([STOCK], [stock_map()]);
        assert!(grow(&mut layers, &mut maps, &ours()));
        assert_eq!(layers, [Layer { rows: 29, tiles: 609, north: 18, ..STOCK }]);
        let south = |map: &[f32; MAP_NUMBERS]| map[CORNER + 1] - map[HEIGHT];
        assert_eq!(maps[0][CORNER + 1], 18432.0);
        assert_eq!(south(&maps[0]), south(&stock_map()));
    }

    #[test]
    fn nothing_changes_when_one_part_is_not_stock() {
        let (mut layers, mut maps) = ([STOCK, Layer { rows: 7, ..STOCK }], [stock_map()]);
        assert!(!grow(&mut layers, &mut maps, &ours()));
        assert_eq!((layers[0], maps[0]), (STOCK, stock_map()));
    }

    #[test]
    fn a_building_stays_on_its_tile() {
        const N09W04: u32 = 94;
        let mut buildings = [TileBuildings { tile: N09W04, rest: [0; 7] }];
        assert!(renumber(&mut buildings, &ours()));
        let (row, column) = (buildings[0].tile / u32::from(COLUMNS), buildings[0].tile % u32::from(COLUMNS));
        assert_eq!((18 - row, 14 - column), (9, 4), "row 9 north of 0 and column 4 west of it, as its name says");
    }

    #[test]
    fn the_view_reaches_the_new_north_and_no_other_edge_moves() {
        let (low, mut high) = ([-12000.0, -9854.0, 0.38, 0.0], [5118.0, 13182.0, 30.0, 0.0]);
        for _ in 0..2 {
            assert!(widen(&low, &mut high, &ours()), "each time that the map opens");
            assert_eq!(high, [5118.0, 18432.0, 30.0, 0.0]);
        }
    }

    #[test]
    fn edges_that_the_game_has_not_found_yet_stay() {
        let (low, mut high) = ([f32::MAX; 4], [f32::MIN; 4]);
        assert!(!widen(&low, &mut high, &ours()));
        assert_eq!(high, [f32::MIN; 4]);
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        for text in ["{", r#"{"pack": "../land", "north": 18}"#, r#"{"pack": "land", "north": 13}"#, r#"{"pack": "land", "north": 33}"#, r#"{"pack": "land", "north": -1}"#] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
