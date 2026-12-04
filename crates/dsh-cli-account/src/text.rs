//! Locale dictionary text with `{name}` placeholders.
//!
//! Ports `packages/connector/cli-account/src/text.ts`.

use std::collections::BTreeMap;

use crate::types::CliAccountDictionaries;

/// Render one dictionary key in every language the dictionaries hold.
#[must_use]
pub fn account_text(
    dictionaries: &CliAccountDictionaries,
    key: &str,
    params: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut text = BTreeMap::new();
    for (language, dictionary) in dictionaries {
        let template = dictionary.get(key).map_or("", String::as_str);
        text.insert(language.clone(), fill(template, params));
    }
    if let Some(english) = dictionaries.get("en") {
        let template = english.get(key).map_or("", String::as_str);
        text.insert("en".to_owned(), fill(template, params));
    }
    text
}

/// Replace each `{word}` with its parameter, leaving unknown placeholders.
#[must_use]
pub fn fill(template: &str, params: &BTreeMap<String, String>) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            output.push_str(&rest[open..]);
            return output;
        };
        let name = &after[..close];
        let word = !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_');
        if word && let Some(value) = params.get(name) {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(name);
            output.push('}');
        }
        rest = &after[close + 1..];
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dictionaries() -> CliAccountDictionaries {
        BTreeMap::from([
            (
                "en".to_owned(),
                BTreeMap::from([
                    ("hello".to_owned(), "Hello {name}!".to_owned()),
                    ("plain".to_owned(), "No placeholders".to_owned()),
                ]),
            ),
            (
                "zh".to_owned(),
                BTreeMap::from([("hello".to_owned(), "你好，{name}！".to_owned())]),
            ),
        ])
    }

    #[test]
    fn fills_every_language_and_keeps_unknown_placeholders() {
        let params = BTreeMap::from([
            ("name".to_owned(), "Ada".to_owned()),
            ("unused".to_owned(), "x".to_owned()),
        ]);
        let text = account_text(&dictionaries(), "hello", &params);
        assert_eq!(text["en"], "Hello Ada!");
        assert_eq!(text["zh"], "你好，Ada！");
        assert_eq!(fill("{missing} and {name}", &params), "{missing} and Ada");
        assert_eq!(fill("brace {not a word}", &params), "brace {not a word}");
        assert_eq!(fill("open {name", &params), "open {name");
        assert_eq!(
            account_text(&dictionaries(), "plain", &params)["en"],
            "No placeholders"
        );
    }
}
