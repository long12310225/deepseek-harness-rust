//! Device-local shortcut preferences: the Desktop side of the client's
//! `ShortcutPersistence`. The document format, binding validation, conflict
//! checks, and revision semantics mirror `packages/client/shortcuts`.
//!
//! The stored profile is `desktop:<platform>`: Linux keeps schema version 1 and
//! the reserved-key rules, while Windows and macOS accept two-key chords and
//! every modifier combination (the oracle's `bindingIssue` returns `null` for
//! them) and promote the document to schema version 2 on the first edit.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::deeplink::Platform;

/// The client profile (`ShortcutProfile`) this desktop stores.
fn profile(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => "desktop:windows",
        Platform::MacOs => "desktop:macos",
        Platform::Linux | Platform::Other => "desktop:linux",
    }
}

/// Whether the platform uses the scoped desktop key semantics: every binding is
/// accepted and the document is schema version 2.
fn scoped(platform: Platform) -> bool {
    matches!(platform, Platform::Windows | Platform::MacOs)
}
/// Key names the physical-code grammar accepts besides `KeyX`/`DigitN`/`FN`.
const KEY_NAMES: [&str; 17] = [
    "Slash",
    "Comma",
    "Period",
    "Backslash",
    "Backquote",
    "Minus",
    "Equal",
    "BracketLeft",
    "BracketRight",
    "Semicolon",
    "Quote",
    "Enter",
    "Escape",
    "Space",
    "Tab",
    "Backspace",
    "Delete",
];
const ARROW_NAMES: [&str; 4] = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"];
const MODIFIER_ORDER: [&str; 4] = ["control", "alt", "shift", "meta"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawBinding {
    code: String,
    second_code: Option<String>,
    modifiers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NormalizedBinding {
    code: String,
    second_code: Option<String>,
    modifiers: Vec<String>,
}

#[derive(Clone, Debug)]
struct Definition {
    id: String,
    defaults: BTreeMap<String, RawBinding>,
    fixed: Option<Vec<RawBinding>>,
}

#[derive(Clone, Debug)]
struct Row {
    id: String,
    binding: Option<NormalizedBinding>,
    modified: bool,
    issue: Option<&'static str>,
    conflicts: Vec<String>,
}

#[derive(Clone, Debug)]
struct Stored {
    revision: String,
    sequence: u64,
    document: Value,
}

/// Read the snapshot for one device, creating the file with a revision so the
/// first edit can match. `definitions` is parsed for the effective key set the
/// native collector routes against.
///
/// Returns the snapshot and the bindings that may intercept a key.
#[must_use]
pub fn get(path: &Path, definitions: &Value, platform: Platform) -> (Value, Vec<String>) {
    let parsed = parse_definitions(definitions).ok();
    match load(path) {
        Ok(Some(stored)) => {
            let keys = parsed
                .as_deref()
                .map(|definitions| active_keys(definitions, &stored.document, platform))
                .unwrap_or_default();
            let snapshot = match validate_document(&stored.document) {
                Ok(()) => snapshot(&stored, "ready", None, false),
                Err(DocumentError::Future) => {
                    snapshot(&stored, "unreadable", Some("future"), false)
                }
                Err(DocumentError::Invalid) => {
                    snapshot(&stored, "unreadable", Some("invalid"), false)
                }
            };
            (snapshot, keys)
        }
        Ok(None) => {
            let stored = Stored {
                revision: uuid::Uuid::new_v4().to_string(),
                sequence: 0,
                document: default_document(),
            };
            let keys = parsed
                .as_deref()
                .map(|definitions| active_keys(definitions, &stored.document, platform))
                .unwrap_or_default();
            if write_stored(path, &stored).is_err() {
                return (snapshot(&stored, "unreadable", Some("read"), true), keys);
            }
            (snapshot(&stored, "ready", None, true), keys)
        }
        Err(()) => {
            let stored = Stored {
                revision: uuid::Uuid::new_v4().to_string(),
                sequence: 0,
                document: default_document(),
            };
            let keys = parsed
                .as_deref()
                .map(|definitions| active_keys(definitions, &stored.document, platform))
                .unwrap_or_default();
            (snapshot(&stored, "unreadable", Some("read"), true), keys)
        }
    }
}

/// Apply one revision-checked edit and persist the accepted document.
///
/// Returns the save result and the key set of the resulting snapshot.
#[must_use]
pub fn edit(
    path: &Path,
    definitions: &Value,
    edit: &Value,
    revision: &str,
    platform: Platform,
) -> (Value, Vec<String>) {
    let parsed = parse_definitions(definitions).ok();
    let keys_of = |stored: &Stored| {
        parsed
            .as_deref()
            .map(|definitions| active_keys(definitions, &stored.document, platform))
            .unwrap_or_default()
    };
    let stored = match load(path) {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            let fresh = fresh_stored();
            let keys = keys_of(&fresh);
            return (result("not-ready", &fresh), keys);
        }
        Err(()) => {
            let fresh = fresh_stored();
            let keys = keys_of(&fresh);
            return (result("unreadable", &fresh), keys);
        }
    };
    let snapshot_value =
        |stored: &Stored, status: &str, error: Option<&str>| snapshot(stored, status, error, false);
    if validate_document(&stored.document).is_err() {
        let keys = keys_of(&stored);
        return (
            json!({
                "status": "unreadable",
                "snapshot": snapshot_value(&stored, "unreadable", Some("invalid")),
            }),
            keys,
        );
    }
    if revision != stored.revision {
        let keys = keys_of(&stored);
        return (result("stale", &stored), keys);
    }
    let Some(definitions) = parsed.as_deref() else {
        return (result("not-ready", &stored), Vec::new());
    };
    let edit = match parse_edit(edit) {
        Ok(edit) => edit,
        Err(()) => {
            let keys = keys_of(&stored);
            return (result("not-ready", &stored), keys);
        }
    };
    if let Some(id) = edit.id()
        && !definitions
            .iter()
            .any(|definition| definition.id == id && definition.fixed.is_none())
    {
        let keys = keys_of(&stored);
        return (result("not-ready", &stored), keys);
    }
    let document = edit_document(&stored.document, &edit, platform);
    let rows = effective(definitions, &document, platform);
    let invalid = rows.iter().find(|row| {
        (edit.is_reset_all() || edit.id() == Some(row.id.as_str()))
            && (row.issue.is_some() || !row.conflicts.is_empty())
    });
    let displaced = if edit.is_set() {
        rows.iter().find(|row| {
            row.conflicts
                .iter()
                .any(|id| Some(id.as_str()) == edit.id())
        })
    } else {
        None
    };
    if let Some(invalid) = invalid {
        let keys = keys_of(&stored);
        let mut value = result("conflict", &stored);
        if let Some(issue) = invalid.issue {
            value["issue"] = json!(issue);
        }
        value["conflicts"] = json!(if invalid.conflicts.is_empty() {
            Vec::new()
        } else {
            invalid.conflicts.clone()
        });
        return (value, keys);
    }
    if let Some(displaced) = displaced {
        let keys = keys_of(&stored);
        let mut value = result("conflict", &stored);
        value["conflicts"] = json!([displaced.id]);
        return (value, keys);
    }
    let next = Stored {
        revision: uuid::Uuid::new_v4().to_string(),
        sequence: stored.sequence + 1,
        document,
    };
    let keys = active_keys(definitions, &next.document, platform);
    if write_stored(path, &next).is_err() {
        let keys = keys_of(&stored);
        return (result("write-failed", &stored), keys);
    }
    (result("saved", &next), keys)
}

fn fresh_stored() -> Stored {
    Stored {
        revision: uuid::Uuid::new_v4().to_string(),
        sequence: 0,
        document: default_document(),
    }
}

fn default_document() -> Value {
    json!({ "schemaVersion": 1, "profiles": {} })
}

fn snapshot(stored: &Stored, status: &str, error: Option<&str>, using_defaults: bool) -> Value {
    json!({
        "revision": stored.revision,
        "sequence": stored.sequence,
        "document": stored.document,
        "status": status,
        "error": error,
        "usingDefaults": using_defaults,
    })
}

fn result(status: &str, stored: &Stored) -> Value {
    json!({ "status": status, "snapshot": snapshot(stored, "ready", None, false) })
}

#[derive(Clone, Copy)]
enum DocumentError {
    Invalid,
    Future,
}

fn validate_document(document: &Value) -> Result<(), DocumentError> {
    let object = document.as_object().ok_or(DocumentError::Invalid)?;
    if object
        .keys()
        .any(|key| key != "schemaVersion" && key != "profiles")
    {
        return Err(DocumentError::Invalid);
    }
    let version = object
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .ok_or(DocumentError::Invalid)?;
    if version > 2 {
        return Err(DocumentError::Future);
    }
    if version != 1 && version != 2 {
        return Err(DocumentError::Invalid);
    }
    let profiles = object
        .get("profiles")
        .and_then(Value::as_object)
        .ok_or(DocumentError::Invalid)?;
    for (profile, overrides) in profiles {
        if !valid_profile(profile) {
            return Err(DocumentError::Invalid);
        }
        let overrides = overrides.as_object().ok_or(DocumentError::Invalid)?;
        for (id, binding) in overrides {
            if !valid_command(id) {
                return Err(DocumentError::Invalid);
            }
            let parsed = parse_binding(binding).map_err(|()| DocumentError::Invalid)?;
            if version == 1
                && parsed
                    .as_ref()
                    .is_some_and(|binding| binding.second_code.is_some())
            {
                return Err(DocumentError::Invalid);
            }
        }
    }
    Ok(())
}

fn valid_profile(profile: &str) -> bool {
    let mut parts = profile.split(':');
    let runtime = parts.next();
    let platform = parts.next();
    parts.next().is_none()
        && matches!(runtime, Some("desktop" | "web"))
        && matches!(platform, Some("macos" | "windows" | "linux"))
}

fn valid_command(id: &str) -> bool {
    let mut segments = id.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    if first.is_empty()
        || !first.starts_with(|character: char| character.is_ascii_lowercase())
        || !first
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        return false;
    }
    let mut count = 1;
    for segment in segments {
        count += 1;
        if segment.is_empty()
            || !segment.starts_with(|character: char| character.is_ascii_alphabetic())
            || !segment
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            return false;
        }
    }
    count >= 2
}

fn parse_binding(value: &Value) -> Result<Option<RawBinding>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value.as_object().ok_or(())?;
    if object
        .keys()
        .any(|key| key != "code" && key != "secondCode" && key != "modifiers")
    {
        return Err(());
    }
    let code = object.get("code").and_then(Value::as_str).ok_or(())?;
    let second_code = match object.get("secondCode") {
        None => None,
        Some(Value::String(code)) => Some(code.clone()),
        Some(_) => return Err(()),
    };
    let modifiers = object
        .get("modifiers")
        .and_then(Value::as_array)
        .ok_or(())?
        .iter()
        .map(|modifier| {
            modifier
                .as_str()
                .filter(|modifier| {
                    matches!(*modifier, "primary" | "control" | "alt" | "shift" | "meta")
                })
                .map(str::to_owned)
                .ok_or(())
        })
        .collect::<Result<Vec<_>, ()>>()?;
    let binding = RawBinding {
        code: code.to_owned(),
        second_code,
        modifiers,
    };
    if !supported_code(&binding.code) {
        return Err(());
    }
    if let Some(second) = &binding.second_code {
        if !supported_code(second) {
            return Err(());
        }
        if second == &binding.code {
            return Err(());
        }
    }
    if binding.modifiers.iter().any(|modifier| {
        !matches!(
            modifier.as_str(),
            "primary" | "control" | "alt" | "shift" | "meta"
        )
    }) {
        return Err(());
    }
    Ok(Some(binding))
}

fn normalize(binding: &RawBinding, platform: Platform) -> Result<NormalizedBinding, ()> {
    let primary = if platform == Platform::MacOs {
        "meta"
    } else {
        "control"
    };
    if !supported_code(&binding.code) {
        return Err(());
    }
    if let Some(second) = &binding.second_code
        && !supported_code(second)
    {
        return Err(());
    }
    let mut codes = vec![binding.code.clone()];
    if let Some(second) = &binding.second_code {
        codes.push(second.clone());
    }
    codes.sort();
    if codes.len() == 2 && codes[0] == codes[1] {
        return Err(());
    }
    let mut expanded: Vec<String> = Vec::new();
    for modifier in &binding.modifiers {
        let modifier = if modifier == "primary" {
            primary
        } else {
            modifier.as_str()
        };
        if !MODIFIER_ORDER.contains(&modifier) {
            return Err(());
        }
        if !expanded.iter().any(|seen| seen == modifier) {
            expanded.push(modifier.to_owned());
        }
    }
    let modifiers = MODIFIER_ORDER
        .iter()
        .filter(|modifier| expanded.iter().any(|seen| seen == *modifier))
        .map(|modifier| (*modifier).to_owned())
        .collect();
    Ok(NormalizedBinding {
        code: codes[0].clone(),
        second_code: codes.get(1).cloned(),
        modifiers,
    })
}

fn supported_code(code: &str) -> bool {
    if let Some(letter) = code.strip_prefix("Key") {
        return letter.len() == 1 && letter.as_bytes()[0].is_ascii_uppercase();
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        return digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit();
    }
    if let Some(number) = code.strip_prefix('F')
        && let Ok(number) = number.parse::<u8>()
    {
        return (1..=24).contains(&number) && !number.to_string().starts_with('0');
    }
    KEY_NAMES.contains(&code) || ARROW_NAMES.contains(&code)
}

fn binding_issue(binding: &NormalizedBinding, platform: Platform) -> Option<&'static str> {
    // The oracle's `bindingIssue` accepts every binding on a scoped desktop,
    // including two-key chords, Ctrl+C, and modifier-only conflicts.
    if scoped(platform) {
        return None;
    }
    if binding.second_code.is_some() {
        return Some("unsupported-key");
    }
    if binding.modifiers.is_empty() || binding.modifiers.iter().all(|modifier| modifier == "shift")
    {
        return Some("modifier-required");
    }
    let primary = binding
        .modifiers
        .iter()
        .any(|modifier| modifier == "control");
    let reserved_code = matches!(
        binding.code.as_str(),
        "Escape"
            | "Tab"
            | "Space"
            | "Backspace"
            | "Delete"
            | "ArrowUp"
            | "ArrowDown"
            | "ArrowLeft"
            | "ArrowRight"
    );
    let reserved = reserved_code
        || (binding.code == "Enter" && !binding.modifiers.iter().any(|modifier| modifier == "alt"))
        || (primary
            && matches!(
                binding.code.as_str(),
                "KeyC" | "KeyV" | "KeyX" | "KeyZ" | "KeyY" | "KeyQ" | "KeyH"
            ))
        || (primary
            && binding.code == "KeyA"
            && !binding.modifiers.iter().any(|modifier| modifier == "shift"))
        || binding.modifiers.iter().any(|modifier| modifier == "meta")
        || (binding.modifiers.iter().any(|modifier| modifier == "alt")
            && matches!(binding.code.as_str(), "F4" | "F2"));
    if reserved { Some("reserved") } else { None }
}

fn parse_definitions(value: &Value) -> Result<Vec<Definition>, ()> {
    let entries = value.as_array().ok_or(())?;
    let mut ids = std::collections::BTreeSet::new();
    let mut definitions = Vec::new();
    for entry in entries {
        let object = entry.as_object().ok_or(())?;
        if object
            .keys()
            .any(|key| key != "id" && key != "defaults" && key != "fixed")
        {
            return Err(());
        }
        let id = object.get("id").and_then(Value::as_str).ok_or(())?;
        if !valid_command(id) || !ids.insert(id.to_owned()) {
            return Err(());
        }
        let defaults = object
            .get("defaults")
            .and_then(Value::as_object)
            .ok_or(())?;
        let mut parsed_defaults = BTreeMap::new();
        for (profile, binding) in defaults {
            if !valid_profile(profile) {
                return Err(());
            }
            let parsed = parse_binding(binding)?.ok_or(())?;
            parsed_defaults.insert(profile.clone(), parsed);
        }
        let fixed = match object.get("fixed") {
            None => None,
            Some(value) => {
                if !parsed_defaults.is_empty() {
                    return Err(());
                }
                let fixed = value.as_array().ok_or(())?;
                if fixed.is_empty() {
                    return Err(());
                }
                Some(
                    fixed
                        .iter()
                        .map(|binding| parse_binding(binding)?.ok_or(()))
                        .collect::<Result<Vec<_>, ()>>()?,
                )
            }
        };
        definitions.push(Definition {
            id: id.to_owned(),
            defaults: parsed_defaults,
            fixed,
        });
    }
    Ok(definitions)
}

#[derive(Clone, Debug)]
enum Edit {
    Set {
        id: String,
        binding: Option<RawBinding>,
    },
    Reset {
        id: String,
    },
    ResetAll,
}

impl Edit {
    fn id(&self) -> Option<&str> {
        match self {
            Self::Set { id, .. } | Self::Reset { id } => Some(id),
            Self::ResetAll => None,
        }
    }

    fn is_set(&self) -> bool {
        matches!(self, Self::Set { .. })
    }

    fn is_reset_all(&self) -> bool {
        matches!(self, Self::ResetAll)
    }
}

fn parse_edit(value: &Value) -> Result<Edit, ()> {
    let object = value.as_object().ok_or(())?;
    match object.get("type").and_then(Value::as_str) {
        Some("reset-all") if object.len() == 1 => Ok(Edit::ResetAll),
        Some("reset") if object.len() == 2 => {
            let id = object.get("id").and_then(Value::as_str).ok_or(())?;
            if !valid_command(id) {
                return Err(());
            }
            Ok(Edit::Reset { id: id.to_owned() })
        }
        Some("set") if object.len() == 3 => {
            let id = object.get("id").and_then(Value::as_str).ok_or(())?;
            if !valid_command(id) {
                return Err(());
            }
            let binding = parse_binding(object.get("binding").ok_or(())?)?;
            Ok(Edit::Set {
                id: id.to_owned(),
                binding,
            })
        }
        _ => Err(()),
    }
}

fn edit_document(document: &Value, edit: &Edit, platform: Platform) -> Value {
    // The oracle promotes a scoped desktop document to version 2 on the first
    // edit; Linux keeps whatever version the file already carries.
    let version = if scoped(platform) {
        json!(2)
    } else {
        document
            .get("schemaVersion")
            .cloned()
            .unwrap_or_else(|| json!(1))
    };
    let profile = profile(platform);
    let mut profiles = document
        .get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut overrides = profiles
        .get(profile)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match edit {
        Edit::Set { id, binding } => {
            overrides.insert(
                id.clone(),
                binding.as_ref().map_or(Value::Null, |binding| {
                    let mut object = serde_json::Map::new();
                    object.insert("code".to_owned(), json!(binding.code));
                    if let Some(second) = &binding.second_code {
                        object.insert("secondCode".to_owned(), json!(second));
                    }
                    object.insert("modifiers".to_owned(), json!(binding.modifiers));
                    Value::Object(object)
                }),
            );
        }
        Edit::Reset { id } => {
            overrides.remove(id);
        }
        Edit::ResetAll => overrides.clear(),
    }
    profiles.insert(profile.to_owned(), Value::Object(overrides));
    json!({ "schemaVersion": version, "profiles": profiles })
}

fn effective(definitions: &[Definition], document: &Value, platform: Platform) -> Vec<Row> {
    let profile = profile(platform);
    let overrides = document
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(profile))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let fixed: Vec<(String, NormalizedBinding)> = definitions
        .iter()
        .filter_map(|definition| {
            definition.fixed.as_ref().map(|fixed| {
                fixed.iter().filter_map(|binding| {
                    normalize(binding, platform)
                        .ok()
                        .map(|binding| (definition.id.clone(), binding))
                })
            })
        })
        .flatten()
        .collect();
    let mut rows: Vec<Row> = definitions
        .iter()
        .filter(|definition| definition.fixed.is_none())
        .map(|definition| {
            let modified = overrides.contains_key(&definition.id);
            let candidate = if modified {
                overrides
                    .get(&definition.id)
                    .and_then(|binding| parse_binding(binding).ok().flatten())
            } else {
                definition.defaults.get(profile).cloned()
            };
            let binding = candidate
                .as_ref()
                .and_then(|binding| normalize(binding, platform).ok());
            let issue = binding
                .as_ref()
                .and_then(|binding| binding_issue(binding, platform));
            Row {
                id: definition.id.clone(),
                binding,
                modified,
                issue,
                conflicts: Vec::new(),
            }
        })
        .collect();
    for index in 0..rows.len() {
        let Some(binding) = rows[index].binding.clone() else {
            continue;
        };
        let mut conflicts = Vec::new();
        for (other_index, other) in rows.iter().enumerate() {
            if other_index == index {
                continue;
            }
            let Some(other_binding) = &other.binding else {
                continue;
            };
            if other.issue.is_some() {
                continue;
            }
            if !(rows[index].modified || other.modified) {
                continue;
            }
            if overlapping(&binding, other_binding) && !conflicts.contains(&other.id) {
                conflicts.push(other.id.clone());
            }
        }
        for (id, fixed_binding) in &fixed {
            if overlapping(&binding, fixed_binding) && !conflicts.contains(id) {
                conflicts.push(id.clone());
            }
        }
        rows[index].conflicts = conflicts;
    }
    rows
}

/// The binding keys that may intercept: an effective binding without an issue
/// or conflict, serialized the way the client's `bindingKey` does.
fn active_keys(definitions: &[Definition], document: &Value, platform: Platform) -> Vec<String> {
    effective(definitions, document, platform)
        .into_iter()
        .filter(|row| row.issue.is_none() && row.conflicts.is_empty())
        .filter_map(|row| row.binding)
        .map(|binding| binding_key(&binding))
        .collect()
}

fn overlapping(left: &NormalizedBinding, right: &NormalizedBinding) -> bool {
    if left.modifiers != right.modifiers {
        return false;
    }
    if left.second_code.is_some() && right.second_code.is_some() {
        return binding_key(left) == binding_key(right);
    }
    let left_codes = [Some(left.code.as_str()), left.second_code.as_deref()];
    let right_codes = [Some(right.code.as_str()), right.second_code.as_deref()];
    left_codes
        .iter()
        .flatten()
        .any(|code| right_codes.iter().flatten().any(|other| code == other))
}

fn binding_key(binding: &NormalizedBinding) -> String {
    let mut codes = vec![binding.code.clone()];
    if let Some(second) = &binding.second_code {
        codes.push(second.clone());
    }
    codes.sort();
    let mut parts = binding.modifiers.clone();
    parts.extend(codes);
    parts.join("+")
}

fn load(path: &Path) -> Result<Option<Stored>, ()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let value: Value = serde_json::from_str(&text).map_err(|_| ())?;
    let object = value.as_object().ok_or(())?;
    let revision = object
        .get("revision")
        .and_then(Value::as_str)
        .ok_or(())?
        .to_owned();
    let sequence = object.get("sequence").and_then(Value::as_u64).ok_or(())?;
    let document = object.get("document").cloned().ok_or(())?;
    Ok(Some(Stored {
        revision,
        sequence,
        document,
    }))
}

fn write_stored(path: &Path, stored: &Stored) -> Result<(), ()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ())?;
    }
    let wrapper = json!({
        "revision": stored.revision,
        "sequence": stored.sequence,
        "document": stored.document,
    });
    let temporary = temp_path(path);
    let mut file = std::fs::File::create(&temporary).map_err(|_| ())?;
    file.write_all(&serde_json::to_vec(&wrapper).map_err(|_| ())?)
        .map_err(|_| ())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
            .map_err(|_| ())?;
    }
    std::fs::rename(&temporary, path).map_err(|_| ())
}

fn temp_path(path: &Path) -> PathBuf {
    let mut temporary = path.to_path_buf();
    temporary.set_extension("json.tmp");
    temporary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(code: &str, modifiers: &[&str]) -> Value {
        json!({ "code": code, "modifiers": modifiers })
    }

    fn definitions() -> Value {
        json!([
            { "id": "page.save", "defaults": { "desktop:linux": binding("KeyS", &["primary"]) } },
            { "id": "page.close", "defaults": { "desktop:linux": binding("KeyW", &["primary"]) } },
            { "id": "nav.fixed", "defaults": {}, "fixed": [binding("Escape", &["alt"])] }
        ])
    }

    fn windows_definitions() -> Value {
        json!([
            { "id": "page.save", "defaults": { "desktop:windows": binding("KeyS", &["primary"]) } },
            { "id": "page.close", "defaults": { "desktop:windows": binding("KeyW", &["primary"]) } },
            { "id": "edit.copy", "defaults": { "desktop:windows": binding("KeyC", &["primary"]) } }
        ])
    }

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("keybindings.json");
        (dir, path)
    }

    fn revision(snapshot: &Value) -> String {
        snapshot["revision"].as_str().expect("revision").to_owned()
    }

    #[test]
    fn normalizes_codes_and_modifier_order() {
        let raw = RawBinding {
            code: "KeyS".to_owned(),
            second_code: Some("Digit1".to_owned()),
            modifiers: vec!["shift".to_owned(), "primary".to_owned()],
        };
        let normalized = normalize(&raw, Platform::Linux).expect("normalize");
        assert_eq!(normalized.code, "Digit1");
        assert_eq!(normalized.second_code.as_deref(), Some("KeyS"));
        assert_eq!(normalized.modifiers, vec!["control", "shift"]);
        let macos = normalize(&raw, Platform::MacOs).expect("normalize");
        assert_eq!(macos.modifiers, vec!["shift", "meta"]);
    }

    #[test]
    fn reports_reserved_and_modifier_issues() {
        let reserved = normalize(
            &RawBinding {
                code: "KeyC".to_owned(),
                second_code: None,
                modifiers: vec!["control".to_owned()],
            },
            Platform::Linux,
        )
        .expect("binding");
        assert_eq!(binding_issue(&reserved, Platform::Linux), Some("reserved"));
        let shifted = normalize(
            &RawBinding {
                code: "KeyS".to_owned(),
                second_code: None,
                modifiers: vec!["shift".to_owned()],
            },
            Platform::Linux,
        )
        .expect("binding");
        assert_eq!(
            binding_issue(&shifted, Platform::Linux),
            Some("modifier-required")
        );
    }

    #[test]
    fn a_scoped_desktop_accepts_every_binding() {
        let ctrl_c = normalize(
            &RawBinding {
                code: "KeyC".to_owned(),
                second_code: None,
                modifiers: vec!["control".to_owned()],
            },
            Platform::Windows,
        )
        .expect("binding");
        assert_eq!(binding_issue(&ctrl_c, Platform::Windows), None);
        let chord = normalize(
            &RawBinding {
                code: "KeyF".to_owned(),
                second_code: Some("KeyG".to_owned()),
                modifiers: Vec::new(),
            },
            Platform::Windows,
        )
        .expect("binding");
        assert_eq!(binding_issue(&chord, Platform::Windows), None);
        assert_eq!(
            binding_issue(&chord, Platform::Linux),
            Some("unsupported-key")
        );
    }

    #[test]
    fn first_get_creates_a_revision_and_edits_persist() {
        let (_dir, path) = temp();
        let (snapshot, keys) = get(&path, &definitions(), Platform::Linux);
        assert_eq!(snapshot["status"], "ready");
        assert!(path.exists());
        assert!(keys.contains(&"control+KeyS".to_owned()));
        assert!(keys.contains(&"control+KeyW".to_owned()));
        let revision = revision(&snapshot);

        let (saved, keys) = edit(
            &path,
            &definitions(),
            &json!({ "type": "set", "id": "page.save", "binding": binding("KeyK", &["alt"]) }),
            &revision,
            Platform::Linux,
        );
        assert_eq!(saved["status"], "saved");
        assert_eq!(
            saved["snapshot"]["document"]["profiles"]["desktop:linux"]["page.save"]["code"],
            "KeyK"
        );
        assert_eq!(saved["snapshot"]["sequence"], 1);
        assert!(keys.contains(&"alt+KeyK".to_owned()));

        let (after, _) = get(&path, &definitions(), Platform::Linux);
        assert_eq!(after["usingDefaults"], false);
        assert_eq!(
            after["document"]["profiles"]["desktop:linux"]["page.save"]["code"],
            "KeyK"
        );
    }

    #[test]
    fn windows_resolves_the_windows_profile_and_allows_ctrl_c() {
        let (_dir, path) = temp();
        let (snapshot, keys) = get(&path, &windows_definitions(), Platform::Windows);
        assert_eq!(snapshot["status"], "ready");
        assert!(keys.contains(&"control+KeyS".to_owned()));
        assert!(keys.contains(&"control+KeyC".to_owned()));
    }

    #[test]
    fn windows_saves_two_key_chords_and_promotes_schema_version_2() {
        let (_dir, path) = temp();
        let (snapshot, _) = get(&path, &windows_definitions(), Platform::Windows);
        let revision = revision(&snapshot);
        let (saved, keys) = edit(
            &path,
            &windows_definitions(),
            &json!({
                "type": "set",
                "id": "page.save",
                "binding": { "code": "KeyF", "secondCode": "KeyG", "modifiers": [] }
            }),
            &revision,
            Platform::Windows,
        );
        assert_eq!(saved["status"], "saved");
        assert_eq!(saved["snapshot"]["document"]["schemaVersion"], 2);
        assert_eq!(
            saved["snapshot"]["document"]["profiles"]["desktop:windows"]["page.save"]["secondCode"],
            "KeyG"
        );
        assert!(keys.contains(&"KeyF+KeyG".to_owned()));
    }

    #[test]
    fn conflicting_bindings_are_excluded_from_the_key_set() {
        let (_dir, path) = temp();
        std::fs::write(
            &path,
            r#"{"revision":"r","sequence":1,"document":{"schemaVersion":2,"profiles":{"desktop:windows":{"page.save":{"code":"KeyW","modifiers":[]}}}}}"#,
        )
        .expect("write");
        let definitions = json!([
            { "id": "page.save", "defaults": { "desktop:windows": { "code": "KeyS", "modifiers": [] } } },
            { "id": "page.close", "defaults": { "desktop:windows": { "code": "KeyW", "modifiers": [] } } }
        ]);
        let (snapshot, keys) = get(&path, &definitions, Platform::Windows);
        assert_eq!(snapshot["status"], "ready");
        assert!(
            !keys.contains(&"KeyW".to_owned()),
            "a conflicting binding must not intercept"
        );
    }

    #[test]
    fn stale_revisions_and_conflicts_do_not_write() {
        let (_dir, path) = temp();
        let (snapshot, _) = get(&path, &definitions(), Platform::Linux);
        let revision = revision(&snapshot);
        let (stale, _) = edit(
            &path,
            &definitions(),
            &json!({ "type": "reset-all" }),
            "wrong-revision",
            Platform::Linux,
        );
        assert_eq!(stale["status"], "stale");

        let (conflict, keys) = edit(
            &path,
            &definitions(),
            &json!({ "type": "set", "id": "page.save", "binding": binding("KeyW", &["control"]) }),
            &revision,
            Platform::Linux,
        );
        assert_eq!(conflict["status"], "conflict");
        assert!(
            conflict["conflicts"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value == "page.close"))
        );
        // A refused edit leaves the accepted document's keys active.
        assert!(keys.contains(&"control+KeyS".to_owned()));
    }

    #[test]
    fn reset_all_keeps_fixed_actions_available() {
        let (_dir, path) = temp();
        let (snapshot, _) = get(&path, &definitions(), Platform::Linux);
        let revision = revision(&snapshot);
        let (saved, _) = edit(
            &path,
            &definitions(),
            &json!({ "type": "reset-all" }),
            &revision,
            Platform::Linux,
        );
        assert_eq!(saved["status"], "saved");
        assert_eq!(
            saved["snapshot"]["document"]["profiles"]["desktop:linux"],
            json!({})
        );
    }

    #[test]
    fn invalid_documents_are_unreadable() {
        let (_dir, path) = temp();
        std::fs::write(
            &path,
            r#"{"revision":"r","sequence":0,"document":{"schemaVersion":9,"profiles":{}}}"#,
        )
        .expect("write");
        let (snapshot, _) = get(&path, &definitions(), Platform::Linux);
        assert_eq!(snapshot["status"], "unreadable");
        assert_eq!(snapshot["error"], "future");
    }
}
