//! Opens a doorway in a stock building for the interior behind it, in memory only.
//!
//! - Seen: the game's own model swap shows the pack's copy of the building, which lacks the fake door.
//! - Felt: the pieces of the fake door, its frame and threshold in the building's collision move sideways into the solid wall beside it. Moving their
//!   corners keeps the collision valid, which removing them would not.
//! - Seen into: the building's occluder, a rough solid shape that hides what is behind it from a camera outside, sinks
//!   underground. It runs through the inside of the building, so it would hide the room. Its triangles must stay as they
//!   are: the game finds the shape's upright fans by them, and crashes when there are none.

use std::sync::atomic::{AtomicBool, Ordering};

use pengvin_mod::{Host, LogLevel};

use crate::interior::{Building, HiddenProp, Occluder, OccluderBox, Panel};

const CREATE_MODEL_SWAP: u64 = 0xDF49_0A53_EF4D_DE7C;
const REMOVE_MODEL_SWAP: u64 = 0x5EB3_47E8_7DB1_E3D9;
const CREATE_MODEL_HIDE: u64 = 0x6555_4E82_2EC9_F6F5;
const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;

/// `(name, index out, flag)`: the loaded definition of a model, or null.
const FIND_MODEL: usize = 0xB_F810;

/// The store of map collision files, laid out as the map store. Its files are pointers, null when not loaded.
const COLLISION_STORE: usize = 0xAAD_3DA0;
const STORE_FILES: usize = 0x38;

/// A loaded map file: its entry's first pointer leads to a header with the file's address here.
const MAP_FILE_SIZE: usize = 0x30;
const HEADER_FILE: usize = 0x38;

/// Metres from the building. The pack stays loaded to 120 m round it, so the swap is always gone before its model is.
const SHOW_WITHIN: f32 = 95.0;
const HIDE_BEYOND: f32 = 105.0;
/// Metres round the building's origin in which the swap looks for it.
const SWAP_RADIUS: f32 = 3.0;
/// The same for a prop to hide; there can be another of its kind next door.
const HIDE_RADIUS: f32 = 1.0;
/// A loaded collision file is a bound: a composite of others, or a geometry. The game does not keep a file in one piece, so
/// everything in it is found by the pointers it holds, never by where it was in the file.
const BOUND_KIND: usize = 0x10;
const COMPOSITE: u8 = 6;
const GEOMETRY: u8 = 5;
const CHILDREN: usize = 0x70;
const CHILD_COUNT: usize = 0x98;
const CORNER_COUNT: usize = 0xD0;
const CORNERS: usize = 0xB0;
/// A parsed file: its blocks, 16 bytes each, with a block's size and its address in memory.
const BLOCKS: usize = 0x38;
const BLOCK_COUNT: usize = 0x4C;
const BLOCK_ENTRY: usize = 16;

/// Bytes of a corner in a collision file.
const CORNER_SIZE: usize = 6;
/// Metres an occluder goes down: far below any floor, out of every line of sight.
const SINK: f32 = 60.0;
/// Where an occluder box's high corner and its three axes start, in floats; the low corner comes first.
const BOX_HIGH: usize = 4;
const BOX_AXES: usize = 8;

/// A building that an interior is in, and whether the game shows its copy with the doorway now.
pub struct Doorway {
    building: Building,
    swapped: AtomicBool,
    /// Whether the props in its rooms are hidden. They stay so: nobody misses them from afar.
    emptied: AtomicBool,
}

impl Doorway {
    pub fn new(building: Building) -> Self {
        Self { building, swapped: AtomicBool::new(false), emptied: AtomicBool::new(false) }
    }

    /// Keeps the doorway open; call it now and then from the script thread, with the player in the world.
    /// name: the interior's, for the log.
    pub fn update(&self, host: &Host, name: &str) {
        for panel in &self.building.panels {
            // SAFETY: the script thread, in the build that `init` checked.
            if unsafe { open_panel(host.title_base(), panel) } {
                host.log(LogLevel::Info, &format!("{name}: opened the collision file {:016x}", panel.file.0.swap_bytes()));
            }
        }
        // SAFETY: as above.
        let shapes = self.building.occluders.iter().filter(|shape| unsafe { sink_occluder(host.title_base(), shape) }).count();
        // SAFETY: as above.
        let boxes = self.building.occluder_boxes.iter().filter(|shape| unsafe { sink_box(host.title_base(), shape) }).count();
        if shapes + boxes > 0 {
            host.log(LogLevel::Info, &format!("{name}: the building no longer hides its inside ({shapes} shapes, {boxes} boxes)"));
        }
        self.update_swap(host, name);
    }

    fn update_swap(&self, host: &Host, name: &str) {
        let Some(distance) = player_distance(host, self.building.position) else { return };
        let swapped = self.swapped.load(Ordering::Relaxed);
        if swapped && distance > HIDE_BEYOND {
            swap_model(host, REMOVE_MODEL_SWAP, &self.building);
            self.swapped.store(false, Ordering::Relaxed);
            host.log(LogLevel::Info, &format!("{name}: the stock building is back"));
            return;
        }
        if swapped || distance > SHOW_WITHIN || !model_is_loaded(host.title_base(), self.building.cutout.0) {
            return;
        }
        if !self.emptied.swap(true, Ordering::Relaxed) {
            self.building.hidden.iter().for_each(|prop| hide_prop(host, prop));
        }
        swap_model(host, CREATE_MODEL_SWAP, &self.building);
        self.swapped.store(true, Ordering::Relaxed);
        host.log(LogLevel::Info, &format!("{name}: the building is shown with its doorway"));
    }
}

fn player_position(host: &Host) -> Option<[f32; 3]> {
    let natives = host.natives();
    // SAFETY: the script thread; the first takes nothing, the other the entity it returns, a 16-byte handle, and a flag.
    let [xy, z] = unsafe {
        let [low, high] = natives.call::<2>(PLAYER_PED_ID, &[])?;
        natives.call::<2>(GET_ENTITY_COORDS, &[low, high, 1])?
    };
    Some([xy as u32, (xy >> 32) as u32, z as u32].map(f32::from_bits))
}

fn player_distance(host: &Host, place: [f32; 3]) -> Option<f32> {
    let at = player_position(host)?;
    Some(at.iter().zip(place).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt())
}

/// Creates or removes the swap; both take the same values.
fn swap_model(host: &Host, native: u64, building: &Building) {
    let [x, y, z] = building.position.map(|v| u64::from(v.to_bits()));
    let values = [x | y << 32, z, u64::from(SWAP_RADIUS.to_bits()), building.model.0, building.cutout.0, 1];
    // SAFETY: the script thread; a 16-byte position, a radius, two model names and a flag.
    unsafe { host.natives().call_void(native, &values) };
}

fn hide_prop(host: &Host, prop: &HiddenProp) {
    let [x, y, z] = prop.position.map(|v| u64::from(v.to_bits()));
    let values = [x | y << 32, z, u64::from(HIDE_RADIUS.to_bits()), prop.model.0, 1];
    // SAFETY: the script thread; a 16-byte position, a radius, a model name and a flag, as the swap takes them.
    unsafe { host.natives().call_void(CREATE_MODEL_HIDE, &values) };
}

fn model_is_loaded(base: usize, model: u64) -> bool {
    let mut index = 0u32;
    // SAFETY: the signature of the title function at this address in 1.0.2.1.
    unsafe {
        let find: extern "win64" fn(u64, *mut u32, u8) -> usize = std::mem::transmute(base + FIND_MODEL);
        find(model, &mut index, 0) != 0
    }
}

/// Moves a panel's pieces aside if its file is loaded and still as stored. Whether it did.
unsafe fn open_panel(base: usize, panel: &Panel) -> bool {
    // SAFETY: the store exists once the player is in the world, and a slot holds null or a loaded file. Every corner is
    // compared with its stored place before any is written, so another file's memory is never changed.
    unsafe {
        let store = base + COLLISION_STORE;
        let Some(slot) = crate::slot_of(store, panel.file.0) else { return false };
        let file = *((*((store + STORE_FILES) as *const usize) + 8 * slot as usize) as *const usize);
        if file == 0 {
            return false;
        }
        let Some((corners, count)) = corners_of(file, &panel.part) else { return false };
        let corner = |index: u16| (corners + CORNER_SIZE * usize::from(index)) as *mut [i16; 3];
        if panel.corners.is_empty() || panel.corners.iter().any(|&(index, ..)| u32::from(index) >= count) || !panel.corners.iter().all(|&(index, x, y, z)| corner(index).read_unaligned() == [x, y, z]) {
            return false;
        }
        for &(index, x, y, z) in &panel.corners {
            let [dx, dy, dz] = panel.shift;
            corner(index).write_unaligned([x.wrapping_add(dx), y.wrapping_add(dy), z.wrapping_add(dz)]);
        }
        true
    }
}

/// The corner list of a part of a loaded collision file, and how many it has.
unsafe fn corners_of(file: usize, part: &[u16]) -> Option<(usize, u32)> {
    // SAFETY: a loaded bound's kind says which fields follow; a composite's children are pointers to bounds, or null.
    unsafe {
        let mut bound = file;
        for &child in part {
            if *((bound + BOUND_KIND) as *const u8) != COMPOSITE || child >= *((bound + CHILD_COUNT) as *const u16) {
                return None;
            }
            bound = *((*((bound + CHILDREN) as *const usize) + 8 * usize::from(child)) as *const usize);
            if bound == 0 {
                return None;
            }
        }
        if *((bound + BOUND_KIND) as *const u8) != GEOMETRY {
            return None;
        }
        let corners = *((bound + CORNERS) as *const usize);
        (corners != 0).then(|| (corners, *((bound + CORNER_COUNT) as *const u32)))
    }
}

/// A data block of a loaded map file: where it is and its size.
unsafe fn map_file_block(base: usize, file: u64, block: u16) -> Option<(usize, usize)> {
    // SAFETY: as in `open_panel`: a slot of the map store starts with null or a pointer to its loaded file's header.
    unsafe {
        let store = base + crate::MAP_STORE;
        let slot = crate::slot_of(store, file)?;
        let header = *((*((store + STORE_FILES) as *const usize) + MAP_FILE_SIZE * slot as usize) as *const usize);
        if header == 0 {
            return None;
        }
        let file = *((header + HEADER_FILE) as *const usize);
        if file == 0 || block >= *((file + BLOCK_COUNT) as *const u16) {
            return None;
        }
        let block = *((file + BLOCKS) as *const usize) + BLOCK_ENTRY * usize::from(block);
        let (size, start) = (*((block + 4) as *const u32) as usize, *((block + 8) as *const usize));
        (start != 0).then_some((start, size))
    }
}

/// Sinks the occluder if its map file is loaded and still as stored. Whether it did.
unsafe fn sink_occluder(base: usize, occluder: &Occluder) -> bool {
    // SAFETY: everything read and written is inside the block, and is compared with what is stored before any is written.
    unsafe {
        let Some((start, size)) = map_file_block(base, occluder.file.0, occluder.block) else { return false };
        let count = usize::from(occluder.points);
        if occluder.at as usize + size_of::<[f32; 3]>() * count + occluder.triangles.len() > size {
            return false;
        }
        let points = (start + occluder.at as usize) as *mut [f32; 3];
        let triangles = std::slice::from_raw_parts(points.add(count).cast::<u8>(), occluder.triangles.len());
        if count == 0 || points.read().map(f32::to_bits) != occluder.first_point || triangles != occluder.triangles {
            return false;
        }
        for index in 0..count {
            (*points.add(index))[2] -= SINK;
        }
        true
    }
}

/// Sinks the box, likewise. Its corners are measured along its own axes, so down is a little of each.
unsafe fn sink_box(base: usize, occluder: &OccluderBox) -> bool {
    // SAFETY: as in `sink_occluder`.
    unsafe {
        let Some((start, size)) = map_file_block(base, occluder.file.0, occluder.block) else { return false };
        if occluder.at as usize + size_of::<[f32; 20]>() > size {
            return false;
        }
        let floats = (start + occluder.at as usize) as *mut [f32; 20];
        if floats.read().map(f32::to_bits) != occluder.stored {
            return false;
        }
        for axis in 0..3 {
            let down = SINK * (*floats)[BOX_AXES + 4 * axis + 2];
            (*floats)[axis] -= down;
            (*floats)[BOX_HIGH + axis] -= down;
        }
        true
    }
}
