//! Replaces the game's story script: with the pack [`NAME`] in the game's `pack` folder, the game runs that pack's script of the same name
//! as the main script of story mode, and `Story000` never starts. Without the pack nothing changes.
//!
//! The game picks the main script by name (sub_1429DE7A0) once the level and its packs are loaded. If ours is not there, the game's stays.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use pengvin_mod::hooks::Regs;
use pengvin_mod::{Host, LogLevel};

use crate::HOST;

/// The pack, and the script in it.
pub const NAME: &str = "vicecity";
/// The pack with the world that the story is set in.
pub const MAP: &str = "vicecity_map";
/// The pack with the story's cutscenes: their movements, sound, subtitles and sets.
pub const SCENES: &str = "vicecity_scenes";

/// Kills the player every five seconds after a minute outside of Leonida, and sinks boats and drops planes there (sub_1428537D0): Vice City
/// stands outside. It is left as it starts, before it takes its lock.
pub const LEAVING_MAP_RULE: usize = 0x285_37D0;
pub const LEAVING_MAP_RULE_BYTES: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53];
pub const RETURN: [u8; 12] = [0xC3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];

/// Puts the main script of the game mode into [`MAIN_SCRIPT`]; and the one place that calls it.
pub const CHOOSE_SCRIPT: usize = 0x2AF_EEA0;
pub const CHOOSE_SCRIPT_CALL: usize = 0x29D_E7B3;
const MAIN_SCRIPT: usize = 0x697_EE34;
/// `Story000`, the main script of story mode.
const STOCK_STORY: u32 = 0x5B5E_EFFE;

/// The game's store of scripts: a chained hash of 12-byte {name, slot, next} entries.
const SCRIPT_STORE: usize = 0x9DD_7BC8;
const NAME_ENTRIES: usize = 0x80;
const NAME_BUCKETS: usize = 0x90;
const NAME_BUCKET_COUNT: usize = 0x98;
const NO_ENTRY: u32 = u32::MAX;
const SLOT_MASK: u32 = 0x3F_FFFF;
/// The libraries that must be loaded before each slot's script: how many slots have a list, and the lists, {count, pointer to the names}.
const NEEDS_COUNT: usize = 0xBC;
const NEEDS: usize = 0xC0;
const NEEDS_STRIDE: usize = 16;
const NEEDS_NAMES: usize = 8;

/// `(slot, names)`: writes such a list; the game does it as it reads a script archive. It copies the names.
const SET_NEEDS: usize = 0x29E_7CA0;
type SetNeeds = unsafe extern "win64" fn(u32, *const Names);

#[repr(C)]
struct Names {
    first: *const u32,
    count: u16,
}

/// The libraries of our script, as the game read them from its archive at the first start.
static LIBRARIES: OnceLock<Vec<u32>> = OnceLock::new();

/// The game's script threads: pointers to them, and how many there are.
const THREADS: usize = 0x9DF_7858;
const THREAD_COUNT: usize = 0x9DF_7860;
/// Fields of a thread: its program, whose name is at [`PROGRAM_NAME`], and its number, 0 when unused.
const THREAD_PROGRAM: usize = 0x270;
const PROGRAM_NAME: usize = 0x10;
const THREAD_NUMBER: usize = 840;

static LAST_SEEN: AtomicU32 = AtomicU32::new(0);

/// The game's 32-bit hash of a lower-case name.
fn joaat(name: &str) -> u32 {
    let mut hash = 0u32;
    for byte in name.bytes() {
        hash = hash.wrapping_add(u32::from(byte));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

unsafe fn word(at: usize) -> u32 {
    // SAFETY: the caller's.
    unsafe { *(at as *const u32) }
}

unsafe fn pointer(at: usize) -> usize {
    // SAFETY: the caller's.
    unsafe { *(at as *const usize) }
}

/// The slot that the game has for a script of this name, loaded or not.
unsafe fn slot_of(base: usize, name: u32) -> Option<usize> {
    let store = base + SCRIPT_STORE;
    // SAFETY (all reads): fields of the game's own store, laid out as sub_1429DE7A0 reads them.
    unsafe {
        let count = word(store + NAME_BUCKET_COUNT);
        if count == 0 {
            return None;
        }
        let mut index = word(pointer(store + NAME_BUCKETS) + 4 * (name % count) as usize);
        while index != NO_ENTRY {
            let entry = pointer(store + NAME_ENTRIES) + 12 * index as usize;
            if word(entry) == name {
                let slot = word(entry + 4) & SLOT_MASK;
                return (slot != SLOT_MASK).then_some(slot as usize);
            }
            index = word(entry + 8);
        }
    }
    None
}

/// The libraries that the game would load before the script in a slot.
unsafe fn listed_needs(base: usize, slot: usize) -> Vec<u32> {
    let store = base + SCRIPT_STORE;
    // SAFETY: the lists as sub_142994B10 reads them.
    unsafe {
        if slot >= word(store + NEEDS_COUNT) as usize {
            return Vec::new();
        }
        let list = pointer(store + NEEDS) + slot * NEEDS_STRIDE;
        let names = pointer(list + NEEDS_NAMES);
        if names == 0 {
            return Vec::new();
        }
        (0..word(list) as usize).map(|k| word(names + 4 * k)).collect()
    }
}

/// Puts the list back that the game loses at New Game: without its libraries it crashes as it links the script (sub_143E09470).
/// Says whether there is a list.
unsafe fn restore_needs(host: &Host, slot: usize) -> bool {
    let base = host.title_base();
    // SAFETY: the store exists; the signature of the title function at this address in 1.0.2.1.
    unsafe {
        let listed = listed_needs(base, slot);
        if !listed.is_empty() {
            host.log(LogLevel::Info, &format!("story: the game lists {} libraries for {NAME}", listed.len()));
            LIBRARIES.get_or_init(|| listed);
            return true;
        }
        let Some(first) = LIBRARIES.get() else {
            host.log(LogLevel::Error, &format!("story: no libraries are known for {NAME}, so it can't run"));
            return false;
        };
        let set_needs: SetNeeds = std::mem::transmute(base + SET_NEEDS);
        set_needs(slot as u32, &Names { first: first.as_ptr(), count: first.len() as u16 });
        let now = listed_needs(base, slot);
        host.log(LogLevel::Info, &format!("story: the game lost the libraries of {NAME}; put back {} of {}", now.len(), first.len()));
        now == *first
    }
}

/// Runs after the game has chosen the main script of a game mode, on its own thread.
pub unsafe extern "C" fn choose_ours(_user: usize, _regs: *mut Regs) {
    let Some(host) = HOST.get() else { return };
    let base = host.title_base();
    let main_script = (base + MAIN_SCRIPT) as *mut u32;
    // SAFETY: the variable the hooked function has just written.
    if unsafe { *main_script } != STOCK_STORY {
        return;
    }
    let ours = joaat(NAME);
    // SAFETY: the script store exists: the caller looks the main script up in it next.
    let Some(slot) = (unsafe { slot_of(base, ours) }) else { return };
    // SAFETY: as above, before the game asks for the script.
    if !unsafe { restore_needs(host, slot) } {
        return;
    }
    // SAFETY: as above.
    unsafe { *main_script = ours };
    host.log(LogLevel::Info, &format!("story: {NAME} is the main script"));
}

/// The number of the thread that runs a script, or None.
unsafe fn thread_of(base: usize, script: u32) -> Option<u32> {
    // SAFETY (all reads): the game's own list of script threads, as sub_143DEC030 reads it, and fields of its entries.
    unsafe {
        let (threads, count) = (pointer(base + THREADS), *((base + THREAD_COUNT) as *const u16));
        (0..usize::from(count)).map(|i| pointer(threads + 8 * i)).find_map(|thread| {
            if thread == 0 || word(thread + THREAD_NUMBER) == 0 {
                return None;
            }
            let program = pointer(thread + THREAD_PROGRAM);
            (program != 0 && word(program + PROGRAM_NAME) == script).then(|| word(thread + THREAD_NUMBER))
        })
    }
}

/// Logs when the story's script starts, ends or starts anew. Call it from the script thread.
pub fn report(host: &Host) {
    // SAFETY: the script thread, in the build that `init` checked.
    let thread = unsafe { thread_of(host.title_base(), joaat(NAME)) }.unwrap_or(0);
    if LAST_SEEN.swap(thread, Ordering::Relaxed) == thread {
        return;
    }
    let state = if thread == 0 { "does not run".into() } else { format!("runs, thread {thread}") };
    host.log(LogLevel::Info, &format!("story: {NAME} {state}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_hash_as_the_game_hashes_them() {
        assert_eq!(joaat("story000"), STOCK_STORY);
    }
}
