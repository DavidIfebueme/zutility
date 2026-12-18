use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    domain::{catalogue::CATALOGUE_NAMESPACE, money::CurrencyCode},
    integrations::dtone::DtoneProduct,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedVariation {
    pub id: Uuid,
    pub provider_product_id: String,
    pub variation_code: String,
    pub name: String,
    pub amount: Decimal,
    pub wholesale_rate: Decimal,
    pub wholesale_fee: Decimal,
    pub retail_rate: Option<Decimal>,
    pub retail_fee: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncedProduct {
    pub id: Uuid,
    pub provider_product_id: String,
    pub country_iso2: String,
    pub utility_type: String,
    pub utility_category: String,
    pub slug: String,
    pub name: String,
    pub descriptor: String,
    pub icon_key: String,
    pub service_ref_label: String,
    pub service_ref_placeholder: String,
    pub service_ref_pattern: Option<String>,
    pub quick_amounts: Option<Value>,
    pub amount_kind: String,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    pub amount_increment: Option<Decimal>,
    pub destination_currency: String,
    pub fulfilment_kind: String,
    pub wholesale_rate: Decimal,
    pub wholesale_fee: Decimal,
    pub retail_rate: Option<Decimal>,
    pub retail_fee: Option<Decimal>,
    pub required_fields: Value,
    pub field_labels: Value,
    pub operator_id: Option<String>,
    pub operator_name: Option<String>,
    pub requires_service_ref: bool,
    pub variations: Vec<SyncedVariation>,
}

#[derive(Debug, Clone)]
enum AmountSpec {
    Scalar(Decimal),
    Range {
        min: Decimal,
        max: Decimal,
        increment: Option<Decimal>,
    },
}

impl AmountSpec {
    fn min(&self) -> Decimal {
        match self {
            Self::Scalar(value) => *value,
            Self::Range { min, .. } => *min,
        }
    }

    fn max(&self) -> Decimal {
        match self {
            Self::Scalar(value) => *value,
            Self::Range { max, .. } => *max,
        }
    }

    fn scalar(&self) -> Option<Decimal> {
        match self {
            Self::Scalar(value) => Some(*value),
            Self::Range { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedProduct {
    id: String,
    name: String,
    description: String,
    country_iso2: String,
    category: String,
    subservice_id: String,
    operator_id: String,
    operator_name: String,
    fulfilment_kind: String,
    is_ranged: bool,
    currency: String,
    destination: AmountSpec,
    wholesale_rate: Decimal,
    retail_rate: Option<Decimal>,
    wholesale_fee: Decimal,
    retail_fee: Decimal,
    required_fields: Value,
    field_labels: Value,
    service_ref_label: String,
    service_ref_placeholder: String,
    requires_service_ref: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FixedGroupKey {
    category: String,
    operator_id: String,
    subservice_id: String,
    fulfilment_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OperatorCategoryKey {
    category: String,
    operator_id: String,
}

pub fn build_products(
    country_iso2: &str,
    country_iso3: &str,
    products: &[DtoneProduct],
) -> Result<Vec<SyncedProduct>> {
    let mut parsed = Vec::new();
    for product in products {
        match parse_product(country_iso2, &product.raw) {
            Ok(item) => parsed.push(item),
            Err(error) => {
                tracing::warn!(
                    provider = "dtone",
                    country_iso2,
                    product_id = %product.id,
                    error = %error,
                    "skipping dtone catalogue product"
                );
            }
        }
    }

    let mut fixed_groups: BTreeMap<FixedGroupKey, Vec<ParsedProduct>> = BTreeMap::new();
    let mut ranged_products: Vec<ParsedProduct> = Vec::new();
    let mut fixed_operator_categories = BTreeSet::new();
    let mut ranged_operator_categories = BTreeSet::new();

    for product in parsed {
        let op_key = OperatorCategoryKey {
            category: product.category.clone(),
            operator_id: product.operator_id.clone(),
        };
        if product.is_ranged {
            ranged_operator_categories.insert(op_key);
            ranged_products.push(product);
        } else {
            fixed_operator_categories.insert(op_key);
            fixed_groups
                .entry(FixedGroupKey {
                    category: product.category.clone(),
                    operator_id: product.operator_id.clone(),
                    subservice_id: product.subservice_id.clone(),
                    fulfilment_kind: product.fulfilment_kind.clone(),
                })
                .or_default()
                .push(product);
        }
    }

    let mut used_slugs = BTreeSet::new();
    let mut synced = Vec::new();

    for (key, mut group) in fixed_groups {
        group.sort_by(|left, right| {
            left.destination
                .min()
                .cmp(&right.destination.min())
                .then_with(|| left.id.cmp(&right.id))
        });
        let first = group
            .first()
            .context("fixed product group unexpectedly empty")?;
        let op_key = OperatorCategoryKey {
            category: key.category.clone(),
            operator_id: key.operator_id.clone(),
        };
        let mixed = ranged_operator_categories.contains(&op_key);
        let base_slug = slugify(&format!("{} {}", first.operator_name, key.category));
        let (slug, name) = if mixed {
            let suffix = if key.fulfilment_kind == "pin" {
                "vouchers"
            } else {
                "topup"
            };
            (
                unique_slug(format!("{base_slug}-{suffix}"), &mut used_slugs),
                format!(
                    "{} {}",
                    first.operator_name,
                    if key.fulfilment_kind == "pin" {
                        "Vouchers"
                    } else {
                        "Top-up"
                    }
                ),
            )
        } else {
            (
                unique_slug(base_slug, &mut used_slugs),
                first.operator_name.clone(),
            )
        };

        let product_id = product_uuid(
            country_iso3,
            &key.operator_id,
            &key.subservice_id,
            &key.fulfilment_kind,
            "variation",
        );
        let variations = group
            .iter()
            .map(|item| {
                let amount = item
                    .destination
                    .scalar()
                    .context("fixed product has a ranged destination amount")?;
                Ok(SyncedVariation {
                    id: variation_uuid(product_id, &item.id),
                    provider_product_id: item.id.clone(),
                    variation_code: item.id.clone(),
                    name: item.name.clone(),
                    amount,
                    wholesale_rate: item.wholesale_rate,
                    wholesale_fee: item.wholesale_fee,
                    retail_rate: item.retail_rate,
                    retail_fee: Some(item.retail_fee),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        synced.push(SyncedProduct {
            id: product_id,
            provider_product_id: first.id.clone(),
            country_iso2: first.country_iso2.clone(),
            utility_type: key.category.clone(),
            utility_category: key.category.clone(),
            slug,
            name,
            descriptor: descriptor_for(first),
            icon_key: key.category.clone(),
            service_ref_label: first.service_ref_label.clone(),
            service_ref_placeholder: first.service_ref_placeholder.clone(),
            service_ref_pattern: None,
            quick_amounts: None,
            amount_kind: String::from("variation"),
            amount_min: None,
            amount_max: None,
            amount_increment: None,
            destination_currency: first.currency.clone(),
            fulfilment_kind: key.fulfilment_kind.clone(),
            wholesale_rate: first.wholesale_rate,
            wholesale_fee: first.wholesale_fee,
            retail_rate: first.retail_rate,
            retail_fee: Some(first.retail_fee),
            required_fields: first.required_fields.clone(),
            field_labels: first.field_labels.clone(),
            operator_id: Some(key.operator_id.clone()),
            operator_name: Some(first.operator_name.clone()),
            requires_service_ref: first.requires_service_ref,
            variations,
        });
    }

    for item in ranged_products {
        let op_key = OperatorCategoryKey {
            category: item.category.clone(),
            operator_id: item.operator_id.clone(),
        };
        let mixed = fixed_operator_categories.contains(&op_key);
        let base_slug = slugify(&format!("{} {}", item.operator_name, item.category));
        let (slug, name) = if mixed {
            (
                unique_slug(format!("{base_slug}-bill"), &mut used_slugs),
                item.name.clone(),
            )
        } else {
            (
                unique_slug(base_slug, &mut used_slugs),
                item.operator_name.clone(),
            )
        };
        let product_id = product_uuid(
            country_iso3,
            &item.operator_id,
            &item.subservice_id,
            &item.fulfilment_kind,
            &format!("ranged:{}", item.id),
        );
        let amount_min = item.destination.min();
        let amount_max = item.destination.max();
        let amount_increment = match &item.destination {
            AmountSpec::Range { increment, .. } => *increment,
            AmountSpec::Scalar(_) => None,
        };
        synced.push(SyncedProduct {
            id: product_id,
            provider_product_id: item.id.clone(),
            country_iso2: item.country_iso2.clone(),
            utility_type: item.category.clone(),
            utility_category: item.category.clone(),
            slug,
            name,
            descriptor: descriptor_for(&item),
            icon_key: item.category.clone(),
            service_ref_label: item.service_ref_label.clone(),
            service_ref_placeholder: item.service_ref_placeholder.clone(),
            service_ref_pattern: None,
            quick_amounts: None,
            amount_kind: String::from("ranged"),
            amount_min: Some(amount_min),
            amount_max: Some(amount_max),
            amount_increment,
            destination_currency: item.currency.clone(),
            fulfilment_kind: item.fulfilment_kind.clone(),
            wholesale_rate: item.wholesale_rate,
            wholesale_fee: item.wholesale_fee,
            retail_rate: item.retail_rate,
            retail_fee: Some(item.retail_fee),
            required_fields: item.required_fields,
            field_labels: item.field_labels,
            operator_id: Some(item.operator_id),
            operator_name: Some(item.operator_name),
            requires_service_ref: item.requires_service_ref,
            variations: Vec::new(),
        });
    }

    Ok(synced)
}

fn descriptor_for(product: &ParsedProduct) -> String {
    if product.description.trim().is_empty() {
        format!("{} {} via DT One", product.operator_name, product.category)
    } else {
        product.description.clone()
    }
}

fn parse_product(country_iso2: &str, raw: &Value) -> Result<ParsedProduct> {
    let id = value_string(raw.get("id")).context("dtone product id missing")?;
    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let description = raw
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let product_type = raw
        .get("type")
        .and_then(Value::as_str)
        .context("dtone product type missing")?;
    let service = raw.get("service").context("dtone service missing")?;
    let subservice = service
        .get("subservice")
        .context("dtone subservice missing")?;
    let subservice_name = subservice
        .get("name")
        .and_then(Value::as_str)
        .context("dtone subservice name missing")?;
    let category = category_for(subservice_name)
        .with_context(|| format!("unsupported dtone utility category {subservice_name}"))?;
    let subservice_id =
        value_string(subservice.get("id")).context("dtone subservice id missing")?;
    let operator = raw.get("operator").context("dtone operator missing")?;
    let operator_id = value_string(operator.get("id")).context("dtone operator id missing")?;
    let operator_name = operator
        .get("name")
        .and_then(Value::as_str)
        .context("dtone operator name missing")?
        .to_owned();
    let destination = raw
        .get("destination")
        .context("dtone destination missing")?;
    let currency = destination
        .get("unit")
        .and_then(Value::as_str)
        .context("dtone destination currency missing")?
        .to_ascii_uppercase();
    if CurrencyCode::from_iso(&currency).is_none() {
        anyhow::bail!("unsupported dtone destination currency {currency}");
    }
    let destination_amount = parse_amount(destination.get("amount"))
        .context("dtone destination amount missing or malformed")?;
    let prices = raw.get("prices").context("dtone prices missing")?;
    let wholesale_price = parse_amount(
        prices
            .get("wholesale")
            .and_then(|wholesale| wholesale.get("amount")),
    )
    .context("dtone wholesale price missing or malformed")?;
    let retail_price = parse_amount(prices.get("retail").and_then(|retail| retail.get("amount")));
    let wholesale_fee = prices
        .get("wholesale")
        .and_then(|wholesale| wholesale.get("fee"))
        .and_then(decimal_value)
        .unwrap_or(Decimal::ZERO);
    let retail_fee = prices
        .get("retail")
        .and_then(|retail| retail.get("fee"))
        .and_then(decimal_value)
        .unwrap_or(Decimal::ZERO);

    let (wholesale_rate, retail_rate) = rates_for(
        raw,
        &destination_amount,
        &wholesale_price,
        retail_price.as_ref(),
    )?;

    let (required_fields, field_labels) = required_fields(raw);
    let requires_service_ref = required_fields
        .as_object()
        .map(|object| !object.is_empty())
        .unwrap_or(false);
    let first_field = required_fields.as_object().and_then(|object| {
        [
            "credit_party_identifier",
            "beneficiary",
            "debit_party_identifier",
            "sender",
            "statement_identifier",
            "additional_identifier",
        ]
        .into_iter()
        .find_map(|key| {
            object
                .get(key)
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(Value::as_str)
        })
    });
    let service_ref_label = first_field.map(field_label).unwrap_or_default();
    let service_ref_placeholder = first_field
        .map(|field| format!("Enter {}", field_label(field).to_ascii_lowercase()))
        .unwrap_or_default();

    let fulfilment_kind = if product_type.contains("PIN_PURCHASE") {
        String::from("pin")
    } else {
        String::from("payment")
    };
    let is_ranged = matches!(destination_amount, AmountSpec::Range { .. });

    Ok(ParsedProduct {
        id,
        name,
        description,
        country_iso2: country_iso2.to_owned(),
        category,
        subservice_id,
        operator_id,
        operator_name,
        fulfilment_kind,
        is_ranged,
        currency,
        destination: destination_amount,
        wholesale_rate,
        retail_rate,
        wholesale_fee,
        retail_fee,
        required_fields,
        field_labels,
        service_ref_label,
        service_ref_placeholder,
        requires_service_ref,
    })
}

fn rates_for(
    raw: &Value,
    destination: &AmountSpec,
    wholesale_price: &AmountSpec,
    retail_price: Option<&AmountSpec>,
) -> Result<(Decimal, Option<Decimal>)> {
    let rates = raw.get("rates");
    let rate_value = |key: &str| {
        rates
            .and_then(|rates| rates.get(key))
            .and_then(decimal_value)
            .filter(|rate| *rate > Decimal::ZERO)
    };

    let wholesale_rate = match rate_value("wholesale") {
        Some(rate) => invert_rate(rate),
        None => fallback_rate(wholesale_price, destination)
            .context("dtone wholesale rate and price fallback are missing")?,
    };
    let retail_rate = match rate_value("retail") {
        Some(rate) => Some(invert_rate(rate)),
        None => retail_price.and_then(|price| fallback_rate(price, destination)),
    };

    Ok((wholesale_rate, retail_rate))
}

fn invert_rate(rate: Decimal) -> Decimal {
    (Decimal::ONE / rate).round_dp(10)
}

fn fallback_rate(price: &AmountSpec, destination: &AmountSpec) -> Option<Decimal> {
    let destination_max = destination.max();
    if destination_max <= Decimal::ZERO {
        return None;
    }
    let ratio = (price.max() / destination_max).round_dp(10);
    (ratio > Decimal::ZERO).then_some(ratio)
}

fn parse_amount(value: Option<&Value>) -> Option<AmountSpec> {
    let value = value?;
    if let Some(scalar) = decimal_value(value) {
        return Some(AmountSpec::Scalar(scalar));
    }
    let min = value.get("min").and_then(decimal_value)?;
    let max = value.get("max").and_then(decimal_value)?;
    let increment = value.get("increment").and_then(decimal_value);
    Some(AmountSpec::Range {
        min,
        max,
        increment,
    })
}

fn required_fields(raw: &Value) -> (Value, Value) {
    let mut fields = Map::new();
    let mut labels = Map::new();
    for (source, target) in [
        (
            "required_credit_party_identifier_fields",
            "credit_party_identifier",
        ),
        ("required_beneficiary_fields", "beneficiary"),
        (
            "required_debit_party_identifier_fields",
            "debit_party_identifier",
        ),
        ("required_sender_fields", "sender"),
        (
            "required_statement_identifier_fields",
            "statement_identifier",
        ),
        (
            "required_additional_identifier_fields",
            "additional_identifier",
        ),
    ] {
        let Some(groups) = raw.get(source).and_then(Value::as_array) else {
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        for group in groups {
            if let Some(name) = group.as_str() {
                if !names.iter().any(|existing| existing == name) {
                    names.push(name.to_owned());
                }
            } else if let Some(nested) = group.as_array() {
                for item in nested {
                    if let Some(name) = item.as_str()
                        && !names.iter().any(|existing| existing == name)
                    {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        if names.is_empty() {
            continue;
        }
        for name in &names {
            labels.insert(name.clone(), Value::String(field_label(name)));
        }
        fields.insert(target.to_owned(), json!(names));
    }
    (Value::Object(fields), Value::Object(labels))
}

fn field_label(name: &str) -> String {
    match name {
        "account_number" => String::from("Account number"),
        "mobile_number" => String::from("Mobile number"),
        "first_name" => String::from("First name"),
        "last_name" => String::from("Last name"),
        "email" => String::from("Email"),
        "customer_name" => String::from("Customer name"),
        "meter_number" => String::from("Meter number"),
        other => {
            let words: Vec<String> = other
                .split(['_', '-'])
                .filter(|part| !part.is_empty())
                .map(|part| {
                    let mut chars = part.chars();
                    match chars.next() {
                        Some(first) => {
                            format!("{}{}", first.to_uppercase(), chars.as_str())
                        }
                        None => String::new(),
                    }
                })
                .collect();
            if words.is_empty() {
                other.to_owned()
            } else {
                words.join(" ")
            }
        }
    }
}

fn category_for(subservice: &str) -> Option<String> {
    let value = subservice.trim().to_ascii_lowercase();
    match value.as_str() {
        "electricity" | "water" | "gas" | "internet" | "landline" | "television" | "voip" => {
            Some(value)
        }
        _ => None,
    }
}

fn product_uuid(
    country_iso3: &str,
    operator_id: &str,
    subservice_id: &str,
    fulfilment_kind: &str,
    mode: &str,
) -> Uuid {
    Uuid::new_v5(
        &CATALOGUE_NAMESPACE,
        format!("dtone:{country_iso3}:{operator_id}:{subservice_id}:{fulfilment_kind}:{mode}")
            .as_bytes(),
    )
}

fn variation_uuid(product_id: Uuid, provider_product_id: &str) -> Uuid {
    Uuid::new_v5(
        &CATALOGUE_NAMESPACE,
        format!("dtone-variation:{product_id}:{provider_product_id}").as_bytes(),
    )
}

fn unique_slug(candidate: String, used: &mut BTreeSet<String>) -> String {
    if used.insert(candidate.clone()) {
        return candidate;
    }
    let mut index = 2u32;
    loop {
        let next = format!("{candidate}-{index}");
        if used.insert(next.clone()) {
            return next;
        }
        index += 1;
    }
}

fn slugify(value: &str) -> String {
    let mut slug = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 64 {
        slug.truncate(64);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        String::from("dtone")
    } else {
        slug
    }
}

fn value_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn decimal_value(value: &Value) -> Option<Decimal> {
    match value {
        Value::Number(number) => number.to_string().parse::<Decimal>().ok(),
        Value::String(text) => text.trim().parse::<Decimal>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(raw: Value) -> DtoneProduct {
        DtoneProduct {
            id: value_string(raw.get("id")).unwrap_or_default(),
            name: raw
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            country_iso3: String::from("SEN"),
            service_id: String::from("3"),
            raw,
        }
    }

    fn woyofal() -> Value {
        json!({
            "id": 45082,
            "name": "Woyofal Senegal 1000 - 270000 XOF",
            "description": "Woyofal Senegal Prepaid Electricity Vouchers",
            "type": "RANGED_VALUE_PIN_PURCHASE",
            "service": {
                "id": 3,
                "name": "Utilities",
                "subservice": {"id": 31, "name": "Electricity"}
            },
            "operator": {
                "id": 3141,
                "name": "Woyofal Senegal",
                "country": {"iso_code": "SEN", "name": "Senegal"}
            },
            "destination": {
                "unit": "XOF",
                "amount": {"min": 1000, "max": 270000, "increment": 1}
            },
            "prices": {
                "wholesale": {"unit": "NGN", "amount": {"min": 2474.57, "max": 668132.27}, "fee": 0},
                "retail": {"unit": "NGN", "amount": {"min": 2749.53, "max": 742369.19}, "fee": 0}
            },
            "rates": {"base": 0.4041116029518, "wholesale": 0.4041116029518, "retail": 0.3637004426566},
            "required_credit_party_identifier_fields": [["account_number"]],
            "required_beneficiary_fields": null,
            "required_debit_party_identifier_fields": null,
            "required_sender_fields": null,
            "required_statement_identifier_fields": null,
            "required_additional_identifier_fields": null
        })
    }

    fn fixed_product(id: i64, name: &str, amount: i64) -> Value {
        json!({
            "id": id,
            "name": name,
            "description": "Meralco KLoad",
            "type": "FIXED_VALUE_RECHARGE",
            "service": {
                "id": 3,
                "name": "Utilities",
                "subservice": {"id": 31, "name": "Electricity"}
            },
            "operator": {
                "id": 500,
                "name": "Meralco",
                "country": {"iso_code": "PHL", "name": "Philippines"}
            },
            "destination": {"unit": "PHP", "amount": amount},
            "prices": {
                "wholesale": {"unit": "NGN", "amount": 2347.19, "fee": 0},
                "retail": {"unit": "NGN", "amount": 2608.0, "fee": 0}
            },
            "rates": {"wholesale": 0.0847, "retail": 0.0762},
            "required_credit_party_identifier_fields": [["account_number"]]
        })
    }

    #[test]
    fn maps_woyofal_and_inverts_the_ngn_rate() {
        let products = build_products("SN", "SEN", &[product(woyofal())]).expect("catalogue");
        assert_eq!(products.len(), 1);
        let item = &products[0];
        assert_eq!(item.utility_category, "electricity");
        assert_eq!(item.service_ref_label, "Account number");
        assert_eq!(item.amount_kind, "ranged");
        assert_eq!(item.destination_currency, "XOF");
        assert_eq!(item.wholesale_rate, Decimal::new(24745639390, 10));
        assert_eq!(item.retail_rate, Some(Decimal::new(27495154878, 10)));
        assert_eq!(item.amount_min, Some(Decimal::from(1000)));
        assert_eq!(item.amount_max, Some(Decimal::from(270000)));
        assert_eq!(item.fulfilment_kind, "pin");
        assert!(item.requires_service_ref);
        assert_eq!(
            item.required_fields,
            json!({"credit_party_identifier": ["account_number"]})
        );
        assert_eq!(
            item.field_labels,
            json!({"account_number": "Account number"})
        );
    }

    #[test]
    fn folds_fixed_tiers_into_variations() {
        let products = build_products(
            "PH",
            "PHL",
            &[
                product(fixed_product(67292, "Meralco KLoad 100 PHP", 100)),
                product(fixed_product(67293, "Meralco KLoad 200 PHP", 200)),
            ],
        )
        .expect("catalogue");
        assert_eq!(products.len(), 1);
        let item = &products[0];
        assert_eq!(item.amount_kind, "variation");
        assert_eq!(item.name, "Meralco");
        assert_eq!(item.variations.len(), 2);
        assert_eq!(item.variations[0].variation_code, "67292");
        assert_eq!(item.variations[0].amount, Decimal::from(100));
        assert_eq!(
            item.variations[0].wholesale_rate,
            invert_rate(Decimal::new(847, 4))
        );
        assert_eq!(
            item.variations[0].retail_rate,
            Some(invert_rate(Decimal::new(762, 4)))
        );
        assert_eq!(item.variations[1].variation_code, "67293");
        assert_eq!(item.variations[1].amount, Decimal::from(200));
    }

    #[test]
    fn fixed_tiers_keep_their_own_rates_and_fees() {
        let mut first = fixed_product(67292, "Meralco KLoad 100 PHP", 100);
        let mut second = fixed_product(67293, "Meralco KLoad 200 PHP", 200);
        second.as_object_mut().expect("object").insert(
            String::from("rates"),
            json!({"wholesale": 0.05, "retail": 0.04}),
        );
        second
            .as_object_mut()
            .expect("object")
            .get_mut("prices")
            .and_then(Value::as_object_mut)
            .and_then(|prices| prices.get_mut("retail"))
            .and_then(Value::as_object_mut)
            .expect("retail price")
            .insert(String::from("fee"), json!(12));
        first
            .as_object_mut()
            .expect("object")
            .get_mut("prices")
            .and_then(Value::as_object_mut)
            .and_then(|prices| prices.get_mut("retail"))
            .and_then(Value::as_object_mut)
            .expect("retail price")
            .insert(String::from("fee"), json!(3));

        let products =
            build_products("PH", "PHL", &[product(first), product(second)]).expect("catalogue");
        let item = &products[0];
        assert_eq!(item.variations.len(), 2);
        assert_eq!(
            item.variations[0].wholesale_rate,
            invert_rate(Decimal::new(847, 4))
        );
        assert_eq!(
            item.variations[0].retail_rate,
            Some(invert_rate(Decimal::new(762, 4)))
        );
        assert_eq!(item.variations[0].retail_fee, Some(Decimal::from(3)));
        assert_eq!(
            item.variations[1].wholesale_rate,
            invert_rate(Decimal::new(5, 2))
        );
        assert_eq!(
            item.variations[1].retail_rate,
            Some(invert_rate(Decimal::new(4, 2)))
        );
        assert_eq!(item.variations[1].retail_fee, Some(Decimal::from(12)));
    }

    #[test]
    fn skips_unsupported_currency_and_unknown_subservice_products() {
        let mut bad_currency = fixed_product(1, "Bad currency", 100);
        bad_currency
            .as_object_mut()
            .expect("object")
            .get_mut("destination")
            .and_then(Value::as_object_mut)
            .expect("destination")
            .insert(String::from("unit"), json!("XYZ"));
        let mut bad_subservice = fixed_product(2, "Bad subservice", 100);
        bad_subservice
            .as_object_mut()
            .expect("object")
            .get_mut("service")
            .and_then(Value::as_object_mut)
            .and_then(|service| service.get_mut("subservice"))
            .and_then(Value::as_object_mut)
            .expect("subservice")
            .insert(String::from("name"), json!("Insurance"));
        let products = build_products(
            "PH",
            "PHL",
            &[
                product(bad_currency),
                product(bad_subservice),
                product(fixed_product(67292, "Meralco KLoad 100 PHP", 100)),
            ],
        )
        .expect("catalogue");
        assert_eq!(products.len(), 1);
        assert_eq!(products[0].variations.len(), 1);
        assert_eq!(products[0].variations[0].variation_code, "67292");
    }

    #[test]
    fn zero_identifier_products_do_not_require_a_service_ref() {
        let mut raw = fixed_product(31395, "Cignal ePIN", 200);
        raw.as_object_mut()
            .expect("object")
            .remove("required_credit_party_identifier_fields");
        let products = build_products("PH", "PHL", &[product(raw)]).expect("catalogue");
        let item = &products[0];
        assert!(!item.requires_service_ref);
        assert_eq!(item.required_fields, json!({}));
        assert_eq!(item.service_ref_label, "");
    }

    #[test]
    fn mixed_fixed_and_ranged_groups_get_distinct_slugs_and_names() {
        let mut ranged = fixed_product(54714, "Meralco Postpaid", 100);
        let object = ranged.as_object_mut().expect("object");
        object.insert(
            String::from("type"),
            Value::String(String::from("RANGED_VALUE_PAYMENT")),
        );
        object.insert(
            String::from("destination"),
            json!({
                "unit": "PHP",
                "amount": {"min": 1, "max": 1000, "increment": 1}
            }),
        );
        let products = build_products(
            "PH",
            "PHL",
            &[
                product(fixed_product(67292, "Meralco KLoad 100 PHP", 100)),
                product(ranged),
            ],
        )
        .expect("catalogue");
        assert_eq!(products.len(), 2);
        let fixed = products
            .iter()
            .find(|item| item.amount_kind == "variation")
            .expect("variation product");
        let ranged = products
            .iter()
            .find(|item| item.amount_kind == "ranged")
            .expect("ranged product");
        assert_eq!(fixed.slug, "meralco-electricity-topup");
        assert_eq!(fixed.name, "Meralco Top-up");
        assert_eq!(ranged.slug, "meralco-electricity-bill");
        assert_eq!(ranged.name, "Meralco Postpaid");
    }

    #[test]
    fn flattens_beneficiary_identifier_fields() {
        let mut raw = fixed_product(1, "Test", 100);
        raw.as_object_mut().expect("object").insert(
            String::from("required_beneficiary_fields"),
            json!([["first_name", "last_name"]]),
        );
        let products = build_products("PH", "PHL", &[product(raw)]).expect("catalogue");
        assert_eq!(
            products[0].required_fields,
            json!({
                "credit_party_identifier": ["account_number"],
                "beneficiary": ["first_name", "last_name"]
            })
        );
        assert_eq!(
            products[0].field_labels,
            json!({
                "account_number": "Account number",
                "first_name": "First name",
                "last_name": "Last name"
            })
        );
    }
}
