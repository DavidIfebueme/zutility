#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemedyStatus {
    PendingRetry,
    Dispatching,
    AcceptedPending,
    RefundPendingAddress,
    RefundQueued,
    RefundSent,
    RefundConfirmed,
    ManualReview,
    Closed,
}

impl RemedyStatus {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::PendingRetry => "pending_retry",
            Self::Dispatching => "dispatching",
            Self::AcceptedPending => "accepted_pending",
            Self::RefundPendingAddress => "refund_pending_address",
            Self::RefundQueued => "refund_queued",
            Self::RefundSent => "refund_sent",
            Self::RefundConfirmed => "refund_confirmed",
            Self::ManualReview => "manual_review",
            Self::Closed => "closed",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "pending_retry" => Some(Self::PendingRetry),
            "dispatching" => Some(Self::Dispatching),
            "accepted_pending" => Some(Self::AcceptedPending),
            "refund_pending_address" => Some(Self::RefundPendingAddress),
            "refund_queued" => Some(Self::RefundQueued),
            "refund_sent" => Some(Self::RefundSent),
            "refund_confirmed" => Some(Self::RefundConfirmed),
            "manual_review" => Some(Self::ManualReview),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    pub fn is_open(self) -> bool {
        !matches!(self, Self::Closed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemedyKind {
    Delivery,
    PaymentAfterClose,
    Overpayment,
}

impl RemedyKind {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::Delivery => "delivery",
            Self::PaymentAfterClose => "payment_after_close",
            Self::Overpayment => "overpayment",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemedySpec {
    pub kind: RemedyKind,
    pub reason: RemedyReason,
    pub amount_zec: Option<rust_decimal::Decimal>,
    pub detail: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemedyReason {
    ProviderNotAcceptedTransient,
    ProviderNotAcceptedPermanent,
    ProviderFloatShort,
    ProviderReversed,
    ProviderUnknown,
    ProviderAcceptedUnresolved,
    OrderFlagged,
    Underpaid,
    Overpaid,
    PaymentBeforeExpiry,
    PaymentAfterClose,
    Delivered,
}

impl RemedyReason {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::ProviderNotAcceptedTransient => "provider_not_accepted_transient",
            Self::ProviderNotAcceptedPermanent => "provider_not_accepted_permanent",
            Self::ProviderFloatShort => "provider_float_short",
            Self::ProviderReversed => "provider_reversed",
            Self::ProviderUnknown => "provider_unknown",
            Self::ProviderAcceptedUnresolved => "provider_accepted_unresolved",
            Self::OrderFlagged => "order_flagged",
            Self::Underpaid => "underpaid",
            Self::Overpaid => "overpaid",
            Self::PaymentBeforeExpiry => "payment_before_expiry",
            Self::PaymentAfterClose => "payment_after_close",
            Self::Delivered => "delivered",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptStatus {
    InFlight,
    Accepted,
    Rejected,
    Unknown,
}

impl AttemptStatus {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::InFlight => "in_flight",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips_through_the_database_value() {
        for status in [
            RemedyStatus::PendingRetry,
            RemedyStatus::Dispatching,
            RemedyStatus::AcceptedPending,
            RemedyStatus::RefundPendingAddress,
            RemedyStatus::RefundQueued,
            RemedyStatus::RefundSent,
            RemedyStatus::RefundConfirmed,
            RemedyStatus::ManualReview,
            RemedyStatus::Closed,
        ] {
            assert_eq!(RemedyStatus::from_db(status.as_db()), Some(status));
        }
    }

    #[test]
    fn only_closed_is_not_open() {
        assert!(!RemedyStatus::Closed.is_open());
        assert!(RemedyStatus::ManualReview.is_open());
        assert!(RemedyStatus::RefundSent.is_open());
    }

    #[test]
    fn remedy_kinds_and_reasons_have_stable_database_values() {
        assert_eq!(RemedyKind::Delivery.as_db(), "delivery");
        assert_eq!(RemedyKind::PaymentAfterClose.as_db(), "payment_after_close");
        assert_eq!(RemedyKind::Overpayment.as_db(), "overpayment");
        assert_eq!(RemedyReason::Underpaid.as_db(), "underpaid");
        assert_eq!(RemedyReason::Overpaid.as_db(), "overpaid");
        assert_eq!(
            RemedyReason::PaymentBeforeExpiry.as_db(),
            "payment_before_expiry"
        );
        assert_eq!(
            RemedyReason::PaymentAfterClose.as_db(),
            "payment_after_close"
        );
    }
}
