//! Spin fixture: see Cargo.toml.

use mydia_plugin_sdk::types::Event;

#[mydia_plugin_sdk::plugin]
fn on_event(_evt: Event) -> Result<String, String> {
    let mut n = 1u64;
    loop {
        n = std::hint::black_box(n.wrapping_mul(3));
    }
}
