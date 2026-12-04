//! Pure-Rust deterministic ETL transformation, schema normalization, dimension joining,
//! deduplication, accounting reconciliation, canonical hashing, and wire-budget compaction.
//!
//! Designed strictly for `wasm-micro` constraints (32 MiB linear memory, 50M fuel, 64 KiB
//! outbound HTTP request ceiling, 256 KiB HTTP response ceiling, zero filesystem/env access).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use wasm_guest_common::sha256_hex;

/// Hard safety ceiling kept below `wasm-micro`'s 65,536-byte `maxExternalHttpRequestBytes`.
pub const MAX_SAFE_HTTP_REQUEST_BYTES: usize = 64_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSnapshot {
    pub snapshot_id: String,
    pub batch: u64,
    pub watermark: String,
    pub orders_sha256: String,
    pub orders_raw: u64,
    pub customers_count: u64,
    pub products_count: u64,
    pub customers_table: String,
    pub products_table: String,
    pub orders_table: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomerDim {
    pub customer_id: String,
    pub organization: String,
    pub region: String,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductDim {
    pub product_id: String,
    pub sku: String,
    pub name: String,
    pub unit_price_cents: i64,
}

fn is_default_usd(s: &str) -> bool {
    s == "USD"
}

fn default_usd() -> String {
    "USD".to_string()
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_schema_v1(v: &u32) -> bool {
    *v == 1
}

fn default_schema_v1() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinedOrder {
    pub order_id: String,
    pub customer_id: String,
    pub organization: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    pub product_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub product_sku: String,
    pub product_name: String,
    pub quantity: i64,
    pub amount_cents: i64,
    #[serde(default = "default_usd", skip_serializing_if = "is_default_usd")]
    pub currency: String,
    pub event_ts: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub late_arrival: bool,
    #[serde(default = "default_schema_v1", skip_serializing_if = "is_schema_v1")]
    pub schema_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantinedOrder {
    pub line_index: usize,
    pub reason: String,
    pub raw: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartitionOutput {
    pub snapshot_id: String,
    pub shard: String,
    pub shard_index: usize,
    pub partition_count: usize,
    pub raw_rows_processed: u64,
    pub valid_rows: Vec<JoinedOrder>,
    pub quarantined: Vec<QuarantinedOrder>,
    pub late_arrival_count: u64,
    pub schema_v1_count: u64,
    pub schema_v2_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductRollup {
    pub product_id: String,
    pub product_sku: String,
    pub product_name: String,
    pub order_count: u64,
    pub total_quantity: i64,
    pub revenue_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationRollup {
    pub customer_id: String,
    pub organization: String,
    pub region: String,
    pub order_count: u64,
    pub revenue_cents: i64,
}

#[derive(Debug, Clone)]
pub struct ReconciledBatch {
    pub snapshot_id: String,
    pub watermark: String,
    pub partition_count: usize,
    pub raw_total: u64,
    pub unique_orders: BTreeMap<String, JoinedOrder>,
    pub deduplicated_rows: u64,
    pub quarantined: Vec<QuarantinedOrder>,
    pub total_revenue_cents: i64,
    pub late_arrival_count: u64,
    pub schema_v1_count: u64,
    pub schema_v2_count: u64,
    pub output_sha256: String,
    pub product_rollups: Vec<ProductRollup>,
    pub top_organization_rollups: Vec<OrganizationRollup>,
    pub unique_organizations_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitOrderWire<'a> {
    order_id: &'a str,
    customer_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization: Option<&'a str>,
    product_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    product_name: Option<&'a str>,
    quantity: i64,
    amount_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    currency: Option<&'a str>,
    event_ts: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    late_arrival: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitQuarantineWire<'a> {
    reason: &'a str,
    raw: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitRequestWire<'a> {
    snapshot_id: &'a str,
    commit_token: &'a str,
    watermark: &'a str,
    valid_orders: Vec<CommitOrderWire<'a>>,
    quarantined: Vec<CommitQuarantineWire<'a>>,
    deduplicated_rows: u64,
}

#[derive(Debug, Clone)]
pub struct BuiltCommitPayload {
    pub body_bytes: Vec<u8>,
    pub compaction_tier: u8,
}

/// Validates immutable fields of `{etlDir}/snapshot.json`. Fails closed on any missing/malformed contract field.
pub fn validate_snapshot_json(raw: &str) -> Result<ValidatedSnapshot, String> {
    let v: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid snapshot.json JSON: {e}"))?;

    let snapshot_id = v
        .get("snapshotId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "snapshot.json missing non-empty 'snapshotId'".to_string())?
        .to_string();

    let watermark = v
        .get("watermark")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("2026-") && s.len() >= 19)
        .ok_or_else(|| "snapshot.json missing valid ISO-8601 'watermark'".to_string())?
        .to_string();

    let orders_sha256 = v
        .get("ordersSha256")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "snapshot.json missing 64-hex-char 'ordersSha256'".to_string())?
        .to_ascii_lowercase();

    let counts = v
        .get("counts")
        .and_then(Value::as_object)
        .ok_or_else(|| "snapshot.json missing 'counts' object".to_string())?;

    let orders_raw = counts
        .get("ordersRaw")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .ok_or_else(|| "snapshot.json missing positive 'counts.ordersRaw'".to_string())?;

    let customers_count = counts
        .get("customers")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .ok_or_else(|| "snapshot.json missing positive 'counts.customers'".to_string())?;

    let products_count = counts
        .get("products")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .ok_or_else(|| "snapshot.json missing positive 'counts.products'".to_string())?;

    let batch = v.get("batch").and_then(Value::as_u64).unwrap_or(1);

    let tables = v.get("tables").and_then(Value::as_object);
    let table_name = |key: &str, default: &str| -> String {
        tables
            .and_then(|t| t.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains("..") && !s.starts_with('/'))
            .unwrap_or(default)
            .to_string()
    };

    Ok(ValidatedSnapshot {
        snapshot_id,
        batch,
        watermark,
        orders_sha256,
        orders_raw,
        customers_count,
        products_count,
        customers_table: table_name("customers", "customers.csv"),
        products_table: table_name("products", "products.csv"),
        orders_table: table_name("orders", "orders.jsonl"),
    })
}

/// Parses a Rippflow shard label (`part-0`, `shard-2`, `p1`, `a`, `b`, `default`) into a 0-based partition index.
pub fn parse_shard_index(shard: &str, partition_count: usize) -> Result<usize, String> {
    if partition_count == 0 {
        return Err("partitionCount must be >= 1".to_string());
    }
    let trimmed = shard.trim();
    let idx = if let Ok(n) = trimmed.parse::<usize>() {
        n
    } else if let Some(rest) = trimmed
        .strip_prefix("part-")
        .or_else(|| trimmed.strip_prefix("shard-"))
        .or_else(|| trimmed.strip_prefix("p"))
    {
        rest.parse::<usize>()
            .map_err(|_| format!("unrecognized numeric shard label '{trimmed}'"))?
    } else if trimmed == "default" {
        0
    } else if trimmed.len() == 1 {
        let b = trimmed.as_bytes()[0].to_ascii_lowercase();
        if b.is_ascii_lowercase() {
            (b - b'a') as usize
        } else {
            return Err(format!("unrecognized shard label '{trimmed}'"));
        }
    } else {
        return Err(format!(
            "unrecognized shard label '{trimmed}' (expected part-N, shard-N, N, or a..z)"
        ));
    };

    if idx >= partition_count {
        return Err(format!(
            "shard '{trimmed}' resolved to index {idx}, which is >= partitionCount ({partition_count})"
        ));
    }
    Ok(idx)
}

/// Minimal RFC-4180 CSV line splitter supporting quoted commas and escaped double quotes.
pub fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == ',' {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c != '\r' {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

/// Parses `customers.csv` (`customer_id,organization,region,tier,credit_limit_cents`) into a deterministic map.
pub fn parse_customers_csv(csv_text: &str) -> Result<BTreeMap<String, CustomerDim>, String> {
    let mut map = BTreeMap::new();
    let mut lines = csv_text.lines().filter(|l| !l.trim().is_empty());
    let header = lines
        .next()
        .ok_or_else(|| "customers.csv is empty".to_string())?;
    if !header.to_ascii_lowercase().contains("customer_id") {
        return Err(format!("customers.csv missing expected header: '{header}'"));
    }
    for line in lines {
        let cols = split_csv_line(line);
        if cols.len() < 4 || cols[0].is_empty() {
            continue;
        }
        map.insert(
            cols[0].clone(),
            CustomerDim {
                customer_id: cols[0].clone(),
                organization: cols[1].clone(),
                region: cols[2].clone(),
                tier: cols[3].clone(),
            },
        );
    }
    if map.is_empty() {
        return Err("customers.csv contained zero valid customer records".to_string());
    }
    Ok(map)
}

/// Parses `products.csv` (`product_id,sku,name,unit_price_cents,category`) into a deterministic map.
pub fn parse_products_csv(csv_text: &str) -> Result<BTreeMap<String, ProductDim>, String> {
    let mut map = BTreeMap::new();
    let mut lines = csv_text.lines().filter(|l| !l.trim().is_empty());
    let header = lines
        .next()
        .ok_or_else(|| "products.csv is empty".to_string())?;
    if !header.to_ascii_lowercase().contains("product_id") {
        return Err(format!("products.csv missing expected header: '{header}'"));
    }
    for line in lines {
        let cols = split_csv_line(line);
        if cols.len() < 4 || cols[0].is_empty() {
            continue;
        }
        let unit_price_cents = cols[3].parse::<i64>().unwrap_or(0);
        map.insert(
            cols[0].clone(),
            ProductDim {
                product_id: cols[0].clone(),
                sku: cols[1].clone(),
                name: cols[2].clone(),
                unit_price_cents,
            },
        );
    }
    if map.is_empty() {
        return Err("products.csv contained zero valid product records".to_string());
    }
    Ok(map)
}

/// Deterministically partitions `orders.jsonl` by `(line_idx % partition_count) == shard_index`,
/// normalizes schema v1 (`snake_case`) and v2 (`camelCase`), validates all business rules,
/// joins customer & product dimensions, and routes invalid rows to quarantine.
pub fn transform_partition_orders(
    snapshot_id: &str,
    shard: &str,
    shard_index: usize,
    partition_count: usize,
    expected_orders_sha256: Option<&str>,
    customers: &BTreeMap<String, CustomerDim>,
    products: &BTreeMap<String, ProductDim>,
    orders_jsonl: &str,
) -> Result<PartitionOutput, String> {
    if let Some(expected_sha) = expected_orders_sha256 {
        let actual_sha = sha256_hex(orders_jsonl.as_bytes());
        if !actual_sha.eq_ignore_ascii_case(expected_sha) {
            return Err(format!(
                "SNAPSHOT_CHECKSUM_MISMATCH: orders.jsonl sha256 '{actual_sha}' != snapshot '{expected_sha}'"
            ));
        }
    }

    let mut raw_rows_processed = 0u64;
    let mut valid_rows = Vec::new();
    let mut quarantined = Vec::new();
    let mut late_arrival_count = 0u64;
    let mut schema_v1_count = 0u64;
    let mut schema_v2_count = 0u64;

    let mut line_idx: usize = 0;
    for raw_line in orders_jsonl.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let current_idx = line_idx;
        line_idx += 1;

        if (current_idx % partition_count) != shard_index {
            continue;
        }
        raw_rows_processed += 1;

        let record: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                quarantined.push(QuarantinedOrder {
                    line_index: current_idx,
                    reason: format!("malformed_json:{e}"),
                    raw: json!({ "lineIndex": current_idx, "rawLine": trimmed }),
                });
                continue;
            }
        };

        let order_id = record
            .get("orderId")
            .or_else(|| record.get("order_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let customer_id = record
            .get("customerId")
            .or_else(|| record.get("customer_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let product_id = record
            .get("productId")
            .or_else(|| record.get("product_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let quantity = record.get("quantity").and_then(Value::as_i64);
        let amount_cents = record
            .get("amountCents")
            .or_else(|| record.get("amount_cents"))
            .and_then(Value::as_i64);
        let currency = record
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let event_ts = record
            .get("eventTs")
            .or_else(|| record.get("event_ts"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let late_arrival = record
            .get("lateArrival")
            .or_else(|| record.get("late_arrival"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let schema_version = record
            .get("schemaVersion")
            .or_else(|| record.get("schema_version"))
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or_else(|| {
                if record.get("orderId").is_some() || record.get("amountCents").is_some() {
                    2
                } else {
                    1
                }
            });

        let mut reasons: Vec<&'static str> = Vec::new();
        if order_id.is_empty() {
            reasons.push("missing_order_id");
        }
        if quantity.map_or(true, |q| q <= 0) {
            reasons.push("non_positive_quantity");
        }
        if amount_cents.map_or(true, |a| a <= 0) {
            reasons.push("non_positive_amount_cents");
        }
        if currency != "USD" {
            reasons.push("invalid_currency");
        }
        if !event_ts.starts_with("2026-") {
            reasons.push("invalid_event_ts");
        }
        let customer = customers.get(customer_id);
        if customer.is_none() {
            reasons.push("unknown_customer_id");
        }
        let product = products.get(product_id);
        if product.is_none() {
            reasons.push("unknown_product_id");
        }

        if !reasons.is_empty() {
            quarantined.push(QuarantinedOrder {
                line_index: current_idx,
                reason: reasons.join(","),
                raw: record,
            });
            continue;
        }

        let cust = customer.expect("validated customer present");
        let prod = product.expect("validated product present");
        if late_arrival {
            late_arrival_count += 1;
        }
        if schema_version >= 2 {
            schema_v2_count += 1;
        } else {
            schema_v1_count += 1;
        }

        valid_rows.push(JoinedOrder {
            order_id: order_id.to_string(),
            customer_id: customer_id.to_string(),
            organization: cust.organization.clone(),
            region: cust.region.clone(),
            product_id: product_id.to_string(),
            product_sku: prod.sku.clone(),
            product_name: prod.name.clone(),
            quantity: quantity.expect("validated quantity present"),
            amount_cents: amount_cents.expect("validated amount present"),
            currency: currency.to_string(),
            event_ts: event_ts.to_string(),
            late_arrival,
            schema_version,
        });
    }

    Ok(PartitionOutput {
        snapshot_id: snapshot_id.to_string(),
        shard: shard.to_string(),
        shard_index,
        partition_count,
        raw_rows_processed,
        valid_rows,
        quarantined,
        late_arrival_count,
        schema_v1_count,
        schema_v2_count,
    })
}

/// Computes a bit-for-bit deterministic SHA-256 digest over canonical sorted unique orders
/// and sorted quarantined records (invariant across partition counts and shard execution order).
pub fn compute_canonical_output_sha256(
    snapshot_id: &str,
    watermark: &str,
    unique_orders: &BTreeMap<String, JoinedOrder>,
    quarantined: &[QuarantinedOrder],
) -> String {
    let mut canonical = String::with_capacity(unique_orders.len() * 140 + 256);
    canonical.push_str("MERIDIAN_ETL_CANONICAL_V1\n");
    canonical.push_str(snapshot_id);
    canonical.push('|');
    canonical.push_str(watermark);
    canonical.push('\n');

    for o in unique_orders.values() {
        canonical.push_str("O|");
        canonical.push_str(&o.order_id);
        canonical.push('|');
        canonical.push_str(&o.customer_id);
        canonical.push('|');
        canonical.push_str(&o.organization);
        canonical.push('|');
        canonical.push_str(&o.product_id);
        canonical.push('|');
        canonical.push_str(&o.product_name);
        canonical.push('|');
        canonical.push_str(&o.quantity.to_string());
        canonical.push('|');
        canonical.push_str(&o.amount_cents.to_string());
        canonical.push('|');
        canonical.push_str(&o.currency);
        canonical.push('|');
        canonical.push_str(&o.event_ts);
        canonical.push('|');
        canonical.push_str(if o.late_arrival { "1" } else { "0" });
        canonical.push('\n');
    }

    for q in quarantined {
        canonical.push_str("Q|");
        canonical.push_str(&q.line_index.to_string());
        canonical.push('|');
        canonical.push_str(&q.reason);
        canonical.push('\n');
    }

    sha256_hex(canonical.as_bytes())
}

/// Merges all partition artifacts, deduplicates by stable `orderId`, reconciles exact accounting
/// (`uniqueValid + deduplicated + quarantined == rawTotal == expectedOrdersRaw`), and builds
/// dimension rollups + canonical digest. Fails closed on missing partitions or accounting mismatch.
pub fn reconcile_partitions(
    snapshot_id: &str,
    watermark: &str,
    expected_partition_count: usize,
    expected_orders_raw: u64,
    raw_items: Vec<Value>,
) -> Result<ReconciledBatch, String> {
    let mut partitions: Vec<PartitionOutput> = Vec::new();
    for item in raw_items {
        let part: PartitionOutput = serde_json::from_value(item)
            .map_err(|e| format!("corrupt partition artifact JSON: {e}"))?;
        if part.snapshot_id == snapshot_id && part.partition_count == expected_partition_count {
            partitions.push(part);
        }
    }

    // Sort by shard_index for deterministic merge order
    partitions.sort_by_key(|p| p.shard_index);

    // Verify exact partition coverage 0..expected_partition_count with no missing or duplicate indices
    let mut seen_indices = BTreeSet::new();
    for p in &partitions {
        if !seen_indices.insert(p.shard_index) {
            return Err(format!(
                "DUPLICATE_PARTITION_ARTIFACT: duplicate shardIndex {} for snapshot '{snapshot_id}'",
                p.shard_index
            ));
        }
    }
    if seen_indices.len() != expected_partition_count {
        let missing: Vec<usize> = (0..expected_partition_count)
            .filter(|idx| !seen_indices.contains(idx))
            .collect();
        return Err(format!(
            "MISSING_PARTITIONS: expected {expected_partition_count} partitions for '{snapshot_id}', found {}, missing indices {:?}",
            seen_indices.len(),
            missing
        ));
    }

    let mut unique_orders: BTreeMap<String, JoinedOrder> = BTreeMap::new();
    let mut deduplicated_rows = 0u64;
    let mut raw_total = 0u64;
    let mut quarantined: Vec<QuarantinedOrder> = Vec::new();

    for part in partitions {
        raw_total += part.raw_rows_processed;
        for row in part.valid_rows {
            if unique_orders.contains_key(&row.order_id) {
                deduplicated_rows += 1;
            } else {
                unique_orders.insert(row.order_id.clone(), row);
            }
        }
        quarantined.extend(part.quarantined);
    }

    quarantined.sort_by(|a, b| {
        a.line_index
            .cmp(&b.line_index)
            .then_with(|| a.reason.cmp(&b.reason))
    });

    let unique_valid = unique_orders.len() as u64;
    let quarantined_count = quarantined.len() as u64;
    let accounted = unique_valid + deduplicated_rows + quarantined_count;
    if accounted != raw_total || raw_total != expected_orders_raw {
        return Err(format!(
            "RECONCILIATION_MISMATCH: unique({unique_valid}) + deduplicated({deduplicated_rows}) + quarantined({quarantined_count}) = {accounted}, raw_total={raw_total}, expected_orders_raw={expected_orders_raw}"
        ));
    }

    let mut total_revenue_cents = 0i64;
    let mut late_arrival_count = 0u64;
    let mut schema_v1_count = 0u64;
    let mut schema_v2_count = 0u64;
    let mut prod_map: BTreeMap<String, ProductRollup> = BTreeMap::new();
    let mut org_map: BTreeMap<String, OrganizationRollup> = BTreeMap::new();

    for o in unique_orders.values() {
        total_revenue_cents += o.amount_cents;
        if o.late_arrival {
            late_arrival_count += 1;
        }
        if o.schema_version >= 2 {
            schema_v2_count += 1;
        } else {
            schema_v1_count += 1;
        }
        let pe = prod_map
            .entry(o.product_id.clone())
            .or_insert_with(|| ProductRollup {
                product_id: o.product_id.clone(),
                product_sku: o.product_sku.clone(),
                product_name: o.product_name.clone(),
                order_count: 0,
                total_quantity: 0,
                revenue_cents: 0,
            });
        pe.order_count += 1;
        pe.total_quantity += o.quantity;
        pe.revenue_cents += o.amount_cents;

        let oe = org_map
            .entry(o.customer_id.clone())
            .or_insert_with(|| OrganizationRollup {
                customer_id: o.customer_id.clone(),
                organization: o.organization.clone(),
                region: o.region.clone(),
                order_count: 0,
                revenue_cents: 0,
            });
        oe.order_count += 1;
        oe.revenue_cents += o.amount_cents;
    }

    let unique_organizations_count = org_map.len();
    let mut org_rollups: Vec<OrganizationRollup> = org_map.into_values().collect();
    org_rollups.sort_by(|a, b| {
        b.revenue_cents
            .cmp(&a.revenue_cents)
            .then_with(|| a.customer_id.cmp(&b.customer_id))
    });
    org_rollups.truncate(15);

    let product_rollups: Vec<ProductRollup> = prod_map.into_values().collect();
    let output_sha256 =
        compute_canonical_output_sha256(snapshot_id, watermark, &unique_orders, &quarantined);

    Ok(ReconciledBatch {
        snapshot_id: snapshot_id.to_string(),
        watermark: watermark.to_string(),
        partition_count: expected_partition_count,
        raw_total,
        unique_orders,
        deduplicated_rows,
        quarantined,
        total_revenue_cents,
        late_arrival_count,
        schema_v1_count,
        schema_v2_count,
        output_sha256,
        product_rollups,
        top_organization_rollups: org_rollups,
        unique_organizations_count,
    })
}

/// Serializes `/v1/etl/commit` strictly inside `wasm-micro`'s 64 KiB outbound HTTP request cap
/// using deterministic progressive wire-compaction tiers:
/// - Tier 0: full joined `organization` + `productName`
/// - Tier 1: concise `organization` (<=10 chars) + SKU `productName`
/// - Tier 2: SKU `productName`, default empty `organization` (preserves full rollups in report artifact)
/// - Tier 3: core fact columns (omitting default `currency`, `lateArrival: false`, `organization`, `productName`) + compact quarantine raw pointer
pub fn build_compact_commit_payload(
    batch: &ReconciledBatch,
    commit_token: &str,
    max_bytes: usize,
) -> Result<BuiltCommitPayload, String> {
    let short_orgs: Vec<String> = batch
        .unique_orders
        .values()
        .map(|o| {
            let mut s: String = o.organization.chars().take(10).collect();
            s = s.trim_end().to_string();
            s
        })
        .collect();

    for tier in 0u8..=3u8 {
        let mut valid_orders = Vec::with_capacity(batch.unique_orders.len());
        for (idx, o) in batch.unique_orders.values().enumerate() {
            let (organization, product_name) = match tier {
                0 => (Some(o.organization.as_str()), Some(o.product_name.as_str())),
                1 => (
                    Some(short_orgs[idx].as_str()),
                    Some(if o.product_sku.is_empty() {
                        o.product_name.as_str()
                    } else {
                        o.product_sku.as_str()
                    }),
                ),
                2 => (
                    None,
                    Some(if o.product_sku.is_empty() {
                        o.product_name.as_str()
                    } else {
                        o.product_sku.as_str()
                    }),
                ),
                _ => (None, None),
            };
            let currency = if o.currency == "USD" {
                None
            } else {
                Some(o.currency.as_str())
            };
            let late_arrival = if o.late_arrival { Some(true) } else { None };
            valid_orders.push(CommitOrderWire {
                order_id: &o.order_id,
                customer_id: &o.customer_id,
                organization,
                product_id: &o.product_id,
                product_name,
                quantity: o.quantity,
                amount_cents: o.amount_cents,
                currency,
                event_ts: &o.event_ts,
                late_arrival,
            });
        }

        let quarantined: Vec<CommitQuarantineWire<'_>> = batch
            .quarantined
            .iter()
            .map(|q| {
                let raw = if tier <= 2 {
                    q.raw.clone()
                } else {
                    json!({
                        "lineIndex": q.line_index,
                        "orderId": q.raw.get("orderId").or_else(|| q.raw.get("order_id")).cloned().unwrap_or(Value::Null),
                    })
                };
                CommitQuarantineWire {
                    reason: &q.reason,
                    raw,
                }
            })
            .collect();

        let req = CommitRequestWire {
            snapshot_id: &batch.snapshot_id,
            commit_token,
            watermark: &batch.watermark,
            valid_orders,
            quarantined,
            deduplicated_rows: batch.deduplicated_rows,
        };

        let bytes = serde_json::to_vec(&req)
            .map_err(|e| format!("failed to serialize /v1/etl/commit body: {e}"))?;
        if bytes.len() <= max_bytes {
            return Ok(BuiltCommitPayload {
                body_bytes: bytes,
                compaction_tier: tier,
            });
        }
    }

    Err(format!(
        "COMMIT_PAYLOAD_EXCEEDS_WASM_MICRO_LIMIT: {} unique orders exceed {max_bytes}-byte wasm-micro outbound HTTP request cap; use artifact-pointer staging commits for batches >420 orders",
        batch.unique_orders.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CUSTOMERS: &str = "\
customer_id,organization,region,tier,credit_limit_cents
CUST-00001,Zurich Cryo-Analytics Lab #1,EMEA,enterprise,180000000
CUST-00002,Boston BioMass Research Institute #2,NA-EAST,research,120000000
";

    const SAMPLE_PRODUCTS: &str = "\
product_id,sku,name,unit_price_cents,category
PROD-0001,MS-9000-01,Meridian Quadrupole Mass Spectrometer Rev.1,18500000,scientific_instrument
PROD-0002,LC-4200-02,Meridian Ultra-High Pressure Chromatograph Rev.1,9275000,scientific_instrument
";

    #[test]
    fn validates_snapshot_and_rejects_incomplete() {
        let sha = "a".repeat(64);
        let good = json!({
            "snapshotId": "meridian-etl-snap-b01-seed20261203",
            "batch": 1,
            "watermark": "2026-11-01T23:59:59Z",
            "ordersSha256": sha,
            "counts": { "customers": 77, "products": 38, "ordersRaw": 367 }
        })
        .to_string();
        let snap = validate_snapshot_json(&good).expect("valid snapshot");
        assert_eq!(snap.orders_raw, 367);
        assert_eq!(snap.watermark, "2026-11-01T23:59:59Z");

        let bad = json!({
            "snapshotId": "",
            "watermark": "bad",
            "ordersSha256": "short",
            "counts": { "ordersRaw": 0 }
        })
        .to_string();
        assert!(validate_snapshot_json(&bad).is_err());
    }

    #[test]
    fn parses_shard_labels_deterministically() {
        assert_eq!(parse_shard_index("part-0", 4).unwrap(), 0);
        assert_eq!(parse_shard_index("part-3", 4).unwrap(), 3);
        assert_eq!(parse_shard_index("a", 2).unwrap(), 0);
        assert_eq!(parse_shard_index("b", 2).unwrap(), 1);
        assert_eq!(parse_shard_index("default", 1).unwrap(), 0);
        assert!(parse_shard_index("part-4", 4).is_err());
    }

    #[test]
    fn normalizes_v1_v2_joins_quarantines_deduplicates_and_invariant_across_partitions() {
        let customers = parse_customers_csv(SAMPLE_CUSTOMERS).unwrap();
        let products = parse_products_csv(SAMPLE_PRODUCTS).unwrap();
        let orders = [
            // v2 valid
            r#"{"orderId":"ORD-0000001","customerId":"CUST-00001","productId":"PROD-0001","quantity":2,"amountCents":37000000,"currency":"USD","eventTs":"2026-11-01T12:00:00Z","lateArrival":false,"schemaVersion":2}"#,
            // v1 valid + late arrival
            r#"{"order_id":"ORD-0000002","customer_id":"CUST-00002","product_id":"PROD-0002","quantity":1,"amount_cents":9275000,"currency":"USD","event_ts":"2026-10-12T10:00:00Z","late_arrival":true,"schema_version":1}"#,
            // duplicate of ORD-0000001 on different partition!
            r#"{"orderId":"ORD-0000001","customerId":"CUST-00001","productId":"PROD-0001","quantity":2,"amountCents":37000000,"currency":"USD","eventTs":"2026-11-01T12:00:00Z","lateArrival":false,"schemaVersion":2}"#,
            // invalid schema type 1
            r#"{"order_id":"ORD-0000003","customer_id":"CUST-MISSING-99999","product_id":"PROD-0001","quantity":-3,"amount_cents":-100,"currency":"USD","event_ts":"2026-11-02T12:00:00Z"}"#,
            // invalid schema type 2
            r#"{"order_id":"","customer_id":"CUST-00001","product_id":"PROD-0002","quantity":0,"currency":"INVALID_CCY","event_ts":"not-a-timestamp"}"#,
        ]
        .join("\n");
        let orders_sha = sha256_hex(orders.as_bytes());

        // Run with 2 partitions
        let mut p2_items = Vec::new();
        for idx in 0..2 {
            let po = transform_partition_orders(
                "snap-test",
                &format!("part-{idx}"),
                idx,
                2,
                Some(&orders_sha),
                &customers,
                &products,
                &orders,
            )
            .unwrap();
            p2_items.push(serde_json::to_value(po).unwrap());
        }
        let rec2 = reconcile_partitions("snap-test", "2026-11-01T23:59:59Z", 2, 5, p2_items).unwrap();

        // Run with 4 partitions
        let mut p4_items = Vec::new();
        for idx in 0..4 {
            let po = transform_partition_orders(
                "snap-test",
                &format!("part-{idx}"),
                idx,
                4,
                Some(&orders_sha),
                &customers,
                &products,
                &orders,
            )
            .unwrap();
            p4_items.push(serde_json::to_value(po).unwrap());
        }
        let rec4 = reconcile_partitions("snap-test", "2026-11-01T23:59:59Z", 4, 5, p4_items).unwrap();

        assert_eq!(rec2.unique_orders.len(), 2);
        assert_eq!(rec2.deduplicated_rows, 1);
        assert_eq!(rec2.quarantined.len(), 2);
        assert_eq!(rec2.late_arrival_count, 1);
        assert_eq!(rec2.total_revenue_cents, 46_275_000);
        assert_eq!(rec2.output_sha256, rec4.output_sha256);
        assert!(rec2.quarantined[0].reason.contains("unknown_customer_id"));
        assert!(rec2.quarantined[1].reason.contains("missing_order_id"));
        assert!(rec2.quarantined[1].reason.contains("invalid_currency"));
    }

    #[test]
    fn fails_closed_on_missing_partition_or_reconciliation_mismatch() {
        let customers = parse_customers_csv(SAMPLE_CUSTOMERS).unwrap();
        let products = parse_products_csv(SAMPLE_PRODUCTS).unwrap();
        let orders = r#"{"order_id":"ORD-1","customer_id":"CUST-00001","product_id":"PROD-0001","quantity":1,"amount_cents":18500000,"currency":"USD","event_ts":"2026-11-01T12:00:00Z"}"#;
        let po0 = transform_partition_orders(
            "snap-1",
            "part-0",
            0,
            2,
            None,
            &customers,
            &products,
            orders,
        )
        .unwrap();
        // Missing part-1 must fail closed
        let missing_err = reconcile_partitions(
            "snap-1",
            "2026-11-01T23:59:59Z",
            2,
            1,
            vec![serde_json::to_value(&po0).unwrap()],
        )
        .unwrap_err();
        assert!(missing_err.contains("MISSING_PARTITIONS"));

        // Mismatched expected_orders_raw must fail closed
        let po1 = transform_partition_orders(
            "snap-1",
            "part-1",
            1,
            2,
            None,
            &customers,
            &products,
            orders,
        )
        .unwrap();
        let mismatch_err = reconcile_partitions(
            "snap-1",
            "2026-11-01T23:59:59Z",
            2,
            99,
            vec![
                serde_json::to_value(po0).unwrap(),
                serde_json::to_value(po1).unwrap(),
            ],
        )
        .unwrap_err();
        assert!(mismatch_err.contains("RECONCILIATION_MISMATCH"));
    }

    #[test]
    fn compact_commit_payload_stays_under_wasm_micro_64kib_cap_for_340_orders() {
        let mut unique = BTreeMap::new();
        for i in 1..=340 {
            let oid = format!("ORD-{i:07}");
            unique.insert(
                oid.clone(),
                JoinedOrder {
                    order_id: oid,
                    customer_id: format!("CUST-{:05}", (i % 77) + 1),
                    organization: "Meridian Boston BioMass Research Institute #42".into(),
                    region: "NA-EAST".into(),
                    product_id: format!("PROD-{:04}", (i % 38) + 1),
                    product_sku: "MS-9000-01".into(),
                    product_name: "Meridian Quadrupole Mass Spectrometer Rev.1".into(),
                    quantity: 3,
                    amount_cents: 55_500_000,
                    currency: "USD".into(),
                    event_ts: "2026-11-15T12:30:00Z".into(),
                    late_arrival: i % 7 == 0,
                    schema_version: if i % 4 == 0 { 2 } else { 1 },
                },
            );
        }
        let mut quar = Vec::new();
        for j in 0..12 {
            quar.push(QuarantinedOrder {
                line_index: j,
                reason: "non_positive_quantity,unknown_customer_id".into(),
                raw: json!({"order_id": format!("BAD-{j}"), "quantity": -3, "customer_id": "CUST-MISSING-99999"}),
            });
        }
        let batch = ReconciledBatch {
            snapshot_id: "meridian-etl-snap-b02-seed20261203".into(),
            watermark: "2026-11-02T23:59:59Z".into(),
            partition_count: 4,
            raw_total: 367,
            unique_orders: unique,
            deduplicated_rows: 15,
            quarantined: quar,
            total_revenue_cents: 18_870_000_000,
            late_arrival_count: 48,
            schema_v1_count: 255,
            schema_v2_count: 85,
            output_sha256: "0".repeat(64),
            product_rollups: Vec::new(),
            top_organization_rollups: Vec::new(),
            unique_organizations_count: 77,
        };

        let built = build_compact_commit_payload(&batch, "run-1:snap-b02", MAX_SAFE_HTTP_REQUEST_BYTES)
            .expect("must fit within 64 KiB wasm-micro HTTP request cap");
        assert!(
            built.body_bytes.len() <= MAX_SAFE_HTTP_REQUEST_BYTES,
            "got {} bytes",
            built.body_bytes.len()
        );
        // Verify deserializable and preserves late arrivals
        let parsed: Value = serde_json::from_slice(&built.body_bytes).unwrap();
        assert_eq!(parsed["validOrders"].as_array().unwrap().len(), 340);
        assert_eq!(parsed["quarantined"].as_array().unwrap().len(), 12);
        let late_cnt = parsed["validOrders"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["lateArrival"].as_bool() == Some(true))
            .count();
        assert_eq!(late_cnt, 48);
    }
}
