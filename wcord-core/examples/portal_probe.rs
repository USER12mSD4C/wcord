//! Opens the desktop portal screen picker and prints the chosen stream.
//!
//! Run it from a terminal on the session you want to share: the compositor
//! shows its picker, and after you choose a screen the PipeWire node and
//! size are printed.

fn main() {
    match wcord_core::portal::open_screen_cast() {
        Ok(cast) => println!(
            "PICKED node={} size={}x{} fd={}",
            cast.node_id,
            cast.width,
            cast.height,
            cast.fd()
        ),
        Err(error) => println!("PORTAL-ERROR {error}"),
    }
}
