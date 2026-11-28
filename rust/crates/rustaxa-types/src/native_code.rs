//! Selects the native contract code to install at each hardfork.
//! The assets/native-code/README.md file records the sources of the embedded bytecode.

/// One protocol-owned account code replacement in application order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeCodeUpdate {
    /// Account receiving the exact protocol code.
    pub address: [u8; 20],
    /// Immutable code bytes from the pinned reference constants.
    pub code: &'static [u8],
}

// SHA256: 39340bd1e1e8fe2fec65740d2b87e3a195fc4ef880298906c9b361bbca69cf0e
const ASPEN_DPOS_CODE: &[u8] = include_bytes!("../assets/native-code/aspen-dpos.bin");

// SHA256: 2213ba564692d50741c04e25661e41c779313005f1e4d087739acddb934f75e7
const CORNUS_DPOS_CODE: &[u8] = include_bytes!("../assets/native-code/cornus-dpos.bin");

// SHA256: 62f01f46295c143ebea4d1cf12be2085d8b93d53f86d95afba4f016ee2d694ba
const OP_CODE_0: &[u8] = include_bytes!("../assets/native-code/permit2.bin");

// SHA256: 674d73ee2acf6d72a5b32b6e05150b9ddcfcee0429a0e7914929faccbc2bf4d5
const OP_CODE_1: &[u8] = include_bytes!("../assets/native-code/entry-point-v0.7.0.bin");

// SHA256: 20833183b4885cdaedf95c392a8dde4f190ba5bc774eea22bc6d584135582902
const OP_CODE_2: &[u8] = include_bytes!("../assets/native-code/create2-deployer.bin");

// SHA256: e0af82ad2e5188285db8ba0b2ae054d13f0fd4fe325c48c7f2dace48454404b9
const OP_CODE_3: &[u8] = include_bytes!("../assets/native-code/arachnid-deployment-proxy.bin");

// SHA256: 009b0281380fb08973d2b8e55936c0d55f5a1d65ddc5713944420e119455620c
const OP_CODE_4: &[u8] = include_bytes!("../assets/native-code/entry-point-v0.6.0.bin");

// SHA256: 2c242392114e17787f9b23e6cbbab269d734c5483753277932545332f4d77afb
const OP_CODE_5: &[u8] = include_bytes!("../assets/native-code/safe.bin");

// SHA256: a2178fca28dd86df280d79f07ea9ac3ebf024dfb385e8b6bc420ff591b74b90c
const OP_CODE_6: &[u8] = include_bytes!("../assets/native-code/sender-creator-v0.6.0.bin");

// SHA256: e0af82ad2e5188285db8ba0b2ae054d13f0fd4fe325c48c7f2dace48454404b9
const OP_CODE_7: &[u8] = include_bytes!("../assets/native-code/safe-singleton-factory.bin");

// SHA256: 6d6008ecad712446b9e578d343f9558159bbc4e303ea5724749520b841ab8e7c
const OP_CODE_8: &[u8] = include_bytes!("../assets/native-code/multi-send.bin");

// SHA256: 9be28ce198f1732867140d9a7425494c3a48e9785839c1104b275d2458ceefac
const OP_CODE_9: &[u8] = include_bytes!("../assets/native-code/multi-send-call-only.bin");

// SHA256: fa1034b5da300033bb261de1e072881577a156922124d913753a8c950758cdea
const OP_CODE_10: &[u8] = include_bytes!("../assets/native-code/createx.bin");

// SHA256: 2756d7c52baee85cacb504f6ee1df7aad6809ac8d94a4a111d76991f90d36d6e
const OP_CODE_11: &[u8] = include_bytes!("../assets/native-code/multicall3.bin");

// SHA256: 46ce0a80a81a08523313640038083c3941ebb67909ec13b6ba257b0d3dc4a1db
const OP_CODE_12: &[u8] = include_bytes!("../assets/native-code/sender-creator-v0.7.0.bin");

// SHA256: 382183ad763afbcc7f7728a6dbd6fd51b46843b0e1ebdc33a0def6e7939f4aa2
const OP_CODE_13: &[u8] = include_bytes!("../assets/native-code/safe-l2.bin");

const DPOS_ADDRESS: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfe,
];
const OP_UPDATES: &[NativeCodeUpdate] = &[
    NativeCodeUpdate {
        address: [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x22, 0xd4, 0x73, 0x03, 0x0f, 0x11, 0x6d, 0xde, 0xe9,
            0xf6, 0xb4, 0x3a, 0xc7, 0x8b, 0xa3,
        ],
        code: OP_CODE_0,
    },
    NativeCodeUpdate {
        address: [
            0x00, 0x00, 0x00, 0x00, 0x71, 0x72, 0x7d, 0xe2, 0x2e, 0x5e, 0x9d, 0x8b, 0xaf, 0x0e,
            0xda, 0xc6, 0xf3, 0x7d, 0xa0, 0x32,
        ],
        code: OP_CODE_1,
    },
    NativeCodeUpdate {
        address: [
            0x13, 0xb0, 0xd8, 0x5c, 0xcb, 0x8b, 0xf8, 0x60, 0xb6, 0xb7, 0x9a, 0xf3, 0x02, 0x9f,
            0xca, 0x08, 0x1a, 0xe9, 0xbe, 0xf2,
        ],
        code: OP_CODE_2,
    },
    NativeCodeUpdate {
        address: [
            0x4e, 0x59, 0xb4, 0x48, 0x47, 0xb3, 0x79, 0x57, 0x85, 0x88, 0x92, 0x0c, 0xa7, 0x8f,
            0xbf, 0x26, 0xc0, 0xb4, 0x95, 0x6c,
        ],
        code: OP_CODE_3,
    },
    NativeCodeUpdate {
        address: [
            0x5f, 0xf1, 0x37, 0xd4, 0xb0, 0xfd, 0xcd, 0x49, 0xdc, 0xa3, 0x0c, 0x7c, 0xf5, 0x7e,
            0x57, 0x8a, 0x02, 0x6d, 0x27, 0x89,
        ],
        code: OP_CODE_4,
    },
    NativeCodeUpdate {
        address: [
            0x69, 0xf4, 0xd1, 0x78, 0x8e, 0x39, 0xc8, 0x78, 0x93, 0xc9, 0x80, 0xc0, 0x6e, 0xdf,
            0x4b, 0x7f, 0x68, 0x6e, 0x29, 0x38,
        ],
        code: OP_CODE_5,
    },
    NativeCodeUpdate {
        address: [
            0x7f, 0xc9, 0x84, 0x30, 0xea, 0xed, 0xbb, 0x60, 0x70, 0xb3, 0x5b, 0x39, 0xd7, 0x98,
            0x72, 0x50, 0x49, 0x08, 0x83, 0x48,
        ],
        code: OP_CODE_6,
    },
    NativeCodeUpdate {
        address: [
            0x91, 0x4d, 0x7f, 0xec, 0x6a, 0xac, 0x8c, 0xd5, 0x42, 0xe7, 0x2b, 0xca, 0x78, 0xb3,
            0x06, 0x50, 0xd4, 0x56, 0x43, 0xd7,
        ],
        code: OP_CODE_7,
    },
    NativeCodeUpdate {
        address: [
            0x99, 0x87, 0x39, 0xbf, 0xda, 0xad, 0xde, 0x7c, 0x93, 0x3b, 0x94, 0x2a, 0x68, 0x05,
            0x39, 0x33, 0x09, 0x8f, 0x9e, 0xda,
        ],
        code: OP_CODE_8,
    },
    NativeCodeUpdate {
        address: [
            0xa1, 0xda, 0xbe, 0xf3, 0x3b, 0x3b, 0x82, 0xc7, 0x81, 0x4b, 0x6d, 0x82, 0xa7, 0x9e,
            0x50, 0xf4, 0xac, 0x44, 0x10, 0x2b,
        ],
        code: OP_CODE_9,
    },
    NativeCodeUpdate {
        address: [
            0xba, 0x5e, 0xd0, 0x99, 0x63, 0x3d, 0x3b, 0x31, 0x3e, 0x4d, 0x5f, 0x7b, 0xdc, 0x13,
            0x05, 0xd3, 0xc2, 0x8b, 0xa5, 0xed,
        ],
        code: OP_CODE_10,
    },
    NativeCodeUpdate {
        address: [
            0xca, 0x11, 0xbd, 0xe0, 0x59, 0x77, 0xb3, 0x63, 0x11, 0x67, 0x02, 0x88, 0x62, 0xbe,
            0x2a, 0x17, 0x39, 0x76, 0xca, 0x11,
        ],
        code: OP_CODE_11,
    },
    NativeCodeUpdate {
        address: [
            0xef, 0xc2, 0xc1, 0x44, 0x4e, 0xbc, 0xc4, 0xdb, 0x75, 0xe7, 0x61, 0x3d, 0x20, 0xc6,
            0xa6, 0x2f, 0xf6, 0x7a, 0x16, 0x7c,
        ],
        code: OP_CODE_12,
    },
    NativeCodeUpdate {
        address: [
            0xfb, 0x1b, 0xff, 0xc9, 0xd7, 0x39, 0xb8, 0xd5, 0x20, 0xda, 0xf3, 0x7d, 0xf6, 0x66,
            0xda, 0x4c, 0x68, 0x71, 0x91, 0xea,
        ],
        code: OP_CODE_13,
    },
];

/// Selects the exact Go `applyHFChanges` code updates for one block.
/// Aspen installs DPoS code only when enabled and empty. At Cornus,
/// DPoS is replaced when enabled, and every OP account is replaced.
/// DPoS updates precede OP updates. Distinct OP addresses are sorted:
/// their independent SetCode operations commute for final state only;
/// this does not claim equality of arbitrary callback/event order.
pub fn code_updates(
    period: u64,
    aspen_one: u64,
    cornus: u64,
    dpos_present: bool,
    dpos_code_empty: bool,
) -> Vec<NativeCodeUpdate> {
    let mut updates = Vec::new();
    if dpos_present {
        if period >= aspen_one && dpos_code_empty {
            updates.push(NativeCodeUpdate {
                address: DPOS_ADDRESS,
                code: ASPEN_DPOS_CODE,
            });
        }
        if period == cornus {
            updates.push(NativeCodeUpdate {
                address: DPOS_ADDRESS,
                code: CORNUS_DPOS_CODE,
            });
        }
    }
    if period == cornus {
        updates.extend_from_slice(OP_UPDATES);
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_keccak::{Hasher, Keccak};
    fn digest(code: &[u8]) -> [u8; 32] {
        let mut hash = Keccak::v256();
        hash.update(code);
        let mut result = [0; 32];
        hash.finalize(&mut result);
        result
    }
    #[test]
    fn pinned_asset_lengths_and_hashes_match_exports() {
        assert_eq!(ASPEN_DPOS_CODE.len(), 2495);
        assert_eq!(
            digest(ASPEN_DPOS_CODE),
            [
                0x34, 0x1a, 0x61, 0xe5, 0x96, 0x2f, 0x0c, 0x71, 0x40, 0xdf, 0x26, 0xf7, 0x09, 0x0b,
                0x4a, 0x25, 0xbd, 0xcd, 0xc7, 0xc2, 0x78, 0xfb, 0x5c, 0xba, 0x94, 0x93, 0xee, 0xbb,
                0x34, 0x60, 0xfb, 0x31
            ]
        );
        assert_eq!(CORNUS_DPOS_CODE.len(), 3000);
        assert_eq!(
            digest(CORNUS_DPOS_CODE),
            [
                0x7c, 0x17, 0xca, 0x5f, 0x75, 0xfb, 0xd5, 0x26, 0x45, 0x51, 0x59, 0x5c, 0x4d, 0x8c,
                0x98, 0xad, 0x09, 0x46, 0x4c, 0xe9, 0x3f, 0xc7, 0x72, 0xcb, 0x52, 0x1b, 0x9d, 0xbb,
                0x05, 0xe3, 0xe4, 0x47
            ]
        );
        assert_eq!(OP_CODE_0.len(), 9152);
        assert_eq!(
            digest(OP_CODE_0),
            [
                0xc6, 0x7d, 0x16, 0x57, 0x86, 0x8a, 0xa5, 0x14, 0x6e, 0xaf, 0x24, 0xfb, 0x87, 0x9f,
                0xb1, 0xfd, 0xec, 0x3d, 0x2d, 0x49, 0x3b, 0x36, 0x83, 0xa6, 0x1c, 0x9c, 0x2f, 0x4f,
                0xb2, 0x85, 0x11, 0x31
            ]
        );
        assert_eq!(OP_CODE_1.len(), 16035);
        assert_eq!(
            digest(OP_CODE_1),
            [
                0x8d, 0xb5, 0xff, 0x69, 0x58, 0x39, 0xd6, 0x55, 0x40, 0x7c, 0xc8, 0x49, 0x0b, 0xb7,
                0xa5, 0xd8, 0x23, 0x37, 0xa8, 0x6a, 0x6b, 0x39, 0xc3, 0xf0, 0x25, 0x8a, 0xa6, 0xc3,
                0xb5, 0x82, 0xfc, 0x58
            ]
        );
        assert_eq!(OP_CODE_2.len(), 2731);
        assert_eq!(
            digest(OP_CODE_2),
            [
                0x2a, 0x30, 0x0e, 0x3f, 0xee, 0x0e, 0xee, 0x59, 0xe0, 0xa1, 0xb1, 0x84, 0xd1, 0x53,
                0x1c, 0x4b, 0xea, 0x54, 0xb8, 0x43, 0xb2, 0x84, 0x26, 0xf2, 0x27, 0xd1, 0x21, 0x45,
                0xe8, 0x91, 0x86, 0x63
            ]
        );
        assert_eq!(OP_CODE_3.len(), 69);
        assert_eq!(
            digest(OP_CODE_3),
            [
                0x2f, 0xa8, 0x6a, 0xdd, 0x0a, 0xed, 0x31, 0xf3, 0x3a, 0x76, 0x2c, 0x9d, 0x88, 0xe8,
                0x07, 0xc4, 0x75, 0xbd, 0x51, 0xd0, 0xf5, 0x2b, 0xd0, 0x95, 0x57, 0x54, 0xb2, 0x60,
                0x8f, 0x7e, 0x49, 0x89
            ]
        );
        assert_eq!(OP_CODE_4.len(), 23689);
        assert_eq!(
            digest(OP_CODE_4),
            [
                0xc9, 0x3c, 0x80, 0x6e, 0x73, 0x83, 0x00, 0xb5, 0x35, 0x7e, 0xcd, 0xc2, 0xe9, 0x71,
                0xd6, 0x43, 0x8d, 0x34, 0xd8, 0xe4, 0xe1, 0x7b, 0x99, 0xb7, 0x58, 0xb1, 0xf9, 0xca,
                0xc9, 0x1c, 0x8e, 0x70
            ]
        );
        assert_eq!(OP_CODE_5.len(), 22958);
        assert_eq!(
            digest(OP_CODE_5),
            [
                0xbb, 0xa6, 0x88, 0xfb, 0xdb, 0x21, 0xad, 0x2b, 0xb5, 0x8b, 0xc3, 0x20, 0x63, 0x8b,
                0x43, 0xd9, 0x4e, 0x7d, 0x10, 0x0f, 0x6f, 0x3e, 0xba, 0xab, 0x0a, 0x4e, 0x4d, 0xe6,
                0x30, 0x4b, 0x1c, 0x2e
            ]
        );
        assert_eq!(OP_CODE_6.len(), 528);
        assert_eq!(
            digest(OP_CODE_6),
            [
                0xae, 0x81, 0x80, 0x91, 0xea, 0xaf, 0x1b, 0x61, 0x75, 0xee, 0x41, 0x47, 0x23, 0x59,
                0xa6, 0x89, 0xf3, 0x82, 0x3d, 0x09, 0x08, 0xa4, 0x1e, 0x2e, 0x5c, 0x4a, 0xd5, 0x08,
                0xf2, 0xfc, 0x04, 0xa3
            ]
        );
        assert_eq!(OP_CODE_7.len(), 69);
        assert_eq!(
            digest(OP_CODE_7),
            [
                0x2f, 0xa8, 0x6a, 0xdd, 0x0a, 0xed, 0x31, 0xf3, 0x3a, 0x76, 0x2c, 0x9d, 0x88, 0xe8,
                0x07, 0xc4, 0x75, 0xbd, 0x51, 0xd0, 0xf5, 0x2b, 0xd0, 0x95, 0x57, 0x54, 0xb2, 0x60,
                0x8f, 0x7e, 0x49, 0x89
            ]
        );
        assert_eq!(OP_CODE_8.len(), 629);
        assert_eq!(
            digest(OP_CODE_8),
            [
                0x81, 0xdb, 0x0e, 0x4a, 0xfd, 0xf5, 0x17, 0x85, 0x83, 0x53, 0x7b, 0x58, 0xc5, 0xad,
                0x40, 0x3b, 0xd4, 0x7a, 0x4a, 0xc7, 0xf9, 0xbd, 0xe2, 0x44, 0x2e, 0xf3, 0xe3, 0x41,
                0xd4, 0x33, 0x12, 0x6a
            ]
        );
        assert_eq!(OP_CODE_9.len(), 410);
        assert_eq!(
            digest(OP_CODE_9),
            [
                0xa9, 0x86, 0x5a, 0xc2, 0xd9, 0xc7, 0xa1, 0x59, 0x16, 0x19, 0xb1, 0x88, 0xc4, 0xd8,
                0x81, 0x67, 0xb5, 0x0d, 0xf6, 0xcc, 0x0c, 0x53, 0x27, 0xfc, 0xbd, 0x1c, 0x8c, 0x75,
                0xf7, 0xc0, 0x66, 0xad
            ]
        );
        assert_eq!(OP_CODE_10.len(), 11838);
        assert_eq!(
            digest(OP_CODE_10),
            [
                0xbd, 0x8a, 0x7e, 0xa8, 0xcf, 0xca, 0x7b, 0x4e, 0x5f, 0x50, 0x41, 0xd7, 0xd4, 0xb1,
                0x7b, 0xc3, 0x17, 0xc5, 0xce, 0x42, 0xcf, 0xbc, 0x42, 0x06, 0x6a, 0x00, 0xcf, 0x26,
                0xb4, 0x3e, 0xb5, 0x3f
            ]
        );
        assert_eq!(OP_CODE_11.len(), 3808);
        assert_eq!(
            digest(OP_CODE_11),
            [
                0xd5, 0xc1, 0x5d, 0xf6, 0x87, 0xb1, 0x6f, 0x2f, 0xf9, 0x92, 0xfc, 0x8d, 0x76, 0x7b,
                0x42, 0x16, 0x32, 0x31, 0x84, 0xa2, 0xbb, 0xc6, 0xee, 0x2f, 0x9c, 0x39, 0x8c, 0x31,
                0x8e, 0x77, 0x08, 0x91
            ]
        );
        assert_eq!(OP_CODE_12.len(), 451);
        assert_eq!(
            digest(OP_CODE_12),
            [
                0x28, 0x3c, 0x9d, 0x14, 0x37, 0x8f, 0x5f, 0x4c, 0x4e, 0x24, 0x04, 0x5b, 0x87, 0xd6,
                0x21, 0xd4, 0x84, 0x43, 0xfa, 0x5b, 0x4a, 0xf7, 0xdd, 0x71, 0x80, 0xa5, 0x99, 0xb3,
                0x75, 0x6a, 0x76, 0x89
            ]
        );
        assert_eq!(OP_CODE_13.len(), 23800);
        assert_eq!(
            digest(OP_CODE_13),
            [
                0x21, 0x84, 0x25, 0x97, 0x39, 0x0c, 0x4c, 0x6e, 0x3c, 0x12, 0x39, 0xe4, 0x34, 0xa6,
                0x82, 0xb0, 0x54, 0xbd, 0x95, 0x48, 0xee, 0xe5, 0xe9, 0xb1, 0xd6, 0xa4, 0x48, 0x27,
                0x31, 0x02, 0x3c, 0x0f
            ]
        );
    }
    #[test]
    fn aspen_only_installs_into_enabled_empty_dpos() {
        assert!(code_updates(9, 10, 20, true, true).is_empty());
        assert!(code_updates(10, 10, 20, false, true).is_empty());
        assert!(code_updates(10, 10, 20, true, false).is_empty());
        assert_eq!(
            code_updates(10, 10, 20, true, true),
            vec![NativeCodeUpdate {
                address: DPOS_ADDRESS,
                code: ASPEN_DPOS_CODE
            }]
        );
        assert_eq!(
            code_updates(21, 10, 20, true, true)[0].code,
            ASPEN_DPOS_CODE
        );
    }
    #[test]
    fn cornus_replaces_enabled_dpos_then_all_independent_op_accounts() {
        let disabled = code_updates(20, 10, 20, false, true);
        assert_eq!(disabled, OP_UPDATES);
        assert!(
            disabled
                .windows(2)
                .all(|pair| pair[0].address < pair[1].address)
        );
        assert!(
            disabled
                .iter()
                .all(|update| update.address != DPOS_ADDRESS && !update.code.is_empty())
        );
        let present = code_updates(20, 10, 20, true, false);
        assert_eq!(
            present[0],
            NativeCodeUpdate {
                address: DPOS_ADDRESS,
                code: CORNUS_DPOS_CODE
            }
        );
        assert_eq!(&present[1..], OP_UPDATES);
        assert!(code_updates(19, 10, 20, false, true).is_empty());
        assert!(code_updates(21, 10, 20, false, true).is_empty());
    }
    #[test]
    fn empty_dpos_at_cornus_preserves_both_ordered_go_assignments() {
        let updates = code_updates(20, 10, 20, true, true);
        assert_eq!(updates[0].code, ASPEN_DPOS_CODE);
        assert_eq!(updates[1].code, CORNUS_DPOS_CODE);
        assert_eq!(&updates[2..], OP_UPDATES);
        let before_aspen = code_updates(20, 30, 20, true, true);
        assert_eq!(before_aspen[0].code, CORNUS_DPOS_CODE);
        assert_eq!(&before_aspen[1..], OP_UPDATES);
    }
}
