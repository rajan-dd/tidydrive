//! Plants the test tree in an empty folder, to try the program by hand:
//! cargo run --example plant -- /some/empty/folder
#[path = "../tests/common/mod.rs"]
mod common;

fn main() {
    let to = std::env::args().nth(1).expect("name an empty folder");
    let place = common::Place::new();
    common::plant(&place);
    std::fs::rename(place.root(), to)
        .expect("the folder must be empty and on the same disk as /tmp");
}
