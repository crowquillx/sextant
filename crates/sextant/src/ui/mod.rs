//! Views. Each overlay has its own state type and a plain `fn view(&State, &mut Cx<State>) -> El`.

pub mod grid;
pub mod hud;
pub mod model;
pub mod icons;
pub mod panel;
pub mod panel_compare;
pub mod panel_craft;
pub mod panel_extra;
pub mod panel_log;
pub mod panel_query;
pub mod panel_stash;
pub mod panel_tools;
pub mod pointer;
pub mod preview;
pub mod settings;
pub mod shell;
pub mod theme;
pub mod trades;
pub mod tree;

#[cfg(test)]
mod bench;
