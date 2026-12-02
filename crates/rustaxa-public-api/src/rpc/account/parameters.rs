//! Legacy Ethereum account argument conversions at the JSON-RPC boundary.

use std::borrow::Cow;

use ethereum_types::U256;
use serde_json::Value;

use super::Error;

pub(in crate::rpc) fn block_argument(
    arg: &Value,
    find_hash: impl FnOnce([u8; 32]) -> Result<Option<u64>, Error>,
) -> Result<Option<u64>, Error> {
    if let Some(number) = object_field(arg, "blockNumber") {
        return block_number(&json_string(number)?);
    }
    if let Some(hash) = object_field(arg, "blockHash") {
        return find_hash(block_hash(&json_string(hash)?)?)?
            .map(Some)
            .ok_or_else(|| Error::Internal("Resource not found".into()));
    }
    block_number(&json_string(arg)?)
}

pub(in crate::rpc) fn object_field<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    object.get(name).filter(|value| match value {
        Value::Null => false,
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
        _ => true,
    })
}

pub(in crate::rpc) fn field<T>(
    object: &Value,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    object_field(object, name)
        .map(|value| parse(&json_string(value)?))
        .transpose()
}

pub(in crate::rpc) fn word(text: &str) -> Result<U256, Error> {
    slot(text).map(|bytes| U256::from_big_endian(&bytes))
}

pub(in crate::rpc) fn json_string(value: &Value) -> Result<Cow<'_, str>, Error> {
    match value {
        Value::String(value) => Ok(Cow::Borrowed(value)),
        Value::Number(value) => Ok(Cow::Owned(if value.is_f64() {
            real_string(value.as_f64().unwrap())
        } else {
            value.to_string()
        })),
        Value::Bool(true) => Ok(Cow::Borrowed("true")),
        Value::Bool(false) => Ok(Cow::Borrowed("false")),
        Value::Null => Ok(Cow::Borrowed("")),
        Value::Array(_) | Value::Object(_) => Err(Error::Procedure {
            code: -32602,
            message: "INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised: Type is not convertible to string".into(),
            data: Value::Null,
        }),
    }
}

// JsonCpp converts reals with 17 significant digits and preserves a real
// marker. The digits before that marker can affect the block lookup.
fn real_string(value: f64) -> String {
    let scientific = format!("{value:.16e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    if (-4..17).contains(&exponent) {
        let precision = usize::try_from(16 - exponent).expect("precision is between 0 and 20");
        let fixed = format!("{value:.precision$}");
        if precision == 0 {
            return format!("{fixed}.0");
        }
        let fixed = fixed.trim_end_matches('0');
        if fixed.ends_with('.') {
            return format!("{fixed}0");
        }
        return fixed.into();
    }

    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    format!("{mantissa}e{exponent:+03}")
}

pub(in crate::rpc) fn block_number(tag: &str) -> Result<Option<u64>, Error> {
    match tag {
        "latest" | "pending" | "safe" | "finalized" => return Ok(None),
        "earliest" => return Ok(Some(0)),
        _ => {}
    }

    number(tag).map(Some)
}

pub(crate) fn number(text: &str) -> Result<u64, Error> {
    // The legacy reader parses digit-only strings as decimal. For other strings,
    // stoull reads a hexadecimal prefix and stops at the first invalid digit.
    let radix = if text.bytes().all(|byte| byte.is_ascii_digit()) {
        10
    } else {
        16
    };
    let unsigned = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
    let negative = unsigned.starts_with('-');
    let mut digits = unsigned.strip_prefix(['+', '-']).unwrap_or(unsigned);
    if radix == 16
        && (digits.starts_with("0x") || digits.starts_with("0X"))
        && digits.as_bytes().get(2).is_some_and(u8::is_ascii_hexdigit)
    {
        digits = &digits[2..];
    }
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let digits = &digits[..end];
    let value = u64::from_str_radix(digits, radix).map_err(|_| Error::Internal("stoull".into()))?;
    Ok(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

pub(in crate::rpc) fn address(text: &str) -> Result<[u8; 20], Error> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let digits = digits.strip_prefix("0x").unwrap_or(digits);
    match digits.len() {
        39 | 40 => {
            decode_hex(digits.as_bytes()).ok_or_else(|| Error::Internal("InvalidAddress".into()))
        }
        _ => Err(Error::Internal("InvalidAddress".into())),
    }
}

pub(in crate::rpc) fn slot(text: &str) -> Result<[u8; 32], Error> {
    if let Some(digits) = text.strip_prefix("0x") {
        let digits = digits.strip_prefix("0x").unwrap_or(digits).as_bytes();
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Ok([0; 32]);
        }
        let low = &digits[digits.len().saturating_sub(64)..];
        return Ok(decode_hex(low).unwrap_or_default());
    }
    Ok(decimal_word(text)?.to_big_endian())
}

pub(in crate::rpc) fn block_hash(text: &str) -> Result<[u8; 32], Error> {
    if let Some(digits) = text.strip_prefix("0x") {
        let digits = digits.as_bytes();
        let low = &digits[digits.len().saturating_sub(64)..];
        let low = low.strip_prefix(b"0x").unwrap_or(low);
        let hash = decode_hex(low).ok_or_else(|| Error::Internal("BadHexCharacter".into()))?;
        return Ok(if low.len() >= 63 { hash } else { [0; 32] });
    }
    Ok(decimal_word(text)?.to_big_endian())
}

fn decode_hex<const N: usize>(digits: &[u8]) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let start = N.checked_sub(digits.len().div_ceil(2))?;
    let mut output = &mut bytes[start..];
    let mut pairs = digits;
    if digits.len() % 2 == 1 {
        hex::decode_to_slice([b'0', digits[0]], &mut output[..1]).ok()?;
        output = &mut output[1..];
        pairs = &digits[1..];
    }
    hex::decode_to_slice(pairs, output).ok()?;
    Some(bytes)
}

fn decimal_word(text: &str) -> Result<U256, Error> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(U256::zero());
    }
    // Boost interprets a leading zero as octal and wraps values to 256 bits.
    let radix = if text.starts_with('0') { 8 } else { 10 };
    let mut word = U256::zero();
    for digit in text.chars() {
        let digit = digit.to_digit(radix).ok_or_else(|| {
            Error::Internal("Unexpected content found while parsing character string.".into())
        })?;
        word = word.overflowing_mul(U256::from(radix)).0;
        word = word.overflowing_add(U256::from(digit)).0;
    }
    Ok(word)
}
