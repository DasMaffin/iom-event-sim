//! Event simulator, compiled to WebAssembly and run in the user's browser.
//!
//! The page passes the player's setup as JSON (`{ "upgrades": { "<id>": level, ... } }`).
//! The simulation itself is not written yet; `simulate` only validates and echoes the setup.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

#[derive(Deserialize)]
pub struct Setup {
    #[serde(default)]
    pub upgrades: BTreeMap<String, u32>,
}

#[derive(Serialize)]
pub struct Report {
    pub upgrades_set: usize,
    pub total_levels: u64,
}

pub fn run(setup: &Setup) -> Report {
    Report {
        upgrades_set: setup.upgrades.values().filter(|&&l| l > 0).count(),
        total_levels: setup.upgrades.values().map(|&l| l as u64).sum(),
    }
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[wasm_bindgen]
pub fn simulate(setup_json: &str) -> Result<String, JsError> {
    let setup: Setup = serde_json::from_str(setup_json)?;
    Ok(serde_json::to_string(&run(&setup))?)
}
