//! JSON-RPC request decoding and response fields used for protocol errors.

use serde_json::{Deserializer, Map, Value, json};

pub(super) const PARSE_ERROR: ReplyError<'static> = ReplyError::new(
    -32700,
    "JSON_PARSE_ERROR: The JSON-Object is not JSON-Valid",
);
pub(super) const INVALID_REQUEST: ReplyError<'static> = ReplyError::new(
    -32600,
    "INVALID_JSON_REQUEST: The JSON sent is not a valid JSON-RPC Request object",
);

pub(super) struct ReplyError<'a> {
    code: i32,
    message: &'a str,
}

impl<'a> ReplyError<'a> {
    pub(super) const fn new(code: i32, message: &'a str) -> Self {
        Self { code, message }
    }

    pub(super) fn encode(self, id: &Value) -> Value {
        reply(
            id,
            "error",
            json!({"code": self.code, "message": self.message}),
        )
    }
}

pub(super) fn reply(id: &Value, field: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([
        ("id".to_owned(), id.clone()),
        ("jsonrpc".to_owned(), Value::String("2.0".to_owned())),
        (field.to_owned(), value),
    ]))
}

pub(super) fn valid_id(request: &Value) -> Option<&Value> {
    request
        .get("id")
        .filter(|id| id.is_null() || id.is_string() || is_integral(id))
}

fn is_integral(value: &Value) -> bool {
    value.as_number().is_some_and(|number| {
        if number.is_f64() {
            number.as_f64().is_some_and(|value| {
                value.fract() == 0.0 && (i64::MIN as f64..u64::MAX as f64).contains(&value)
            })
        } else {
            number.is_i64() || number.is_u64()
        }
    })
}

pub(crate) fn parse(input: &str) -> Option<Value> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input).as_bytes();
    parse_first_value(input).or_else(|| parse_first_value(&normalize_json(input)?))
}

fn parse_first_value(input: &[u8]) -> Option<Value> {
    // The existing server parses the first JSON value and permits a suffix.
    Deserializer::from_slice(input)
        .into_iter::<Value>()
        .next()?
        .ok()
}

fn normalize_json(input: &[u8]) -> Option<Vec<u8>> {
    // JsonCpp accepts comments and trailing commas. Preserve bytes inside strings.
    let mut output = Vec::with_capacity(input.len());
    let mut input = input.iter().copied().peekable();
    let mut in_string = false;
    let mut previous_token = None;
    let mut trailing_comma = None;

    while let Some(byte) = input.next() {
        if in_string {
            output.push(byte);
            match byte {
                b'\\' => output.push(input.next()?),
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }

        match byte {
            b'/' if input.peek() == Some(&b'/') => {
                output.push(b' ');
                input.find(|next| matches!(next, b'\r' | b'\n'));
                trailing_comma = None;
                continue;
            }
            b'/' if input.peek() == Some(&b'*') => {
                output.push(b' ');
                input.next();
                while let Some(byte) = input.next() {
                    if byte == b'*' && input.next_if_eq(&b'/').is_some() {
                        break;
                    }
                }
                trailing_comma = None;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                output.push(byte);
                continue;
            }
            b'"' => in_string = true,
            b']' | b'}' => {
                if let Some(index) = trailing_comma {
                    output[index] = b' ';
                }
            }
            _ => {}
        }

        trailing_comma = (byte == b','
            && previous_token.is_some_and(|token| !matches!(token, b',' | b'[' | b'{')))
        .then_some(output.len());
        previous_token = Some(byte);
        output.push(byte);
    }

    Some(output)
}
