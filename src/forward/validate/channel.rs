//! Rust-dialect channels. Keep the two endpoint types distinct, including
//! when a constructor result is destructured after an intermediate binding.
use super::{Receiver, Validator, name};
use syn::{ExprPath, GenericArgument, PathArguments, spanned::Spanned};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Send,
    Bounded,
    Receive,
}

pub(super) fn path(parts: &[String]) -> bool {
    let [root, module, group, rest @ ..] = parts else {
        return false;
    };
    root == "std"
        && module == "sync"
        && group == "mpsc"
        && match rest {
            [] => true,
            [item] => matches!(
                item.as_str(),
                "channel"
                    | "sync_channel"
                    | "Receiver"
                    | "Sender"
                    | "SyncSender"
                    | "SendError"
                    | "TrySendError"
                    | "RecvError"
                    | "TryRecvError"
                    | "RecvTimeoutError"
            ),
            [item, case] => matches!(
                (item.as_str(), case.as_str()),
                ("TrySendError", "Full" | "Disconnected")
                    | ("TryRecvError", "Empty" | "Disconnected")
                    | ("RecvTimeoutError", "Timeout" | "Disconnected")
            ),
            _ => false,
        }
}

pub(super) fn endpoint(parts: &[String]) -> Option<Receiver> {
    if !path(parts) || parts.len() != 4 {
        return None;
    }
    Some(Receiver::Channel(match parts[3].as_str() {
        "Sender" => End::Send,
        "SyncSender" => End::Bounded,
        "Receiver" => End::Receive,
        _ => return None,
    }))
}

impl Validator<'_, '_> {
    pub(super) fn channel_pair(&self, p: &ExprPath, args: usize) -> Option<Receiver> {
        if p.qself.is_some() {
            return None;
        }
        let parts: Vec<_> = p.path.segments.iter().map(|s| name(&s.ident)).collect();
        if matches!(parts.as_slice(), [id] if self.scopes.iter().any(|s|
            s.values.contains(id) || s.items.has_value(id)))
        {
            return None;
        }
        let expanded = self.expand_alias(&parts, self.scopes.len())?;
        if !path(&expanded) || expanded.len() != 4 {
            return None;
        }
        let end = match (expanded[3].as_str(), args) {
            ("channel", 0) => End::Send,
            ("sync_channel", 1) => End::Bounded,
            _ => return None,
        };
        let mut segments = p.path.segments.iter().rev();
        match &segments.next()?.arguments {
            PathArguments::None => {}
            PathArguments::AngleBracketed(g)
                if g.args.len() == 1
                    && matches!(g.args.first(), Some(GenericArgument::Type(_))) => {}
            _ => return None,
        }
        segments
            .all(|s| s.arguments.is_none())
            .then_some(Receiver::ChannelPair(end))
    }

    pub(super) fn channel_method(&mut self, call: &syn::ExprMethodCall, method: &str) -> bool {
        if !matches!(
            method,
            "send" | "try_send" | "recv" | "try_recv" | "recv_timeout" | "try_iter"
        ) {
            return false;
        }
        let Some(Receiver::Channel(end)) = self.receiver(&call.receiver) else {
            return false;
        };
        let valid = matches!(
            (end, method, call.args.len()),
            (End::Send | End::Bounded, "send", 1)
                | (End::Bounded, "try_send", 1)
                | (End::Receive, "recv" | "try_recv" | "try_iter", 0)
                | (End::Receive, "recv_timeout", 1)
        );
        if !valid || call.turbofish.is_some() || self.trait_conflict(method) {
            self.reject(
                "unresolved-method",
                "expected an unambiguous method on the corresponding channel endpoint",
                call.span(),
            );
        }
        self.review_channel(call.span());
        true
    }

    pub(super) fn review_channel(&mut self, span: proc_macro2::Span) {
        if self.total {
            self.reject(
                "totality-sync",
                "channel operations and endpoint destruction may block or run partial code",
                span,
            );
        }
        self.checked.obligations.insert(
            "Review channel capacity, zero-capacity rendezvous, blocking and progress. Check sender clones, endpoint destruction and disconnect errors. Timed receives require unconfined clock access.".into()
        );
    }
}
