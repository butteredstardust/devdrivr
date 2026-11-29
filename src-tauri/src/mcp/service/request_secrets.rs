use super::*;
use percent_encoding::percent_decode_str;
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
};

const COMMON_SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "api-key",
    "x-api-key",
    "x-auth-token",
    "x-access-token",
];
const COMMON_SECRET_QUERY_PARAMS: &[&str] = &[
    "api_key",
    "apikey",
    "api-key",
    "access_token",
    "auth_token",
    "client_secret",
    "password",
    "token",
    "x-amz-signature",
];

pub(super) struct SavedRequestFields {
    pub(super) url: String,
    pub(super) headers: Value,
    pub(super) sensitive_query_params: Vec<String>,
}

impl SavedRequestFields {
    pub(super) fn read(url: &str, headers: &str, query_names: &str, expose: bool) -> Self {
        let sensitive_query_params = read_query_names(query_names);
        let mut headers = parse_json(headers, json!([]));
        let url = if expose {
            url.to_owned()
        } else {
            redact_headers(&mut headers);
            map_query_values(url, |name, value| {
                Ok::<String, Infallible>(
                    if sensitive_query_param(name, &sensitive_query_params) && !value.is_empty() {
                        REDACTED_AUTH_VALUE.to_owned()
                    } else {
                        value.to_owned()
                    },
                )
            })
            .unwrap()
        };
        Self {
            url,
            headers,
            sensitive_query_params,
        }
    }

    /// Match only the representation visible to the caller.
    pub(super) fn matches(&self, name: &str, method: &str, body: &str, query: &str) -> bool {
        [name, method, &self.url, body, &self.headers.to_string()]
            .iter()
            .any(|field| field.to_ascii_lowercase().contains(query))
    }
}

pub(super) fn read_query_names(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

pub(super) fn merge_sensitive_query_names(
    mut existing: Vec<String>,
    supplied: Option<Vec<String>>,
) -> Vec<String> {
    for name in supplied.into_iter().flatten() {
        if !name.is_empty() && !existing.contains(&name) {
            existing.push(name);
        }
    }
    existing
}

fn sensitive_query_param(name: &str, explicit: &[String]) -> bool {
    explicit.iter().any(|candidate| candidate == name)
        || COMMON_SECRET_QUERY_PARAMS.contains(&name.to_ascii_lowercase().as_str())
}

fn common_sensitive_header(name: &str) -> bool {
    COMMON_SECRET_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str())
}

fn redact_headers(headers: &mut Value) {
    match headers {
        Value::Array(items) => {
            for header in items {
                let sensitive = header["sensitive"] == true
                    || header["key"].as_str().is_some_and(common_sensitive_header);
                if sensitive && header.get("value").is_some() {
                    header["value"] = json!(REDACTED_AUTH_VALUE);
                }
            }
        }
        Value::Object(fields) => {
            for (name, value) in fields {
                if common_sensitive_header(name) {
                    *value = json!(REDACTED_AUTH_VALUE);
                }
            }
        }
        _ => {}
    }
}

fn query_params(url: &str) -> impl Iterator<Item = (String, &str)> {
    url.split('#')
        .next()
        .unwrap_or_default()
        .split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (decode_query(key), value))
}

fn decode_query(value: &str) -> String {
    percent_decode_str(&value.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

/// Preserve literal request syntax, including templates, encoded parameters and fragments.
fn map_query_values<E>(
    url: &str,
    mut map_value: impl FnMut(&str, &str) -> Result<String, E>,
) -> Result<String, E> {
    let (url, fragment) = url
        .split_once('#')
        .map_or((url, None), |(url, fragment)| (url, Some(fragment)));
    let Some((prefix, query)) = url.split_once('?') else {
        return Ok(fragment.map_or_else(|| url.to_owned(), |fragment| format!("{url}#{fragment}")));
    };
    let mut output = format!("{prefix}?");
    for (index, pair) in query.split('&').enumerate() {
        if index > 0 {
            output.push('&');
        }
        if let Some((key, value)) = pair.split_once('=') {
            output.push_str(key);
            output.push('=');
            output.push_str(&map_value(&decode_query(key), value)?);
        } else {
            output.push_str(pair);
        }
    }
    if let Some(fragment) = fragment {
        output.push('#');
        output.push_str(fragment);
    }
    Ok(output)
}

pub(super) fn resolve_url_secrets(
    incoming: &str,
    current: Option<&str>,
    query_names: &[String],
) -> Result<String, McpError> {
    let mut previous = HashMap::<_, VecDeque<_>>::new();
    for (name, value) in current.into_iter().flat_map(query_params) {
        if sensitive_query_param(&name, query_names) {
            previous.entry(name).or_default().push_back(value);
        }
    }
    map_query_values(incoming, |name, value| {
        if !sensitive_query_param(name, query_names) {
            return Ok(value.to_owned());
        }
        let existing = previous.get_mut(name).and_then(VecDeque::pop_front);
        if decode_query(value) != REDACTED_AUTH_VALUE {
            return Ok(value.to_owned());
        }
        existing.map(str::to_owned).ok_or_else(|| {
            invalid_argument(
                "url",
                format!("No stored value matches the redacted query parameter {name}"),
                &["Use the redacted URL from this request or supply the new value"],
            )
        })
    })
}

pub(super) fn resolve_header_secrets(
    incoming: Value,
    current: Option<&str>,
) -> Result<String, McpError> {
    let normalized = normalize_api_headers(Some(incoming))?;
    let mut headers = serde_json::from_str::<Vec<Value>>(&normalized)
        .map_err(|error| invalid_api_headers(error.to_string()))?;
    let mut previous = HashMap::<String, VecDeque<Value>>::new();
    let mut marked = std::collections::HashSet::new();
    if let Some(current) = current {
        let parsed = parse_json(current, json!([]));
        let entries = match parsed {
            Value::Array(items) => items,
            Value::Object(fields) => fields
                .into_iter()
                .map(|(key, value)| json!({"key":key,"value":value}))
                .collect(),
            _ => Vec::new(),
        };
        for header in entries {
            if let Some(key) = header["key"].as_str() {
                let key = key.trim().to_ascii_lowercase();
                if header["sensitive"] == true {
                    marked.insert(key.clone());
                }
                previous.entry(key).or_default().push_back(header);
            }
        }
    }
    for header in &mut headers {
        let key = header["key"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let existing = previous.get_mut(&key).and_then(VecDeque::pop_front);
        let marked_sensitive = marked.contains(&key) || header["sensitive"] == true;
        if marked_sensitive {
            header["sensitive"] = Value::Bool(true);
        }
        if (marked_sensitive || common_sensitive_header(&key))
            && header["value"] == REDACTED_AUTH_VALUE
        {
            header["value"] = existing
                .and_then(|header| header_text(&header["value"]))
                .map(Value::String)
                .ok_or_else(|| {
                    invalid_api_headers(format!(
                        "No stored value matches the redacted {key} header"
                    ))
                })?;
        }
    }
    Ok(Value::Array(headers).to_string())
}
