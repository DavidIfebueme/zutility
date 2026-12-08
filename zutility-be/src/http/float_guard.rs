use rust_decimal::Decimal;

use crate::http::{error::ApiError, handlers::HttpState};

const FLOAT_BUFFER_NGN: i64 = 500;
pub const FLOAT_UNAVAILABLE_MESSAGE: &str =
    "this service is temporarily unavailable. try again in a few minutes.";

pub fn float_allows(balance: Decimal, cost_ngn: Decimal) -> bool {
    balance - Decimal::from(FLOAT_BUFFER_NGN) >= cost_ngn
}

pub fn check_provider_float(balance: Option<Decimal>, cost_ngn: Decimal) -> Result<(), ApiError> {
    let Some(balance) = balance else {
        return Ok(());
    };

    if float_allows(balance, cost_ngn) {
        Ok(())
    } else {
        Err(ApiError::service_unavailable(FLOAT_UNAVAILABLE_MESSAGE))
    }
}

pub async fn ensure_provider_float(
    state: &HttpState,
    provider: &str,
    cost_ngn: Decimal,
) -> Result<(), ApiError> {
    if provider.trim().is_empty() {
        return Ok(());
    }

    let Some(client) = state.dispatch_client.as_ref() else {
        return Ok(());
    };

    let balance = client.provider_balance(provider).await;
    let outcome = check_provider_float(balance, cost_ngn);

    if outcome.is_err()
        && let Some(balance) = balance
    {
        tracing::warn!(
            provider,
            balance = %balance,
            cost_ngn = %cost_ngn,
            "provider float below order cost"
        );
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_back_the_buffer() {
        assert!(float_allows(Decimal::from(1500), Decimal::from(1000)));
        assert!(!float_allows(Decimal::from(1400), Decimal::from(1000)));
        assert!(!float_allows(Decimal::from(400), Decimal::from(100)));
    }

    #[test]
    fn an_unknown_balance_does_not_block_the_order() {
        assert!(check_provider_float(None, Decimal::from(1000)).is_ok());
    }

    #[test]
    fn a_short_balance_returns_the_neutral_message() {
        let error = check_provider_float(Some(Decimal::from(400)), Decimal::from(1000))
            .expect_err("a short balance must be refused");
        assert!(matches!(
            error,
            ApiError::ServiceUnavailable(message) if message == FLOAT_UNAVAILABLE_MESSAGE
        ));
    }

    #[test]
    fn the_public_message_names_no_provider() {
        let message = FLOAT_UNAVAILABLE_MESSAGE.to_ascii_lowercase();
        for forbidden in ["inlomax", "remita", "vtpass", "fund", "balance", "float"] {
            assert!(!message.contains(forbidden), "{forbidden}");
        }
    }
}
