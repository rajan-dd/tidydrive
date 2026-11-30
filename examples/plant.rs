//! Plants the test tree in an empty folder, to try the program by hand:
//! cargo run --example plant -- /some/empty/folder
//! With "traps" after the folder, also version history and program data to leave alone.
#[path = "../tests/common/mod.rs"]
mod common;

fn main() {
    let to = std::env::args().nth(1).expect("name an empty folder");
    let place = common::Place::new();
    common::plant(&place);
    if std::env::args().nth(2).as_deref() == Some("traps") {
        common::plant_traps(&place);
    }
    std::fs::rename(place.root(), to)
        .expect("the folder must be empty and on the same disk as /tmp");
}
