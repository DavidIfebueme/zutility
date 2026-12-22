use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;

pub const USER_FAILURE_MESSAGE: &str = "we could not complete this order";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    AwaitingPayment,
    PaymentDetected,
    PaymentConfirmed,
    AwaitingClaim,
    UtilityDispatching,
    Completed,
    Expired,
    Failed,
    FlaggedForReview,
    Cancelled,
    Reversed,
}

impl OrderStatus {
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "awaiting_payment" => Some(Self::AwaitingPayment),
            "payment_detected" => Some(Self::PaymentDetected),
            "payment_confirmed" => Some(Self::PaymentConfirmed),
            "awaiting_claim" => Some(Self::AwaitingClaim),
            "utility_dispatching" => Some(Self::UtilityDispatching),
            "completed" => Some(Self::Completed),
            "expired" => Some(Self::Expired),
            "failed" => Some(Self::Failed),
            "flagged_for_review" => Some(Self::FlaggedForReview),
            "cancelled" => Some(Self::Cancelled),
            "reversed" => Some(Self::Reversed),
            _ => None,
        }
    }

    pub fn as_db(self) -> &'static str {
        match self {
            Self::AwaitingPayment => "awaiting_payment",
            Self::PaymentDetected => "payment_detected",
            Self::PaymentConfirmed => "payment_confirmed",
            Self::AwaitingClaim => "awaiting_claim",
            Self::UtilityDispatching => "utility_dispatching",
            Self::Completed => "completed",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::FlaggedForReview => "flagged_for_review",
            Self::Cancelled => "cancelled",
            Self::Reversed => "reversed",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Expired | Self::Failed | Self::Cancelled | Self::Reversed
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::AwaitingPayment, Self::PaymentDetected)
                | (Self::AwaitingPayment, Self::Expired)
                | (Self::AwaitingPayment, Self::Cancelled)
                | (Self::PaymentDetected, Self::PaymentConfirmed)
                | (Self::PaymentDetected, Self::Expired)
                | (Self::PaymentDetected, Self::FlaggedForReview)
                | (Self::PaymentConfirmed, Self::AwaitingClaim)
                | (Self::PaymentConfirmed, Self::UtilityDispatching)
                | (Self::PaymentConfirmed, Self::Completed)
                | (Self::AwaitingClaim, Self::PaymentConfirmed)
                | (Self::AwaitingClaim, Self::FlaggedForReview)
                | (Self::UtilityDispatching, Self::Completed)
                | (Self::UtilityDispatching, Self::Failed)
                | (Self::UtilityDispatching, Self::FlaggedForReview)
                | (Self::Completed, Self::FlaggedForReview)
                | (Self::Completed, Self::Reversed)
                | (Self::FlaggedForReview, Self::Completed)
                | (Self::FlaggedForReview, Self::Failed)
                | (Self::Failed, Self::Completed)
                | (Self::Failed, Self::Reversed)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderStatusTransition {
    pub from: OrderStatus,
    pub to: OrderStatus,
}

impl OrderStatusTransition {
    pub fn new(from: OrderStatus, to: OrderStatus) -> Result<Self, TransitionError> {
        if !from.can_transition_to(to) {
            return Err(TransitionError::InvalidTransition { from, to });
        }
        Ok(Self { from, to })
    }
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    #[error("invalid status transition {from:?} -> {to:?}")]
    InvalidTransition { from: OrderStatus, to: OrderStatus },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThresholdPolicy {
    pub underpay_tolerance_bps: u16,
    pub overpay_tolerance_bps: u16,
    pub late_payment_grace_minutes: u16,
}

impl Default for ThresholdPolicy {
    fn default() -> Self {
        Self {
            underpay_tolerance_bps: 50,
            overpay_tolerance_bps: 50,
            late_payment_grace_minutes: 120,
        }
    }
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum ThresholdError {
    #[error("threshold basis points cannot exceed 10000")]
    InvalidBasisPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentAmountState {
    Underpaid,
    InRange,
    Overpaid,
}

impl ThresholdPolicy {
    pub fn validate(self) -> Result<Self, ThresholdError> {
        if self.underpay_tolerance_bps > 10_000 || self.overpay_tolerance_bps > 10_000 {
            return Err(ThresholdError::InvalidBasisPoints);
        }
        Ok(self)
    }

    pub fn min_required_amount(self, expected: Decimal) -> Decimal {
        let bps = Decimal::from(10_000u32.saturating_sub(self.underpay_tolerance_bps as u32));
        (expected * bps) / Decimal::from(10_000u32)
    }

    pub fn max_expected_amount(self, expected: Decimal) -> Decimal {
        let bps = Decimal::from(10_000u32.saturating_add(self.overpay_tolerance_bps as u32));
        (expected * bps) / Decimal::from(10_000u32)
    }

    pub fn classify_received_amount(
        self,
        expected: Decimal,
        received: Decimal,
    ) -> PaymentAmountState {
        if received < self.min_required_amount(expected) {
            return PaymentAmountState::Underpaid;
        }
        if received > self.max_expected_amount(expected) {
            return PaymentAmountState::Overpaid;
        }
        PaymentAmountState::InRange
    }
}
