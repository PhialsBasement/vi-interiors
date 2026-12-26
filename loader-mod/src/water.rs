//! Puts a map's own sea in place of the game's, which is all around Leonida: a land that a pack adds there would be flooded wherever a floor
//! is below the sea. The file `water.json` in the mod's folder, made by vi-vicecity's plan_water.py, has the rectangles.
//!
//! The game has its water as a list of rectangles (sub_142923730 reads it), then cuts them into cells of 512 m (sub_145132790). The list is
//! changed in between. A place without a rectangle has no water, to look at or to swim in.

use std::ffi::CStr;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use pengvin_mod::LogLevel;
use pengvin_mod::hooks::Regs;
use serde::Deserialize;

use crate::{HOST, interior, pack_path};

/// The call between reading the list and cutting it; its argument is the game's water.
pub const PREPARE_CALL: usize = 0x292_3A89;
pub const PREPARE: usize = 0x55B_31F0;

const FILE: &str = "water.json";
/// What the game has room for (0x1C40 at 0x14292379C).
const MOST_RECTANGLES: usize = 7232;
/// How near a rectangle's level must be to the file's to be the sea, in metres.
const SAME_LEVEL: f32 = 0.01;
/// Fields of the game's water: its list, how long it is, and how much room it has.
const COUNT: usize = 8;
const ROOM: usize = 10;

/// West, south, east and north, in metres.
type Area = [i16; 4];

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Water {
    /// The pack with the land.
    pub pack: String,
    /// The height of the sea, in metres.
    level: f32,
    /// Where the game's own sea goes away, and what sea comes there.
    area: Area,
    sea: Vec<Area>,
}

/// A rectangle of water as the game has it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rectangle {
    area: Area,
    opacity: [u8; 4],
    slope: [f32; 3],
    level: f32,
    /// 0 for a rectangle, 1 to 4 for a triangle by the corner that it has.
    shape: u8,
    rest: [u8; 15],
}

static WATER: OnceLock<Water> = OnceLock::new();
/// Whether the game has the pack: without its land the sea stays.
static HAS_LAND: AtomicBool = AtomicBool::new(false);

fn is_area([west, south, east, north]: Area) -> bool {
    west < east && south < north
}

fn overlap(a: Area, b: Area) -> Option<Area> {
    let both = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    is_area(both).then_some(both)
}

fn parse(text: &str) -> Result<Water, String> {
    let water: Water = serde_json::from_str(text).map_err(|error| error.to_string())?;
    interior::check_pack_name(&water.pack)?;
    if !water.level.is_finite() || !is_area(water.area) || water.sea.len() > MOST_RECTANGLES {
        return Err("no good level, area or number of rectangles".into());
    }
    if water.sea.iter().any(|&sea| !is_area(sea) || overlap(sea, water.area) != Some(sea)) {
        return Err("a rectangle is empty or outside of the area".into());
    }
    Ok(water)
}

/// The mod's water file; None without one.
pub fn read(mod_dir: &str) -> Result<Option<Water>, String> {
    let path = Path::new(mod_dir).join(FILE);
    if !path.exists() {
        return Ok(None);
    }
    interior::read_text(&path).and_then(|text| parse(&text)).map(Some).map_err(|error| format!("{}: {error}", path.display()))
}

/// The parts of `whole` outside of `hole`, which lies in it.
fn around(whole: Area, hole: Area) -> impl Iterator<Item = Area> {
    let [west, south, east, north] = whole;
    [[west, south, hole[0], north], [hole[2], south, east, north], [hole[0], south, hole[2], hole[1]], [hole[0], hole[3], hole[2], north]]
        .into_iter()
        .filter(|&part| is_area(part))
}

/// The game's list with the sea in the area changed; None when the game has no sea there.
fn changed(list: &[Rectangle], water: &Water) -> Option<Vec<Rectangle>> {
    let hole_in = |r: &Rectangle| if r.shape == 0 && (r.level - water.level).abs() < SAME_LEVEL { overlap(r.area, water.area) } else { None };
    let stock = *list.iter().find(|r| hole_in(r).is_some())?;
    let mut new = Vec::with_capacity(list.len() + water.sea.len());
    for r in list {
        match hole_in(r) {
            Some(hole) => new.extend(around(r.area, hole).map(|area| Rectangle { area, ..*r })),
            None => new.push(*r),
        }
    }
    new.extend(water.sea.iter().map(|&area| Rectangle { area, ..stock }));
    Some(new)
}

/// Keeps the file's water, to be put in when the game reads its own.
pub fn keep(water: Water) {
    let _ = WATER.set(water);
}

/// Call it with the path of each pack that the game took.
pub fn pack_added(path: &CStr) {
    if WATER.get().is_some_and(|water| pack_path(&water.pack).as_c_str() == path) {
        HAS_LAND.store(true, Ordering::Relaxed);
    }
}

/// Runs before the game cuts its list of water, on its own thread.
pub unsafe extern "C" fn change(_user: usize, regs: *mut Regs) {
    let (Some(host), Some(water)) = (HOST.get(), WATER.get()) else { return };
    if !HAS_LAND.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: rcx is the game's water, which the hooked function was called with. The game has `room` rectangles there, `count` of them in use.
    let (base, count, room) = unsafe {
        let game = (*regs).rcx as usize;
        (*(game as *const *mut Rectangle), (game + COUNT) as *mut u16, usize::from(*((game + ROOM) as *const u16)))
    };
    // SAFETY: as above.
    let used = usize::from(unsafe { *count });
    if base.is_null() || used > room {
        return;
    }
    // SAFETY: as above.
    let list = unsafe { std::slice::from_raw_parts(base, used) };
    let Some(new) = changed(list, water) else { return };
    if new.len() > room {
        host.log(LogLevel::Warn, &format!("water: {} rectangles, and the game has room for {room}: left as it is", new.len()));
        return;
    }
    // SAFETY: `new` fits in the room of the game's list, and is not a part of it.
    unsafe {
        std::ptr::copy_nonoverlapping(new.as_ptr(), base, new.len());
        *count = new.len() as u16;
    }
    host.log(LogLevel::Info, &format!("water: {used} rectangles are now {}, for {}", new.len(), water.pack));
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: f32 = 0.3;
    const OCEAN: Rectangle = Rectangle { area: [-1000, -1000, 1000, 1000], opacity: [26; 4], slope: [0.0; 3], level: LEVEL, shape: 0, rest: [2; 15] };
    const FILE_TEXT: &str = r#"{"pack": "land", "level": 0.3, "area": [0, 0, 512, 512], "sea": [[0, 0, 512, 100]]}"#;

    /// How many rectangles have water at a point.
    fn wet(list: &[Rectangle], x: i16, y: i16) -> usize {
        list.iter().filter(|r| r.area[0] <= x && x < r.area[2] && r.area[1] <= y && y < r.area[3]).count()
    }

    #[test]
    fn a_rectangle_is_as_large_as_the_games() {
        assert_eq!(size_of::<Rectangle>(), 44);
    }

    #[test]
    fn the_sea_goes_from_the_area_but_for_the_files() {
        let new = changed(&[OCEAN], &parse(FILE_TEXT).unwrap()).unwrap();
        assert_eq!(wet(&new, 300, 300), 0, "land has no sea");
        assert_eq!(wet(&new, 300, 50), 1, "the file's sea is there, once");
        for (x, y) in [(-1, 300), (512, 300), (300, -1), (300, 512), (-900, -900)] {
            assert_eq!(wet(&new, x, y), 1, "the sea around the area stays, at {x}, {y}");
        }
    }

    #[test]
    fn doing_it_again_changes_nothing() {
        let water = parse(FILE_TEXT).unwrap();
        let once = changed(&[OCEAN], &water).unwrap();
        let twice = changed(&once, &water).unwrap();
        for x in (-900..900).step_by(37) {
            for y in (-900..900).step_by(37) {
                assert_eq!(wet(&once, x, y), wet(&twice, x, y));
            }
        }
        assert_eq!(once.len(), twice.len());
    }

    #[test]
    fn a_lake_in_the_area_stays() {
        let lake = Rectangle { area: [300, 300, 310, 310], level: 12.0, ..OCEAN };
        assert!(changed(&[OCEAN, lake], &parse(FILE_TEXT).unwrap()).unwrap().contains(&lake));
    }

    #[test]
    fn without_sea_there_nothing_is_done() {
        assert!(changed(&[Rectangle { area: [600, 600, 700, 700], ..OCEAN }], &parse(FILE_TEXT).unwrap()).is_none());
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        for (from, to) in [("land", "../land"), ("0.3", "1e99"), ("[0, 0, 512, 512]", "[512, 0, 0, 512]"), ("[[0, 0, 512, 100]]", "[[0, 0, 600, 100]]"), ("512, 100", "99999, 100"), ("{", "")] {
            assert!(parse(&FILE_TEXT.replacen(from, to, 1)).is_err(), "{to}");
        }
    }
}
