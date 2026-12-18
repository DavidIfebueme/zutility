#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;
use zutility_be::{
    db,
    integrations::dtone::catalogue::{SyncedProduct, SyncedVariation},
};

mod support;

fn product(id: Uuid, variation: Option<SyncedVariation>) -> SyncedProduct {
    SyncedProduct {
        id,
        provider_product_id: String::from("45082"),
        country_iso2: String::from("SN"),
        utility_type: String::from("electricity"),
        utility_category: String::from("electricity"),
        slug: String::from("dtone-test-woyofal"),
        name: String::from("DT One test Woyofal"),
        descriptor: String::from("test product"),
        icon_key: String::from("electricity"),
        service_ref_label: String::from("Account number"),
        service_ref_placeholder: String::from("Enter account number"),
        service_ref_pattern: None,
        quick_amounts: None,
        amount_kind: String::from("variation"),
        amount_min: None,
        amount_max: None,
        amount_increment: None,
        destination_currency: String::from("XOF"),
        fulfilment_kind: String::from("pin"),
        wholesale_rate: Decimal::new(2474563939, 9),
        wholesale_fee: Decimal::ZERO,
        retail_rate: Some(Decimal::new(2749515488, 9)),
        retail_fee: Some(Decimal::ZERO),
        required_fields: json!({"credit_party_identifier": ["account_number"]}),
        field_labels: json!({"account_number": "Account number"}),
        operator_id: Some(String::from("3141")),
        operator_name: Some(String::from("Woyofal Senegal")),
        requires_service_ref: true,
        variations: variation.into_iter().collect(),
    }
}

async fn cleanup(pool: &sqlx::PgPool, id: Uuid) {
    sqlx::query(
        "DELETE FROM provider_product_variations
         WHERE product_id IN (
             SELECT id FROM provider_products WHERE id = $1 OR slug = $2
         )",
    )
    .bind(id)
    .bind("dtone-test-woyofal")
    .execute(pool)
    .await
    .expect("delete variations");
    sqlx::query("DELETE FROM provider_products WHERE id = $1 OR slug = $2")
        .bind(id)
        .bind("dtone-test-woyofal")
        .execute(pool)
        .await
        .expect("delete product");
}

#[tokio::test]
async fn upsert_is_idempotent_and_preserves_enabled() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let id = Uuid::from_u128(0x44_544f_4e45_0000_0000_0000_0000_0001);
    let variation_id = Uuid::from_u128(0x44_544f_4e45_0000_0000_0000_0000_0002);
    cleanup(&pool, id).await;

    let variation = SyncedVariation {
        id: variation_id,
        provider_product_id: String::from("45082"),
        variation_code: String::from("45082"),
        name: String::from("Woyofal 1000 XOF"),
        amount: Decimal::from(1000),
        wholesale_rate: Decimal::new(2474563939, 9),
        wholesale_fee: Decimal::from(5),
        retail_rate: Some(Decimal::new(2749515488, 9)),
        retail_fee: Some(Decimal::from(7)),
    };
    let mut item = product(id, Some(variation));
    let count = db::upsert_dtone_catalogue_country(&pool, "SN", &[item.clone()])
        .await
        .expect("first upsert");
    assert_eq!(count, 1);

    let stored = db::find_product_by_id(&pool, id)
        .await
        .expect("read product")
        .expect("product exists");
    assert!(stored.requires_service_ref);
    assert_eq!(stored.wholesale_rate, Decimal::new(2474563939, 9));
    assert_eq!(stored.slug, "dtone-test-woyofal");

    sqlx::query("UPDATE provider_products SET enabled = false WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect("disable product");

    item.name = String::from("DT One test Woyofal renamed");
    item.wholesale_rate = Decimal::new(2500000000, 9);
    db::upsert_dtone_catalogue_country(&pool, "SN", &[item])
        .await
        .expect("second upsert");

    let stored = db::find_product_by_id(&pool, id)
        .await
        .expect("read product")
        .expect("product exists");
    assert_eq!(stored.name, "DT One test Woyofal renamed");
    assert_eq!(stored.wholesale_rate, Decimal::new(2500000000, 9));
    assert!(
        !stored.enabled,
        "resync must not re-enable a disabled product"
    );

    let variation_count = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM provider_product_variations WHERE product_id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("count variations");
    assert_eq!(variation_count, 1);

    let stored_variation = db::find_product_variation(&pool, id, "45082")
        .await
        .expect("read variation")
        .expect("variation exists");
    assert_eq!(
        stored_variation.wholesale_rate,
        Some(Decimal::new(2474563939, 9))
    );
    assert_eq!(stored_variation.wholesale_fee, Some(Decimal::from(5)));
    assert_eq!(
        stored_variation.retail_rate,
        Some(Decimal::new(2749515488, 9))
    );
    assert_eq!(stored_variation.retail_fee, Some(Decimal::from(7)));

    cleanup(&pool, id).await;
}

#[tokio::test]
async fn disables_removed_products_and_tiers_and_handles_slug_reuse() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let first_id = Uuid::from_u128(0x44_544f_4e45_0000_0000_0000_0000_0011);
    let second_id = Uuid::from_u128(0x44_544f_4e45_0000_0000_0000_0000_0012);
    let variation_id = Uuid::from_u128(0x44_544f_4e45_0000_0000_0000_0000_0013);
    cleanup(&pool, first_id).await;
    cleanup(&pool, second_id).await;

    let variation = SyncedVariation {
        id: variation_id,
        provider_product_id: String::from("45082"),
        variation_code: String::from("45082"),
        name: String::from("Woyofal 1000 XOF"),
        amount: Decimal::from(1000),
        wholesale_rate: Decimal::new(2474563939, 9),
        wholesale_fee: Decimal::ZERO,
        retail_rate: Some(Decimal::new(2749515488, 9)),
        retail_fee: Some(Decimal::ZERO),
    };
    let first = product(first_id, Some(variation));
    db::upsert_dtone_catalogue_country(&pool, "SN", &[first])
        .await
        .expect("first sync");

    let without_tiers = product(first_id, None);
    db::upsert_dtone_catalogue_country(&pool, "SN", &[without_tiers])
        .await
        .expect("sync without tiers");
    let stored_variation = db::find_product_variation(&pool, first_id, "45082")
        .await
        .expect("read variation")
        .expect("variation row kept");
    assert!(!stored_variation.enabled);

    let mut replacement = product(second_id, None);
    replacement.provider_product_id = String::from("55082");
    replacement.amount_kind = String::from("ranged");
    replacement.amount_min = Some(Decimal::from(1000));
    replacement.amount_max = Some(Decimal::from(2000));
    db::upsert_dtone_catalogue_country(&pool, "SN", &[replacement])
        .await
        .expect("sync replacement with same slug");

    let first = db::find_product_by_id(&pool, first_id)
        .await
        .expect("read first product")
        .expect("first product exists");
    assert!(!first.enabled);
    assert_eq!(first.slug, format!("stale-{first_id}"));
    let second = db::find_product_by_id(&pool, second_id)
        .await
        .expect("read second product")
        .expect("second product exists");
    assert!(second.enabled);
    assert_eq!(second.slug, "dtone-test-woyofal");

    cleanup(&pool, first_id).await;
    cleanup(&pool, second_id).await;
}
