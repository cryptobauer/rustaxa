//! Integer-parameter complement of the regularized beta function used by
//! Boost.Math 1.87 for the binomial CDF. The reference first rounds the
//! parameters to double and evaluates the beta function in extended precision.
//! Copyright John Maddock 2005–2006, Paul A. Bristow 2007 and Matt Borland 2024.
//! Boost Software License 1.0.
mod expm1;
mod extended;
mod lanczos;

use expm1::expm1;
use extended::Extended;
const ONE: Extended = Extended::integer(1);
const ZERO: Extended = Extended::integer(0);

static EULER: std::sync::LazyLock<Extended> =
    std::sync::LazyLock::new(|| Extended::decimal("2.71828182845904523536028747135266250"));

/// Probability of at most `k` successes in `n` trials, rounded to binary64.
pub(super) fn cdf(n: f64, p: f64, k: f64) -> f64 {
    if n == k || p == 0.0 {
        return 1.0;
    }
    if p == 1.0 {
        return 0.0;
    }
    let (mut a, mut b) = (Extended::double(k + 1.0), Extended::double(n - k));
    let (mut x, mut y) = (Extended::double(p), ONE - Extended::double(p));
    let mut invert = true;
    if a == ONE {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut x, &mut y);
        invert = false;
    }
    if b == ONE {
        if a == ONE {
            return if invert { y } else { x }.value();
        }
        if y < Extended::double(0.5) {
            let power = a * (-y).ln_1p();
            return if invert { -expm1(power) } else { power.exp() }.value();
        }
        let power = x.pow(a);
        return if invert { ONE - power } else { power }.value();
    }
    let lambda = if a < b {
        a - (a + b) * x
    } else {
        (a + b) * y - b
    };
    if lambda < ZERO {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut x, &mut y);
        invert = !invert;
    }
    // Boost uses a finite binomial sum for small integer beta parameters.
    let tail = if b < Extended::integer(40) && a < Extended::integer(i32::MAX as u64 - 100) {
        let n = b + (a - ONE);
        let mut term = x.pow(n);
        let mut sum = term;
        for j in 1..b.value() as u64 {
            let i = n - Extended::integer(j);
            term = term * (((i + ONE) * y) / ((n - i) * x));
            sum = sum + term;
        }
        sum
    } else if b < Extended::integer(40) {
        // For integer b, the shifted BGRAT series ends at its first term.
        let mut term = ONE;
        let mut sum = ONE;
        for i in 0..b.value() as u64 - 2 {
            let i = Extended::integer(i);
            term = term * ((ONE + a + i) * y / (ONE + i + ONE));
            sum = sum + term;
        }
        let initial = power_terms(ONE, a, y, x) * sum;
        shifted_integer_tail(a, x, y, initial)
    } else {
        let power = power_terms(a, b, x, y);
        if power == ZERO {
            ZERO
        } else {
            power / fraction(a, b, x, y)
        }
    };
    if invert { ONE - tail } else { tail }.value()
}

// BGRAT with shifted parameter one. All subsequent series coefficients vanish.
// Preserve the reference's gamma prefactor and division before adding the tail.
fn shifted_integer_tail(a: Extended, x: Extended, y: Extended, initial: Extended) -> Extended {
    let log_x = if y < Extended::double(0.35) {
        (-y).ln_1p()
    } else {
        x.ln()
    };
    let u = -a * log_x;
    // Beyond this point the gamma term rounds to zero even in extended precision.
    if u > Extended::integer(11400) {
        return initial;
    }
    let agh = ONE + Extended::double(12.225222736597061) - Extended::double(0.5);
    let h = (u / agh) * (ONE - u).exp() * ((agh / *EULER).sqrt() / lanczos::scaled(ONE));
    if h <= ONE.shift(-16382) {
        return initial;
    }
    let prefix = h / (ONE / a) / a;
    initial + prefix * ((-u).exp() / h)
}

fn fraction(a: Extended, b: Extended, x: Extended, y: Extended) -> Extended {
    let coefficients = |i: u64| {
        let m = Extended::integer(i);
        let den = a + Extended::integer(2 * i) - ONE;
        let an = (a + m - ONE) * (a + b + m - ONE) * m * (b - m) * x * x / (den * den);
        let bn = m
            + (m * (b - m) * x) / den
            + ((a + m) * (a * y - b * x + ONE + m * (Extended::integer(2) - x)))
                / (a + Extended::integer(2 * i) + ONE);
        (an, bn)
    };
    // Modified Lentz iteration uses a small normal value for a zero divisor.
    let nonzero = |v| {
        if v == ZERO {
            Extended::integer(1).shift(-16378)
        } else {
            v
        }
    };
    let mut f = nonzero(coefficients(0).1);
    let mut c = f;
    let mut d = ZERO;
    let mut i = 1;
    loop {
        let (an, bn) = coefficients(i);
        d = ONE / nonzero(bn + an * d);
        c = nonzero(bn + an / c);
        let delta = c * d;
        f = f * delta;
        if !delta.value().is_finite() || (delta - ONE).abs() <= Extended::double(2.0_f64.powi(-63))
        {
            return f;
        }
        i += 1;
    }
}

/// Computes x^a (1-x)^b / Beta(a,b) with Boost’s cancellation and overflow branches.
fn power_terms(a: Extended, b: Extended, x: Extended, y: Extended) -> Extended {
    let c = a + b;
    let g = Extended::double(12.225222736597061);
    let half = Extended::double(0.5);
    let (ag, bg, cg) = (a + g - half, b + g - half, c + g - half);
    let scale = lanczos::scaled(c) / (lanczos::scaled(a) * lanczos::scaled(b))
        * (bg / *EULER).sqrt()
        * (ag / cg).sqrt();
    let l1 = (x * b - y * ag) / ag;
    let l2 = (y * a - x * bg) / bg;
    let base1 = x * cg / ag;
    let base2 = y * cg / bg;
    let tenth = Extended::double(0.1);
    if l1.abs() < Extended::double(0.2) || l2.abs() < Extended::double(0.2) {
        if l1 * l2 > ZERO {
            let first = if l1.abs() < tenth {
                (a * l1.ln_1p()).exp()
            } else {
                base1.pow(a)
            };
            let second = if l2.abs() < tenth {
                (b * l2.ln_1p()).exp()
            } else {
                base2.pow(b)
            };
            return scale * first * second;
        }
        if l1.abs() < half && l2.abs() < half {
            let ratio = b / a;
            let exponent = if (a < b && ratio * l2 < tenth) || (a >= b && l1 / ratio > tenth) {
                let z = expm1(ratio * l2.ln_1p());
                a * (l1 + z + z * l1).ln_1p()
            } else {
                let z = expm1(l1.ln_1p() / ratio);
                b * (l2 + z + z * l2).ln_1p()
            };
            return scale * exponent.exp();
        }
        let log = if l1.abs() < l2.abs() {
            a * l1.ln_1p() + b * base2.ln()
        } else {
            b * l2.ln_1p() + a * base1.ln()
        };
        return if log <= -Extended::integer(11355) || log >= Extended::integer(11356) {
            (log + scale.ln()).exp()
        } else {
            scale * log.exp()
        };
    }
    let (l1, l2) = (a * base1.ln(), b * base2.ln());
    let within_log_range =
        |v: Extended| v > -Extended::integer(11355) && v < Extended::integer(11356);
    if !within_log_range(l1) || !within_log_range(l2) {
        let (outer, inner, n, ratio) = if a < b {
            (base1, base2, a, b / a)
        } else {
            (base2, base1, b, a / b)
        };
        let p = inner.pow(ratio);
        if p != ZERO && within_log_range((outer.ln() + p.ln()) * n) {
            return scale * (p * outer).pow(n);
        }
        return (l2 + (l1 + scale.ln())).exp();
    }
    scale * (base1.pow(a) * base2.pow(b))
}
