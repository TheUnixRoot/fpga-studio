//! Motor puro y determinista de **fpga-studio** (sin red ni E/S).
//!
//! Flujo: [`verilog`] → [`design::Design`] → [`synth`] → [`logic::LogicDesign`] → [`techmap`] →
//! [`netlist::Netlist`] → [`pnr`] → [`sta`] → [`sim`]. [`yosys`] entra directamente en `LogicDesign`.
//! [`flow`] encadena las etapas y [`workbench`] junta el diseño compilado con la placa virtual.

pub mod bits;
pub mod board;
pub mod design;
pub mod device;
pub mod error;
pub mod examples;
pub mod flow;
pub mod grader;
pub mod logic;
pub mod netlist;
pub mod pnr;
pub mod sim;
pub mod softcore_asm;
pub mod sta;
pub mod synth;
pub mod techmap;
pub mod verilog;
pub mod workbench;
pub mod yosys;
