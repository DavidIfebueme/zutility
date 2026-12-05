use axum::{Json, response::Html};
use utoipa::OpenApi;

use crate::{
    domain::order::OrderStatus,
    http::{
        catalogue::{self, CatalogueResponse},
        error::ErrorEnvelope,
        handlers,
        types::{
            CancelOrderResponse, CreateOrderRequest, CreateOrderResponse, DisplayMoney,
            FxQuoteResponse, MoneyDto, OrderStatusResponse, RateResponse, UtilityValidateResponse,
            ValidateUtilityRequest,
        },
    },
};

#[derive(OpenApi)]
#[openapi(
    paths(
        handlers::create_order,
        handlers::get_order,
        handlers::cancel_order,
        handlers::get_current_rate,
        handlers::validate_utility_reference,
        handlers::health_live,
        catalogue::get_catalogue,
    ),
    components(
        schemas(
            CreateOrderRequest,
            CreateOrderResponse,
            OrderStatusResponse,
            CancelOrderResponse,
            RateResponse,
            UtilityValidateResponse,
            ValidateUtilityRequest,
            DisplayMoney,
            FxQuoteResponse,
            MoneyDto,
            CatalogueResponse,
            ErrorEnvelope,
            OrderStatus,
        )
    ),
    tags(
        (name = "zutility", description = "Zutility backend API")
    )
)]
pub struct ApiDoc;

pub async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

pub async fn docs_ui() -> Html<&'static str> {
    Html(
        r#"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>Zutility API Docs</title>
  </head>
  <body>
    <script id="api-reference" data-url="/ops/openapi.json"></script>
    <script src="https://cdn.jsdelivr.net/npm/@scalar/api-reference"></script>
  </body>
</html>
"#,
    )
}
