//! Hacivat's widgets, keymap data and UI text provider. Reaches GPUI only through
//! `hacivat_ui_core::gpui_surface`; never depends on `crates/core` (§5.1).

pub mod accesskey;
pub mod actions;
pub mod button;
pub mod capsule;
pub mod checkbox;
pub mod choice_list;
pub mod dialog;
pub mod disclosure;
pub mod explain;
// ## m4-t33d-fr1 (ruling R-T33d-5): a focused control that stops being drawn hands the focus on.
pub mod focus_home;
// ## m4b-demofix-9 (F28): a region that sees the keyboard focus inside it (the shell's panes).
pub mod focus_scope;
// ## m2b-t24-shots (fix round 1, I2): scroll containers that follow the focus.
pub mod follow;
pub mod form;
// ## m4b-refresh-fix: the next frame asked for from inside a frame.
pub mod frame;
// ## m3a-f2-visual: a row of cells that gives way whole (the status bar, NOTES rule 7).
pub mod give_way;
pub mod icon;
pub mod input;
pub mod keymaps;
pub mod l10n;
pub mod menu;
// ## m3c-t41-chrome
pub mod metrics;
pub mod notice;
pub mod palette;
pub mod panes;
pub mod popover;
pub mod segmented;
pub mod select;
// ## m4b-demofix-7 (F23, R-DF-8): surfaces that settle where they were drawn.
pub mod settle;
pub mod statusbar;
pub mod step_trail;
// ## m4b-demofix-2 (F12, R-DF-2): the hover reveal of a shortened tab's title.
pub mod tab_reveal;
pub mod text;
pub mod titlebar;
pub mod toast;
// ## m3a-t01b-seams: the Overflow Rule toolbar (Task 21).
pub mod toolbar;
// ## m4-t01b-seams: the virtualized tree (Task 8 filled it; m4-t08 named exception: this line).
pub mod tree;
