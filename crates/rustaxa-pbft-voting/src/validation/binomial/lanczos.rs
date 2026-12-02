//! Scaled Lanczos sum from Boost.Math 1.87 lanczos17m64 (Boost Software License 1.0).
//! Copyright John Maddock 2006, 2007. Boost Software License 1.0.
use super::{Extended, ONE};
use std::sync::LazyLock;
static NUM: LazyLock<[Extended; 17]> = LazyLock::new(|| {
    [
        "2715894658327.717377557655133124376674911",
        "3590179526097.912105038525528721129550434",
        "2223966599737.814969312127353235818710172",
        "856940834518.9562481809925866825485883417",
        "229885871668.749072933597446453399395469",
        "45526171687.54610815813502794395753410032",
        "6884887713.165178784550917647709216424823",
        "811048596.1407531864760282453852372777439",
        "75213915.96540822314499613623119501704812",
        "5509245.417224265151697527957954952830126",
        "317673.5368435419126714931842182369574221",
        "14268.27989845035520147014373320337523596",
        "489.3618720403263670213909083601787814792",
        "12.38941330038454449295883217865458609584",
        "0.2183627389504614963941574507281683147897",
        "0.002393749522058449186690627996063983095463",
        "0.1229541408909435212800785616808830746135e-4",
    ]
    .map(Extended::decimal)
});
const DEN: [u64; 17] = [
    0,
    1307674368000,
    4339163001600,
    6165817614720,
    5056995703824,
    2706813345600,
    1009672107080,
    272803210680,
    54631129553,
    8207628000,
    928095740,
    78558480,
    4899622,
    218400,
    6580,
    120,
    1,
];

pub(super) fn scaled(z: Extended) -> Extended {
    // Both beta parameters are positive integers. At or above one the
    // rational Horner scheme evaluates even and odd powers separately.
    let inv = ONE / z;
    let square = ONE / (z * z);
    let evaluate = |mut c: [Extended; 17]| {
        if z == ONE {
            c.reverse();
        }
        let mut even = c[0];
        let mut odd = c[1];
        for i in 1..8 {
            even = even * square + c[2 * i];
            odd = odd * square + c[2 * i + 1];
        }
        even * square + c[16] + odd * inv
    };
    evaluate(*NUM) / evaluate(DEN.map(Extended::integer))
}
