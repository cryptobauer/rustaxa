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

const DPOS_ADDRESS: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfe,
];
const OP_UPDATES: &[NativeCodeUpdate] = &[
    NativeCodeUpdate {
        address: [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x22, 0xd4, 0x73, 0x03, 0x0f, 0x11, 0x6d, 0xde, 0xe9,
            0xf6, 0xb4, 0x3a, 0xc7, 0x8b, 0xa3,
        ],
        // SHA256: 62f01f46295c143ebea4d1cf12be2085d8b93d53f86d95afba4f016ee2d694ba
        code: include_bytes!("../assets/native-code/permit2.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x00, 0x00, 0x00, 0x00, 0x71, 0x72, 0x7d, 0xe2, 0x2e, 0x5e, 0x9d, 0x8b, 0xaf, 0x0e,
            0xda, 0xc6, 0xf3, 0x7d, 0xa0, 0x32,
        ],
        // SHA256: 674d73ee2acf6d72a5b32b6e05150b9ddcfcee0429a0e7914929faccbc2bf4d5
        code: include_bytes!("../assets/native-code/entry-point-v0.7.0.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x13, 0xb0, 0xd8, 0x5c, 0xcb, 0x8b, 0xf8, 0x60, 0xb6, 0xb7, 0x9a, 0xf3, 0x02, 0x9f,
            0xca, 0x08, 0x1a, 0xe9, 0xbe, 0xf2,
        ],
        // SHA256: 20833183b4885cdaedf95c392a8dde4f190ba5bc774eea22bc6d584135582902
        code: include_bytes!("../assets/native-code/create2-deployer.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x4e, 0x59, 0xb4, 0x48, 0x47, 0xb3, 0x79, 0x57, 0x85, 0x88, 0x92, 0x0c, 0xa7, 0x8f,
            0xbf, 0x26, 0xc0, 0xb4, 0x95, 0x6c,
        ],
        // SHA256: e0af82ad2e5188285db8ba0b2ae054d13f0fd4fe325c48c7f2dace48454404b9
        code: include_bytes!("../assets/native-code/arachnid-deployment-proxy.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x5f, 0xf1, 0x37, 0xd4, 0xb0, 0xfd, 0xcd, 0x49, 0xdc, 0xa3, 0x0c, 0x7c, 0xf5, 0x7e,
            0x57, 0x8a, 0x02, 0x6d, 0x27, 0x89,
        ],
        // SHA256: 009b0281380fb08973d2b8e55936c0d55f5a1d65ddc5713944420e119455620c
        code: include_bytes!("../assets/native-code/entry-point-v0.6.0.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x69, 0xf4, 0xd1, 0x78, 0x8e, 0x39, 0xc8, 0x78, 0x93, 0xc9, 0x80, 0xc0, 0x6e, 0xdf,
            0x4b, 0x7f, 0x68, 0x6e, 0x29, 0x38,
        ],
        // SHA256: 2c242392114e17787f9b23e6cbbab269d734c5483753277932545332f4d77afb
        code: include_bytes!("../assets/native-code/safe.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x7f, 0xc9, 0x84, 0x30, 0xea, 0xed, 0xbb, 0x60, 0x70, 0xb3, 0x5b, 0x39, 0xd7, 0x98,
            0x72, 0x50, 0x49, 0x08, 0x83, 0x48,
        ],
        // SHA256: a2178fca28dd86df280d79f07ea9ac3ebf024dfb385e8b6bc420ff591b74b90c
        code: include_bytes!("../assets/native-code/sender-creator-v0.6.0.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x91, 0x4d, 0x7f, 0xec, 0x6a, 0xac, 0x8c, 0xd5, 0x42, 0xe7, 0x2b, 0xca, 0x78, 0xb3,
            0x06, 0x50, 0xd4, 0x56, 0x43, 0xd7,
        ],
        // SHA256: e0af82ad2e5188285db8ba0b2ae054d13f0fd4fe325c48c7f2dace48454404b9
        code: include_bytes!("../assets/native-code/safe-singleton-factory.bin"),
    },
    NativeCodeUpdate {
        address: [
            0x99, 0x87, 0x39, 0xbf, 0xda, 0xad, 0xde, 0x7c, 0x93, 0x3b, 0x94, 0x2a, 0x68, 0x05,
            0x39, 0x33, 0x09, 0x8f, 0x9e, 0xda,
        ],
        // SHA256: 6d6008ecad712446b9e578d343f9558159bbc4e303ea5724749520b841ab8e7c
        code: include_bytes!("../assets/native-code/multi-send.bin"),
    },
    NativeCodeUpdate {
        address: [
            0xa1, 0xda, 0xbe, 0xf3, 0x3b, 0x3b, 0x82, 0xc7, 0x81, 0x4b, 0x6d, 0x82, 0xa7, 0x9e,
            0x50, 0xf4, 0xac, 0x44, 0x10, 0x2b,
        ],
        // SHA256: 9be28ce198f1732867140d9a7425494c3a48e9785839c1104b275d2458ceefac
        code: include_bytes!("../assets/native-code/multi-send-call-only.bin"),
    },
    NativeCodeUpdate {
        address: [
            0xba, 0x5e, 0xd0, 0x99, 0x63, 0x3d, 0x3b, 0x31, 0x3e, 0x4d, 0x5f, 0x7b, 0xdc, 0x13,
            0x05, 0xd3, 0xc2, 0x8b, 0xa5, 0xed,
        ],
        // SHA256: fa1034b5da300033bb261de1e072881577a156922124d913753a8c950758cdea
        code: include_bytes!("../assets/native-code/createx.bin"),
    },
    NativeCodeUpdate {
        address: [
            0xca, 0x11, 0xbd, 0xe0, 0x59, 0x77, 0xb3, 0x63, 0x11, 0x67, 0x02, 0x88, 0x62, 0xbe,
            0x2a, 0x17, 0x39, 0x76, 0xca, 0x11,
        ],
        // SHA256: 2756d7c52baee85cacb504f6ee1df7aad6809ac8d94a4a111d76991f90d36d6e
        code: include_bytes!("../assets/native-code/multicall3.bin"),
    },
    NativeCodeUpdate {
        address: [
            0xef, 0xc2, 0xc1, 0x44, 0x4e, 0xbc, 0xc4, 0xdb, 0x75, 0xe7, 0x61, 0x3d, 0x20, 0xc6,
            0xa6, 0x2f, 0xf6, 0x7a, 0x16, 0x7c,
        ],
        // SHA256: 46ce0a80a81a08523313640038083c3941ebb67909ec13b6ba257b0d3dc4a1db
        code: include_bytes!("../assets/native-code/sender-creator-v0.7.0.bin"),
    },
    NativeCodeUpdate {
        address: [
            0xfb, 0x1b, 0xff, 0xc9, 0xd7, 0x39, 0xb8, 0xd5, 0x20, 0xda, 0xf3, 0x7d, 0xf6, 0x66,
            0xda, 0x4c, 0x68, 0x71, 0x91, 0xea,
        ],
        // SHA256: 382183ad763afbcc7f7728a6dbd6fd51b46843b0e1ebdc33a0def6e7939f4aa2
        code: include_bytes!("../assets/native-code/safe-l2.bin"),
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

    #[test]
    fn update_addresses_and_code_match_go_exports() {
        let expected = [
            (
                "00000000000000000000000000000000000000fe",
                2495,
                "341a61e5962f0c7140df26f7090b4a25bdcdc7c278fb5cba9493eebb3460fb31",
            ),
            (
                "00000000000000000000000000000000000000fe",
                3000,
                "7c17ca5f75fbd5264551595c4d8c98ad09464ce93fc772cb521b9dbb05e3e447",
            ),
            (
                "000000000022d473030f116ddee9f6b43ac78ba3",
                9152,
                "c67d1657868aa5146eaf24fb879fb1fdec3d2d493b3683a61c9c2f4fb2851131",
            ),
            (
                "0000000071727de22e5e9d8baf0edac6f37da032",
                16035,
                "8db5ff695839d655407cc8490bb7a5d82337a86a6b39c3f0258aa6c3b582fc58",
            ),
            (
                "13b0d85ccb8bf860b6b79af3029fca081ae9bef2",
                2731,
                "2a300e3fee0eee59e0a1b184d1531c4bea54b843b28426f227d12145e8918663",
            ),
            (
                "4e59b44847b379578588920ca78fbf26c0b4956c",
                69,
                "2fa86add0aed31f33a762c9d88e807c475bd51d0f52bd0955754b2608f7e4989",
            ),
            (
                "5ff137d4b0fdcd49dca30c7cf57e578a026d2789",
                23689,
                "c93c806e738300b5357ecdc2e971d6438d34d8e4e17b99b758b1f9cac91c8e70",
            ),
            (
                "69f4d1788e39c87893c980c06edf4b7f686e2938",
                22958,
                "bba688fbdb21ad2bb58bc320638b43d94e7d100f6f3ebaab0a4e4de6304b1c2e",
            ),
            (
                "7fc98430eaedbb6070b35b39d798725049088348",
                528,
                "ae818091eaaf1b6175ee41472359a689f3823d0908a41e2e5c4ad508f2fc04a3",
            ),
            (
                "914d7fec6aac8cd542e72bca78b30650d45643d7",
                69,
                "2fa86add0aed31f33a762c9d88e807c475bd51d0f52bd0955754b2608f7e4989",
            ),
            (
                "998739bfdaadde7c933b942a68053933098f9eda",
                629,
                "81db0e4afdf5178583537b58c5ad403bd47a4ac7f9bde2442ef3e341d433126a",
            ),
            (
                "a1dabef33b3b82c7814b6d82a79e50f4ac44102b",
                410,
                "a9865ac2d9c7a1591619b188c4d88167b50df6cc0c5327fcbd1c8c75f7c066ad",
            ),
            (
                "ba5ed099633d3b313e4d5f7bdc1305d3c28ba5ed",
                11838,
                "bd8a7ea8cfca7b4e5f5041d7d4b17bc317c5ce42cfbc42066a00cf26b43eb53f",
            ),
            (
                "ca11bde05977b3631167028862be2a173976ca11",
                3808,
                "d5c15df687b16f2ff992fc8d767b4216323184a2bbc6ee2f9c398c318e770891",
            ),
            (
                "efc2c1444ebcc4db75e7613d20c6a62ff67a167c",
                451,
                "283c9d14378f5f4c4e24045b87d621d48443fa5b4af7dd7180a599b3756a7689",
            ),
            (
                "fb1bffc9d739b8d520daf37df666da4c687191ea",
                23800,
                "21842597390c4c6e3c1239e434a682b054bd9548eee5e9b1d6a4482731023c0f",
            ),
        ];
        let updates = code_updates(20, 10, 20, true, true);
        assert_eq!(updates.len(), expected.len());
        for (update, (address, len, hash)) in updates.iter().zip(expected) {
            assert_eq!(
                ethereum_types::H160(update.address),
                address.parse().unwrap()
            );
            assert_eq!(update.code.len(), len, "{address}");
            assert_eq!(
                crate::keccak256(update.code),
                hash.parse().unwrap(),
                "{address}"
            );
        }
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
