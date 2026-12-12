//! Sizes of canonical RLP fields. Overflow saturates so bounded callers reject the input.

fn prefix(n: usize) -> usize {
    if n < 56 {
        1
    } else {
        1 + (usize::BITS - n.leading_zeros()).div_ceil(8) as usize
    }
}
pub(crate) fn data(v: &[u8]) -> usize {
    if v.len() == 1 && v[0] < 128 {
        1
    } else {
        prefix(v.len()).saturating_add(v.len())
    }
}
pub(crate) fn list(n: usize) -> usize {
    prefix(n).saturating_add(n)
}
