//! Loads add-on content packs without changing a stock game file (game build 1.0.2.1).
//!
//! - The archive signature check always passes, so archives we built are accepted. Their tables are
//!   plain, which the game supports itself, so its cipher stays as it is and stock archives load as before.
//! - The game makes room for more models than its gameconfig says: its own nearly fill that, and houses bring some 150 each.
//!   So it does for models that show at some hours only, of which a city has hundreds of lit windows.
//! - Just before the game reads its own pack list, the pack of each interior in the mod's folder ([`interior`]) goes through the game's own
//!   add-pack function.
//! - It opens the doorway of the building that an interior is in ([`doorway`]).
//! - Nobody is killed for leaving Leonida ([`story::LEAVING_MAP_RULE`]).
//! - With a `water.json`, the sea keeps clear of a land that a pack adds ([`water`]).
//! - Cars can drive on roads that a pack adds ([`roads`]), with a `junctions.json` its traffic lights work ([`junctions`]), and
//!   with a `graph.json` the police find their way there ([`graph`]).
//! - With a `minimap.json`, the map and the minimap show land that a pack adds ([`minimap`]).
//! - With a `navmesh.json`, people can walk on land that a pack adds ([`navmesh`]).
//! - With the story pack in the game's `pack` folder, story mode starts that pack's script instead of the game's ([`story`]).
//!
//! In the world it logs whether the game registered each pack's interior.

use std::ffi::{CString, c_char};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::sync::atomic::{AtomicU32, Ordering};

use pengvin_mod::hooks::Regs;
use pengvin_mod::{Host, LogLevel, NativeMod, declare_mod};

mod doorway;
mod files;
mod graph;
mod interior;
mod junctions;
mod minimap;
mod navmesh;
mod roads;
mod story;
mod water;

use doorway::Doorway;
use interior::Interior;

const SIGNATURE_CHECK: usize = 0x28C_E530;
const SIGNATURE_CHECK_BYTES: [u8; 6] = [0x56, 0x48, 0x83, 0xEC, 0x20, 0x83];
const RETURN_ONE: [u8; 6] = [0xB8, 1, 0, 0, 0, 0xC3];

/// Where the game, as it starts, looks up in its gameconfig how many models to make room for.
const MODEL_LIMIT_LOOKUP: usize = 0x227_B557;
const MODEL_LIMIT_LOOKUP_BYTES: [u8; 5] = [0xE8, 0xE4, 0x39, 0xE5, 0x02];
/// gameconfig says 172,000, and the stock game takes some 168,000.
const MODEL_LIMIT: u32 = 200_000;
/// The same for models that show at some hours only. The stock game has few, and stops itself when there is no room (0x145248F91).
const TIMED_MODEL_LIMIT_LOOKUP: usize = 0x5AB_BE40;
const TIMED_MODEL_LIMIT_LOOKUP_BYTES: [u8; 5] = [0xE8, 0xFB, 0x30, 0x61, 0xFF];
const TIMED_MODEL_LIMIT: u32 = 2_000;

/// Reads the pack list; its argument is the pack manager.
const READ_PACK_LIST: usize = 0x1E1_9350;
const READ_PACK_LIST_BYTES: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x98, 0x04, 0, 0,
];

/// `(manager, path, type, 0, 0, 0)`; false when the pack's setup2.xml is not found, or the pack is already added
/// (the game reads its pack list twice).
const ADD_PACK: usize = 0x275_9E60;
type AddPack = unsafe extern "win64" fn(u64, *const c_char, i32, usize, usize, usize) -> u8;
const PACK_FOLDER: i32 = 0;

const GET_INTERIOR_AT_COORDS: u64 = 0xA3B9_6F8F_322C_9361;
/// The game's map store: its name lookup is a chained hash of 16-byte {name, slot, next} entries.
const MAP_STORE: usize = 0xA02_4230;
const STORE_TAG: usize = 0x0C;
const NAME_ENTRIES: usize = 0x80;
const NAME_BUCKETS: usize = 0x90;
const NAME_BUCKET_COUNT: usize = 0x98;
const NO_ENTRY: u32 = u32::MAX;
const SLOT_MASK: u32 = 0x3F_FFFF;
/// `(store, slot)` to the map file's entry, or null.
const MAP_ENTRY: usize = 0x4DA_24A0;
/// Bits 25 to 29 of this field count the archetype files found; at 0 the game makes no interior proxy.
const ENTRY_COUNTS: usize = 0x20;
/// `(slot)` to the interior proxy of a map file, or null.
const INTERIOR_PROXY: usize = 0x55B_0430;

const FRAMES_BETWEEN_DOORWAY_CHECKS: u32 = 10;
const FRAMES_BETWEEN_REPORTS: u32 = 600;
const REPORTS: u32 = 3;

static HOST: OnceLock<Host> = OnceLock::new();
/// The packs to add, as the game knows their paths.
static PACK_PATHS: OnceLock<Vec<CString>> = OnceLock::new();
/// Those that it took.
static ADDED: Mutex<Vec<CString>> = Mutex::new(Vec::new());

struct AddonPacks {
    host: Host,
    interiors: Vec<(Interior, Option<Doorway>)>,
    frames: AtomicU32,
}

/// The code that gives a number as a function's result, as long as the call it takes the place of: `mov eax, number`.
fn give_number(number: u32) -> [u8; 5] {
    let [a, b, c, d] = number.to_le_bytes();
    [0xB8, a, b, c, d]
}

/// A pack's path as the game knows it.
fn pack_path(pack: &str) -> CString {
    CString::new(format!("G:/pack/{pack}")).expect("the names of packs are checked as they are read")
}

/// Whether the game took a pack.
fn is_added(pack: &str) -> bool {
    ADDED.lock().unwrap_or_else(PoisonError::into_inner).contains(&pack_path(pack))
}

/// Runs before the game reads its pack list, on the game's own thread.
unsafe extern "C" fn add_packs(_user: usize, regs: *mut Regs) {
    let Some(host) = HOST.get() else { return };
    // SAFETY: the signature of the title function at this address in 1.0.2.1; `init` checked the build's bytes.
    let add_pack: AddPack = unsafe { std::mem::transmute(host.title_base() + ADD_PACK) };
    for path in PACK_PATHS.get().into_iter().flatten() {
        // SAFETY: rcx is the pack manager the hooked function was called with; the path outlives the call.
        let added = unsafe { add_pack((*regs).rcx, path.as_ptr(), PACK_FOLDER, 0, 0, 0) } != 0;
        if added {
            water::pack_added(path);
            ADDED.lock().unwrap_or_else(PoisonError::into_inner).push(path.clone());
        }
        let result = if added { "added" } else { "not added (already added, or no setup2.xml there)" };
        host.log(LogLevel::Info, &format!("pack {}: {result}", path.to_string_lossy()));
    }
}

/// The slot that a store of the game has for a name.
unsafe fn slot_of(store: usize, name: u64) -> Option<u32> {
    // SAFETY (all reads): fields of the game's own store, laid out as its lookup in sub_141717990 reads them.
    let word = |at: usize| unsafe { *(at as *const u32) };
    let wide = |at: usize| unsafe { *(at as *const u64) };
    let count = u64::from(word(store + NAME_BUCKET_COUNT));
    if count == 0 {
        return None;
    }
    let mut index = word(wide(store + NAME_BUCKETS) as usize + 4 * (name % count) as usize);
    while index != NO_ENTRY {
        let entry = wide(store + NAME_ENTRIES) as usize + 16 * index as usize;
        if wide(entry) == name {
            return Some(word(entry + 8) & SLOT_MASK);
        }
        index = word(entry + 12);
    }
    None
}

/// Whether the game registered the map file, found its archetype files and made its interior proxy.
unsafe fn map_file_state(base: usize, name: u64) -> String {
    let store = base + MAP_STORE;
    // SAFETY: the map store, and a field of its own entries.
    let word = |at: usize| unsafe { *(at as *const u32) };
    let Some(slot) = (unsafe { slot_of(store, name) }) else { return "not registered".into() };
    let slot = slot | (word(store + STORE_TAG) & 0x3F) << 22;
    // SAFETY: the signatures of the title functions at these addresses in 1.0.2.1.
    let (map_entry, proxy): (extern "win64" fn(usize, u32) -> usize, extern "win64" fn(u32) -> usize) =
        unsafe { (std::mem::transmute(base + MAP_ENTRY), std::mem::transmute(base + INTERIOR_PROXY)) };
    let found = map_entry(store, slot);
    let types = if found == 0 { 0 } else { word(found + ENTRY_COUNTS) >> 25 & 0x1F };
    let made = if proxy(slot) == 0 { "NO interior proxy (don't teleport there)" } else { "interior proxy made" };
    format!("registered, {types} archetype file(s) found, {made}")
}

impl NativeMod for AddonPacks {
    fn init(host: Host) -> Result<Self, String> {
        let _ = HOST.set(host);
        let (interiors, wrong) = interior::read_all(host.mod_dir());
        for problem in wrong {
            host.log(LogLevel::Warn, &problem);
        }
        let mut paths: Vec<CString> = interiors.iter().map(Interior::path).collect();
        paths.extend([story::NAME, story::MAP, story::SCENES].map(pack_path));
        let _ = PACK_PATHS.set(paths);
        match water::read(host.mod_dir()) {
            Ok(Some(water)) => water::keep(water),
            Ok(None) => {}
            Err(problem) => host.log(LogLevel::Warn, &problem),
        }
        match junctions::read(host.mod_dir()) {
            Ok(Some(file)) => junctions::keep(file),
            Ok(None) => {}
            Err(problem) => host.log(LogLevel::Warn, &problem),
        }
        for problem in [graph::read(host.mod_dir()), navmesh::read(host.mod_dir()), minimap::read(host.mod_dir())].into_iter().filter_map(Result::err) {
            host.log(LogLevel::Warn, &problem);
        }
        let (base, hooks) = (host.title_base(), host.hooks());
        // SAFETY: whole instructions of build 1.0.2.1, compared with the bytes given before anything is written.
        let staged = unsafe {
            hooks.stage_patch(base + SIGNATURE_CHECK, &SIGNATURE_CHECK_BYTES, &RETURN_ONE)
                && hooks.stage_patch(base + MODEL_LIMIT_LOOKUP, &MODEL_LIMIT_LOOKUP_BYTES, &give_number(MODEL_LIMIT))
                && hooks.stage_patch(base + TIMED_MODEL_LIMIT_LOOKUP, &TIMED_MODEL_LIMIT_LOOKUP_BYTES, &give_number(TIMED_MODEL_LIMIT))
                && hooks.stage_patch(base + story::LEAVING_MAP_RULE, &story::LEAVING_MAP_RULE_BYTES, &story::RETURN)
                && hooks.stage_entry(base + READ_PACK_LIST, &READ_PACK_LIST_BYTES, Some(add_packs), None, 0, None)
                && hooks.stage_call(base + roads::FIND_ROAD_CALL, base + roads::FIND_ROAD, Some(roads::hide_new_tiles), None, 0, None, false)
                && hooks.stage_call(base + graph::TAKE_CALL, base + graph::TAKE, Some(graph::extend), None, 0, None, false)
                && hooks.stage_call(base + junctions::COPY_CALL, base + junctions::COPY, None, Some(junctions::add), 0, None, false)
                && hooks.stage_call(base + navmesh::FILL_CALL, base + navmesh::FILL, None, Some(navmesh::add), 0, None, false)
                && (!minimap::is_wanted() || hooks.stage_patch(base + minimap::GPS_EDGE, &minimap::GPS_EDGE_BYTES, &minimap::NO_EDGE))
                && hooks.stage_call(base + minimap::PREPARE_CALL, base + minimap::PREPARE, Some(minimap::change), None, 0, None, false)
                && hooks.stage_call(
                    base + minimap::READ_BUILDINGS_CALL, base + minimap::READ_BUILDINGS, Some(minimap::before_buildings), Some(minimap::after_buildings), 0, None, false,
                )
                && hooks.stage_call(base + minimap::OPEN_CALL, base + minimap::OPEN, Some(minimap::before_open), None, 0, None, false)
                && hooks.stage_call(base + water::PREPARE_CALL, base + water::PREPARE, Some(water::change), None, 0, None, false)
                && hooks.stage_call(
                    base + story::CHOOSE_SCRIPT_CALL, base + story::CHOOSE_SCRIPT, None, Some(story::choose_ours), 0, None, false,
                )
        };
        if !staged {
            return Err("not game build 1.0.2.1, or another mod changed the same code".into());
        }
        let interiors = interiors.into_iter().map(|mut interior| {
            let doorway = interior.building.take().map(Doorway::new);
            (interior, doorway)
        });
        Ok(Self { host, interiors: interiors.collect(), frames: AtomicU32::new(0) })
    }

    fn tick(&self, _frame: u32, _dt: f64, player_ready: bool) {
        story::report(&self.host);
        if !player_ready {
            return;
        }
        let frame = self.frames.fetch_add(1, Ordering::Relaxed);
        if frame % FRAMES_BETWEEN_DOORWAY_CHECKS == 0 {
            for (interior, doorway) in &self.interiors {
                if let Some(doorway) = doorway {
                    doorway.update(&self.host, &interior.pack);
                }
            }
        }
        if frame % FRAMES_BETWEEN_REPORTS != 0 || frame >= REPORTS * FRAMES_BETWEEN_REPORTS {
            return;
        }
        for (interior, _) in &self.interiors {
            // SAFETY: the player is in the world, so the map store and the proxy pool exist; `init` checked the build.
            let state = unsafe { map_file_state(self.host.title_base(), interior.map_file.0) };
            let id = self.interior_at(interior.inside);
            self.host.log(LogLevel::Info, &format!("{}: {state}, interior id {id:?}", interior.pack));
        }
    }
}

impl AddonPacks {
    /// The game's id for the interior at a point; 0 when it knows none there.
    fn interior_at(&self, [x, y, z]: [f32; 3]) -> Option<u32> {
        let position = [u64::from(x.to_bits()) | u64::from(y.to_bits()) << 32, u64::from(z.to_bits())];
        // SAFETY: `tick` runs on the script thread; the native takes one 16-byte vector.
        let result = unsafe { self.host.natives().call::<1>(GET_INTERIOR_AT_COORDS, &position) };
        result.map(|[interior]| interior as u32)
    }
}

declare_mod!(AddonPacks);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_model_limit_is_code_that_returns_it() {
        const MOV_EAX: u8 = 0xB8;
        let code = give_number(MODEL_LIMIT);
        assert_eq!(code[0], MOV_EAX);
        assert_eq!(u32::from_le_bytes(code[1..].try_into().unwrap()), MODEL_LIMIT);
        assert_eq!(code.len(), MODEL_LIMIT_LOOKUP_BYTES.len());
    }
}
