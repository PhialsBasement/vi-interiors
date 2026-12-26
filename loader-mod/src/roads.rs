//! Lets cars drive on roads that a pack adds.
//!
//! The game has a graph of all of Leonida's junctions. A car far away looks up its road there, to see how busy it is (sub_1435EDAA0). For a
//! junction that is not in the graph the game reads past its end and crashes (0x1435EE396). It answers "no such road" for a tile that cannot
//! be, and the car then drives on: so that is what it gets for tiles that are not Leonida's.

use pengvin_mod::hooks::Regs;

use crate::graph;

/// The only call of the lookup. Its second argument is the number of the road's tile.
pub const FIND_ROAD_CALL: usize = 0x39_4258;
pub const FIND_ROAD: usize = 0x35E_DAA0;

/// Tiles of 512 m, 60 to a row from west to east, the rows from south to north. This is the last with roads of the game's own.
pub const LAST_STOCK_TILE: u32 = 3625;
/// A tile that cannot be: there are 4,800.
const NO_TILE: u32 = 0xFFFF;

fn tile_in_graph(tile: u32) -> u32 {
    if tile > LAST_STOCK_TILE { NO_TILE } else { tile }
}

/// Runs before the lookup. With the pack's roads in the graph there is nothing to hide.
pub unsafe extern "C" fn hide_new_tiles(_user: usize, regs: *mut Regs) {
    if graph::is_in_place() {
        return;
    }
    // SAFETY: the hook passes the registers of the call, and takes them back.
    let regs = unsafe { &mut *regs };
    regs.rdx = u64::from(tile_in_graph(regs.rdx as u32));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_road_of_leonida_is_looked_up_as_before() {
        const SOUTH_BEACH_TILE: u32 = 2368;
        assert_eq!(tile_in_graph(SOUTH_BEACH_TILE), SOUTH_BEACH_TILE);
        assert_eq!(tile_in_graph(LAST_STOCK_TILE), LAST_STOCK_TILE);
    }

    #[test]
    fn a_road_of_vice_city_is_no_road_to_the_graph() {
        const FIRST_AND_LAST_TILE: [u32; 2] = [3988, 4412];
        assert_eq!(FIRST_AND_LAST_TILE.map(tile_in_graph), [NO_TILE; 2]);
    }
}
