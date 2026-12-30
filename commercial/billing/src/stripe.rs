use crate::{Db, Interval, Receipt, Subscription, stripe_id, valid_id};
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::Sha256;
use std::{collections::BTreeMap, time::Duration};
use url::Url;
use zeroize::Zeroizing;

const VERSION: &str = "2026-07-29.dahlia";
type Fields = Vec<(&'static str, String)>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    #[serde(skip_serializing)]
    pub stripe_price: String,
    pub display: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    pub monthly: Price,
    pub annual: Price,
    pub max_machines: u32,
    pub checkout_label: String,
}

impl Pricing {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            stripe_id(&self.monthly.stripe_price, "price_")
                && stripe_id(&self.annual.stripe_price, "price_")
                && self.monthly.stripe_price != self.annual.stripe_price,
            "invalid price configuration"
        );
        ensure!(
            (1..=1000).contains(&self.max_machines),
            "invalid maximum seat quantity"
        );
        ensure!(
            !self.monthly.display.trim().is_empty()
                && self.monthly.display.len() <= 60
                && !self.annual.display.trim().is_empty()
                && self.annual.display.len() <= 60,
            "invalid display pricing"
        );
        ensure!(
            self.checkout_label.len() <= 80
                && valid_id(&self.checkout_label)
                && self
                    .checkout_label
                    .rsplit_once('-')
                    .is_some_and(|(_, suffix)| suffix.len() == 8
                        && suffix.bytes().all(|b| b.is_ascii_alphabetic())),
            "Checkout label must end in eight random letters"
        );
        Ok(())
    }
    pub fn price(&self, interval: Interval) -> &Price {
        match interval {
            Interval::Monthly => &self.monthly,
            Interval::Annual => &self.annual,
        }
    }
    fn known_price(&self, id: &str) -> bool {
        id == self.monthly.stripe_price || id == self.annual.stripe_price
    }
}

pub struct Client {
    client: reqwest::Client,
    key: Zeroizing<String>,
    endpoint: Url,
}

#[derive(Deserialize)]
struct Redirect {
    url: String,
}

#[derive(Deserialize)]
pub struct CheckoutSession {
    pub id: String,
    pub status: String,
    url: Option<String>,
    livemode: bool,
    customer: Option<String>,
    subscription: Option<String>,
}

impl CheckoutSession {
    pub fn redirect(&self) -> Result<String> {
        ensure!(self.status == "open", "Checkout session is not open");
        hosted(
            self.url.as_deref().context("Checkout session has no URL")?,
            "checkout.stripe.com",
        )
    }
}

impl Client {
    pub fn new(test_key: String) -> Result<Self> {
        ensure!(
            // Stripe CLI issues a separately prefixed restricted test key
            // for temporary, claimable sandboxes. Live and secret keys stay out.
            ["rk_test_", "rkcs_test_"].iter().any(|prefix| {
                test_key.strip_prefix(prefix).is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                })
            }),
            "a Stripe test restricted key is required"
        );
        Self::for_endpoint(test_key, "https://api.stripe.com/".parse()?, true)
    }

    fn for_endpoint(key: String, endpoint: Url, https_only: bool) -> Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(https_only)
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self {
            client,
            key: Zeroizing::new(key),
            endpoint,
        })
    }

    #[doc(hidden)]
    pub fn test_fixture(endpoint: Url) -> Result<Self> {
        ensure!(
            endpoint.scheme() == "http" && endpoint.host_str() == Some("127.0.0.1"),
            "fixture must use IPv4 loopback"
        );
        Self::for_endpoint("fixture-only".into(), endpoint, false)
    }

    async fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        fields: Option<Fields>,
        key: Option<&str>,
    ) -> Result<T> {
        let endpoint = self.endpoint.join(path)?;
        let request = if fields.is_some() {
            self.client.post(endpoint)
        } else {
            self.client.get(endpoint)
        };
        let mut request = request
            .bearer_auth(self.key.as_str())
            .header("Stripe-Version", VERSION);
        if let Some(fields) = fields {
            request = request.form(&fields);
        }
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Stripe connection failed"))?;
        ensure!(
            response.status().is_success(),
            "Stripe returned HTTP {}",
            response.status()
        );
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("Stripe response interrupted"))?
        {
            ensure!(
                body.len() + chunk.len() <= 1024 * 1024,
                "Stripe response exceeds limit"
            );
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("unexpected Stripe response"))
    }

    pub async fn checkout(
        &self,
        config: &Pricing,
        origin: &Url,
        org: &str,
        interval: Interval,
        quantity: u32,
        attempt: &crate::Attempt,
    ) -> Result<CheckoutSession> {
        let mut fields = vec![
            ("mode", "subscription".into()),
            (
                "line_items[0][price]",
                config.price(interval).stripe_price.clone(),
            ),
            ("line_items[0][quantity]", quantity.to_string()),
            ("client_reference_id", org.into()),
            (
                "subscription_data[metadata][pilsner_organization]",
                org.into(),
            ),
            (
                "subscription_data[metadata][pilsner_attempt]",
                attempt.reference.clone(),
            ),
            (
                "success_url",
                origin.join("account?checkout=returned")?.into(),
            ),
            (
                "cancel_url",
                origin.join("pricing?checkout=cancelled")?.into(),
            ),
            ("integration_identifier", config.checkout_label.clone()),
            ("expires_at", attempt.expires_at.to_string()),
        ];
        if let Some(customer) = &attempt.customer {
            ensure!(stripe_id(customer, "cus_"), "invalid Checkout customer");
            fields.push(("customer", customer.clone()));
        }
        let result: CheckoutSession = self
            .call(
                "v1/checkout/sessions",
                Some(fields),
                Some(&attempt.reference),
            )
            .await?;
        ensure!(
            !result.livemode && stripe_id(&result.id, "cs_test_"),
            "unexpected Checkout session"
        );
        Ok(result)
    }

    pub async fn checkout_status(&self, session: &str) -> Result<CheckoutSession> {
        ensure!(stripe_id(session, "cs_test_"), "invalid checkout session");
        let result: CheckoutSession = self
            .call(&format!("v1/checkout/sessions/{session}"), None, None)
            .await?;
        ensure!(
            result.id == session && !result.livemode,
            "unexpected Checkout session"
        );
        Ok(result)
    }

    pub async fn portal(&self, origin: &Url, subscription: &Subscription) -> Result<String> {
        let result: Redirect = self
            .call(
                "v1/billing_portal/sessions",
                Some(vec![
                    ("customer", subscription.customer.clone()),
                    ("return_url", origin.join("account")?.into()),
                ]),
                None,
            )
            .await?;
        hosted(&result.url, "billing.stripe.com")
    }

    async fn subscription_status(&self, subscription: &str, customer: &str) -> Result<String> {
        ensure!(
            stripe_id(subscription, "sub_") && stripe_id(customer, "cus_"),
            "invalid subscription scope"
        );
        let result: Value = self
            .call(&format!("v1/subscriptions/{subscription}"), None, None)
            .await?;
        ensure!(
            result["id"] == subscription
                && result["customer"] == customer
                && result["livemode"] == false,
            "unexpected subscription response"
        );
        Ok(result["status"]
            .as_str()
            .context("subscription status missing")?
            .to_owned())
    }

    pub(crate) async fn is_terminal(&self, subscription: &Subscription) -> Result<bool> {
        let status = self
            .subscription_status(&subscription.subscription, &subscription.customer)
            .await?;
        Ok(matches!(status.as_str(), "canceled" | "incomplete_expired"))
    }

    pub(crate) async fn expired_unpaid(
        &self,
        checkout: &CheckoutSession,
    ) -> Result<Option<(String, String)>> {
        let (Some(customer), Some(subscription)) = (&checkout.customer, &checkout.subscription)
        else {
            return Ok(None);
        };
        let status = self.subscription_status(subscription, customer).await?;
        Ok((status == "incomplete_expired").then(|| (customer.clone(), subscription.clone())))
    }

    pub async fn current_quantity(&self, subscription: &Subscription) -> Result<u32> {
        let result: Value = self
            .call(
                &format!("v1/subscriptions/{}", subscription.subscription),
                None,
                None,
            )
            .await?;
        ensure!(
            result["id"] == subscription.subscription
                && result["customer"] == subscription.customer
                && result["livemode"] == false,
            "unexpected subscription response"
        );
        let items = result["items"]["data"]
            .as_array()
            .context("subscription has no items")?;
        let item = items
            .iter()
            .find(|item| item["id"] == subscription.item)
            .context("subscription item changed")?;
        Ok(item["quantity"]
            .as_u64()
            .context("subscription quantity is missing")?
            .try_into()?)
    }

    pub async fn quantity(
        &self,
        subscription: &Subscription,
        paid_increase: bool,
        quantity: u32,
        attempt: &str,
    ) -> Result<bool> {
        let fields = vec![
            ("items[0][id]", subscription.item.clone()),
            ("items[0][quantity]", quantity.to_string()),
            (
                "proration_behavior",
                (if paid_increase {
                    "always_invoice"
                } else {
                    "none"
                })
                .into(),
            ),
            ("payment_behavior", "pending_if_incomplete".into()),
        ];
        let result: Value = self
            .call(
                &format!("v1/subscriptions/{}", subscription.subscription),
                Some(fields),
                Some(attempt),
            )
            .await?;
        ensure!(
            result["id"] == subscription.subscription && result["livemode"] == false,
            "unexpected subscription response"
        );
        Ok(!result["pending_update"].is_null())
    }

    pub async fn reconcile(&self, db: &Db, config: &Pricing, id: &str) -> Result<()> {
        ensure!(stripe_id(id, "in_"), "invalid invoice ID");
        let invoice: Invoice = self.call(&format!("v1/invoices/{id}"), None, None).await?;
        ensure!(
            invoice.id == id && !invoice.livemode,
            "invoice scope mismatch"
        );
        if invoice.status != "paid" {
            return Ok(());
        }
        let recurring = matches!(
            invoice.billing_reason.as_str(),
            "subscription_create" | "subscription_cycle"
        );
        if !recurring && invoice.billing_reason != "subscription_update" {
            return db.ignore(id, "not a subscription purchase");
        }
        let Some(details) = invoice.parent.and_then(|p| p.subscription_details) else {
            return db.ignore(id, "no subscription details");
        };
        let Some(org) = details.metadata.get("pilsner_organization") else {
            return db.ignore(id, "not a Pilsner subscription");
        };
        let Some(attempt) = details.metadata.get("pilsner_attempt") else {
            return db.ignore(id, "no Checkout attempt");
        };
        let binding = db.purchase_binding(org, attempt, &details.subscription)?;
        use crate::PurchaseBinding;
        if binding == PurchaseBinding::Unrelated {
            return db.ignore(id, "unknown or retired purchase");
        }
        let customer = invoice.customer.context("invoice is missing customer")?;
        ensure!(
            stripe_id(&customer, "cus_") && stripe_id(&details.subscription, "sub_"),
            "invalid invoice scope"
        );
        let replacement = if let PurchaseBinding::Replacement {
            session,
            customer: expected,
            interval,
            ..
        } = binding
        {
            if invoice.billing_reason != "subscription_create" || customer != expected {
                return db.ignore(id, "invoice does not match the replacement Checkout");
            }
            let completed = self.checkout_status(&session).await?;
            if completed.status == "open" {
                return Ok(());
            }
            if completed.status != "complete"
                || completed.customer.as_deref() != Some(&customer)
                || completed.subscription.as_deref() != Some(&details.subscription)
            {
                return db.ignore(id, "Checkout did not complete for this subscription");
            }
            Some((session, config.price(interval).stripe_price.as_str()))
        } else {
            None
        };
        let page: Lines = self
            .call(&format!("v1/invoices/{id}/lines?limit=100"), None, None)
            .await?;
        ensure!(!page.has_more, "invoice has too many lines to reconcile");
        let mut matching = page.data.into_iter().filter_map(|line| {
            let details = line.parent?.subscription_item_details?;
            let pricing = line.pricing?.price_details?;
            if !config.known_price(&pricing.price)
                || replacement
                    .as_ref()
                    .is_some_and(|(_, expected)| &pricing.price != expected)
                || details.proration == recurring
                || (!recurring && line.amount <= 0)
            {
                return None;
            }
            Some((line.period, line.quantity?, details.subscription_item))
        });
        let Some((period, quantity, item)) = matching.next() else {
            return db.ignore(id, "no matching Enterprise invoice line");
        };
        ensure!(
            matching.next().is_none(),
            "ambiguous Enterprise invoice lines"
        );
        ensure!(
            stripe_id(&item, "si_") && (1..=config.max_machines).contains(&quantity),
            "invalid purchase quantity"
        );
        let paid_at = invoice
            .status_transitions
            .paid_at
            .context("paid invoice has no payment time")?;
        ensure!(
            paid_at > 0 && period.end > period.start && period.end > paid_at,
            "invalid paid period"
        );
        let receipt = Receipt {
            invoice_id: id.into(),
            organization: org.clone(),
            license_id: format!("license_{org}"),
            paid_at,
            expires_at: period.end,
            quantity,
        };
        db.record(
            &receipt,
            &Subscription {
                customer,
                subscription: details.subscription,
                item,
            },
            crate::InvoiceEvidence {
                attempt,
                period_start: period.start,
                recurring,
                replacement_session: replacement.as_ref().map(|(session, _)| session.as_str()),
            },
        )
    }
}

fn hosted(value: &str, host: &str) -> Result<String> {
    let url = Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some(host)
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none(),
        "unexpected Stripe redirect"
    );
    Ok(url.into())
}

#[derive(Deserialize)]
struct Invoice {
    id: String,
    livemode: bool,
    status: String,
    billing_reason: String,
    customer: Option<String>,
    status_transitions: Transitions,
    parent: Option<InvoiceParent>,
}
#[derive(Deserialize)]
struct Transitions {
    paid_at: Option<i64>,
}
#[derive(Deserialize)]
struct InvoiceParent {
    subscription_details: Option<InvoiceSubscription>,
}
#[derive(Deserialize)]
struct InvoiceSubscription {
    subscription: String,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}
#[derive(Deserialize)]
struct Lines {
    data: Vec<Line>,
    has_more: bool,
}
#[derive(Deserialize)]
struct Line {
    amount: i64,
    quantity: Option<u32>,
    period: Period,
    parent: Option<LineParent>,
    pricing: Option<LinePricing>,
}
#[derive(Deserialize)]
struct Period {
    start: i64,
    end: i64,
}
#[derive(Deserialize)]
struct LineParent {
    subscription_item_details: Option<LineSubscription>,
}
#[derive(Deserialize)]
struct LineSubscription {
    proration: bool,
    subscription_item: String,
}
#[derive(Deserialize)]
struct LinePricing {
    price_details: Option<LinePrice>,
}
#[derive(Deserialize)]
struct LinePrice {
    price: String,
}

#[derive(Deserialize)]
pub struct Event {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub livemode: bool,
    pub data: EventData,
}
#[derive(Deserialize)]
pub struct EventData {
    pub object: Value,
}

pub fn verified_event(secret: &str, header: &str, raw: &[u8], now: i64) -> Result<Event> {
    ensure!(header.len() <= 4096, "invalid signature");
    let fields: Vec<_> = header
        .split(',')
        .filter_map(|pair| pair.trim().split_once('='))
        .collect();
    let mut times = fields.iter().filter(|(key, _)| *key == "t");
    let (_, time) = times.next().context("missing signature time")?;
    ensure!(times.next().is_none(), "duplicate signature time");
    let timestamp: i64 = time.parse()?;
    ensure!(timestamp.abs_diff(now) <= 300, "stale signature");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(time.as_bytes());
    mac.update(b".");
    mac.update(raw);
    let sig = fields
        .iter()
        .filter(|(key, _)| *key == "v1")
        .filter_map(|(_, value)| decode_hex(value))
        .any(|signature| mac.clone().verify_slice(&signature).is_ok());
    ensure!(sig, "invalid signature");
    let event: Event = serde_json::from_slice(raw)?;
    ensure!(
        !event.livemode && stripe_id(&event.id, "evt_"),
        "invalid event scope"
    );
    Ok(event)
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[(index * 2)..(index * 2 + 2)], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::Client;

    #[test]
    fn accepts_only_restricted_sandbox_credentials() {
        for key in ["rk_test_Abc123", "rkcs_test_Abc123"] {
            assert!(Client::new(key.into()).is_ok());
        }
        for key in [
            "rk_test_",
            "rkcs_test_",
            "rk_test_Abc\n",
            "rkcs_test_Abc xyz",
            "sk_test_Abc123",
            "sk_live_Abc123",
            "rk_live_Abc123",
            "rkcs_live_Abc123",
        ] {
            assert!(Client::new(key.into()).is_err());
        }
    }
}
