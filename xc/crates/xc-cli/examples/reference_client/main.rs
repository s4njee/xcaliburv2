//! The reference client: what a file manager does with archives, without the windows.
//!
//! It follows `docs/integration.md`, which links to each part of `client.rs`. It reads steps from
//! standard input, one JSON object in a line, and prints what an application would show:
//!
//! ```sh
//! echo '{"do":"open","archive":"a.zip"} {"do":"list","folder":""}' |
//!     cargo run -p xc-cli --example reference_client
//! ```
//!
//! With the path of `xc` as its argument, jobs run in worker processes.

mod client;

use client::{Client, Preferences, Step};
use serde_json::Deserializer;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let preferences = Preferences {
        worker: std::env::args_os().nth(1).map(Into::into),
        ..Preferences::default()
    };
    let mut client = Client::new(preferences, |shown| println!("{shown}"));
    for step in Deserializer::from_reader(std::io::stdin().lock()).into_iter::<Step>() {
        client.step(step?);
    }
    Ok(())
}
