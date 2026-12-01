//! Explicit state machines.
//!
//! Every lifecycle in the domain is an enum whose legal successors are listed
//! in a **transition table** (the `=> [..]` list next to each variant in the
//! `state_machine!` invocation). There is no implicit "anything goes" path:
//! [`StateMachine::transition`] returns [`TransitionError`] for every pair not
//! in the table, and self-transitions are *not* implicitly allowed (an update
//! that does not change state is not a transition).
//!
//! Transition functions never read the clock; entities that stamp timestamps
//! take `now` as a parameter.
//!
//! The tables are the single source of truth. The Mermaid diagrams in
//! `docs/architecture/session-lifecycle.md` are checked against
//! [`StateMachine::mermaid`] by the `docs_in_sync` integration test.

use std::fmt::Debug;
use std::hash::Hash;

use crate::errors::TransitionError;

mod approval;
mod delegation;
mod execution;
mod item;
mod process;
mod provider_invocation;
mod replay;
mod runtime;
mod session;
mod tool_execution;
mod turn;
mod worker;

pub use approval::ApprovalStatus;
pub use delegation::DelegationStatus;
pub use execution::ExecutionStatus;
pub use item::ItemStatus;
pub use process::ProcessStatus;
pub use provider_invocation::ProviderInvocationStatus;
pub use replay::ReplayStatus;
pub use runtime::{RecoveryState, RuntimeStatus};
pub use session::SessionStatus;
pub use tool_execution::ToolExecutionStatus;
pub use turn::TurnStatus;
pub use worker::WorkerStatus;

/// A finite state machine described by an explicit transition table.
pub trait StateMachine:
    Copy + Eq + Hash + Debug + Variant + serde::Serialize + serde::de::DeserializeOwned + 'static
{
    /// Machine name used in [`TransitionError`] and diagrams.
    const NAME: &'static str;
    /// State a new entity starts in.
    const INITIAL: Self;
    /// Every state, in declaration order.
    const ALL: &'static [Self];

    /// Stable snake_case wire/storage name of the state.
    fn as_str(self) -> &'static str;

    /// States directly reachable from `self` (the transition table row).
    fn allowed_next(self) -> &'static [Self];

    /// Whether `self -> next` is a legal transition.
    fn can_transition_to(self, next: Self) -> bool {
        self.allowed_next().contains(&next)
    }

    /// Validate `self -> next`, returning `next` on success.
    fn transition(self, next: Self) -> Result<Self, TransitionError> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(TransitionError {
                machine: Self::NAME,
                from: self.as_str().to_owned(),
                to: next.as_str().to_owned(),
            })
        }
    }

    /// A state with no outgoing transitions.
    fn is_terminal(self) -> bool {
        self.allowed_next().is_empty()
    }

    /// All `(from, to)` edges of the transition table.
    fn edges() -> Vec<(Self, Self)> {
        Self::ALL
            .iter()
            .flat_map(|&from| from.allowed_next().iter().map(move |&to| (from, to)))
            .collect()
    }

    /// Render the table as a Mermaid `stateDiagram-v2` (without code fences).
    ///
    /// Format: one `[*] --> Initial` line, then one `From --> To` line per
    /// edge in table order, then one `Terminal --> [*]` line per terminal state.
    fn mermaid() -> String {
        let mut out = String::from("stateDiagram-v2\n");
        out.push_str(&format!("    [*] --> {}\n", Self::INITIAL.variant_name()));
        for (from, to) in Self::edges() {
            out.push_str(&format!(
                "    {} --> {}\n",
                from.variant_name(),
                to.variant_name()
            ));
        }
        for s in Self::ALL.iter().filter(|s| s.is_terminal()) {
            out.push_str(&format!("    {} --> [*]\n", s.variant_name()));
        }
        out
    }
}

/// Access to the Rust variant name (used for diagram rendering).
pub trait Variant {
    /// The CamelCase variant identifier.
    fn variant_name(self) -> &'static str;
}

/// Define a state-machine enum together with its transition table.
macro_rules! state_machine {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident ($machine:literal, initial = $initial:ident) {
            $(
                $(#[$vmeta:meta])*
                $variant:ident = $wire:literal => [ $($next:ident),* $(,)? ]
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
            serde::Serialize, serde::Deserialize
        )]
        $vis enum $name {
            $(
                $(#[$vmeta])*
                #[serde(rename = $wire)]
                $variant,
            )+
        }

        impl $crate::state::StateMachine for $name {
            const NAME: &'static str = $machine;
            const INITIAL: Self = Self::$initial;
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }

            fn allowed_next(self) -> &'static [Self] {
                match self {
                    $(Self::$variant => &[$(Self::$next),*],)+
                }
            }
        }

        impl $crate::state::Variant for $name {
            fn variant_name(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant),)+
                }
            }
        }

        impl $name {
            /// Stable snake_case name of the state.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                <Self as $crate::state::StateMachine>::as_str(self)
            }

            /// Whether `self -> next` is a legal transition.
            #[must_use]
            pub fn can_transition_to(self, next: Self) -> bool {
                <Self as $crate::state::StateMachine>::can_transition_to(self, next)
            }

            /// Validate `self -> next`, returning `next` on success.
            pub fn transition(
                self,
                next: Self,
            ) -> Result<Self, $crate::errors::TransitionError> {
                <Self as $crate::state::StateMachine>::transition(self, next)
            }

            /// Whether the state has no outgoing transitions.
            #[must_use]
            pub fn is_terminal(self) -> bool {
                <Self as $crate::state::StateMachine>::is_terminal(self)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(<Self as $crate::state::StateMachine>::as_str(*self))
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::errors::ValidationError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                <Self as $crate::state::StateMachine>::ALL
                    .iter()
                    .copied()
                    .find(|v| <Self as $crate::state::StateMachine>::as_str(*v) == s)
                    .ok_or_else(|| {
                        $crate::errors::ValidationError::new(
                            $machine,
                            format!("unknown state `{s}`"),
                        )
                    })
            }
        }
    };
}
pub(crate) use state_machine;

/// Shared test helpers for state machine tables.
#[cfg(test)]
pub(crate) mod testing {
    use super::StateMachine;
    use proptest::prelude::*;
    use std::collections::HashSet;

    /// Assert the complete valid/invalid matrix: for **every** ordered pair
    /// `(from, to)` in `ALL x ALL`, `transition` succeeds iff the pair is in
    /// `valid`.
    pub fn assert_matrix<M: StateMachine>(valid: &[(M, M)]) {
        let valid: HashSet<(M, M)> = valid.iter().copied().collect();
        for &from in M::ALL {
            for &to in M::ALL {
                let expected = valid.contains(&(from, to));
                assert_eq!(
                    from.can_transition_to(to),
                    expected,
                    "{}: {from:?} -> {to:?} expected valid={expected}",
                    M::NAME
                );
                match from.transition(to) {
                    Ok(next) => {
                        assert!(expected, "{}: {from:?} -> {to:?} unexpectedly ok", M::NAME);
                        assert_eq!(next, to);
                    }
                    Err(e) => {
                        assert!(
                            !expected,
                            "{}: {from:?} -> {to:?} unexpectedly err",
                            M::NAME
                        );
                        assert_eq!(e.machine, M::NAME);
                        assert_eq!(e.from, from.as_str());
                        assert_eq!(e.to, to.as_str());
                    }
                }
            }
        }
        for &(from, to) in &valid {
            assert_ne!(from, to, "{}: self-transition in expectation", M::NAME);
        }
    }

    /// Structural sanity checks that hold for every machine.
    pub fn assert_well_formed<M: StateMachine>() {
        // Unique wire names and variant names.
        let wire: HashSet<_> = M::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(
            wire.len(),
            M::ALL.len(),
            "{}: duplicate wire names",
            M::NAME
        );
        let var: HashSet<_> = M::ALL.iter().map(|s| s.variant_name()).collect();
        assert_eq!(var.len(), M::ALL.len());
        for &s in M::ALL {
            let row = s.allowed_next();
            let uniq: HashSet<_> = row.iter().collect();
            assert_eq!(
                uniq.len(),
                row.len(),
                "{}: duplicate edge from {s:?}",
                M::NAME
            );
            assert!(
                !row.contains(&s),
                "{}: implicit self-loop on {s:?}",
                M::NAME
            );
        }
        // Every state is reachable from INITIAL.
        let mut seen: HashSet<M> = HashSet::new();
        let mut stack = vec![M::INITIAL];
        while let Some(s) = stack.pop() {
            if seen.insert(s) {
                stack.extend(s.allowed_next().iter().copied());
            }
        }
        assert_eq!(seen.len(), M::ALL.len(), "{}: unreachable states", M::NAME);
        // Serde roundtrip and parse of every state.
        for &s in M::ALL {
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, format!("\"{}\"", s.as_str()));
            assert_eq!(serde_json::from_str::<M>(&json).unwrap(), s);
        }
        // Mermaid output mentions every edge.
        let m = M::mermaid();
        assert!(m.starts_with("stateDiagram-v2\n"));
        assert_eq!(
            m.lines().filter(|l| l.contains(" --> ")).count(),
            1 + M::edges().len() + M::ALL.iter().filter(|s| s.is_terminal()).count()
        );
    }

    /// Strategy producing sequences of state indices for random walks.
    pub fn walk_strategy() -> impl Strategy<Value = Vec<usize>> {
        proptest::collection::vec(any::<usize>(), 0..64)
    }

    /// Apply a random walk of attempted transitions. Invariants: the current
    /// state is always valid; failed attempts leave the state unchanged and
    /// correspond exactly to pairs outside the table; terminal states never
    /// move.
    pub fn run_walk<M: StateMachine>(choices: &[usize]) {
        let mut cur = M::INITIAL;
        for &c in choices {
            let target = M::ALL[c % M::ALL.len()];
            let was_terminal = cur.is_terminal();
            match cur.transition(target) {
                Ok(next) => {
                    assert!(!was_terminal, "terminal state {cur:?} moved to {next:?}");
                    assert!(cur.allowed_next().contains(&next));
                    cur = next;
                }
                Err(e) => {
                    assert!(!cur.can_transition_to(target));
                    assert_eq!(e.machine, M::NAME);
                }
            }
            assert!(M::ALL.contains(&cur));
        }
    }
}
