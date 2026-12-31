use super::Message;
use crate::store::Fault;
use serde_json::Value;

const MAX_ENTRIES: usize = 128;
const MAX_CHANGES: usize = 256;
const MAX_MESSAGES: usize = 32;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_ID_BYTES: usize = 256;

pub(super) fn messages(value: &Value, phone_id: &str) -> Result<Vec<Message>, Fault> {
    if string(&value["object"])? != "whatsapp_business_account" {
        return Ok(Vec::new());
    }

    let entries = array(&value["entry"])?;
    if entries.len() > MAX_ENTRIES {
        return Err(invalid());
    }
    let mut changes_left = MAX_CHANGES;
    let mut messages_left = MAX_MESSAGES;
    let mut out = Vec::new();

    for entry in entries {
        let changes = array(&entry["changes"])?;
        changes_left = changes_left
            .checked_sub(changes.len())
            .ok_or_else(invalid)?;
        for change in changes {
            if string(&change["field"])? != "messages" {
                continue;
            }
            let value = &change["value"];
            if string(&value["metadata"]["phone_number_id"])? != phone_id {
                continue;
            }
            if string(&value["messaging_product"])? != "whatsapp" || indirect(value) {
                continue;
            }
            let Some(messages) = value.get("messages") else {
                continue;
            };
            let messages = array(messages)?;
            messages_left = messages_left
                .checked_sub(messages.len())
                .ok_or_else(invalid)?;
            for message in messages {
                if indirect(message) || string(&message["type"])? != "text" {
                    continue;
                }
                out.push(text_message(message, value.get("contacts"))?);
            }
        }
    }
    Ok(out)
}

fn text_message(message: &Value, contacts: Option<&Value>) -> Result<Message, Fault> {
    let actor = string(&message["from"])?;
    if actor.len() > 15 || !digits(actor) {
        return Err(invalid());
    }
    if let Some(contacts) = contacts {
        let contacts = array(contacts)?;
        if contacts.len() > MAX_MESSAGES {
            return Err(invalid());
        }
        let mut matches_actor = false;
        for contact in contacts {
            let wa_id = string(&contact["wa_id"])?;
            if wa_id.len() > 15 || !digits(wa_id) {
                return Err(invalid());
            }
            matches_actor |= wa_id == actor;
        }
        if !matches_actor {
            return Err(invalid());
        }
    }

    let id = string(&message["id"])?;
    if !(1..=MAX_ID_BYTES).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid());
    }
    let timestamp = string(&message["timestamp"])?;
    if !digits(timestamp) {
        return Err(invalid());
    }
    let timestamp_ms = timestamp
        .parse::<i64>()
        .ok()
        .and_then(|seconds| seconds.checked_mul(1000))
        .ok_or_else(invalid)?;
    let text = string(&message["text"]["body"])?;
    if text.len() > MAX_TEXT_BYTES {
        return Err(invalid());
    }

    Ok(Message {
        id: id.to_owned(),
        actor: actor.to_owned(),
        text: text.to_owned(),
        timestamp_ms,
    })
}

fn indirect(value: &Value) -> bool {
    // Leave replies, forwards, ad referrals, and group traffic out of this ingress.
    [
        "context",
        "forwarded",
        "frequently_forwarded",
        "referral",
        "group",
        "group_id",
        "participant",
    ]
    .iter()
    .any(|key| value.get(key).is_some())
        || value
            .get("recipient_type")
            .is_some_and(|kind| kind.as_str() != Some("individual"))
}

fn digits(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit())
}

fn string(value: &Value) -> Result<&str, Fault> {
    value.as_str().ok_or_else(invalid)
}

fn array(value: &Value) -> Result<&[Value], Fault> {
    value.as_array().map(Vec::as_slice).ok_or_else(invalid)
}

fn invalid() -> Fault {
    Fault::Invalid("invalid WhatsApp webhook".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PHONE_ID: &str = "10000000000000001";
    const SENDER: &str = "15550100100";

    fn text(id: &str) -> Value {
        json!({
            "id": id,
            "from": SENDER,
            "timestamp": "1798650000",
            "type": "text",
            "text": { "body": "/pilsner Synthetic message" }
        })
    }

    fn change(phone_id: &str, messages: Vec<Value>) -> Value {
        json!({
            "field": "messages",
            "value": {
                "messaging_product": "whatsapp",
                "metadata": { "phone_number_id": phone_id },
                "messages": messages
            }
        })
    }

    fn webhook(changes: Vec<Value>) -> Value {
        json!({
            "object": "whatsapp_business_account",
            "entry": [{ "id": "10000000000000000", "changes": changes }]
        })
    }

    #[test]
    fn normalizes_direct_text_across_entries_without_changing_ids() {
        let mut first = change(PHONE_ID, vec![text("wamid.ABc=")]);
        first["value"]["contacts"] = json!([{ "wa_id": SENDER }]);
        let mut event = webhook(vec![first]);
        event["entry"].as_array_mut().unwrap().push(json!({
            "id": "10000000000000000",
            "changes": [change(PHONE_ID, vec![text("wamid.aBc=")])]
        }));
        let got = messages(&event, PHONE_ID).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id, "wamid.ABc=");
        assert_eq!(got[1].id, "wamid.aBc=");
        assert_eq!(got[0].actor, SENDER);
        assert_eq!(got[0].timestamp_ms, 1_798_650_000_000);
        assert_eq!(got[0].text, "/pilsner Synthetic message");
    }

    #[test]
    fn ignores_wrong_phone_or_product_statuses_and_nontext() {
        let mut different_product = change(PHONE_ID, vec![json!({})]);
        different_product["value"]["messaging_product"] = json!("other");
        let mut statuses = change(PHONE_ID, vec![]);
        let value = statuses["value"].as_object_mut().unwrap();
        value.remove("messages");
        value.insert("statuses".into(), json!([{ "status": "delivered" }]));
        let event = webhook(vec![
            change("10000000000000002", vec![json!({})]),
            different_product,
            statuses,
            json!({ "field": "group_lifecycle_update" }),
            change(PHONE_ID, vec![json!({ "type": "image" })]),
            change(PHONE_ID, vec![text("wamid.direct")]),
        ]);
        let got = messages(&event, PHONE_ID).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "wamid.direct");
    }

    #[test]
    fn ignores_indirect_text_at_both_nesting_levels() {
        let mut group = change(PHONE_ID, vec![text("wamid.group-value")]);
        group["value"]["group_id"] = json!("fixture-group");
        let mut privacy_safe = vec![group];
        let mut scoped_messages = Vec::new();
        for field in [
            "context",
            "forwarded",
            "referral",
            "group_id",
            "participant",
        ] {
            let mut message = text("wamid.indirect");
            message[field] = json!(null);
            scoped_messages.push(message);
        }
        scoped_messages.push(text("wamid.direct"));
        privacy_safe.push(change(PHONE_ID, scoped_messages));
        let got = messages(&webhook(privacy_safe), PHONE_ID).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "wamid.direct");
    }

    #[test]
    fn rejects_malformed_relevant_input_without_partial_results() {
        for (field, replacement) in [
            ("from", json!("+15550100100")),
            ("from", json!("015550100100")),
            ("from", json!(15550100100_i64)),
            ("id", json!("wamid.with space")),
            ("timestamp", json!("+1798650000")),
            ("timestamp", json!("9223372036854776")),
            ("text", json!({ "body": false })),
        ] {
            let mut malformed = text("wamid.malformed");
            malformed[field] = replacement;
            let event = webhook(vec![change(PHONE_ID, vec![text("wamid.valid"), malformed])]);
            assert!(matches!(
                messages(&event, PHONE_ID),
                Err(Fault::Invalid(message)) if message == "invalid WhatsApp webhook"
            ));
        }

        let mut conflict = change(PHONE_ID, vec![text("wamid.mismatched")]);
        conflict["value"]["contacts"] = json!([{ "wa_id": "15550100101" }]);
        assert!(messages(&webhook(vec![conflict]), PHONE_ID).is_err());
    }

    #[test]
    fn enforces_global_message_budget_and_utf8_byte_budget() {
        let full = change(PHONE_ID, vec![text("wamid.a"); MAX_MESSAGES]);
        assert_eq!(
            messages(&webhook(vec![full.clone()]), PHONE_ID)
                .unwrap()
                .len(),
            MAX_MESSAGES
        );
        let extra = change(PHONE_ID, vec![json!({ "type": "image" })]);
        assert!(messages(&webhook(vec![full, extra]), PHONE_ID).is_err());

        let mut message = text("wamid.large");
        message["text"]["body"] = json!("\u{e9}".repeat(MAX_TEXT_BYTES / 2));
        assert!(
            messages(
                &webhook(vec![change(PHONE_ID, vec![message.clone()])]),
                PHONE_ID
            )
            .is_ok()
        );
        message["text"]["body"] = json!("\u{e9}".repeat(MAX_TEXT_BYTES / 2 + 1));
        assert!(messages(&webhook(vec![change(PHONE_ID, vec![message])]), PHONE_ID).is_err());
    }
}
