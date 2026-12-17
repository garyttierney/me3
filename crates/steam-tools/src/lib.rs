use std::fs;

pub mod app_info;
pub mod binary_vdf;
mod string_table;

pub fn is_on_steam_deck() -> bool {
    let vendor = fs::read_to_string("/sys/devices/virtual/dmi/id/board_vendor");
    if !matches!(vendor.as_deref(), Ok("Valve")) {
        return false;
    }

    // Valve LCD or OLED Steam Deck.
    let name = fs::read_to_string("/sys/devices/virtual/dmi/id/board_name");
    matches!(name.as_deref(), Ok("Jupiter") | Ok("Galileo"))
}
