//! Provider invocation (attempt) status (PRD 04 §3.7, §7).

use super::state_machine;

state_machine! {
    /// Status of one [`ProviderInvocation`](crate::entities::ProviderInvocation)
    /// attempt. The states follow the observable phases of a model request;
    /// every phase has a dedicated event (`provider.invocation.started`,
    /// `provider.request.prepared`, `provider.request.sent`,
    /// `provider.first_token`, then one terminal event).
    ///
    /// A failed attempt is never revived: a retry is a *new* invocation record
    /// with `attempt + 1` and `original_invocation_id` set.
    pub enum ProviderInvocationStatus ("provider_invocation_status", initial = Started) {
        /// Attempt registered; request not yet built.
        Started = "started" => [Prepared, Failed, Cancelled],
        /// Request built (normalized request captured per capture policy).
        Prepared = "prepared" => [Sent, Failed, Cancelled],
        /// Request handed to the transport.
        Sent = "sent" => [Streaming, Completed, Failed, Cancelled],
        /// First token received; response is streaming.
        Streaming = "streaming" => [Completed, Failed, Cancelled],
        /// Response complete. Terminal.
        Completed = "completed" => [],
        /// Failed (transport, provider, timeout, ...). Terminal.
        Failed = "failed" => [],
        /// Cancelled by the caller. Terminal.
        Cancelled = "cancelled" => []
    }
}

#[cfg(test)]
mod tests {
    use super::ProviderInvocationStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<ProviderInvocationStatus>(&[
            (Started, Prepared),
            (Started, Failed),
            (Started, Cancelled),
            (Prepared, Sent),
            (Prepared, Failed),
            (Prepared, Cancelled),
            (Sent, Streaming),
            (Sent, Completed),
            (Sent, Failed),
            (Sent, Cancelled),
            (Streaming, Completed),
            (Streaming, Failed),
            (Streaming, Cancelled),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ProviderInvocationStatus>();
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ProviderInvocationStatus>(&w);
        }
    }
}
