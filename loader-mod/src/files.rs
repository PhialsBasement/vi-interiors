//! Finds files of the game's own that it has loaded, by the 32-bit hash of their name.

/// The game's store of such files, and its lookup by name: a chained hash of 12-byte {name, slot, next} entries.
const STORE: usize = 0xABC_C4B8;
const NAME_ENTRIES: usize = 0xABC_C538;
const NAME_BUCKETS: usize = 0xABC_C548;
const NAME_BUCKET_COUNT: usize = 0xABC_C550;
const STORE_FILES: usize = 56;
const STORE_FILE_BYTES: usize = 64;
const NO_ENTRY: u32 = u32::MAX;
const SLOT_MASK: u32 = 0x3F_FFFF;

/// The game's list type, as the first thing in a file: room, count, first.
#[repr(C)]
pub struct GameList {
    pub room: u32,
    pub count: u32,
    pub first: usize,
}

/// The address of a file's content, if the game has it.
///
/// # Safety
/// `base` is the title's base, and the game is not loading or unloading files meanwhile.
pub unsafe fn loaded(base: usize, name: u32) -> Option<usize> {
    // SAFETY (all reads): fields of the game's own store, as sub_141E21DF0 reads them.
    let word = |at: usize| unsafe { *(at as *const u32) };
    let wide = |at: usize| unsafe { *(at as *const u64) as usize };
    let buckets = word(base + NAME_BUCKET_COUNT);
    if buckets == 0 {
        return None;
    }
    let mut index = word(wide(base + NAME_BUCKETS) + 4 * (name % buckets) as usize);
    while index != NO_ENTRY {
        let entry = wide(base + NAME_ENTRIES) + 12 * index as usize;
        if word(entry) != name {
            index = word(entry + 8);
            continue;
        }
        let slot = (word(entry + 4) & SLOT_MASK) as usize;
        let file = wide(wide(base + STORE + STORE_FILES) + word(base + STORE + STORE_FILE_BYTES) as usize * slot);
        return if file == 0 { None } else { Some(wide(file)).filter(|&content| content != 0) };
    }
    None
}
