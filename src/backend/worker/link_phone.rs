use crate::backend::LinkPhoneStatus as Registration;
use whatsapp_rust::prelude::Client;
use whatsapp_rust::usync::{
    UsyncAddressingMode, UsyncContext, UsyncMode, UsyncOutcome, UsyncProtocol, UsyncProtocolKind,
    UsyncProtocolResult, UsyncQuery, UsyncResponse, UsyncUser,
};

pub(super) async fn check(client: &Client, phone: &str) -> (Registration, Option<String>) {
    let Ok(query) = UsyncQuery::new(
        UsyncMode::Query,
        UsyncContext::Interactive,
        vec![
            UsyncProtocol::Contact {
                addressing_mode: UsyncAddressingMode::Pn,
            },
            UsyncProtocol::Lid,
            UsyncProtocol::BusinessVerifiedName,
            UsyncProtocol::Username,
        ],
        vec![UsyncUser::from_phone(phone)],
    ) else {
        return (Registration::Uncertain, None);
    };
    let Ok(response) = client.query_usync(query).await else {
        return (Registration::Uncertain, None);
    };
    let status = classify(phone, &response);
    let lid = if status == Registration::Registered {
        response
            .users
            .first()
            .and_then(|user| match user.protocol(UsyncProtocolKind::Lid) {
                Some(UsyncProtocolResult::Lid(UsyncOutcome::Value(Some(jid)))) if jid.is_lid() => {
                    Some(jid.user_base().to_owned())
                }
                _ => None,
            })
    } else {
        None
    };
    (status, lid)
}

fn classify(phone: &str, response: &UsyncResponse) -> Registration {
    if response
        .protocol_states
        .iter()
        .any(|state| state.protocol == UsyncProtocolKind::Contact && state.error.is_some())
    {
        return Registration::Uncertain;
    }
    let [user] = response.users.as_slice() else {
        return Registration::Uncertain;
    };
    if !user
        .id
        .as_ref()
        .is_some_and(|jid| jid.is_pn() && jid.user_base() == phone)
    {
        return Registration::Uncertain;
    }
    let mut contacts = user
        .protocols
        .iter()
        .filter(|protocol| protocol.kind() == UsyncProtocolKind::Contact);
    let contact = contacts.next();
    if contacts.next().is_some() {
        return Registration::Uncertain;
    }
    match contact {
        Some(UsyncProtocolResult::Contact(UsyncOutcome::Value(contact))) => {
            match contact.contact_type.as_str() {
                "in" => Registration::Registered,
                "out" => Registration::NotRegistered,
                _ => Registration::Uncertain,
            }
        }
        _ => Registration::Uncertain,
    }
}

#[cfg(test)]
mod tests {
    use super::{Registration, classify};
    use whatsapp_rust::usync::UsyncResponse;

    fn response(users: serde_json::Value) -> UsyncResponse {
        serde_json::from_value(serde_json::json!({
            "protocol_states": [],
            "users": users,
        }))
        .unwrap()
    }

    fn user(phone: &str, contact: Option<&str>) -> serde_json::Value {
        let protocols = contact
            .map(|status| {
                vec![serde_json::json!({
                    "type": "contact",
                    "data": { "type": "value", "data": { "contact_type": status } }
                })]
            })
            .unwrap_or_default();
        serde_json::json!({
            "id": whatsapp_rust::prelude::Jid::pn(phone),
            "protocols": protocols
        })
    }

    #[test]
    fn registration_requires_a_matching_explicit_contact_result() {
        let phone = "12025550137";
        assert_eq!(
            classify(
                phone,
                &response(serde_json::json!([user(phone, Some("in"))]))
            ),
            Registration::Registered
        );
        assert_eq!(
            classify(
                phone,
                &response(serde_json::json!([user(phone, Some("out"))]))
            ),
            Registration::NotRegistered
        );
        assert_eq!(
            classify(phone, &response(serde_json::json!([user(phone, None)]))),
            Registration::Uncertain
        );
        assert_eq!(
            classify(
                phone,
                &response(serde_json::json!([user("12025550138", Some("out"))]))
            ),
            Registration::Uncertain
        );
        assert_eq!(
            classify(phone, &response(serde_json::json!([]))),
            Registration::Uncertain
        );
        assert_eq!(
            classify(
                phone,
                &response(serde_json::json!([user(phone, Some("unknown"))]))
            ),
            Registration::Uncertain
        );
        assert_eq!(
            classify(
                phone,
                &response(serde_json::json!([
                    user(phone, Some("in")),
                    user(phone, Some("out"))
                ]))
            ),
            Registration::Uncertain
        );
        let error = serde_json::json!({
            "id": whatsapp_rust::prelude::Jid::pn(phone),
            "protocols": [{"type": "contact", "data": {"type": "error", "data": {"code": 500}}}]
        });
        assert_eq!(
            classify(phone, &response(serde_json::json!([error]))),
            Registration::Uncertain
        );
    }

    #[test]
    fn registration_rejects_any_contact_protocol_error() {
        let phone = "12025550137";
        let result: UsyncResponse = serde_json::from_value(serde_json::json!({
            "protocol_states": [
                {"protocol": "contact"},
                {"protocol": "contact", "error": {"code": 500}}
            ],
            "users": [user(phone, Some("out"))]
        }))
        .unwrap();
        assert_eq!(classify(phone, &result), Registration::Uncertain);
    }

    #[test]
    fn registration_rejects_multiple_contact_results() {
        let phone = "12025550137";
        let mut result = user(phone, Some("out"));
        let other = user(phone, Some("in"));
        result["protocols"]
            .as_array_mut()
            .unwrap()
            .push(other["protocols"][0].clone());
        assert_eq!(
            classify(phone, &response(serde_json::json!([result]))),
            Registration::Uncertain
        );
    }
}
