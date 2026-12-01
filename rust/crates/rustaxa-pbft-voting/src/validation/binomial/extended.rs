//! Fixed 64-bit significand for the legacy Linux x86-64 arithmetic.
use rug::{Assign, Float, float::MiniFloat};
use std::{
    cmp::Ordering,
    ops::{Add, Div, Mul, Neg, Sub},
};

#[derive(Clone, Copy)]
pub(super) struct Extended(MiniFloat);

impl Extended {
    pub(super) const fn integer(n: u64) -> Self {
        Self(MiniFloat::const_from_u64(n))
    }
    // Every instance owns inline storage for 64 bits. Operations below keep that precision.
    fn update(mut self, f: impl FnOnce(&mut Float)) -> Self {
        // SAFETY: private callers only assign values or operate in place at the existing precision.
        f(unsafe { self.0.as_nonreallocating_float() });
        self
    }
    pub(super) fn double(n: f64) -> Self {
        Self::integer(0).update(|x| x.assign(n))
    }
    pub(super) fn decimal(s: &str) -> Self {
        Self::integer(0).update(|x| x.assign(Float::parse(s).expect("numeric constant")))
    }
    pub(super) fn value(self) -> f64 {
        self.0.borrow().to_f64()
    }
    pub(super) fn shift(self, exponent: i32) -> Self {
        self.update(|v| *v <<= exponent)
    }
    pub(super) fn abs(self) -> Self {
        self.update(Float::abs_mut)
    }
    pub(super) fn sqrt(self) -> Self {
        self.update(Float::sqrt_mut)
    }
    pub(super) fn ln(self) -> Self {
        self.update(Float::ln_mut)
    }
    pub(super) fn ln_1p(self) -> Self {
        // The reference forms log2(1+x) and multiplies by the rounded x87 ln(2)
        // constant before storing the 64-bit significand.
        let mut argument = Float::with_val(192, &*self.0.borrow());
        static LIMIT: std::sync::LazyLock<Extended> =
            std::sync::LazyLock::new(|| Extended::decimal("0.29"));
        if self.abs() > *LIMIT {
            argument.assign(&*(Self::integer(1) + self).0.borrow());
            argument.log2_mut();
        } else {
            argument.log2_1p_mut();
        }
        let ln2 = Float::with_val(64, rug::float::Constant::Log2);
        argument *= ln2;
        self.update(|x| x.assign(&argument))
    }
    pub(super) fn exp(self) -> Self {
        use std::sync::LazyLock;
        static LOG2_E: LazyLock<Extended> =
            LazyLock::new(|| Extended::decimal("1.4426950408889634073599246810018921374"));
        static LOW: LazyLock<Extended> =
            LazyLock::new(|| Extended::decimal("0.00000705260771340735992468866556595955"));
        if self.abs().value() > 11400. {
            return self.update(Float::exp_mut);
        }
        // Split log2(e) before range reduction, as in the x87 exponential.
        let high = Extended::double(1.44268798828125);
        let scale = (self * *LOG2_E).update(Float::round_even_mut);
        let whole = self.update(Float::round_even_mut);
        let fraction = (high * whole - scale) + high * (self - whole) + *LOW * self;
        let mantissa = Self::integer(1) + fraction.update(Float::exp2_m1_mut);
        mantissa.shift(scale.value() as i32)
    }

    pub(super) fn pow(self, b: Self) -> Self {
        use rug::ops::PowAssign;
        self.update(|v| v.pow_assign(&*b.0.borrow()))
    }
}
impl PartialEq for Extended {
    fn eq(&self, b: &Self) -> bool {
        *self.0.borrow() == *b.0.borrow()
    }
}
impl PartialOrd for Extended {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        self.0.borrow().partial_cmp(&*b.0.borrow())
    }
}
impl Neg for Extended {
    type Output = Self;
    fn neg(self) -> Self {
        self.update(rug::ops::NegAssign::neg_assign)
    }
}
macro_rules! binary {
    ($trait:ident, $method:ident, $op:tt) => {
        impl $trait for Extended {
            type Output = Self;
            fn $method(self, rhs: Self) -> Self {
                self.update(|x| *x $op &*rhs.0.borrow())
            }
        }
    };
}
binary!(Add, add, +=);
binary!(Sub, sub, -=);
binary!(Mul, mul, *=);
binary!(Div, div, /=);
