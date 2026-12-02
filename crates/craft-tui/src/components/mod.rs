//! Reusable components (PRD 06 §9).
//!
//! # The component contract
//!
//! A component in this crate is a *model* plus *pure render functions*:
//!
//! * **Inputs and configuration**: everything a render function needs is
//!   passed in (`&Theme`, [`Glyphs`](crate::themes::Glyphs), the data, the
//!   target `Rect`). Components never read global state.
//! * **Local state ownership**: a component model (for example
//!   [`editor::Editor`]) owns only its transient interaction state. It is
//!   stored inside [`UiState`](crate::state::UiState) by whoever uses it, so
//!   it survives navigation.
//! * **Supported actions**: components do not execute anything. Keys reach a
//!   component through its model's methods (for example
//!   [`editor::Editor::handle_key`]); anything with an effect outside the
//!   component is returned to the caller as a typed
//!   [`TuiAction`](crate::actions::TuiAction).
//! * **Focus and keyboard behaviour**: the focused component names a key
//!   scope (`KeyScope::Component("composer")`); bindings live in the central
//!   registry, never in the component.
//! * **Rendering**: `fn(..., frame: &mut Frame, area: Rect)`; no I/O, no
//!   clock, no mutation of shared state; must not panic for any `Rect`,
//!   including zero-sized ones.
//! * **Empty and error states**: every list-like component renders an
//!   explicit empty state ([`widgets::empty_state`]) instead of a blank area.
//! * **Accessibility**: status is always conveyed by text as well as colour,
//!   and every glyph has an ASCII fallback.
//!
//! Components must not depend on screens (dependency rule §2.3.8); an
//! architecture test enforces it.

pub mod ansi;
pub mod diff;
pub mod editor;
pub mod highlight;
pub mod markdown;
pub mod rich;
pub mod text;
pub mod transcript;
pub mod vim;
pub mod widgets;
