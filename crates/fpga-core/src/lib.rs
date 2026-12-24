//! Motor puro y determinista de **fpga-studio** (sin red ni E/S).
//!
//! Flujo: `verilog` → [`design::Design`] → `synth` → [`logic::LogicDesign`] → [`techmap`] →
//! [`netlist::Netlist`] → `pnr` → `sta` → `sim`.

pub mod bits;
pub mod design;
pub mod error;
pub mod logic;
pub mod netlist;
pub mod techmap;
