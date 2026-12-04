//! The two messages members pass to each other.
//!
//! Neither carries anything a reader has to trust: every human-readable fact is derived from the transaction
//! itself, and the memo is labelled as unverified wherever it is shown.

use minicbor::{CborLen, Decode, Decoder, Encode, decode};
use tari_ootle_transaction::{TransactionSealSignature, TransactionSignature, UnsignedTransaction};
use tari_template_lib_types::crypto::{RistrettoPublicKeyBytes, SchnorrSignatureBytes};

use crate::Fingerprint;

pub const MAX_MEMO_CHARS: usize = 280;

/// True when `public_key` decompresses to a canonical, non-identity Ristretto point that can seal a transaction.
pub fn is_valid_seal_public_key(public_key: &RistrettoPublicKeyBytes) -> bool {
    !public_key.is_zero() &&
        TransactionSealSignature::new(*public_key, SchnorrSignatureBytes::zero())
            .to_ristretto_public_key()
            .is_ok()
}

/// True when `memo` contains no control characters or Unicode bidirectional formatting overrides.
pub fn is_valid_memo(memo: &str) -> bool {
    !memo.chars().any(|c| c.is_control() || is_bidi_formatting_char(c))
}

const fn is_bidi_formatting_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A frozen governance transaction plus the key that will seal it.
///
/// Every co-signature commits to the seal signer's public key, so it travels with the transaction.
#[derive(Debug, Clone, Encode, CborLen)]
pub struct ProposalV1 {
    #[n(0)]
    pub unsigned: UnsignedTransaction,
    #[n(1)]
    pub seal_public_key: RistrettoPublicKeyBytes,
    /// Free text from the proposer. Nothing verifies it.
    #[n(2)]
    pub memo: String,
}

impl ProposalV1 {
    /// The exact message every co-signer signs.
    pub fn message_hash(&self) -> [u8; 64] {
        TransactionSignature::create_message(&self.seal_public_key, &self.unsigned)
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::from_message_hash(&self.message_hash())
    }
}

impl<'b, C> Decode<'b, C> for ProposalV1 {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let pos = d.position();
        if d.array()? != Some(3) {
            return Err(decode::Error::message("ProposalV1 requires a 3-element definite-length array").at(pos));
        }

        let unsigned: UnsignedTransaction = Decode::decode(d, ctx)?;

        let seal_pos = d.position();
        let seal_public_key: RistrettoPublicKeyBytes = Decode::decode(d, ctx)?;
        if !is_valid_seal_public_key(&seal_public_key) {
            return Err(
                decode::Error::message("ProposalV1 seal_public_key is not a valid Ristretto public key").at(seal_pos),
            );
        }

        let memo_pos = d.position();
        let memo = d.str()?.to_owned();
        if !is_valid_memo(&memo) {
            return Err(decode::Error::message(
                "ProposalV1 memo contains control or bidirectional override characters",
            )
            .at(memo_pos));
        }

        Ok(Self {
            unsigned,
            seal_public_key,
            memo,
        })
    }
}

/// One member's co-signature over a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Encode, CborLen)]
pub struct SignatureV1 {
    /// The message the signature signs. A signature pasted against the wrong proposal is reported as such before
    /// any verification.
    #[n(0)]
    #[cbor(with = "minicbor::bytes")]
    pub message_hash: [u8; 64],
    #[n(1)]
    pub signature: TransactionSignature,
}

impl SignatureV1 {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::from_message_hash(&self.message_hash)
    }

    pub fn public_key(&self) -> &RistrettoPublicKeyBytes {
        self.signature.public_key()
    }
}

impl<'b, C> Decode<'b, C> for SignatureV1 {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let pos = d.position();
        if d.array()? != Some(2) {
            return Err(decode::Error::message("SignatureV1 requires a 2-element definite-length array").at(pos));
        }

        let hash_pos = d.position();
        let message_hash: [u8; 64] = d
            .bytes()?
            .try_into()
            .map_err(|_| decode::Error::message("SignatureV1 message_hash must be 64 bytes").at(hash_pos))?;

        let sig_pos = d.position();
        let signature: TransactionSignature = Decode::decode(d, ctx)?;
        if !signature.verify_message(message_hash) {
            return Err(decode::Error::message("SignatureV1 signature does not verify").at(sig_pos));
        }

        Ok(Self {
            message_hash,
            signature,
        })
    }
}

/// The CBOR body of an armored block. The variant index is the payload version: each layout gets its own variant,
/// and existing variants are frozen.
#[derive(Debug, Clone, Encode, CborLen)]
pub enum Payload {
    #[n(0)]
    ProposalV1(#[n(0)] ProposalV1),
    #[n(1)]
    SignatureV1(#[n(0)] SignatureV1),
}

impl<'b, C> Decode<'b, C> for Payload {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let pos = d.position();
        if d.array()? != Some(2) {
            return Err(decode::Error::message("Payload requires a 2-element definite-length array").at(pos));
        }

        let variant_pos = d.position();
        match d.i64()? {
            0 => {
                let inner_pos = d.position();
                if d.array()? != Some(1) {
                    return Err(decode::Error::message(
                        "Payload::ProposalV1 requires a 1-element definite-length array",
                    )
                    .at(inner_pos));
                }
                Ok(Self::ProposalV1(Decode::decode(d, ctx)?))
            },
            1 => {
                let inner_pos = d.position();
                if d.array()? != Some(1) {
                    return Err(decode::Error::message(
                        "Payload::SignatureV1 requires a 1-element definite-length array",
                    )
                    .at(inner_pos));
                }
                Ok(Self::SignatureV1(Decode::decode(d, ctx)?))
            },
            n => Err(decode::Error::unknown_variant(n).at(variant_pos)),
        }
    }
}

impl Payload {
    pub fn kind(&self) -> PayloadKind {
        match self {
            Self::ProposalV1(_) => PayloadKind::Proposal,
            Self::SignatureV1(_) => PayloadKind::Signature,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    Proposal,
    Signature,
}

impl PayloadKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Proposal => "PROPOSAL",
            Self::Signature => "SIGNATURE",
        }
    }

    pub const fn noun(self) -> &'static str {
        match self {
            Self::Proposal => "proposal",
            Self::Signature => "signature",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "PROPOSAL" => Some(Self::Proposal),
            "SIGNATURE" => Some(Self::Signature),
            _ => None,
        }
    }
}
