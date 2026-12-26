//! Gives the game the junctions with traffic lights that a pack adds. The file `junctions.json` in the mod's folder, made by vi-vicecity's
//! plan_junctions.py, has them.
//!
//! The game has one list of junctions, its file `junctions`: the lanes that lead into each, where they go, and which traffic lights are green
//! for how long, by the ids of the placed models. A traffic light that no junction names stays green. The game copies the list into a table
//! (sub_141E21DF0), as one junction after the other. Right after that it is shown ours in the same way, and copies them too.

use std::path::Path;
use std::sync::OnceLock;

use pengvin_mod::LogLevel;
use pengvin_mod::hooks::Regs;
use serde::Deserialize;

use crate::files::{self, GameList};
use crate::{HOST, interior, roads};

/// The only call of the function that copies the list; it says whether it did.
pub const COPY_CALL: usize = 0x35F_233E;
pub const COPY: usize = 0x1E2_1DF0;
type Copy = extern "win64" fn() -> u8;

/// joaat("junctions")
const LIST_NAME: u32 = 0x8B49_5BBB;

const FILE: &str = "junctions.json";
const MOST_JUNCTIONS: usize = 2000;
/// There is room for these in a junction near the player (sub_14032D300).
const MOST_LANES_IN: usize = 16;
const MOST_EXITS: usize = 32;
/// A lane has a bit for each.
const MOST_PHASES: usize = 16;
const MOST_SIGNALS: usize = 64;
const MOST_LANES: u8 = 8;
const LONGEST_PHASE: f32 = 300.0;
const LONGEST_WAY: f32 = 500.0;
const LAST_TILE: u16 = 4799;

/// Tile and number in it.
type Node = [u16; 2];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// The pack with the roads.
    pack: String,
    junctions: Vec<Junction>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Junction {
    node: Node,
    lanes: Vec<LaneIn>,
    phases: Vec<Phase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaneIn {
    node: Node,
    lane: u8,
    /// A bit for each phase in which it has green.
    green: u16,
    exits: Vec<Exit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exit {
    node: Node,
    lane: u8,
    /// Metres from the one node to the other.
    length: f32,
    /// How the way bends at its start and end.
    bend: [f32; 2],
    on_red: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Phase {
    seconds: f32,
    /// The id of a placed traffic light, and which of its heads.
    signals: Vec<(u64, u8)>,
}

/// The game's list types: room, count, first.
#[repr(C)]
struct GameArray<T> {
    room: u32,
    count: u32,
    first: *const T,
}

#[repr(C)]
struct GameJunction {
    node: Node,
    lanes: GameArray<GameLane>,
    unused: GameArray<u8>,
    phases: GameArray<GamePhase>,
    unknown: i32,
    unknown_flag: u8,
    unknown_number: u32,
    unused_too: GameArray<u8>,
}

#[repr(C)]
struct GameLane {
    unknown: u64,
    exits: GameArray<GameExit>,
    node: Node,
    stop_line: f32,
    made_later: [u32; 9],
    green: u16,
    lane: u8,
    flags: [u8; 2],
}

#[repr(C)]
struct GameExit {
    made_later: [u64; 15],
    node: Node,
    /// Both at the largest number: the bends count.
    distances: [f32; 2],
    bend: [f32; 2],
    length: f32,
    corners: [[f32; 3]; 2],
    lane: u8,
    on_red: bool,
    unknown: u8,
    open: bool,
}

#[repr(C)]
struct GamePhase {
    seconds: f32,
    signals: GameArray<GameSignal>,
}

#[repr(C)]
struct GameSignal {
    id: u64,
    head: u8,
}

/// The list as the game has it: address and count. It stays for good.
static LIST: OnceLock<(usize, u32)> = OnceLock::new();
/// The pack with the roads: without it there are no junctions.
static PACK: OnceLock<String> = OnceLock::new();

fn for_good<T>(items: Vec<T>) -> GameArray<T> {
    let count = items.len() as u32;
    GameArray { room: count, count, first: Box::leak(items.into_boxed_slice()).as_ptr() }
}

fn nothing<T>() -> GameArray<T> {
    GameArray { room: 0, count: 0, first: std::ptr::null() }
}

fn is_new_node([tile, _]: Node) -> bool {
    u32::from(tile) > roads::LAST_STOCK_TILE && tile <= LAST_TILE
}

fn is_good_exit(exit: &Exit) -> bool {
    is_new_node(exit.node) && exit.lane < MOST_LANES && (0.0..=LONGEST_WAY).contains(&exit.length) && exit.bend.iter().all(|bend| (0.0..=1.0).contains(bend))
}

fn is_good_lane(lane: &LaneIn, phases: usize) -> bool {
    let possible = (1..=MOST_EXITS).contains(&lane.exits.len()) && lane.lane < MOST_LANES && u32::from(lane.green) < 1 << phases;
    possible && is_new_node(lane.node) && lane.exits.iter().all(is_good_exit)
}

fn is_good_phase(phase: &Phase) -> bool {
    (1.0..=LONGEST_PHASE).contains(&phase.seconds) && phase.signals.len() <= MOST_SIGNALS
}

fn is_good(junction: &Junction) -> bool {
    let phases = junction.phases.len();
    let possible = is_new_node(junction.node) && (1..=MOST_PHASES).contains(&phases) && (1..=MOST_LANES_IN).contains(&junction.lanes.len());
    possible && junction.lanes.iter().all(|lane| is_good_lane(lane, phases)) && junction.phases.iter().all(is_good_phase)
}

fn parse(text: &str) -> Result<File, String> {
    let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
    interior::check_pack_name(&file.pack)?;
    if file.junctions.len() > MOST_JUNCTIONS {
        return Err("too many junctions".into());
    }
    match file.junctions.iter().find(|junction| !is_good(junction)) {
        Some(junction) => Err(format!("the junction at node {:?} has a value that cannot be", junction.node)),
        None => Ok(file),
    }
}

/// The mod's file of junctions; None without one.
pub fn read(mod_dir: &str) -> Result<Option<File>, String> {
    let path = Path::new(mod_dir).join(FILE);
    if !path.exists() {
        return Ok(None);
    }
    interior::read_text(&path).and_then(|text| parse(&text)).map(Some).map_err(|error| format!("{}: {error}", path.display()))
}

fn game_exit(exit: Exit) -> GameExit {
    GameExit {
        made_later: [0; 15],
        node: exit.node,
        distances: [f32::MAX; 2],
        bend: exit.bend,
        length: exit.length,
        corners: [[0.0; 3]; 2],
        lane: exit.lane,
        on_red: exit.on_red,
        unknown: 0,
        open: true,
    }
}

fn game_lane(lane: LaneIn) -> GameLane {
    GameLane {
        unknown: 0,
        exits: for_good(lane.exits.into_iter().map(game_exit).collect()),
        node: lane.node,
        stop_line: 0.0,
        made_later: [0; 9],
        green: lane.green,
        lane: lane.lane,
        flags: [0; 2],
    }
}

fn game_phase(phase: Phase) -> GamePhase {
    let signals = phase.signals.into_iter().map(|(id, head)| GameSignal { id, head }).collect();
    GamePhase { seconds: phase.seconds, signals: for_good(signals) }
}

fn game_junction(junction: Junction) -> GameJunction {
    GameJunction {
        node: junction.node,
        lanes: for_good(junction.lanes.into_iter().map(game_lane).collect()),
        unused: nothing(),
        phases: for_good(junction.phases.into_iter().map(game_phase).collect()),
        unknown: -1,
        unknown_flag: 0,
        unknown_number: 0,
        unused_too: nothing(),
    }
}

/// Keeps the file's junctions, for when the game reads its own.
pub fn keep(file: File) {
    let list = for_good(file.junctions.into_iter().map(game_junction).collect());
    let _ = PACK.set(file.pack);
    let _ = LIST.set((list.first as usize, list.count));
}

/// Runs after the game copied its list, or found it not loaded yet; on its own thread.
pub unsafe extern "C" fn add(_user: usize, regs: *mut Regs) {
    let (Some(host), Some(&(first, count))) = (HOST.get(), LIST.get()) else { return };
    // SAFETY: the hook passes the registers after the call; al is what it returned.
    let copied = unsafe { (*regs).rax as u8 } != 0;
    if !copied || !PACK.get().is_some_and(|pack| crate::is_added(pack)) {
        return;
    }
    let base = host.title_base();
    // SAFETY: the function said that the list is loaded.
    let Some(list) = (unsafe { files::loaded(base, LIST_NAME) }) else {
        host.log(LogLevel::Warn, "junctions: the game's own list was not found, so there are none for the pack");
        return;
    };
    let list = list as *mut GameList;
    // SAFETY: the signature of the title function at this address in 1.0.2.1. It copies all that the list points to, and only this thread
    // reads the list, so it can show ours meanwhile.
    unsafe {
        let copy: Copy = std::mem::transmute(base + COPY);
        let stock = ((*list).count, (*list).first);
        ((*list).count, (*list).first) = (count, first);
        copy();
        ((*list).count, (*list).first) = stock;
        host.log(LogLevel::Info, &format!("junctions: {count} with traffic lights beside the game's {}", stock.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE_TEXT: &str = r#"{"pack": "land", "junctions": [{"node": [4051, 7], "lanes": [{"node": [4051, 8], "lane": 0, "green": 1,
        "exits": [{"node": [4051, 9], "lane": 0, "length": 21.5, "bend": [0.25, 0.25], "on_red": true}]}],
        "phases": [{"seconds": 16.0, "signals": [[7768321000123, 1]]}]}]}"#;

    #[test]
    fn everything_is_as_large_as_the_games_and_where_it_has_it() {
        assert_eq!(size_of::<GameJunction>(), 88);
        assert_eq!(size_of::<GameLane>(), 80);
        assert_eq!(size_of::<GameExit>(), 176);
        assert_eq!(size_of::<GamePhase>(), 24);
        assert_eq!(size_of::<GameSignal>(), 16);
        assert_eq!([std::mem::offset_of!(GameJunction, lanes), std::mem::offset_of!(GameJunction, phases), std::mem::offset_of!(GameJunction, unknown)], [8, 40, 56]);
        assert_eq!([std::mem::offset_of!(GameLane, exits), std::mem::offset_of!(GameLane, node), std::mem::offset_of!(GameLane, green)], [8, 24, 68]);
        assert_eq!([std::mem::offset_of!(GameExit, node), std::mem::offset_of!(GameExit, length), std::mem::offset_of!(GameExit, lane)], [120, 140, 168]);
    }

    #[test]
    fn a_junction_has_what_the_file_says() {
        let junction = game_junction(parse(FILE_TEXT).unwrap().junctions.remove(0));
        // SAFETY: the lists that were just made, which stay for good.
        let (lane, phase) = unsafe { (&*junction.lanes.first, &*junction.phases.first) };
        let (exit, signal) = unsafe { (&*lane.exits.first, &*phase.signals.first) };
        assert_eq!((junction.lanes.count, lane.exits.count, junction.phases.count, phase.signals.count), (1, 1, 1, 1));
        assert_eq!((junction.node, lane.node, exit.node), ([4051, 7], [4051, 8], [4051, 9]));
        assert_eq!((phase.seconds, signal.id, signal.head, exit.on_red), (16.0, 7_768_321_000_123, 1, true));
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        let wrong = [("land", "../land"), ("[4051, 7]", "[2368, 7]"), ("[4051, 9]", "[9999, 9]"), ("\"green\": 1", "\"green\": 2"), ("16.0", "1e99"), ("16.0", "0"), ("21.5", "-1"), ("\"lane\": 0", "\"lane\": 9"), ("{", "")];
        for (from, to) in wrong {
            assert!(parse(&FILE_TEXT.replacen(from, to, 1)).is_err(), "{to}");
        }
    }
}
