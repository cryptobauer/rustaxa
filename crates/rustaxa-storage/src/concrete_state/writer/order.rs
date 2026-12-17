use super::LookupKey;
use std::cmp::Ordering;

impl PartialOrd for LookupKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LookupKey<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        if !std::ptr::eq(self.column, other.column) {
            let order = self.column.cmp(other.column);
            if order != Ordering::Equal {
                return order;
            }
        }
        // Unrelated trie paths usually differ in the first word.
        if let (Some(a), Some(b)) = (self.key.first_chunk::<8>(), other.key.first_chunk::<8>()) {
            let order = u64::from_be_bytes(*a).cmp(&u64::from_be_bytes(*b));
            if order != Ordering::Equal {
                return order;
            }
        }
        self.key.cmp(&other.key)
    }
}

#[test]
fn overlay_order_matches_column_then_full_key() {
    let other = String::from("nodes").leak();
    let columns = ["nodes", "values", "node", other];
    let bytes: &[&[u8]] = &[
        b"",
        b"0",
        b"1234567",
        b"12345678",
        b"123456780",
        b"123456789",
        b"12345679",
        b"13345670",
        &[0; 32],
        &[255; 40],
    ];
    for a in columns {
        for b in columns {
            for &x in bytes {
                for &y in bytes {
                    let left = LookupKey {
                        column: a,
                        key: x.into(),
                    };
                    let right = LookupKey {
                        column: b,
                        key: y.to_vec().into(),
                    };
                    assert_eq!(left.cmp(&right), (a, x).cmp(&(b, y)));
                }
            }
        }
    }
}
