//! Compare periods only when both views decode. The link view can accept a signature that metadata rejects.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::{PbftBlockLink, PbftBlockMetadata};

fuzz_target!(|bytes: &[u8]| {
    let signed = SignedPbftBlockRlp::new(bytes);
    let link = PbftBlockLink::try_from(signed);
    let metadata = PbftBlockMetadata::try_from(signed);
    if let (Ok(link), Ok(metadata)) = (link, metadata) {
        assert_eq!(link.period, metadata.period);
    }
});
