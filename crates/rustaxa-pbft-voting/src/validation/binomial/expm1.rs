//! The 64-bit-significand rational approximation from Boost.Math 1.87.
//! Copyright John Maddock 2006 and Matt Borland 2024. Boost Software License 1.0.
use super::{Extended, ONE};
use std::sync::LazyLock;
static NUM: LazyLock<[Extended; 7]> = LazyLock::new(|| {
    [
        "-0.281276702880859375e-1",
        "0.512980290285154286358e0",
        "-0.667758794592881019644e-1",
        "0.131432469658444745835e-1",
        "-0.72303795326880286965e-3",
        "0.447441185192951335042e-4",
        "-0.714539134024984593011e-6",
    ]
    .map(Extended::decimal)
});
static DEN: LazyLock<[Extended; 7]> = LazyLock::new(|| {
    [
        "1.0",
        "-0.461477618025562520389e0",
        "0.961237488025708540713e-1",
        "-0.116483957658204450739e-1",
        "0.873308008461557544458e-3",
        "-0.387922804997682392562e-4",
        "0.807473180049193557294e-6",
    ]
    .map(Extended::decimal)
});

pub(super) fn expm1(x: Extended) -> Extended {
    if x.abs() > Extended::double(0.5) {
        return x.exp() - ONE;
    }
    if x.abs() < Extended::double(2.0_f64.powi(-63)) {
        return x;
    }
    let square = x * x;
    let eval = |c: &[Extended; 7]| {
        let even = ((c[6] * square + c[4]) * square + c[2]) * square + c[0];
        let odd = (c[5] * square + c[3]) * square + c[1];
        even + odd * x
    };
    x * Extended::double(1.028127670288086) + x * eval(&NUM) / eval(&DEN)
}
