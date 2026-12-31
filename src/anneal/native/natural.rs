//! Closed Lean fragments for single-byte calls. The body list follows the
//! unsharded selected entry, its local caller (if any), and the identity.
use super::parse::Natural;

pub(super) fn calls(proof: &str, leaf: usize) -> String {
    let bodies = (0..=leaf)
        .map(|i| format!("Captured.body_{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    proof
        .replace("-- INCLUDE Helper\n", include_str!("scalar/Helper.lean"))
        .replace("-- INCLUDE Direct\n", include_str!("scalar/Direct.lean"))
        .replace("-- INCLUDE Safe\n", include_str!("scalar/Safe.lean"))
        .replace("__BODIES__", &bodies)
        .replace("__LEAF__", &leaf.to_string())
        .replace("__RELAY__", &leaf.saturating_sub(1).to_string())
}

impl Natural {
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Copy => "ghost_bound_u8",
            Self::Call { .. } => "ghost_call_u8",
            Self::Relay { .. } => "ghost_relay_u8",
            Self::Literal { .. } => "ghost_literal_u8",
        }
    }

    pub(super) fn spec(&self, root: &str) -> String {
        let path = |name: &str| {
            root.rsplit_once("::").map_or_else(
                || name.to_owned(),
                |(module, _)| format!("{module}::{name}"),
            )
        };
        let body = match self {
            Self::Copy => include_str!("natural/Copy.lean").to_owned(),
            Self::Call { leaf, delta } | Self::Relay { leaf, delta } => {
                let bound = if matches!(self, Self::Call { .. }) {
                    include_str!("natural/Call.lean")
                } else {
                    include_str!("natural/Relay.lean")
                };
                include_str!("natural/Pair.lean")
                    .replace("-- INCLUDE Bound\n", bound)
                    .replace("__DELTA__", &delta.to_string())
                    .replace("__LEAF__", "1")
                    .replace("__RELAY__", "0")
                    .replace("__CALLEE__", &path(leaf))
            }
            Self::Literal {
                relay,
                leaf,
                value,
                upper,
            } => {
                let pick = u16::from(*value) + 1;
                // Fill numeric parameters before adding either untrusted path.
                let template = include_str!("natural/Literal.lean")
                    .replace("__RELAY_BOUND__", include_str!("natural/Relay.lean").trim())
                    .replace("__LEAF__", "2")
                    .replace("__RELAY__", "1")
                    .replace("__PICK__", &pick.to_string())
                    .replace("__DELTA__", &(upper - pick).to_string())
                    .replace("__UPPER__", &upper.to_string())
                    .replace("__VALUE__", &value.to_string());
                let (left, right) = template.split_once("__MIDDLE__").unwrap();
                format!(
                    "{left}{}{}",
                    path(relay),
                    right.replace("__CALLEE__", &path(leaf))
                )
            }
        };
        include_str!("natural/Spec.lean").replace("-- INCLUDE Contract\n", &body)
    }

    pub(super) fn proof(&self, template: &str) -> String {
        let pair = include_str!("natural/PairVerify.lean");
        let relay = include_str!("natural/RunRelay.lean");
        let relay_verify = include_str!("natural/RelayVerify.lean");
        let (leaf, caller, verification, discharge, delta) = match self {
            Self::Copy => (0, "", include_str!("natural/CopyVerify.lean"), "", 0),
            Self::Call { delta, .. } => (
                1,
                include_str!("scalar/Direct.lean"),
                pair,
                include_str!("natural/CallVerify.lean"),
                *delta,
            ),
            Self::Relay { delta, .. } => (1, relay, pair, relay_verify, *delta),
            Self::Literal { upper, value, .. } => (
                2,
                relay,
                include_str!("natural/LiteralVerify.lean"),
                relay_verify,
                upper - u16::from(*value) - 1,
            ),
        };
        let proof = template
            .replace("-- INCLUDE Caller\n", caller)
            .replace("-- INCLUDE Verify\n", verification)
            .replace("-- INCLUDE Discharge\n", discharge)
            .replace("__DELTA__", &delta.to_string());
        calls(&proof, leaf)
    }
}
