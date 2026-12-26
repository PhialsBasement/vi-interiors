//! Puts a pack's roads in the game's graph of all junctions. The file `graph.json` in the mod's folder, made by vi-vicecity's plan_graph.py, has them.
//!
//! The police, and every other driver with a goal, find their way in this graph; on roads that are not in it they stand where they appeared. It is
//! two files: the nodes, each with its first link, and the links. sub_1435EA090 takes both when they are loaded, and makes a table of the nodes by
//! their address. Right before that they get longer lists: the game's own, then ours. The game's last two nodes and eight links are not roads
//! but the start and end of the way that is looked for, and it finds them by counting from the end: so they stay last.

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use pengvin_mod::LogLevel;
use pengvin_mod::hooks::Regs;
use serde::Deserialize;

use crate::files::{self, GameList};
use crate::{HOST, interior, roads};

/// The only call of the function that takes the files. Its argument is the game's manager of roads.
pub const TAKE_CALL: usize = 0x2E1_CFBB;
pub const TAKE: usize = 0x35E_A090;

/// Fields of the manager: the graph once it is taken, the size of its table in chunks of 16, the names of the two files.
const TAKEN: usize = 46320;
const TABLE_CHUNKS: usize = 46336;
const NODES_NAME: usize = 1_253_156;
const LINKS_NAME: usize = 1_253_160;
/// Of 100 chunks, as the game counts it.
const NODES_IN_100_CHUNKS: u64 = 1392;

const FILE: &str = "graph.json";
const STOCK_NODES: u32 = 63_808;
const STOCK_LINKS: u32 = 145_518;
/// The number that the game uses for "none".
const NO_NODE: usize = 65_000;
const WAY_NODES: usize = 2;
const WAY_LINKS: usize = 8;
const MOST_LINKS_OF_NODE: usize = 15;
const NODE_BYTES: usize = 52;
const LAST_TILE: u16 = 4799;

/// Fields of a node: three floats, flags, its address, how many links it has.
const POSITION: std::ops::Range<usize> = 0..12;
const FLAGS: std::ops::Range<usize> = 12..20;
const ADDRESS: std::ops::Range<usize> = 20..24;
const LINK_COUNT: usize = 44;
/// The flag of the nodes that are in the graph; there they do not have it.
const KEY: u64 = 0x100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// The pack with the roads.
    pack: String,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    /// The node as its tile has it, in hexadecimal.
    record: String,
    links: Vec<Link>,
}

/// To which node of the file, metres, lanes back, lanes there, rank, exits, flags, number of the road.
#[derive(Deserialize)]
struct Link(u16, u16, u8, u8, u8, u16, u32, u16);

#[derive(Clone, Copy)]
#[repr(C, align(4))]
struct GameNode {
    node: [u8; NODE_BYTES],
    address: [u8; 4],
    first_link: u32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct GameLink {
    /// Always 0, then the number of the node in the graph.
    to: [u16; 2],
    length: u16,
    lanes_back: u8,
    lanes_there: u8,
    rank: u8,
    exits: u16,
    flags: u32,
    road: u16,
}

static OURS: OnceLock<(String, Vec<GameNode>, Vec<GameLink>)> = OnceLock::new();
/// The longer lists, made once: addresses and counts; None if ours do not fit. The game keeps using them.
static LONGER: OnceLock<Option<[(usize, u32); 2]>> = OnceLock::new();
static IS_IN_PLACE: AtomicBool = AtomicBool::new(false);

/// Whether the game's graph has the pack's roads.
pub fn is_in_place() -> bool {
    IS_IN_PLACE.load(Ordering::Relaxed)
}

fn bytes_of(record: &str) -> Option<[u8; NODE_BYTES]> {
    if record.len() != 2 * NODE_BYTES || !record.is_ascii() {
        return None;
    }
    let mut bytes = [0; NODE_BYTES];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&record[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}

fn is_good_node(node: &[u8; NODE_BYTES], links: usize) -> bool {
    let is_place = node[POSITION].chunks(4).all(|v| f32::from_le_bytes(v.try_into().unwrap()).is_finite());
    let tile = u16::from_le_bytes([node[ADDRESS.start], node[ADDRESS.start + 1]]);
    let is_ours = u32::from(tile) > roads::LAST_STOCK_TILE && tile <= LAST_TILE;
    is_place && is_ours && (1..=MOST_LINKS_OF_NODE).contains(&links) && usize::from(node[LINK_COUNT]) == links
}

/// Our nodes and links; their numbers begin at 0 until they are put behind the game's.
fn converted(file: File) -> Result<(String, Vec<GameNode>, Vec<GameLink>), String> {
    interior::check_pack_name(&file.pack)?;
    let count = file.nodes.len();
    if count == 0 || count + STOCK_NODES as usize > NO_NODE {
        return Err(format!("{count} nodes: the game has room for {}", NO_NODE - STOCK_NODES as usize));
    }
    let (mut nodes, mut links) = (Vec::with_capacity(count), Vec::new());
    for (i, node) in file.nodes.into_iter().enumerate() {
        let record = bytes_of(&node.record).filter(|bytes| is_good_node(bytes, node.links.len()));
        let (Some(record), true) = (record, node.links.iter().all(|link| usize::from(link.0) < count)) else {
            return Err(format!("node {i} has a value that cannot be"));
        };
        nodes.push(GameNode { node: record, address: record[ADDRESS].try_into().unwrap(), first_link: links.len() as u32 });
        links.extend(node.links.into_iter().map(|Link(to, length, lanes_back, lanes_there, rank, exits, flags, road)| GameLink {
            to: [0, to], length, lanes_back, lanes_there, rank, exits, flags, road,
        }));
    }
    Ok((file.pack, nodes, links))
}

/// Keeps the mod's file of the graph, if there is one.
pub fn read(mod_dir: &str) -> Result<(), String> {
    let path = Path::new(mod_dir).join(FILE);
    if !path.exists() {
        return Ok(());
    }
    let ours = interior::read_text(&path)
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
        .and_then(converted)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let _ = OURS.set(ours);
    Ok(())
}

/// A node with its number in the graph instead of its address.
fn numbered(mut node: GameNode, number: usize, links_before: usize) -> GameNode {
    let flags = u64::from_le_bytes(node.node[FLAGS].try_into().unwrap()) & !KEY;
    node.node[FLAGS].copy_from_slice(&flags.to_le_bytes());
    node.node[ADDRESS].copy_from_slice(&[[0, 0], (number as u16).to_le_bytes()].concat());
    node.first_link += links_before as u32;
    node
}

fn longer_nodes(stock: &[GameNode], ours: &[GameNode], stock_links: usize, our_links: usize) -> Vec<GameNode> {
    let (roads, way) = stock.split_at(stock.len() - WAY_NODES);
    let mut nodes = roads.to_vec();
    for &node in ours {
        nodes.push(numbered(node, nodes.len(), stock_links - WAY_LINKS));
    }
    for &node in way {
        nodes.push(numbered(node, nodes.len(), our_links));
    }
    nodes
}

fn longer_links(stock: &[GameLink], ours: &[GameLink], nodes_before: usize) -> Vec<GameLink> {
    let (roads, way) = stock.split_at(stock.len() - WAY_LINKS);
    let moved = ours.iter().map(|link| GameLink { to: [0, link.to[1] + nodes_before as u16], ..*link });
    roads.iter().copied().chain(moved).chain(way.iter().copied()).collect()
}

/// Whether each node's links begin where those of the one before end, and all lead to a node.
fn fits(nodes: &[GameNode], links: &[GameLink]) -> bool {
    let (mut next, node_count) = (0, nodes.len());
    for node in nodes {
        if node.first_link != next {
            return false;
        }
        next += u32::from(node.node[LINK_COUNT]);
    }
    let roads = links.len().saturating_sub(WAY_LINKS);
    next as usize <= links.len() && links[..roads].iter().all(|link| link.to[0] == 0 && usize::from(link.to[1]) < node_count - WAY_NODES)
}

fn for_good<T>(items: Vec<T>) -> (usize, u32) {
    let count = items.len() as u32;
    (Box::leak(items.into_boxed_slice()).as_ptr() as usize, count)
}

/// Runs before the game takes the two files, on the thread that does.
pub unsafe extern "C" fn extend(_user: usize, regs: *mut Regs) {
    let (Some(host), Some((pack, our_nodes, our_links))) = (HOST.get(), OURS.get()) else { return };
    // SAFETY: the hook passes the registers of the call.
    let manager = unsafe { (*regs).rcx } as usize;
    // SAFETY (both): fields of the manager, as the hooked function reads them.
    let word = |at: usize| unsafe { *((manager + at) as *const u32) };
    let is_taken = unsafe { *((manager + TAKEN) as *const u64) } != 0;
    if is_taken || !crate::is_added(pack) {
        return;
    }
    // SAFETY: the game looks the same files up right after this.
    let found = unsafe { [NODES_NAME, LINKS_NAME].map(|name| files::loaded(host.title_base(), word(name))) };
    let [Some(nodes), Some(links)] = found else { return };
    let (nodes, links) = (nodes as *mut GameList, links as *mut GameList);
    // SAFETY: both files begin with a list. They are the game's, or have had ours since an earlier start of the story.
    unsafe {
        if ((*nodes).count, (*links).count) == (STOCK_NODES, STOCK_LINKS) {
            let longer = LONGER.get_or_init(|| {
                let stock_nodes = std::slice::from_raw_parts((*nodes).first as *const GameNode, STOCK_NODES as usize);
                let stock_links = std::slice::from_raw_parts((*links).first as *const GameLink, STOCK_LINKS as usize);
                let all_nodes = longer_nodes(stock_nodes, our_nodes, stock_links.len(), our_links.len());
                let all_links = longer_links(stock_links, our_links, stock_nodes.len() - WAY_NODES);
                fits(&all_nodes, &all_links).then(|| [for_good(all_nodes), for_good(all_links)])
            });
            let Some(longer) = longer else {
                host.log(LogLevel::Warn, "graph: the pack's roads do not fit behind the game's");
                return;
            };
            if u64::from(longer[0].1) > NODES_IN_100_CHUNKS * u64::from(word(TABLE_CHUNKS)) / 100 {
                host.log(LogLevel::Warn, "graph: the game's table has no room for the pack's roads");
                return;
            }
            for (list, (first, count)) in [nodes, links].into_iter().zip(*longer) {
                (*list).room = count;
                (*list).count = count;
                (*list).first = first;
            }
        }
        let is_ours = LONGER.get().copied().flatten().is_some_and(|longer| (*nodes).first == longer[0].0 && (*links).first == longer[1].0);
        IS_IN_PLACE.store(is_ours, Ordering::Relaxed);
        let text = if is_ours { "in the game's, behind its own" } else { "NOT added: the game's graph is not the known one" };
        host.log(LogLevel::Info, &format!("graph: {} nodes and {} links {text}", our_nodes.len(), our_links.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_ADDRESS: [u8; 4] = [0xD3, 0x0F, 7, 0];

    fn node(address: [u8; 4], links: u8, first_link: u32) -> GameNode {
        let mut node = [0; NODE_BYTES];
        node[ADDRESS].copy_from_slice(&address);
        node[FLAGS].copy_from_slice(&0x110_u64.to_le_bytes());
        node[LINK_COUNT] = links;
        GameNode { node, address, first_link }
    }

    fn link(to: u16) -> GameLink {
        GameLink { to: [0, to], length: 10, lanes_back: 1, lanes_there: 1, rank: 0, exits: 0xFFFF, flags: 0, road: 3 }
    }

    fn file_text() -> String {
        let record = |address| node(address, 1, 0).node.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let (a, b) = (record(FIRST_ADDRESS), record([0xD3, 0x0F, 8, 0]));
        format!(r#"{{"pack": "land", "nodes": [{{"record": "{a}", "links": [[1, 10, 1, 1, 0, 65535, 0, 3]]}}, {{"record": "{b}", "links": [[0, 10, 1, 1, 0, 65535, 0, 3]]}}]}}"#)
    }

    #[test]
    fn everything_is_as_large_as_the_games() {
        assert_eq!((size_of::<GameNode>(), size_of::<GameLink>(), size_of::<GameList>()), (60, 20, 16));
        assert_eq!([std::mem::offset_of!(GameLink, exits), std::mem::offset_of!(GameLink, flags), std::mem::offset_of!(GameLink, road)], [10, 12, 16]);
    }

    #[test]
    fn ours_stand_between_the_games_roads_and_the_way() {
        // Three roads of the game's with a link each, the way's two nodes with two links each, and four links more.
        let stock_nodes = [node([1, 0, 0, 0], 1, 0), node([1, 0, 1, 0], 1, 1), node([1, 0, 2, 0], 1, 2), node([255; 4], 2, 3), node([255; 4], 2, 5)];
        let stock_links = [vec![link(1), link(2), link(0)], vec![link(0); WAY_LINKS]].concat();
        let (_, our_nodes, our_links) = converted(serde_json::from_str(&file_text()).unwrap()).unwrap();
        let nodes = longer_nodes(&stock_nodes, &our_nodes, stock_links.len(), our_links.len());
        let links = longer_links(&stock_links, &our_links, stock_nodes.len() - WAY_NODES);
        assert_eq!(nodes.iter().map(|n| n.first_link).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 7]);
        assert_eq!(nodes.iter().map(|n| n.node[ADDRESS.start + 2]).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!((nodes[3].address, nodes[5].address), (FIRST_ADDRESS, [255; 4]));
        assert_eq!(nodes[3].node[FLAGS], 0x10_u64.to_le_bytes());
        assert_eq!(links.iter().map(|l| l.to[1]).collect::<Vec<_>>(), [1, 2, 0, 4, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(fits(&nodes, &links) && !fits(&nodes[1..], &links));
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        let wrong = [("land", "../land"), ("[[1, ", "[[2, "), ("d30f0700", "40090700"), ("\"links\": [[1, 10, 1, 1, 0, 65535, 0, 3]]", "\"links\": []"), ("d30f", "zz0f"), ("d30f", "d3")];
        for (from, to) in wrong {
            let text = file_text().replacen(from, to, 1);
            assert!(text != file_text() && serde_json::from_str(&text).map_err(|e| e.to_string()).and_then(converted).is_err(), "{to}");
        }
    }
}
