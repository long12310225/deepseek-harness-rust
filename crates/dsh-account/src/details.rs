//! Platform profile and wallet projections for the account UI.
//!
//! Ports `packages/account/deepseek-account/src/details.ts`: a malformed
//! payload becomes `{status:'failed'}` rather than an error, and wallet
//! decimals stay server-authored strings.

use serde_json::{Value, json};

/// The failed read outcome shared by profile and balance.
#[must_use]
pub fn failed() -> Value {
    json!({ "status": "failed" })
}

/// Project `/auth-api/v0/users/current` into the account profile view.
#[must_use]
pub fn project_profile(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return failed();
    };
    let Some(email) = object.get("email").and_then(Value::as_str) else {
        return failed();
    };
    let identity = object.get("id_profile").and_then(Value::as_object);
    let name = identity
        .and_then(|identity| identity.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let avatar = identity
        .and_then(|identity| identity.get("picture"))
        .and_then(Value::as_str)
        .filter(|picture| !picture.is_empty());
    let mobile = object
        .get("mobile")
        .and_then(Value::as_str)
        .filter(|mobile| !mobile.is_empty())
        .or_else(|| {
            object
                .get("mobile_number")
                .and_then(Value::as_str)
                .filter(|mobile| !mobile.is_empty())
        });
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    json!({
        "status": "ready",
        "value": {
            "id": id,
            "name": name,
            "contact": mobile.or(Some(email)),
            "avatarUrl": avatar,
        },
    })
}

/// Project `/api/v0/users/get_user_summary` into the balance view.
#[must_use]
pub fn project_balance(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return failed();
    };
    let (Some(normal), Some(bonus)) = (
        object.get("normal_wallets").and_then(Value::as_array),
        object.get("bonus_wallets").and_then(Value::as_array),
    ) else {
        return failed();
    };
    let wallets = |wallets: &[Value]| -> Option<Vec<Value>> {
        wallets
            .iter()
            .map(|wallet| {
                let wallet = wallet.as_object()?;
                let currency = wallet.get("currency").and_then(Value::as_str)?;
                let balance = wallet.get("balance").and_then(Value::as_str)?;
                if !matches!(currency, "CNY" | "USD") || !is_decimal(balance) {
                    return None;
                }
                Some(json!({ "currency": currency, "balance": balance }))
            })
            .collect()
    };
    let (Some(normal), Some(bonus)) = (wallets(normal), wallets(bonus)) else {
        return failed();
    };
    json!({
        "status": "ready",
        "value": normal,
        "bonusWallets": bonus,
    })
}

/// The decimal grammar Platform's web client accepts (omitted integer or
/// fraction part, optional exponent).
fn is_decimal(value: &str) -> bool {
    let (mantissa, exponent) = match value.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (value, None),
    };
    if let Some(exponent) = exponent {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent.is_empty() || !exponent.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
    }
    let mantissa = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    match fraction {
        Some(fraction) => {
            (!whole.is_empty() || !fraction.is_empty()) && digits(whole) && digits(fraction)
        }
        None => !whole.is_empty() && digits(whole),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_a_ready_profile() {
        let value = json!({
            "id": "user-1",
            "email": "a@example.com",
            "mobile": "+10000000000",
            "id_profile": { "name": "Ada", "picture": "https://img/a.png" },
        });
        assert_eq!(
            project_profile(&value),
            json!({
                "status": "ready",
                "value": {
                    "id": "user-1",
                    "name": "Ada",
                    "contact": "+10000000000",
                    "avatarUrl": "https://img/a.png",
                },
            })
        );
    }

    #[test]
    fn falls_back_to_email_and_null_identity_fields() {
        let value = json!({ "email": "a@example.com", "id_profile": null });
        assert_eq!(
            project_profile(&value),
            json!({
                "status": "ready",
                "value": { "id": null, "name": null, "contact": "a@example.com", "avatarUrl": null },
            })
        );
    }

    #[test]
    fn rejects_a_profile_without_email() {
        assert_eq!(project_profile(&json!({ "id": "x" })), failed());
    }

    #[test]
    fn projects_wallets_without_parsing_decimals() {
        let value = json!({
            "normal_wallets": [{ "currency": "CNY", "balance": "0E-16" }],
            "bonus_wallets": [{ "currency": "USD", "balance": ".5" }],
        });
        assert_eq!(
            project_balance(&value),
            json!({
                "status": "ready",
                "value": [{ "currency": "CNY", "balance": "0E-16" }],
                "bonusWallets": [{ "currency": "USD", "balance": ".5" }],
            })
        );
    }

    #[test]
    fn rejects_bad_wallets() {
        assert_eq!(
            project_balance(&json!({
                "normal_wallets": [{ "currency": "EUR", "balance": "1" }],
                "bonus_wallets": [],
            })),
            failed()
        );
        assert_eq!(
            project_balance(&json!({
                "normal_wallets": [{ "currency": "CNY", "balance": "nope" }],
                "bonus_wallets": [],
            })),
            failed()
        );
    }
}
